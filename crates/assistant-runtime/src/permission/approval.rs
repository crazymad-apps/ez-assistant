//! Runtime 内存 pending approval Registry 与 Core 授权等待适配。
//!
//! 阅读顺序：
//! 1. [`ApprovalRegistry`] 保存尚未形成用户决策的审批，并用 oneshot 把决策交还给
//!    正在等待的 Core 授权调用；
//! 2. `begin_resolution` 先把审批从 `Pending` 占用为 `Resolving`，避免两个客户端
//!    同时处理同一审批；
//! 3. [`RuntimeApprovalResolver`] 负责把 Core 的一次 Ask 挂起到用户决策或 Run 取消；
//! 4. `rule_for_approval` 只为持久授权生成当前调用的精确规则，不扩大授权范围。
//!
//! Registry 是进程内协调状态，不是恢复来源。Runtime 重启后，未决审批随旧 Run 一起
//! 展示为中断；未决审批直接丢弃，不恢复轮内执行。手动操作前再按需结算旧 Run。

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard},
};

use agent_tools::{
    FileAuthorizationFacts, FileBatchAuthorizationFacts, FileOperation, GeneralAuthorizationFacts,
    ResolvedToolBatch, ResolvedToolInvocation, ShellAuthorizationFacts,
};
use assistant_protocol::{
    AgentVariant, ApprovalDecision, ApprovalId, ApprovalMode, ApprovalSnapshot, ApprovalStatus,
    ChildTaskId, RunId, RuntimeEvent, SessionId, ToolApprovalSubject, ToolInputProjection,
    ToolInputSnapshot, UiAppScope, UiToolApproval, WorkspaceId,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::{
    CommandMatch, FilePermissionMatcher, GeneralPermissionMatcher, McpPermissionMatcher,
    McpPermissionServerMatch, McpPermissionToolMatch, PathMatch, PermissionEffect,
    PermissionFileOperation, PermissionMatcher, PermissionProcessMode, PermissionRule,
    ShellPermissionMatcher,
    authorizer::{ApprovalFuture, PermissionApprovalResolver},
};
use crate::{
    RuntimeError, RuntimeResult,
    delegation::{DELEGATE_TASK_TOOL_NAME, DelegationAuthorizationFacts},
    id,
    mcp::McpAuthorizationFacts,
    observation::ObservationCoordinator,
    runtime::tool_input_projection::project_tool_input,
};

struct RunApproval {
    snapshot: ApprovalSnapshot,
    invocation: ResolvedToolInvocation,
    // sender 只允许被成功的决策路径取走一次。删除 Registry 项本身不代表 Core 已收到决策。
    sender: Option<oneshot::Sender<ApprovalSignal>>,
}

enum PendingApproval {
    Run(Box<RunApproval>),
    App {
        approval: UiToolApproval,
        sender: oneshot::Sender<ApprovalSignal>,
    },
}

impl PendingApproval {
    fn run(&self) -> Option<&RunApproval> {
        match self {
            Self::Run(entry) => Some(entry),
            Self::App { .. } => None,
        }
    }

    fn run_mut(&mut self) -> Option<&mut RunApproval> {
        match self {
            Self::Run(entry) => Some(entry),
            Self::App { .. } => None,
        }
    }
}

/// 与现有审批共用待决 Registry。页面退役、超时或任务中止时回收待决项。
pub(crate) struct AppApprovalWait {
    registry: Arc<ApprovalRegistry>,
    approval_id: ApprovalId,
    receiver: oneshot::Receiver<ApprovalSignal>,
}

impl AppApprovalWait {
    pub(crate) fn id(&self) -> &ApprovalId {
        &self.approval_id
    }

    pub(crate) async fn decision(&mut self) -> Option<ApprovalDecision> {
        match (&mut self.receiver).await {
            Ok(ApprovalSignal::User(decision)) => Some(decision),
            _ => None,
        }
    }
}

impl Drop for AppApprovalWait {
    fn drop(&mut self) {
        if let Ok(mut state) = self.registry.lock_state()
            && matches!(
                state.entries.get(&self.approval_id),
                Some(PendingApproval::App { .. })
            )
        {
            state.entries.remove(&self.approval_id);
        }
    }
}

enum ApprovalSignal {
    User(ApprovalDecision),
    Rule,
    McpCatalogChanged,
}

struct ApprovalContext {
    session_id: SessionId,
    run_id: RunId,
    child_task_id: Option<ChildTaskId>,
    variant: AgentVariant,
    approval_mode: ApprovalMode,
    workspace_id: Option<WorkspaceId>,
}

/// 当前进程内所有未决审批的权威 Registry。
///
/// `std::sync::Mutex` 只保护无 await 的短小 map 操作；审批等待发生在锁外，因此一个
/// Session 等待用户输入时不会阻塞其他 Session 查询或处理审批。
pub(crate) struct ApprovalRegistry {
    state: Mutex<ApprovalRegistryState>,
}

#[derive(Default)]
struct ApprovalRegistryState {
    entries: BTreeMap<ApprovalId, PendingApproval>,
    revisions: BTreeMap<SessionId, u64>,
    closed: bool,
}

impl ApprovalRegistryState {
    fn bump_revision(&mut self, session_id: &SessionId) {
        let revision = self.revisions.entry(session_id.clone()).or_default();
        *revision = revision.saturating_add(1);
    }
}

impl ApprovalRegistry {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(ApprovalRegistryState::default()),
        }
    }

    pub(crate) fn register_app(
        self: &Arc<Self>,
        app_title: String,
        scope: UiAppScope,
        facts: &McpAuthorizationFacts,
    ) -> RuntimeResult<AppApprovalWait> {
        let input = project_tool_input(
            "call_mcp_tool",
            &serde_json::json!({"arguments": &facts.invocation.arguments}),
            Some(&facts.identity()),
        );
        if input.truncated {
            return Err(RuntimeError::InvalidRequest {
                reason: "app approval input exceeds the safe display limit",
            });
        }
        let approval_id = approval_id()?;
        let mut state = self.lock_state()?;
        if state.closed || facts.invocation.is_retired() {
            return Err(RuntimeError::McpServerUnavailable);
        }
        let (sender, receiver) = oneshot::channel();
        state.entries.insert(
            approval_id.clone(),
            PendingApproval::App {
                approval: UiToolApproval {
                    approval_id: approval_id.clone(),
                    app_title,
                    scope,
                    input,
                },
                sender,
            },
        );
        Ok(AppApprovalWait {
            registry: self.clone(),
            approval_id,
            receiver,
        })
    }

    pub(crate) fn app_approval(
        &self,
        approval_id: &ApprovalId,
    ) -> RuntimeResult<Option<UiToolApproval>> {
        Ok(match self.lock_state()?.entries.get(approval_id) {
            Some(PendingApproval::App { approval, .. }) => Some(approval.clone()),
            _ => None,
        })
    }

    pub(crate) fn decide_app(
        &self,
        approval_id: &ApprovalId,
        decision: ApprovalDecision,
    ) -> RuntimeResult<()> {
        if !matches!(
            decision,
            ApprovalDecision::AllowOnce
                | ApprovalDecision::AllowSession
                | ApprovalDecision::AllowAlways
                | ApprovalDecision::Deny
        ) {
            return Err(RuntimeError::PermissionScopeUnavailable);
        }
        let expired = || RuntimeError::ApprovalExpired {
            approval_id: approval_id.clone(),
        };
        let mut state = self.lock_state()?;
        if !matches!(
            state.entries.get(approval_id),
            Some(PendingApproval::App { .. })
        ) {
            return Err(expired());
        }
        let Some(PendingApproval::App { sender, .. }) = state.entries.remove(approval_id) else {
            return Err(expired());
        };
        sender
            .send(ApprovalSignal::User(decision))
            .map_err(|_| expired())
    }

    pub(crate) fn app_approval_ids(&self) -> RuntimeResult<Vec<ApprovalId>> {
        Ok(self
            .lock_state()?
            .entries
            .iter()
            .filter(|(_, entry)| matches!(entry, PendingApproval::App { .. }))
            .map(|(id, _)| id.clone())
            .collect())
    }

    fn register(
        &self,
        context: ApprovalContext,
        invocation: &ResolvedToolInvocation,
    ) -> RuntimeResult<(ApprovalSnapshot, oneshot::Receiver<ApprovalSignal>)> {
        let approval_id = approval_id()?;
        let mcp_identity = invocation
            .facts::<McpAuthorizationFacts>()
            .map(McpAuthorizationFacts::identity);
        let input = project_tool_input(
            invocation.tool_name().as_str(),
            invocation.resolved_arguments(),
            mcp_identity.as_ref(),
        );
        let schedule = invocation
            .facts::<crate::runtime::ScheduleManagementFacts>()
            .is_some();
        if approval_input_is_incomplete(&input) || (schedule && input.truncated) {
            return Err(RuntimeError::InvalidRequest {
                reason: "approval-critical tool input exceeds the safe display limit",
            });
        }
        let subject =
            subject(invocation, &input).ok_or(RuntimeError::InternalStateUnavailable {
                component: "approval subject",
            })?;
        let exact_rule_preview = exact_rule_subject(&subject);
        let mut available_decisions = vec![ApprovalDecision::AllowOnce];
        if !schedule {
            available_decisions.push(ApprovalDecision::AllowSession);
            if context.workspace_id.is_some() {
                available_decisions.push(ApprovalDecision::AllowWorkspace);
            }
        }
        available_decisions.push(ApprovalDecision::Deny);
        let snapshot = ApprovalSnapshot {
            approval_id: approval_id.clone(),
            session_id: context.session_id,
            run_id: context.run_id,
            child_task_id: context.child_task_id,
            call_id: assistant_protocol::ToolCallId::new(invocation.call_id().as_str()).map_err(
                |_| RuntimeError::InternalStateUnavailable {
                    component: "approval call id",
                },
            )?,
            variant: context.variant,
            approval_mode: context.approval_mode,
            subject: subject.clone(),
            input,
            available_decisions,
            exact_rule_preview,
            status: ApprovalStatus::Pending,
            created_at_ms: crate::runtime::now_ms()?,
        };
        let (sender, receiver) = oneshot::channel();
        let mut state = self.lock_state()?;
        if state.closed {
            return Err(RuntimeError::RuntimeNotRunning {
                lifecycle: assistant_protocol::RuntimeLifecycle::ShuttingDown,
            });
        }
        let entries = &mut state.entries;
        // 与刷新失效共用 entries 锁：刷新前登记的旧审批会被移除，刷新后迟到登记直接拒绝。
        // 这里只读冻结连接的原子退役标记，不反向获取 MCP Registry 锁。
        if invocation
            .facts::<McpAuthorizationFacts>()
            .is_some_and(|facts| facts.invocation.is_retired())
        {
            return Err(RuntimeError::McpServerUnavailable);
        }
        entries.insert(
            approval_id,
            PendingApproval::Run(Box::new(RunApproval {
                snapshot: snapshot.clone(),
                invocation: invocation.clone(),
                sender: Some(sender),
            })),
        );
        state.bump_revision(&snapshot.session_id);
        Ok((snapshot, receiver))
    }

    pub(crate) fn list(&self, session_id: &SessionId) -> RuntimeResult<Vec<ApprovalSnapshot>> {
        self.list_with_revision(session_id).map(|(items, _)| items)
    }

    pub(crate) fn close_if_covered(
        &self,
        confirmed: &std::collections::BTreeSet<ApprovalId>,
    ) -> RuntimeResult<bool> {
        let mut state = self.lock_state()?;
        if !state.entries.keys().all(|id| confirmed.contains(id)) {
            return Ok(false);
        }
        state.closed = true;
        Ok(true)
    }

    /// 一次复制同一临界区内的列表与 revision，不能分别读取再拼接。
    ///
    /// # Errors
    /// Registry 不可用时返回错误。
    pub(crate) fn list_with_revision(
        &self,
        session_id: &SessionId,
    ) -> RuntimeResult<(Vec<ApprovalSnapshot>, u64)> {
        let (mut approvals, revision) = {
            let state = self.lock_state()?;
            (
                state
                    .entries
                    .values()
                    .filter_map(PendingApproval::run)
                    .filter(|entry| &entry.snapshot.session_id == session_id)
                    .map(|entry| entry.snapshot.clone())
                    .collect::<Vec<_>>(),
                *state.revisions.get(session_id).unwrap_or(&0),
            )
        };
        approvals.sort_by(|left, right| {
            left.created_at_ms
                .cmp(&right.created_at_ms)
                .then_with(|| left.approval_id.cmp(&right.approval_id))
        });
        Ok((approvals, revision))
    }

    pub(crate) fn head_with_invocation(
        &self,
        session_id: &SessionId,
    ) -> RuntimeResult<Option<(ApprovalSnapshot, ResolvedToolInvocation)>> {
        let state = self.lock_state()?;
        let entries = &state.entries;
        Ok(entries
            .values()
            .filter_map(PendingApproval::run)
            .filter(|entry| &entry.snapshot.session_id == session_id)
            .min_by(|left, right| {
                left.snapshot
                    .created_at_ms
                    .cmp(&right.snapshot.created_at_ms)
                    .then_with(|| left.snapshot.approval_id.cmp(&right.snapshot.approval_id))
            })
            .map(|entry| (entry.snapshot.clone(), entry.invocation.clone())))
    }

    pub(crate) fn begin_resolution(
        &self,
        session_id: &SessionId,
        approval_id: &ApprovalId,
    ) -> RuntimeResult<ApprovalSnapshot> {
        let mut state = self.lock_state()?;
        let entries = &mut state.entries;
        let requested = entries
            .get(approval_id)
            .and_then(PendingApproval::run)
            .filter(|entry| &entry.snapshot.session_id == session_id)
            .ok_or_else(|| RuntimeError::ApprovalNotFound {
                approval_id: approval_id.clone(),
            })?;
        if requested.snapshot.status != ApprovalStatus::Pending {
            return Err(RuntimeError::ApprovalExpired {
                approval_id: approval_id.clone(),
            });
        }
        let head = entries
            .values()
            .filter_map(PendingApproval::run)
            .filter(|entry| &entry.snapshot.session_id == session_id)
            .min_by(|left, right| {
                left.snapshot
                    .created_at_ms
                    .cmp(&right.snapshot.created_at_ms)
                    .then_with(|| left.snapshot.approval_id.cmp(&right.snapshot.approval_id))
            })
            .map(|entry| entry.snapshot.approval_id.clone());
        if head.as_ref() != Some(approval_id) {
            return Err(RuntimeError::ApprovalNotHead {
                approval_id: approval_id.clone(),
            });
        }
        let entry = entries
            .get_mut(approval_id)
            .and_then(PendingApproval::run_mut)
            .expect("approval existence checked above");
        // Pending -> Resolving 是审批的并发占用点。后到的重复决策必须失败，不能覆盖
        // 正在执行的权限文件写入或把另一个 decision 发送给 Core。
        debug_assert_eq!(entry.snapshot.status, ApprovalStatus::Pending);
        entry.snapshot.status = ApprovalStatus::Resolving;
        let snapshot = entry.snapshot.clone();
        state.bump_revision(session_id);
        Ok(snapshot)
    }

    pub(crate) fn restore_pending(&self, approval_id: &ApprovalId) -> RuntimeResult<()> {
        let mut state = self.lock_state()?;
        let entries = &mut state.entries;
        let entry = entries
            .get_mut(approval_id)
            .and_then(PendingApproval::run_mut)
            .ok_or_else(|| RuntimeError::ApprovalExpired {
                approval_id: approval_id.clone(),
            })?;
        // 决策请求只取得了临时处理权；在持久化完成前失败或被取消时，审批仍然有效，
        // 因而必须回到 Pending 供客户端重试，而不是误报为已经解决。
        entry.snapshot.status = ApprovalStatus::Pending;
        let session_id = entry.snapshot.session_id.clone();
        state.bump_revision(&session_id);
        Ok(())
    }

    pub(crate) fn resolve(
        &self,
        approval_id: &ApprovalId,
        decision: ApprovalDecision,
    ) -> RuntimeResult<ApprovalSnapshot> {
        let mut state = self.lock_state()?;
        let mut entry =
            remove_run(&mut state, approval_id).ok_or_else(|| RuntimeError::ApprovalExpired {
                approval_id: approval_id.clone(),
            })?;
        let snapshot = entry.snapshot.clone();
        state.bump_revision(&snapshot.session_id);
        // 先从 Registry 移除，再发送决策。发送成功后该 approval 不应再被查询或二次处理；
        // 若 receiver 已消失，则返回 Expired，调用方也不会发布 ApprovalResolved。
        entry
            .sender
            .take()
            .ok_or_else(|| RuntimeError::ApprovalExpired {
                approval_id: approval_id.clone(),
            })?
            .send(ApprovalSignal::User(decision))
            .map_err(|_| RuntimeError::ApprovalExpired {
                approval_id: approval_id.clone(),
            })?;
        Ok(snapshot)
    }

    pub(crate) fn resolve_by_rule(
        &self,
        approval_id: &ApprovalId,
    ) -> RuntimeResult<ApprovalSnapshot> {
        let mut state = self.lock_state()?;
        let mut entry =
            remove_run(&mut state, approval_id).ok_or_else(|| RuntimeError::ApprovalExpired {
                approval_id: approval_id.clone(),
            })?;
        let snapshot = entry.snapshot.clone();
        state.bump_revision(&snapshot.session_id);
        entry
            .sender
            .take()
            .ok_or_else(|| RuntimeError::ApprovalExpired {
                approval_id: approval_id.clone(),
            })?
            .send(ApprovalSignal::Rule)
            .map_err(|_| RuntimeError::ApprovalExpired {
                approval_id: approval_id.clone(),
            })?;
        Ok(snapshot)
    }

    fn cancel(&self, approval_id: &ApprovalId) -> RuntimeResult<Option<ApprovalSnapshot>> {
        let mut state = self.lock_state()?;
        let removed = remove_run(&mut state, approval_id).map(|entry| entry.snapshot);
        if let Some(approval) = &removed {
            state.bump_revision(&approval.session_id);
        }
        Ok(removed)
    }

    /// 原子占用一个 Run 中仍处于 Pending 的审批，阻止并发用户决策越过取消流程。
    pub(crate) fn begin_run_cancellation(
        &self,
        session_id: &SessionId,
        run_id: &RunId,
    ) -> RuntimeResult<Vec<ApprovalSnapshot>> {
        let mut state = self.lock_state()?;
        let entries = &mut state.entries;
        let mut approvals = Vec::new();
        for entry in entries.values_mut().filter_map(PendingApproval::run_mut) {
            if &entry.snapshot.session_id == session_id
                && &entry.snapshot.run_id == run_id
                && entry.snapshot.status == ApprovalStatus::Pending
            {
                entry.snapshot.status = ApprovalStatus::Resolving;
                approvals.push(entry.snapshot.clone());
            }
        }
        if !approvals.is_empty() {
            state.bump_revision(session_id);
        }
        Ok(approvals)
    }

    /// 取消审计失败时把尚未移除的占用项还原为可处理状态。
    pub(crate) fn abort_run_cancellation(
        &self,
        approvals: &[ApprovalSnapshot],
    ) -> RuntimeResult<()> {
        let mut state = self.lock_state()?;
        let entries = &mut state.entries;
        for approval in approvals {
            if let Some(entry) = entries
                .get_mut(&approval.approval_id)
                .and_then(PendingApproval::run_mut)
                && entry.snapshot.status == ApprovalStatus::Resolving
            {
                entry.snapshot.status = ApprovalStatus::Pending;
            }
        }
        if let Some(approval) = approvals.first() {
            state.bump_revision(&approval.session_id);
        }
        Ok(())
    }

    /// 审计已经可靠写入后移除占用项并关闭等待中的 receiver。
    pub(crate) fn finish_run_cancellation(
        &self,
        approvals: &[ApprovalSnapshot],
    ) -> RuntimeResult<Vec<ApprovalSnapshot>> {
        let mut state = self.lock_state()?;
        let entries = &mut state.entries;
        let mut removed = Vec::new();
        for approval in approvals {
            let matches = entries
                .get(&approval.approval_id)
                .and_then(PendingApproval::run)
                .is_some_and(|entry| {
                    entry.snapshot.status == ApprovalStatus::Resolving
                        && entry.snapshot.session_id == approval.session_id
                        && entry.snapshot.run_id == approval.run_id
                });
            if matches
                && let Some(PendingApproval::Run(entry)) = entries.remove(&approval.approval_id)
            {
                removed.push(entry.snapshot);
            }
        }
        if let Some(approval) = removed.first() {
            state.bump_revision(&approval.session_id);
        }
        Ok(removed)
    }

    pub(crate) fn revision(&self, session_id: &SessionId) -> RuntimeResult<u64> {
        Ok(*self.lock_state()?.revisions.get(session_id).unwrap_or(&0))
    }

    /// 成功替换或删除某个 Server 后，只失效仍未取得用户决策的该 Server MCP 审批。
    /// Resolving 表示客户端已经取得决策权，不在这里与权限文件 CAS 竞态。
    pub(crate) fn invalidate_pending_mcp_server(
        &self,
        server_key: &assistant_protocol::McpServerKey,
    ) -> RuntimeResult<Vec<ApprovalSnapshot>> {
        let mut state = self.lock_state()?;
        let entries = &mut state.entries;
        let ids = entries
            .iter()
            .filter_map(|(id, entry)| {
                let entry = entry.run()?;
                let matches = entry.snapshot.status == ApprovalStatus::Pending
                    && entry
                        .invocation
                        .facts::<McpAuthorizationFacts>()
                        .is_some_and(|facts| facts.invocation.is_retired())
                    && matches!(
                        &entry.snapshot.subject,
                        ToolApprovalSubject::Mcp { identity, .. }
                            if &identity.server_key == server_key
                    );
                matches.then(|| id.clone())
            })
            .collect::<Vec<_>>();
        let mut removed = Vec::with_capacity(ids.len());
        for id in ids {
            let Some(PendingApproval::Run(mut entry)) = entries.remove(&id) else {
                continue;
            };
            if let Some(sender) = entry.sender.take() {
                let _ = sender.send(ApprovalSignal::McpCatalogChanged);
            }
            removed.push(entry.snapshot);
        }
        for snapshot in &removed {
            state.bump_revision(&snapshot.session_id);
        }
        Ok(removed)
    }

    fn lock_state(&self) -> RuntimeResult<MutexGuard<'_, ApprovalRegistryState>> {
        self.state
            .lock()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "approval registry",
            })
    }
}

fn approval_id() -> RuntimeResult<ApprovalId> {
    let error = || RuntimeError::InternalStateUnavailable {
        component: "approval id generator",
    };
    ApprovalId::new(id::generate("a").map_err(|_| error())?).map_err(|_| error())
}

fn remove_run(state: &mut ApprovalRegistryState, approval_id: &ApprovalId) -> Option<RunApproval> {
    state.entries.get(approval_id)?.run()?;
    match state.entries.remove(approval_id)? {
        PendingApproval::Run(entry) => Some(*entry),
        PendingApproval::App { .. } => None,
    }
}

fn approval_input_is_incomplete(input: &ToolInputProjection) -> bool {
    input.truncated
        && matches!(
            &input.value,
            ToolInputSnapshot::File { .. }
                | ToolInputSnapshot::Files { .. }
                | ToolInputSnapshot::Shell { .. }
                | ToolInputSnapshot::Unavailable
        )
}

/// 助理私有记忆的写入工具；工作会话与联系人会话在装配时已移除它们。
const PRIVATE_MEMORY_WRITES: [&str; 3] = ["pin_memory", "update_pinned_memory", "unpin_memory"];

pub(crate) struct RuntimeApprovalResolver {
    pub(crate) assistant: bool,
    pub(crate) scheduled: Option<Arc<crate::runtime::schedule::ScheduledSession>>,
    pub(crate) registry: Arc<ApprovalRegistry>,
    pub(crate) session_id: SessionId,
    pub(crate) run_id: RunId,
    pub(crate) child_task_id: Option<ChildTaskId>,
    pub(crate) variant: AgentVariant,
    pub(crate) workspace_id: Option<WorkspaceId>,
    pub(crate) cancellation: CancellationToken,
    pub(crate) events: ObservationCoordinator,
}

/// 保证等待 Future 被上层直接丢弃时也不会把 approval 遗留在 Registry 中。
///
/// 这里不能只依赖 `CancellationToken` 分支：Runtime shutdown、supervisor abort 或未来调用方
/// 提前丢弃授权 Future 时，`select!` 可能没有机会完成。Drop 是 Registry 清理的最后防线。
struct PendingApprovalGuard {
    registry: Arc<ApprovalRegistry>,
    approval_id: ApprovalId,
    events: ObservationCoordinator,
}

impl Drop for PendingApprovalGuard {
    fn drop(&mut self) {
        let _ = self.events.publish_transition(|| {
            let event = self.registry.cancel(&self.approval_id)?.map(|snapshot| {
                RuntimeEvent::ApprovalCancelled {
                    session_id: snapshot.session_id,
                    run_id: snapshot.run_id,
                    child_task_id: snapshot.child_task_id,
                    approval_id: self.approval_id.clone(),
                }
            });
            Ok(((), event))
        });
    }
}

impl PermissionApprovalResolver for RuntimeApprovalResolver {
    fn resolve<'a>(
        &'a self,
        invocation: &'a ResolvedToolInvocation,
        _batch: &'a ResolvedToolBatch,
        effective_approval_mode: ApprovalMode,
    ) -> ApprovalFuture<'a> {
        Box::pin(async move {
            if let Some(task) = &self.scheduled {
                task.approval_required
                    .store(true, std::sync::atomic::Ordering::Release);
                return super::authorizer::ApprovalResolution::denied(
                    "scheduled execution requires preauthorized tools",
                );
            }
            if self.assistant {
                // 只有助理与主人的聊天带记忆写入工具，且只写该助理自己的私有记忆；
                // 助理执行无法弹确认，这里视为已授权。显式 Deny 规则在此之前已生效。
                if PRIVATE_MEMORY_WRITES.contains(&invocation.tool_name().as_str()) {
                    return super::authorizer::ApprovalResolution::preauthorized();
                }
                return super::authorizer::ApprovalResolution::denied(
                    "assistant execution cannot ask for approval",
                );
            }
            let (snapshot, receiver) = match self.events.publish_transition(|| {
                let (snapshot, receiver) = self.registry.register(
                    ApprovalContext {
                        session_id: self.session_id.clone(),
                        run_id: self.run_id.clone(),
                        child_task_id: self.child_task_id.clone(),
                        variant: self.variant,
                        approval_mode: effective_approval_mode,
                        workspace_id: self.workspace_id.clone(),
                    },
                    invocation,
                )?;
                let event = RuntimeEvent::ApprovalRequested {
                    approval: Box::new(snapshot.clone()),
                };
                Ok(((snapshot, receiver), Some(event)))
            }) {
                Ok(value) => value,
                Err(_) => {
                    return super::authorizer::ApprovalResolution::denied(
                        "approval could not be created",
                    );
                }
            };
            let approval_id = snapshot.approval_id.clone();
            // Guard 的生命周期覆盖整个等待区间。正常 resolve 会先从 Registry 删除记录，
            // 因此随后 Drop 是空操作；取消/abort 则由 Drop 回收并发布取消事件。
            let _cleanup = PendingApprovalGuard {
                registry: self.registry.clone(),
                approval_id: approval_id.clone(),
                events: self.events.clone(),
            };
            tokio::select! {
                decision = receiver => match decision {
                    Ok(ApprovalSignal::User(decision @ (ApprovalDecision::AllowOnce | ApprovalDecision::AllowSession | ApprovalDecision::AllowWorkspace | ApprovalDecision::AllowAlways))) => {
                        super::authorizer::ApprovalResolution::allowed(approval_id, decision)
                    }
                    Ok(ApprovalSignal::User(decision @ ApprovalDecision::Deny)) => {
                        super::authorizer::ApprovalResolution::user_denied(approval_id, decision)
                    }
                    Ok(ApprovalSignal::Rule) => {
                        super::authorizer::ApprovalResolution::allowed_by_rule(approval_id)
                    }
                    Ok(ApprovalSignal::McpCatalogChanged) => {
                        super::authorizer::ApprovalResolution::cancelled(
                            approval_id,
                            "mcp_catalog_changed",
                        )
                    }
                    Err(_) => super::authorizer::ApprovalResolution::cancelled(
                        approval_id,
                        "approval expired before a decision was applied",
                    ),
                },
                _ = self.cancellation.cancelled() => super::authorizer::ApprovalResolution::cancelled(
                    approval_id,
                    "tool call approval was cancelled",
                )
            }
        })
    }
}

pub(crate) fn rules_for_approval(
    snapshot: &ApprovalSnapshot,
) -> RuntimeResult<Vec<PermissionRule>> {
    // “本 Session/Workspace 允许”只改变规则保存位置，不扩大匹配器：文件固定到本次
    // operation + path，Shell 固定到完整 command + cwd + process mode，并保留当前变体。
    let matchers = match &snapshot.exact_rule_preview {
        ToolApprovalSubject::General { tool_name } => {
            vec![PermissionMatcher::General(GeneralPermissionMatcher {
                tool_name: tool_name.clone(),
            })]
        }
        ToolApprovalSubject::Delegation { tool_name, .. } => {
            vec![PermissionMatcher::General(GeneralPermissionMatcher {
                tool_name: tool_name.clone(),
            })]
        }
        ToolApprovalSubject::File {
            operation, path, ..
        } => vec![PermissionMatcher::File(FilePermissionMatcher {
            excluded_paths: Vec::new(),
            operation: parse_file_operation(operation)?,
            path: path.clone(),
            path_match: PathMatch::Exact,
        })],
        ToolApprovalSubject::Files {
            operation, paths, ..
        } => paths
            .iter()
            .map(|path| {
                Ok(PermissionMatcher::File(FilePermissionMatcher {
                    excluded_paths: Vec::new(),
                    operation: parse_file_operation(operation)?,
                    path: path.clone(),
                    path_match: PathMatch::Exact,
                }))
            })
            .collect::<RuntimeResult<Vec<_>>>()?,
        ToolApprovalSubject::Shell {
            command,
            working_directory,
            process_mode,
            ..
        } => vec![PermissionMatcher::Shell(ShellPermissionMatcher {
            command: command.clone(),
            command_match: CommandMatch::Exact,
            working_directory: working_directory.clone(),
            process_mode: match process_mode.as_str() {
                "managed" => PermissionProcessMode::Managed,
                "detached" => PermissionProcessMode::Detached,
                "background" => PermissionProcessMode::Background,
                _ => {
                    return Err(RuntimeError::InvalidRequest {
                        reason: "unknown Shell process mode",
                    });
                }
            },
        })],
        ToolApprovalSubject::Mcp { identity, .. } => {
            vec![PermissionMatcher::Mcp(McpPermissionMatcher {
                server: McpPermissionServerMatch::Exact {
                    value: identity.server_key.clone(),
                },
                tool: McpPermissionToolMatch::Exact {
                    value: identity.tool_name.clone(),
                },
            })]
        }
    };
    matchers
        .into_iter()
        .map(|matcher| {
            Ok(PermissionRule {
                id: id::generate("rule").map_err(|_| RuntimeError::InternalStateUnavailable {
                    component: "permission rule id",
                })?,
                effect: PermissionEffect::Allow,
                variants: vec![snapshot.variant],
                matcher,
            })
        })
        .collect()
}

fn subject(
    invocation: &ResolvedToolInvocation,
    input: &ToolInputProjection,
) -> Option<ToolApprovalSubject> {
    if let Some(facts) = invocation.facts::<FileAuthorizationFacts>() {
        return Some(ToolApprovalSubject::File {
            tool_name: invocation.tool_name().as_str().to_owned(),
            operation: file_operation(facts.operation).to_owned(),
            path: facts.path.as_path().to_string_lossy().into_owned(),
        });
    }
    if let Some(facts) = invocation.facts::<FileBatchAuthorizationFacts>() {
        return Some(ToolApprovalSubject::Files {
            tool_name: invocation.tool_name().as_str().to_owned(),
            operation: file_operation(facts.operation).to_owned(),
            paths: facts
                .paths
                .iter()
                .map(|path| path.as_str().to_owned())
                .collect(),
        });
    }
    if let Some(facts) = invocation.facts::<ShellAuthorizationFacts>() {
        return Some(ToolApprovalSubject::Shell {
            tool_name: invocation.tool_name().as_str().to_owned(),
            command: facts.command.clone(),
            working_directory: facts.workdir.as_path().to_string_lossy().into_owned(),
            timeout_ms: facts.timeout.map_or(0, |timeout| {
                u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX)
            }),
            wait_ms: facts
                .wait
                .map(|wait| u64::try_from(wait.as_millis()).unwrap_or(u64::MAX)),
            process_mode: facts.process_mode.as_str().to_owned(),
        });
    }
    if invocation.facts::<DelegationAuthorizationFacts>().is_some() {
        let (title, task_summary) = match &input.value {
            ToolInputSnapshot::Delegation {
                title,
                task_summary,
            } => (title.clone(), task_summary.clone()),
            _ => (String::new(), String::new()),
        };
        return Some(ToolApprovalSubject::Delegation {
            tool_name: DELEGATE_TASK_TOOL_NAME.to_owned(),
            title,
            task_summary,
        });
    }
    if let Some(facts) = invocation.facts::<McpAuthorizationFacts>() {
        let arguments_json = match &input.value {
            ToolInputSnapshot::Mcp { arguments_json, .. } => arguments_json.clone(),
            _ => "{}".to_owned(),
        };
        return Some(ToolApprovalSubject::Mcp {
            identity: facts.identity(),
            arguments_json,
            untrusted_annotations_json: facts.invocation.untrusted_annotations.as_ref().map(
                |annotations| crate::runtime::tool_input_projection::project_json(annotations).0,
            ),
        });
    }
    if invocation
        .facts::<crate::runtime::McpManagementAuthorizationFacts>()
        .is_some()
        || invocation
            .facts::<crate::runtime::ScheduleManagementFacts>()
            .is_some()
        || invocation
            .facts::<crate::runtime::BackgroundManagementFacts>()
            .is_some()
        || invocation
            .facts::<crate::runtime::ui_app_context::UiAppActAuthorizationFacts>()
            .is_some()
    {
        return Some(ToolApprovalSubject::General {
            tool_name: invocation.tool_name().as_str().to_owned(),
        });
    }
    invocation
        .facts::<GeneralAuthorizationFacts>()
        .map(|facts| ToolApprovalSubject::General {
            tool_name: facts.tool_name.as_str().to_owned(),
        })
}

fn exact_rule_subject(subject: &ToolApprovalSubject) -> ToolApprovalSubject {
    match subject {
        ToolApprovalSubject::Delegation { tool_name, .. } => ToolApprovalSubject::General {
            tool_name: tool_name.clone(),
        },
        ToolApprovalSubject::Mcp {
            identity,
            arguments_json,
            ..
        } => ToolApprovalSubject::Mcp {
            identity: identity.clone(),
            arguments_json: arguments_json.clone(),
            untrusted_annotations_json: None,
        },
        other => other.clone(),
    }
}

fn file_operation(operation: FileOperation) -> &'static str {
    match operation {
        FileOperation::Read => "read",
        FileOperation::List => "list",
        FileOperation::Find => "find",
        FileOperation::Search => "search",
        FileOperation::Write => "write",
        FileOperation::Edit => "edit",
        FileOperation::Delete => "delete",
    }
}
fn parse_file_operation(value: &str) -> RuntimeResult<PermissionFileOperation> {
    match value {
        "read" => Ok(PermissionFileOperation::Read),
        "list" => Ok(PermissionFileOperation::List),
        "find" => Ok(PermissionFileOperation::Find),
        "search" => Ok(PermissionFileOperation::Search),
        "write" => Ok(PermissionFileOperation::Write),
        "edit" => Ok(PermissionFileOperation::Edit),
        "delete" => Ok(PermissionFileOperation::Delete),
        _ => Err(RuntimeError::InternalStateUnavailable {
            component: "approval file operation",
        }),
    }
}

#[cfg(test)]
mod tests {
    use assistant_protocol::{ToolInputProjection, ToolInputSnapshot};

    use super::approval_input_is_incomplete;

    #[test]
    fn approval_rejects_incomplete_critical_fields_but_allows_bounded_general_summaries() {
        let shell = ToolInputProjection {
            value: ToolInputSnapshot::Shell {
                command: "x".to_owned(),
                working_directory: "/workspace".to_owned(),
                timeout_ms: 1,
                wait_ms: None,
                process_mode: "managed".to_owned(),
            },
            redacted: false,
            truncated: true,
        };
        assert!(approval_input_is_incomplete(&shell));

        let general = ToolInputProjection {
            value: ToolInputSnapshot::General {
                summary: "{}".to_owned(),
            },
            redacted: false,
            truncated: true,
        };
        assert!(!approval_input_is_incomplete(&general));
    }
}
