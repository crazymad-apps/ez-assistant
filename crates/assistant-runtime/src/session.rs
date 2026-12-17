//! 单个 Session 的可切换模型、按执行边界冻结的系统上下文与短临界区状态。

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
};

use agent_model::SystemPromptSnapshot;
use agent_types::ConversationSnapshot;
use assistant_protocol::{
    AgentVariant, ApprovalMode, InputId, ModelSelection, ReasoningEffortKey, RunId, RunSnapshot,
    SessionCompactionSnapshot, SessionId, SessionLifecycle, SessionSummary,
    SessionTitleGenerationSnapshot, SessionTitleOrigin,
};
use tokio::sync::{Mutex as AsyncMutex, MutexGuard as AsyncMutexGuard};
use tokio_util::sync::CancellationToken;

use crate::{
    PcOutputHosting, RuntimeError, RuntimeResult, RuntimeStore, SessionExecutionEnvironment,
    SessionProxyState, SessionRole, StoredConversationState, StoredInput, StoredInputState,
    StoredRun, StoredSession, StoredSessionCommand, StoredSessionCommandState,
    goal::{GoalControl, GoalState},
    id,
    journal::InMemoryJournal,
    run::{ActiveRun, RunRecord},
    work_plan::WorkPlan,
};

/// 单个 Session 的并发协调器和状态所有者。
///
/// `mutation_gate` 串行化跨 await 的业务变更，`state` 只保护短临界区内存投影；
/// 可靠事实必须先由 Store 提交，不能仅修改这里的状态。
pub(crate) struct SessionController {
    pub(crate) assistant_id: Option<assistant_protocol::AssistantId>,
    /// 接待会话及其工作会话所属的联系人；主人一侧为空。
    pub(crate) contact_id: Option<assistant_protocol::AssistantContactId>,
    id: SessionId,
    pub(crate) scheduled: Option<Arc<crate::runtime::schedule::ScheduledSession>>,
    pub(crate) feedback_changed: tokio::sync::Notify,
    pub(crate) card_interaction_changed: tokio::sync::Notify,
    custom_agent: Option<assistant_protocol::CustomAgentSnapshot>,
    created_at_ms: i64,
    /// 只在压缩提交后替换；与正文状态分锁，便于同时读取。
    system_prompt: Mutex<SystemPromptSnapshot>,
    environment: SessionExecutionEnvironment,
    mutation_gate: AsyncMutex<()>,
    /// 只在介入请求间串行。队列执行与结算不取得此锁。
    pub(crate) intervention_gate: AsyncMutex<()>,
    state: Mutex<SessionState>,
}

/// Session 在当前 Runtime 进程中的完整可变投影。
///
/// 字段同时包含可恢复业务事实和明确标注的进程内状态，恢复时由 Store 重新构建而非序列化本结构。
pub(crate) struct SessionState {
    pub(crate) context_management_mode: Option<agent_model::ContextManagementMode>,
    pub(crate) server_history_key: Option<String>,
    /// 每个正文 owner 仅保留一个当前进程的计量快照，不持久化或在刷新时联网。
    pub(crate) context_measurements: BTreeMap<String, ContextMeasurement>,
    pub(crate) feedback: BTreeMap<String, assistant_protocol::FeedbackRequestSnapshot>,
    /// 当前进程内等待人工操作的 HITL 卡片状态；仅存活于活动 Run 期间。
    pub(crate) pending_card_interactions: BTreeMap<String, PendingCardInteraction>,
    pub(crate) agent_shell_kind: Option<assistant_protocol::ShellKind>,
    pub(crate) agent_shell_environment: Option<crate::FrozenShellEnvironment>,
    pub(crate) execution_prepared: bool,
    pub(crate) title: String,
    pub(crate) is_pinned: bool,
    pub(crate) title_origin: SessionTitleOrigin,
    pub(crate) model_selection: Option<ModelSelection>,
    /// 当前进程已确定的执行参数，供标题、压缩和能力检查复用；不保存在线列表、不入库。
    pub(crate) model_binding: Option<Arc<crate::config::PreparedModel>>,
    pub(crate) reasoning_effort: Option<ReasoningEffortKey>,
    pub(crate) current_variant: AgentVariant,
    pub(crate) approval_mode: ApprovalMode,
    pub(crate) lifecycle: SessionLifecycle,
    pub(crate) role: SessionRole,
    pub(crate) proxy: Option<SessionProxyState>,
    pub(crate) pc_output_hosting: Option<PcOutputHosting>,
    pub(crate) journal: Option<InMemoryJournal>,
    pub(crate) persisted_message_count: usize,
    pub(crate) message_count: u64,
    pub(crate) body_generation: u64,
    pub(crate) is_conversation_available: bool,
    pub(crate) runs: BTreeMap<RunId, RunRecord>,
    pub(crate) inputs: BTreeMap<InputId, InputRecord>,
    /// 不创建 Run 的结构化控制指令；执行中只由 `executing_command` 表达进程内状态。
    pub(crate) commands: BTreeMap<InputId, StoredSessionCommand>,
    /// Input 级 MCP 手选事实；只保存稳定 Server 标签，不复制动态目录。
    pub(crate) mcp_selections: Vec<crate::StoredMcpSelection>,
    /// 所有无 Goal binding 的 Session 队列项，包括消息与结构化控制指令。
    pub(crate) queue_item_ids: VecDeque<InputId>,
    /// 当前 Goal 专用输入；可靠状态下最多一条。
    pub(crate) goal_inputs: VecDeque<InputId>,
    pub(crate) queue_revision: u64,
    pub(crate) queue_paused_by_user: bool,
    pub(crate) assistant_deleting: bool,
    pub(crate) resume_required: bool,
    pub(crate) is_queue_driver_running: bool,
    /// 当前进程内正执行的 Command；崩溃恢复仍视为 Queued。
    pub(crate) executing_command: Option<InputId>,
    pub(crate) active_run: Option<ActiveRun>,
    /// 当前进程内的逻辑输出周期；重启后不恢复也不补播。
    pub(crate) output_cycle: Option<crate::OutputCycleState>,
    /// 仅属于当前 Runtime 进程；不得进入 Store 或恢复投影。
    pub(crate) active_compaction: Option<ActiveSessionCompaction>,
    /// Store 中可恢复的自动标题资格。
    pub(crate) automatic_title_pending: bool,
    /// 当前进程中唯一有效的标题旁路调用。
    pub(crate) active_title_generation: Option<ActiveSessionTitleGeneration>,
    pub(crate) is_faulted: bool,
    pub(crate) tool_cleanup_unconfirmed: bool,
    pub(crate) updated_at_ms: i64,
    pub(crate) archived_at_ms: Option<i64>,
    pub(crate) work_plan: Option<WorkPlan>,
    pub(crate) goal: Option<GoalControl>,
    /// 规范 Conversation 的结构化 Skill Activation 账本。
    pub(crate) skill_activations: Vec<crate::StoredSkillActivation>,
}

pub(crate) struct ContextMeasurement {
    pub(crate) history_hash: [u8; 32],
    pub(crate) session_binding: Option<String>,
    pub(crate) input_tokens: u64,
}

#[derive(Clone, Debug)]
pub(crate) enum CardInteractionStatus {
    Pending,
    Resolved(serde_json::Value),
    Cancelled,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingCardInteraction {
    pub(crate) run_id: Option<RunId>,
    pub(crate) status: CardInteractionStatus,
}

pub(crate) fn context_history_hash(
    history: &agent_types::ConversationSnapshot,
) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    serde_json::to_vec(&history.project_provider_context().ok()?)
        .ok()
        .map(|bytes| Sha256::digest(bytes).into())
}

/// 当前正在执行的手动或自动压缩及其可选取消句柄。
///
/// 它仅用于进程内互斥与 UI 投影，压缩可靠结果仍通过 Conversation/Store 表达。
#[derive(Clone)]
pub(crate) struct ActiveSessionCompaction {
    pub(crate) snapshot: SessionCompactionSnapshot,
    pub(crate) cancellation: Option<CancellationToken>,
}

/// 当前标题旁路的受控进程内身份和取消句柄。
#[derive(Clone)]
pub(crate) struct ActiveSessionTitleGeneration {
    pub(crate) task_id: String,
    pub(crate) snapshot: SessionTitleGenerationSnapshot,
    pub(crate) cancellation: CancellationToken,
}

/// 一条已接受 Input 的持久事实及其首次、最近 Run 关联。
///
/// 重试会更新 `latest_run_id`，但不会创建第二条用户输入或改变 `first_run_id`。
#[derive(Clone)]
pub(crate) struct InputRecord {
    pub(crate) stored: StoredInput,
    pub(crate) first_run_id: Option<RunId>,
    pub(crate) latest_run_id: Option<RunId>,
}

impl SessionState {
    /// 运行中的 Goal 独占自动推进，暂停后普通队列按既有门禁领取。
    pub(crate) fn next_runnable_input(&self) -> Option<InputId> {
        if self.assistant_deleting || self.lifecycle == SessionLifecycle::Archived {
            return None;
        }
        if self
            .feedback
            .values()
            .any(|request| request.status == assistant_protocol::FeedbackStatus::Pending)
        {
            return None;
        }
        match self.goal.as_ref() {
            Some(goal) if matches!(goal.state, GoalState::Running) => self
                .goal_inputs
                .front()
                .filter(|input_id| {
                    self.inputs
                        .get(*input_id)
                        .and_then(|input| input.stored.goal_binding.as_ref())
                        .is_some_and(|binding| {
                            binding.goal_id == goal.id && binding.generation == goal.generation
                        })
                })
                .cloned(),
            _ if self.queue_paused_by_user || self.resume_required => None,
            _ => self.queue_item_ids.front().cloned(),
        }
    }

    /// 移除已领取或启动失败的输入，返回它是否属于产品用户 Queue。
    pub(crate) fn pop_runnable_input(&mut self, input_id: &InputId) -> Option<bool> {
        if self.goal_inputs.front() == Some(input_id) {
            self.goal_inputs.pop_front();
            return Some(false);
        }
        if self.queue_item_ids.front() == Some(input_id) {
            self.queue_item_ids.pop_front();
            return Some(true);
        }
        None
    }
}

/// 在当前 Session Registry 中分配一个未占用的短标识。
pub(crate) fn allocate_session_id(
    sessions: &BTreeMap<SessionId, Arc<SessionController>>,
) -> RuntimeResult<SessionId> {
    for _ in 0..id::GENERATION_ATTEMPTS {
        let value = id::generate("s").map_err(|_| RuntimeError::InternalStateUnavailable {
            component: "session id random source",
        })?;
        let id = SessionId::new(value).map_err(|_| RuntimeError::InternalStateUnavailable {
            component: "session id generator",
        })?;
        if !sessions.contains_key(&id) {
            return Ok(id);
        }
    }
    Err(RuntimeError::InternalStateUnavailable {
        component: "session id collision",
    })
}

// 兼容 M0/M1 写入的旧助理默认值，创建与恢复都按归属决定有效模式。
fn effective_approval_mode(stored: &StoredSession) -> ApprovalMode {
    if stored.assistant_id.is_some() {
        ApprovalMode::Auto
    } else {
        stored.approval_mode
    }
}

impl SessionController {
    pub(crate) fn new(stored: StoredSession) -> Self {
        let approval_mode = effective_approval_mode(&stored);
        Self {
            assistant_id: stored.assistant_id,
            contact_id: stored.contact_id,
            id: stored.session_id,
            scheduled: None,
            feedback_changed: tokio::sync::Notify::new(),
            card_interaction_changed: tokio::sync::Notify::new(),
            custom_agent: stored.custom_agent,
            created_at_ms: stored.created_at_ms,
            system_prompt: Mutex::new(stored.system_prompt),
            environment: stored.environment,
            mutation_gate: AsyncMutex::new(()),
            intervention_gate: AsyncMutex::new(()),
            state: Mutex::new(SessionState {
                context_measurements: BTreeMap::new(),
                feedback: BTreeMap::new(),
                pending_card_interactions: BTreeMap::new(),
                agent_shell_kind: stored.agent_shell_kind,
                agent_shell_environment: stored.agent_shell_environment,
                execution_prepared: true,
                title: stored.title,
                is_pinned: stored.is_pinned,
                title_origin: stored.title_origin,
                server_history_key: stored.server_history_key,
                context_management_mode: stored.context_management_mode,
                model_selection: stored.model_selection,
                model_binding: None,
                reasoning_effort: stored.reasoning_effort,
                current_variant: stored.current_variant,
                approval_mode,
                lifecycle: map_lifecycle(stored.lifecycle),
                role: stored.role,
                proxy: stored.proxy,
                pc_output_hosting: stored.pc_output_hosting,
                journal: Some(InMemoryJournal::new()),
                persisted_message_count: 0,
                message_count: stored.message_count,
                body_generation: stored.body_generation,
                is_conversation_available: true,
                runs: BTreeMap::new(),
                inputs: BTreeMap::new(),
                commands: BTreeMap::new(),
                mcp_selections: Vec::new(),
                queue_item_ids: VecDeque::new(),
                goal_inputs: VecDeque::new(),
                queue_revision: 0,
                queue_paused_by_user: false,
                assistant_deleting: false,
                resume_required: false,
                is_queue_driver_running: false,
                executing_command: None,
                active_run: None,
                output_cycle: None,
                active_compaction: None,
                automatic_title_pending: stored.automatic_title_pending,
                active_title_generation: None,
                is_faulted: false,
                tool_cleanup_unconfirmed: false,
                updated_at_ms: stored.updated_at_ms,
                archived_at_ms: stored.archived_at_ms,
                work_plan: None,
                goal: None,
                skill_activations: Vec::new(),
            }),
        }
    }

    // 按需读取与 Fork 共用的恢复装配入口；各字段已有权威持久化类型，不再引入一层恢复实体。
    #[expect(
        clippy::too_many_arguments,
        reason = "汇总已有持久化事实的恢复装配入口"
    )]
    pub(crate) fn recovered(
        stored: StoredSession,
        runs: Vec<StoredRun>,
        history: Vec<crate::StoredRunHistory>,
        inputs: Vec<StoredInput>,
        commands: Vec<StoredSessionCommand>,
        mcp_selections: Vec<crate::StoredMcpSelection>,
        work_plan: Option<WorkPlan>,
        goal: Option<GoalControl>,
        skill_activations: Vec<crate::StoredSkillActivation>,
    ) -> Self {
        let is_conversation_available =
            stored.conversation_state == StoredConversationState::Available;
        let mut input_attempts = BTreeMap::<InputId, BTreeMap<u32, RunId>>::new();
        for run in history
            .into_iter()
            .filter(|run| !run.inherited && !run.partial)
        {
            if let Some(input_id) = run.input_id {
                input_attempts
                    .entry(input_id)
                    .or_default()
                    .insert(run.attempt, run.run_id);
            }
        }
        for run in &runs {
            input_attempts
                .entry(run.input_id.clone())
                .or_default()
                .insert(run.attempt, run.run_id.clone());
        }
        let run_records = runs
            .into_iter()
            .filter(|run| !run.status.is_terminal())
            .map(|mut run| {
                // 原始持久记录保持不动；旧进程的 Run 只展示为中断。
                // 显式操作前再按会话完成结算，不恢复旧执行句柄。
                if matches!(
                    run.status,
                    assistant_protocol::RunStatus::Running
                        | assistant_protocol::RunStatus::Cancelling
                ) || run.status == assistant_protocol::RunStatus::Accepted
                {
                    run.status = assistant_protocol::RunStatus::Interrupted;
                }
                (run.run_id.clone(), RunRecord::recovered(run))
            })
            .collect::<BTreeMap<_, _>>();
        let mut input_records = BTreeMap::new();
        let mut queue_item_ids = Vec::new();
        let mut goal_inputs = Vec::new();
        for input in inputs {
            let owned_runs = input_attempts.get(&input.input_id);
            if let Some(owned_runs) = owned_runs
                && let (Some((_, first)), Some((_, latest))) =
                    (owned_runs.first_key_value(), owned_runs.last_key_value())
            {
                if input.state == StoredInputState::Queued
                    && run_records
                        .get(latest)
                        .is_some_and(|run| run.status() == assistant_protocol::RunStatus::Accepted)
                {
                    if input.goal_binding.is_some() {
                        goal_inputs.push((input.queue_order, input.input_id.clone()));
                    } else {
                        queue_item_ids.push((input.queue_order, input.input_id.clone()));
                    }
                }
                input_records.insert(
                    input.input_id.clone(),
                    InputRecord {
                        stored: input,
                        first_run_id: Some(first.clone()),
                        latest_run_id: Some(latest.clone()),
                    },
                );
            } else if input.state == StoredInputState::Queued {
                // 未领取的输入没有 Run；恢复只重建可撤销队列，仍需显式恢复执行。
                if input.goal_binding.is_some() {
                    goal_inputs.push((input.queue_order, input.input_id.clone()));
                } else {
                    queue_item_ids.push((input.queue_order, input.input_id.clone()));
                }
                input_records.insert(
                    input.input_id.clone(),
                    InputRecord {
                        stored: input,
                        first_run_id: None,
                        latest_run_id: None,
                    },
                );
            }
        }
        let command_records = commands
            .into_iter()
            .map(|command| {
                if command.state == StoredSessionCommandState::Queued {
                    queue_item_ids.push((command.queue_order, command.input_id.clone()));
                }
                (command.input_id.clone(), command)
            })
            .collect::<BTreeMap<_, _>>();
        queue_item_ids.sort_by_key(|(order, _)| *order);
        goal_inputs.sort_by_key(|(order, _)| *order);
        let resume_required = !queue_item_ids.is_empty();
        let approval_mode = effective_approval_mode(&stored);
        Self {
            assistant_id: stored.assistant_id,
            contact_id: stored.contact_id,
            id: stored.session_id,
            scheduled: None,
            feedback_changed: tokio::sync::Notify::new(),
            card_interaction_changed: tokio::sync::Notify::new(),
            custom_agent: stored.custom_agent,
            created_at_ms: stored.created_at_ms,
            system_prompt: Mutex::new(stored.system_prompt),
            environment: stored.environment,
            mutation_gate: AsyncMutex::new(()),
            intervention_gate: AsyncMutex::new(()),
            state: Mutex::new(SessionState {
                context_measurements: BTreeMap::new(),
                feedback: BTreeMap::new(),
                pending_card_interactions: BTreeMap::new(),
                agent_shell_kind: stored.agent_shell_kind,
                agent_shell_environment: stored.agent_shell_environment,
                execution_prepared: false,
                title: stored.title,
                is_pinned: stored.is_pinned,
                title_origin: stored.title_origin,
                server_history_key: stored.server_history_key,
                context_management_mode: stored.context_management_mode,
                model_selection: stored.model_selection,
                model_binding: None,
                reasoning_effort: stored.reasoning_effort,
                current_variant: stored.current_variant,
                approval_mode,
                lifecycle: map_lifecycle(stored.lifecycle),
                role: stored.role,
                proxy: stored.proxy,
                pc_output_hosting: stored.pc_output_hosting,
                journal: None,
                persisted_message_count: 0,
                message_count: stored.message_count,
                body_generation: stored.body_generation,
                is_conversation_available,
                runs: run_records,
                inputs: input_records,
                commands: command_records,
                mcp_selections,
                queue_item_ids: queue_item_ids.into_iter().map(|(_, id)| id).collect(),
                goal_inputs: goal_inputs.into_iter().map(|(_, id)| id).collect(),
                queue_revision: 0,
                queue_paused_by_user: false,
                assistant_deleting: false,
                resume_required,
                is_queue_driver_running: false,
                executing_command: None,
                active_run: None,
                output_cycle: None,
                active_compaction: None,
                automatic_title_pending: stored.automatic_title_pending,
                active_title_generation: None,
                is_faulted: !is_conversation_available,
                tool_cleanup_unconfirmed: false,
                updated_at_ms: stored.updated_at_ms,
                archived_at_ms: stored.archived_at_ms,
                work_plan,
                goal,
                skill_activations,
            }),
        }
    }

    pub(crate) fn install_prepared_state(&self, prepared: Self) -> RuntimeResult<()> {
        if self.id != prepared.id || self.environment != prepared.environment {
            return Err(RuntimeError::InternalStateUnavailable {
                component: "prepared session identity",
            });
        }
        // Store 中的提示词是权威值。
        self.replace_system_prompt(prepared.current_system_prompt()?)?;
        let mut state =
            prepared
                .state
                .into_inner()
                .map_err(|_| RuntimeError::InternalStateUnavailable {
                    component: "prepared session state",
                })?;
        state.execution_prepared = true;
        *self.lock_state()? = state;
        Ok(())
    }

    pub(crate) fn summary(&self) -> RuntimeResult<SessionSummary> {
        let state = self.lock_state()?;
        Ok(SessionSummary {
            session_id: self.id.clone(),
            custom_agent: self.custom_agent.as_ref().map(|agent| {
                assistant_protocol::CustomAgentSelection {
                    name: agent.config.name.clone(),
                    source: agent.source.clone(),
                }
            }),
            title: state.title.clone(),
            model_selection: state.model_selection.clone(),
            reasoning_effort: state.reasoning_effort,
            lifecycle: state.lifecycle,
            role: match state.role {
                SessionRole::Standard => assistant_protocol::SessionRoleSnapshot::Standard,
                SessionRole::Controller => assistant_protocol::SessionRoleSnapshot::Controller,
            },
            proxy: state
                .proxy
                .as_ref()
                .map(|proxy| assistant_protocol::SessionProxySnapshot {
                    controller_session_id: proxy.controller_session_id.clone(),
                    changed_at_ms: proxy.changed_at_ms,
                }),
            pc_output_hosting: state.pc_output_hosting.as_ref().map(|hosting| {
                assistant_protocol::PcOutputHostingSnapshot {
                    device_id: hosting.device_id.clone(),
                    device_name: hosting.device_name.clone(),
                }
            }),
            active_compaction: state
                .active_compaction
                .as_ref()
                .map(|active| active.snapshot.clone()),
            current_variant: state.current_variant,
            approval_mode: state.approval_mode,
            workspace_id: self.environment.workspace_id.clone(),
            active_run_id: state
                .active_run
                .as_ref()
                .map(|active| active.run_id.clone()),
            message_count: state.message_count,
            queued_input_count: state
                .inputs
                .values()
                .filter(|input| {
                    input.stored.state == StoredInputState::Queued
                        && input.stored.origin == crate::InputOrigin::User
                        && input.stored.goal_binding.is_none()
                })
                .count() as u64,
            resume_required: state.resume_required,
            created_at_ms: Some(self.created_at_ms),
            updated_at_ms: Some(state.updated_at_ms),
            archived_at_ms: state.archived_at_ms,
            is_pinned: state.is_pinned,
            title_origin: state.title_origin,
            pending_approval_count: 0,
            active_child_count: 0,
            active_run_status: state
                .active_run
                .as_ref()
                .and_then(|active| state.runs.get(&active.run_id))
                .map(|run| run.snapshot().status),
        })
    }

    /// v0.34.0 助理主控固定 Auto，全局与工作区 Deny 是它的安全边界，因此所有角色都按
    /// 全局 → 工作区 → 会话匹配；独立的 Controller 权限档暂不参与匹配，留待 v0.35.0 设备接入时再定。
    pub(crate) fn permission_scopes(&self) -> Vec<crate::PermissionFileScope> {
        let mut scopes = vec![crate::PermissionFileScope::Global];
        if let Some(workspace_id) = self.environment.workspace_id.clone() {
            scopes.push(crate::PermissionFileScope::Workspace(workspace_id));
        }
        scopes.push(crate::PermissionFileScope::Session(self.id.clone()));
        scopes
    }

    pub(crate) fn reasoning_effort(&self) -> RuntimeResult<Option<ReasoningEffortKey>> {
        Ok(self.lock_state()?.reasoning_effort)
    }

    /// 在持有 Session mutation gate 时撤销当前标题旁路，不留下可恢复 UI 状态。
    pub(crate) fn cancel_title_generation(&self) -> RuntimeResult<()> {
        let mut state = self.lock_state()?;
        if let Some(active) = state.active_title_generation.take() {
            active.cancellation.cancel();
        }
        Ok(())
    }

    pub(crate) fn role(&self) -> RuntimeResult<SessionRole> {
        Ok(self.lock_state()?.role)
    }

    pub(crate) fn ensure_standard_role(&self) -> RuntimeResult<()> {
        if self.role()? == SessionRole::Controller {
            return Err(RuntimeError::SessionRoleRestricted {
                session_id: self.id.clone(),
            });
        }
        Ok(())
    }

    /// 内部状态故障后只允许查询和进程级恢复，不再接受新的 Session 变更。
    pub(crate) fn ensure_healthy(&self) -> RuntimeResult<()> {
        if self.lock_state()?.is_faulted {
            return Err(RuntimeError::SessionFaulted {
                session_id: self.id.clone(),
            });
        }
        Ok(())
    }

    /// 归档 Session 保持可查询，但拒绝全部业务变更。
    pub(crate) fn ensure_active(&self) -> RuntimeResult<()> {
        let state = self.lock_state()?;
        if state.assistant_deleting {
            return Err(RuntimeError::AssistantDeleting);
        }
        if state.lifecycle == SessionLifecycle::Archived {
            return Err(RuntimeError::SessionArchived {
                session_id: self.id.clone(),
            });
        }
        Ok(())
    }

    /// 归档、模型切换和历史重写共用的完全空闲判定。
    pub(crate) fn ensure_idle(&self) -> RuntimeResult<()> {
        let state = self.lock_state()?;
        if state.active_compaction.is_some() {
            return Err(RuntimeError::SessionCompactionInProgress {
                session_id: self.id.clone(),
            });
        }
        let has_nonterminal_run = state.runs.values().any(|run| !run.status().is_terminal());
        if state
            .feedback
            .values()
            .any(|request| request.status == assistant_protocol::FeedbackStatus::Pending)
            || state.active_run.is_some()
            || !state.queue_item_ids.is_empty()
            || !state.goal_inputs.is_empty()
            || state.executing_command.is_some()
            || has_nonterminal_run
            || state
                .inputs
                .values()
                .any(|input| input.stored.state == StoredInputState::Queued)
            || state
                .commands
                .values()
                .any(|command| command.state == StoredSessionCommandState::Queued)
        {
            return Err(RuntimeError::SessionNotIdle {
                session_id: self.id.clone(),
            });
        }
        Ok(())
    }

    pub(crate) fn ensure_not_compacting(&self) -> RuntimeResult<()> {
        if self.lock_state()?.active_compaction.is_some() {
            return Err(RuntimeError::SessionCompactionInProgress {
                session_id: self.id.clone(),
            });
        }
        Ok(())
    }

    /// 让后续业务命令 fail-closed；调用方仍可通过快照观察已经可靠提交的事实。
    pub(crate) fn mark_faulted(&self) -> RuntimeResult<()> {
        let mut state = self.lock_state()?;
        state.is_faulted = true;
        state.is_queue_driver_running = false;
        state.active_run = None;
        state.executing_command = None;
        Ok(())
    }

    pub(crate) fn conversation_snapshot(&self) -> RuntimeResult<ConversationSnapshot> {
        self.lock_state()?
            .journal
            .as_ref()
            .map(InMemoryJournal::snapshot)
            .ok_or_else(|| RuntimeError::StorageUnavailable {
                operation: "load session conversation",
                source: None,
            })
    }

    pub(crate) fn id(&self) -> &SessionId {
        &self.id
    }

    pub(crate) fn model_selection(&self) -> RuntimeResult<Option<ModelSelection>> {
        Ok(self.lock_state()?.model_selection.clone())
    }

    /// 每次工具授权都通过这个短锁读取 Session 当前模式；Run 中的副本只作接纳时审计。
    pub(crate) fn current_approval_mode(&self) -> RuntimeResult<ApprovalMode> {
        Ok(self.lock_state()?.approval_mode)
    }

    pub(crate) fn current_system_prompt(&self) -> RuntimeResult<SystemPromptSnapshot> {
        Ok(self.lock_system_prompt()?.clone())
    }

    pub(crate) fn replace_system_prompt(&self, prompt: SystemPromptSnapshot) -> RuntimeResult<()> {
        *self.lock_system_prompt()? = prompt;
        Ok(())
    }

    fn lock_system_prompt(&self) -> RuntimeResult<std::sync::MutexGuard<'_, SystemPromptSnapshot>> {
        self.system_prompt
            .lock()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "session system prompt",
            })
    }

    pub(crate) fn custom_agent(&self) -> Option<&assistant_protocol::CustomAgentSnapshot> {
        self.custom_agent.as_ref()
    }

    pub(crate) fn environment(&self) -> &SessionExecutionEnvironment {
        &self.environment
    }

    pub(crate) fn run_snapshots(&self) -> RuntimeResult<Vec<RunSnapshot>> {
        let state = self.lock_state()?;
        let orders = state
            .inputs
            .values()
            .map(|input| (input.stored.input_id.clone(), input.stored.queue_order))
            .collect::<BTreeMap<_, _>>();
        let mut runs = state
            .runs
            .values()
            .map(|run| {
                (
                    orders.get(run.input_id()).copied().unwrap_or(u64::MAX),
                    run.attempt(),
                    run.snapshot(),
                )
            })
            .collect::<Vec<_>>();
        runs.sort_by(|left, right| {
            (left.0, left.1, left.2.run_id.as_str()).cmp(&(
                right.0,
                right.1,
                right.2.run_id.as_str(),
            ))
        });
        Ok(runs.into_iter().map(|(_, _, run)| run).collect())
    }

    pub(crate) async fn mutation(&self) -> AsyncMutexGuard<'_, ()> {
        let _waiting = crate::request_diagnostics::request_phase(
            crate::request_diagnostics::RequestPhase::SessionGate,
        );
        self.mutation_gate.lock().await
    }

    pub(crate) async fn ensure_conversation_loaded(
        &self,
        store: &dyn RuntimeStore,
    ) -> RuntimeResult<()> {
        if self.lock_state()?.journal.is_some() {
            return Ok(());
        }
        let _mutation = self.mutation().await;
        {
            let state = self.lock_state()?;
            if state.journal.is_some() {
                return Ok(());
            }
            if !state.is_conversation_available {
                return Err(RuntimeError::StorageUnavailable {
                    operation: "load session conversation",
                    source: None,
                });
            }
        }

        let window = store
            .load_execution_window(&self.id)
            .await
            .map_err(|error| RuntimeError::from_store("load execution window", error))?;
        self.install_execution_window(window)
    }

    /// 调用方持有装载／mutation gate；扫描完成后一次安装有效窗口，已有 Journal 不被阅读覆盖。
    pub(crate) fn install_execution_window(
        &self,
        mut window: crate::ExecutionWindow,
    ) -> RuntimeResult<()> {
        let mut state = self.lock_state()?;
        if state.journal.is_some() {
            return Ok(());
        }
        window.conversation = context_for_mode(&window.conversation, state.context_management_mode);
        let journal = InMemoryJournal::from_window(window);
        state.persisted_message_count = journal.message_count();
        state.journal = Some(journal);
        Ok(())
    }

    /// 调用方持有 Session mutation gate，且尚未领取 Run/启动手动压缩。
    /// 仅准备新机制的 Journal；Store 接纳机制后才安装，不改写原始历史或执行工具。
    pub(crate) async fn prepare_journal_for_mode(
        &self,
        store: &dyn RuntimeStore,
        mode: agent_model::ContextManagementMode,
        strict_native_context: bool,
    ) -> RuntimeResult<Option<InMemoryJournal>> {
        let check_native =
            strict_native_context && mode == agent_model::ContextManagementMode::LocalSummary;
        if !check_native {
            let state = self.lock_state()?;
            if state.context_management_mode == Some(mode) {
                return Ok(None);
            }
            if state.context_management_mode.is_none()
                && let Some(journal) = &state.journal
            {
                let mut journal = journal.clone();
                journal
                    .replace_completed(context_for_mode(&journal.snapshot(), Some(mode)))
                    .map_err(|_| RuntimeError::InternalStateUnavailable {
                        component: "initial execution mode",
                    })?;
                return Ok(Some(journal));
            }
        }
        let mut window = store
            .load_execution_window(&self.id)
            .await
            .map_err(|source| RuntimeError::from_store("prepare context mode", source))?;
        // 切到本地摘要前核对可靠窗口；不能把压缩点前的历史从实际请求静默丢掉。
        if check_native {
            if window.conversation.messages.iter().any(|message| matches!(message,
                agent_types::ConversationMessage::Assistant(assistant) if assistant.parts.iter().any(|part| matches!(part,
                    agent_types::AssistantPart::ProviderState(state) if state.context_effect().is_some()
                ))
            )) {
                return Err(RuntimeError::InvalidRequest {
                    reason: "当前会话仍依赖原生压缩上下文，请使用原模型或新建会话。",
                });
            }
            if self.lock_state()?.context_management_mode == Some(mode) {
                return Ok(None);
            }
        }
        window.conversation = context_for_mode(&window.conversation, Some(mode));
        Ok(Some(InMemoryJournal::from_window(window)))
    }

    pub(crate) fn lock_state(&self) -> RuntimeResult<MutexGuard<'_, SessionState>> {
        self.state
            .lock()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "session state",
            })
    }
}

/// 从已恢复的可靠窗口选择当前机制的上下文；冷恢复和编辑后重建使用同一规则。
/// 仅派生内存快照，不改变机制绑定或持久历史；尚未绑定时保留原生状态，待实际领取再选择。
pub(crate) fn context_for_mode(
    history: &ConversationSnapshot,
    mode: Option<agent_model::ContextManagementMode>,
) -> ConversationSnapshot {
    if mode.is_none() || mode == Some(agent_model::ContextManagementMode::ServerCompaction) {
        // 精确路由稍后由共享原生投影选择；文本摘要同样是合法压缩点。
        history.clone()
    } else {
        crate::execution_context_from_product_history(history)
    }
}

fn map_lifecycle(lifecycle: crate::StoredSessionLifecycle) -> SessionLifecycle {
    match lifecycle {
        crate::StoredSessionLifecycle::Active => SessionLifecycle::Active,
        crate::StoredSessionLifecycle::Archived => SessionLifecycle::Archived,
    }
}
