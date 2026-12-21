//! 页面工具生命周期。页面只持有不透明句柄，实际调用固定到当前 Runtime、挂载来源和 MCP 连接。

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use assistant_protocol::{
    ApprovalDecision, ApprovalId, ConversationOwner, McpServerKey, McpServerSource,
    McpServerTarget, PluginUiCapability, PluginUiEntry, PluginUiResource, SessionId, UiAppScope,
    UiToolAction, UiToolRequest, UiToolState,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::AssistantRuntime;
use crate::{
    PermissionEffect, PermissionFileScope, PluginUseLease, RuntimeError, RuntimeResult,
    mcp::{McpAppBinding, McpAuthorizationFacts, failure_code},
};

const MAX_PAGES: usize = 512;
const MAX_REQUESTS_PER_PAGE: usize = 1024;
const MAX_IN_FLIGHT_PER_PAGE: usize = 8;
const MAX_IN_FLIGHT: usize = 64;
const PAGE_LIFETIME: Duration = Duration::from_secs(3600);
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(60);
const POLL_LEASE: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub(super) struct UiToolSource {
    connection: McpAppBinding,
    plugin: Option<PluginPage>,
    card: Option<(ConversationOwner, String)>,
}

impl UiToolSource {
    pub(super) fn for_card(mut self, owner: ConversationOwner, card_id: String) -> Self {
        self.card = Some((owner, card_id));
        self
    }
}

#[derive(Clone)]
struct PluginPage {
    name: String,
    entry_id: String,
    identity: String,
}

struct Page {
    source: UiToolSource,
    title: String,
    scope: UiAppScope,
    expires: Instant,
    cancellation: CancellationToken,
    seen: BTreeSet<String>,
    seen_order: VecDeque<String>,
    calls: BTreeMap<String, Call>,
}

impl Page {
    fn record_seen(&mut self, request_id: String) -> bool {
        record_seen_entry(
            &mut self.seen,
            &mut self.seen_order,
            &self.calls,
            request_id,
        )
    }
}

fn record_seen_entry<V>(
    seen: &mut BTreeSet<String>,
    seen_order: &mut VecDeque<String>,
    active_calls: &BTreeMap<String, V>,
    request_id: String,
) -> bool {
    if seen.len() >= MAX_REQUESTS_PER_PAGE {
        let mut evicted = false;
        for idx in 0..seen_order.len() {
            if !active_calls.contains_key(&seen_order[idx]) {
                if let Some(old) = seen_order.remove(idx) {
                    seen.remove(&old);
                    evicted = true;
                }
                break;
            }
        }
        if !evicted && seen.len() >= MAX_REQUESTS_PER_PAGE {
            return false;
        }
    }
    seen.insert(request_id.clone());
    seen_order.push_back(request_id);
    true
}

struct Call {
    state: CallState,
    cancellation: CancellationToken,
    last_seen: Instant,
}

enum CallState {
    Running,
    Waiting {
        approval_id: ApprovalId,
        server_key: String,
    },
    Finished(UiToolState),
}

enum SetWaitingOutcome {
    Waiting,
    AlreadyGranted,
    Cancelled,
}

type CallKey = (String, String);
type SessionGrantKey = (Option<String>, String);

fn session_grant_key(scope: &UiAppScope, server_key: &McpServerKey) -> SessionGrantKey {
    let scope_id = match scope {
        UiAppScope::Draft => None,
        UiAppScope::Session { session_id } => Some(session_id.as_str().to_owned()),
    };
    (scope_id, server_key.as_str().to_owned())
}

#[derive(Default)]
struct State {
    pages: BTreeMap<String, Page>,
    // 页面退役后任务仍需在此集合中保留到本地收尾，换域预检才能覆盖实际在途调用。
    active: BTreeSet<CallKey>,
    // 本会话（或当前草稿）已点击「允许全部」放行的应用 MCP 服务，随会话退役自动回收。
    session_grants: BTreeSet<SessionGrantKey>,
}

#[derive(Default)]
pub(super) struct UiTools(Mutex<State>);

impl UiTools {
    fn state(&self) -> RuntimeResult<MutexGuard<'_, State>> {
        self.0
            .lock()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "UI tool registry",
            })
    }

    pub(super) fn active_ids(&self) -> RuntimeResult<BTreeSet<CallKey>> {
        Ok(self.state()?.active.clone())
    }

    pub(super) fn release(&self, instance_id: &str) -> RuntimeResult<()> {
        let mut state = self.state()?;
        if let Some(page) = state.pages.remove(instance_id) {
            page.cancellation.cancel();
            if matches!(page.scope, UiAppScope::Draft)
                && !state
                    .pages
                    .values()
                    .any(|remaining| matches!(remaining.scope, UiAppScope::Draft))
            {
                state
                    .session_grants
                    .retain(|(scope_id, _)| scope_id.is_some());
            }
        }
        Ok(())
    }

    pub(super) fn retire_session(&self, session_id: &SessionId) {
        let Ok(mut state) = self.state() else { return };
        let target = Some(session_id.as_str().to_owned());
        state
            .session_grants
            .retain(|(scope_id, _)| scope_id != &target);
        state.pages.retain(|_, page| {
            let owned = matches!(&page.scope, UiAppScope::Session { session_id: owner } if owner == session_id);
            if owned {
                page.cancellation.cancel();
            }
            !owned
        });
    }

    fn is_session_granted(&self, scope: &UiAppScope, server_key: &McpServerKey) -> bool {
        let Ok(state) = self.state() else {
            return false;
        };
        state
            .session_grants
            .contains(&session_grant_key(scope, server_key))
    }

    fn grant_session(&self, scope: &UiAppScope, server_key: &McpServerKey) -> Vec<ApprovalId> {
        let Ok(mut state) = self.state() else {
            return Vec::new();
        };
        let key = session_grant_key(scope, server_key);
        let server_str = key.1.clone();
        state.session_grants.insert(key);
        let mut waiting = Vec::new();
        for page in state.pages.values() {
            if &page.scope != scope {
                continue;
            }
            for call in page.calls.values() {
                if let CallState::Waiting {
                    approval_id,
                    server_key: waiting_server,
                } = &call.state
                    && waiting_server == &server_str
                {
                    waiting.push(approval_id.clone());
                }
            }
        }
        waiting
    }

    fn waiting_approvals_for_server(&self, server_key: &McpServerKey) -> Vec<ApprovalId> {
        let Ok(state) = self.state() else {
            return Vec::new();
        };
        let target = server_key.as_str();
        let mut waiting = Vec::new();
        for page in state.pages.values() {
            for call in page.calls.values() {
                if let CallState::Waiting {
                    approval_id,
                    server_key: waiting_server,
                } = &call.state
                    && waiting_server == target
                {
                    waiting.push(approval_id.clone());
                }
            }
        }
        waiting
    }

    fn set_waiting(
        &self,
        key: &CallKey,
        approval_id: ApprovalId,
        server_key: &McpServerKey,
    ) -> SetWaitingOutcome {
        let Ok(mut state) = self.state() else {
            return SetWaitingOutcome::Cancelled;
        };
        let Some(page) = state.pages.get(&key.0) else {
            return SetWaitingOutcome::Cancelled;
        };
        let already_granted = state
            .session_grants
            .contains(&session_grant_key(&page.scope, server_key));
        let Some(call) = state
            .pages
            .get_mut(&key.0)
            .and_then(|page| page.calls.get_mut(&key.1))
        else {
            return SetWaitingOutcome::Cancelled;
        };
        if call.cancellation.is_cancelled() {
            return SetWaitingOutcome::Cancelled;
        }
        if already_granted {
            return SetWaitingOutcome::AlreadyGranted;
        }
        call.state = CallState::Waiting {
            approval_id,
            server_key: server_key.as_str().to_owned(),
        };
        SetWaitingOutcome::Waiting
    }

    fn finish(&self, key: &CallKey, outcome: UiToolState) {
        if let Ok(mut state) = self.state() {
            state.active.remove(key);
            if let Some(call) = state
                .pages
                .get_mut(&key.0)
                .and_then(|page| page.calls.get_mut(&key.1))
            {
                call.state = CallState::Finished(outcome);
            }
        }
    }

    async fn watch_client(
        &self,
        key: &CallKey,
        cancellation: &CancellationToken,
        done: &CancellationToken,
    ) {
        loop {
            tokio::select! {
                () = done.cancelled() => return,
                () = cancellation.cancelled() => return,
                () = tokio::time::sleep(POLL_LEASE / 3) => {}
            }
            let live = self.state().ok().is_some_and(|state| {
                state
                    .pages
                    .get(&key.0)
                    .and_then(|page| page.calls.get(&key.1))
                    .is_some_and(|call| call.last_seen.elapsed() < POLL_LEASE)
            });
            if !live {
                cancellation.cancel();
                return;
            }
        }
    }
}

struct ActiveCall {
    tools: Arc<UiTools>,
    key: CallKey,
    finished: bool,
}

impl ActiveCall {
    fn finish(mut self, outcome: UiToolState) {
        self.tools.finish(&self.key, outcome);
        self.finished = true;
    }
}

impl Drop for ActiveCall {
    fn drop(&mut self) {
        if !self.finished {
            self.tools
                .finish(&self.key, failed("ui_tool_interrupted", true));
        }
    }
}

impl AssistantRuntime {
    pub(super) fn plugin_ui_tool_source(
        &self,
        entry: &PluginUiEntry,
        lease: &PluginUseLease,
        identity: &str,
    ) -> Option<UiToolSource> {
        if !entry.capabilities.contains(&PluginUiCapability::CallTool) {
            return None;
        }
        let PluginUiResource::Mcp { server, .. } = &entry.resource else {
            return None;
        };
        let target = McpServerTarget {
            source: McpServerSource::Plugin(lease.name.clone()),
            server_key: McpServerKey::new(server).ok()?,
        };
        let connection = self
            .mcp_service
            .registry
            .bind_app(&target, None, Some(&lease.sha256))?;
        Some(UiToolSource {
            connection,
            plugin: Some(PluginPage {
                name: lease.name.clone(),
                entry_id: entry.id.clone(),
                identity: identity.to_owned(),
            }),
            card: None,
        })
    }

    pub(super) fn mcp_ui_tool_source(
        &self,
        target: &McpServerTarget,
        fingerprint: &str,
    ) -> Option<UiToolSource> {
        Some(UiToolSource {
            connection: self
                .mcp_service
                .registry
                .bind_app(target, Some(fingerprint), None)?,
            plugin: None,
            card: None,
        })
    }

    pub(super) fn mount_ui_tools(
        &self,
        instance_id: String,
        source: UiToolSource,
        scope: UiAppScope,
        title: String,
    ) -> RuntimeResult<bool> {
        if source.connection.lifetime().is_none() {
            return Ok(false);
        }
        let mut state = self.ui_tools.state()?;
        let now = Instant::now();
        state.pages.retain(|_, page| {
            let live = page.expires > now && page.source.connection.lifetime().is_some();
            if !live {
                page.cancellation.cancel();
            }
            live
        });
        if state.pages.len() >= MAX_PAGES {
            return Ok(false);
        }
        state.pages.insert(
            instance_id,
            Page {
                source,
                scope,
                title,
                expires: now + PAGE_LIFETIME,
                cancellation: self.root_cancellation.child_token(),
                seen: BTreeSet::new(),
                seen_order: VecDeque::new(),
                calls: BTreeMap::new(),
            },
        );
        Ok(true)
    }

    /// 只在接纳时取得 Runtime 操作门。任务登记后由 Runtime 等待并负责取消，HTTP 请求可立即返回。
    pub async fn ui_tool(self: &Arc<Self>, request: UiToolRequest) -> RuntimeResult<UiToolState> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let instance = request.instance_id;
        if instance.len() > 128 {
            return Err(invalid());
        }
        match request.action {
            UiToolAction::Release => {
                self.ui_tools.release(&instance)?;
                Ok(UiToolState::Acknowledged)
            }
            UiToolAction::Start {
                request_id,
                name,
                arguments,
                user_gesture,
            } => {
                if request_id.is_empty()
                    || request_id.len() > 128
                    || name.is_empty()
                    || name.len() > 128
                    || serde_json::to_vec(&arguments).map_or(true, |value| value.len() > 256 * 1024)
                {
                    return Err(invalid());
                }
                let mut state = self.ui_tools.state()?;
                let at_limit = state.active.len() >= MAX_IN_FLIGHT
                    || state
                        .pages
                        .values()
                        .map(|page| page.calls.len())
                        .sum::<usize>()
                        >= MAX_IN_FLIGHT;
                let page = state.pages.get_mut(&instance).ok_or_else(invalid)?;
                let now = Instant::now();
                if page.expires <= now || page.source.connection.lifetime().is_none() {
                    return Err(invalid());
                }
                if page.seen.contains(&request_id) {
                    return Ok(failed("ui_tool_duplicate_request", true));
                }
                if at_limit
                    || page.calls.len() >= MAX_IN_FLIGHT_PER_PAGE
                    || !page.record_seen(request_id.clone())
                {
                    return Ok(failed("ui_tool_request_limit", false));
                }
                page.expires = now + PAGE_LIFETIME;
                let cancellation = page.cancellation.child_token();
                let (source, scope, title) =
                    (page.source.clone(), page.scope.clone(), page.title.clone());
                page.calls.insert(
                    request_id.clone(),
                    Call {
                        state: CallState::Running,
                        cancellation: cancellation.clone(),
                        last_seen: now,
                    },
                );
                let key = (instance, request_id);
                state.active.insert(key.clone());
                let work = ActiveCall {
                    tools: self.ui_tools.clone(),
                    key,
                    finished: false,
                };
                drop(state);
                let runtime = self.clone();
                self.tasks.spawn(
                    async move {
                        let done = CancellationToken::new();
                        let execute = async {
                            let outcome = runtime
                                .run_ui_tool(
                                    &work.key,
                                    source,
                                    scope,
                                    title,
                                    name,
                                    arguments,
                                    user_gesture.unwrap_or_default(),
                                    cancellation.clone(),
                                )
                                .await;
                            done.cancel();
                            outcome
                        };
                        let (outcome, ()) = tokio::join!(
                            execute,
                            work.tools.watch_client(&work.key, &cancellation, &done)
                        );
                        work.finish(outcome);
                    },
                    async {},
                );
                Ok(UiToolState::Pending)
            }
            UiToolAction::Poll { request_id } => {
                let mut state = self.ui_tools.state()?;
                let page = state.pages.get_mut(&instance).ok_or_else(invalid)?;
                let now = Instant::now();
                if page.expires > now {
                    page.expires = now + PAGE_LIFETIME;
                }
                let call = page.calls.get_mut(&request_id).ok_or_else(invalid)?;
                call.last_seen = now;
                Ok(match &call.state {
                    CallState::Running => UiToolState::Pending,
                    CallState::Waiting { approval_id, .. } => {
                        match self.approval_registry.app_approval(approval_id)? {
                            Some(approval) => UiToolState::Approval { approval },
                            None => UiToolState::Pending,
                        }
                    }
                    CallState::Finished(outcome) => {
                        let outcome = outcome.clone();
                        page.calls.remove(&request_id);
                        outcome
                    }
                })
            }
            UiToolAction::Decide {
                request_id,
                approval_id,
                decision,
            } => {
                let target_for_always = {
                    let state = self.ui_tools.state()?;
                    let page = state.pages.get(&instance).ok_or_else(invalid)?;
                    let call = page.calls.get(&request_id).ok_or_else(invalid)?;
                    if call.cancellation.is_cancelled()
                        || page.source.connection.lifetime().is_none()
                    {
                        return Err(invalid());
                    }
                    let CallState::Waiting {
                        approval_id: id,
                        server_key,
                    } = &call.state
                    else {
                        return Err(invalid());
                    };
                    if id != &approval_id {
                        return Err(invalid());
                    }
                    if decision == ApprovalDecision::AllowAlways {
                        let key = McpServerKey::new(server_key.clone()).map_err(|_| invalid())?;
                        Some((key, page.title.clone()))
                    } else {
                        None
                    }
                };
                if let Some((server_key, app_title)) = target_for_always {
                    // 先持久化「始终允许」并刷新内存快照，落盘失败直接报错不放行调用。
                    self.permission_coordinator
                        .grant_mcp_always(server_key.clone(), app_title, super::now_ms()?)
                        .await?;
                    self.approval_registry.decide_app(&approval_id, decision)?;
                    for sibling_id in self.ui_tools.waiting_approvals_for_server(&server_key) {
                        if sibling_id != approval_id {
                            let _ = self
                                .approval_registry
                                .decide_app(&sibling_id, ApprovalDecision::AllowOnce);
                        }
                    }
                    self.drain_always_allowed_mcp_approvals(&server_key);
                    return Ok(UiToolState::Acknowledged);
                }
                self.approval_registry.decide_app(&approval_id, decision)?;
                Ok(UiToolState::Acknowledged)
            }
            UiToolAction::Cancel { request_id } => {
                if !request_id.is_empty()
                    && request_id.len() <= 128
                    && let Some(page) = self.ui_tools.state()?.pages.get_mut(&instance)
                {
                    // Cancel 可能先于 Start 到达，保留请求 ID 以拒绝迟到的接纳。
                    if !page.seen.contains(&request_id) {
                        let _ = page.record_seen(request_id.clone());
                    }
                    if let Some(call) = page.calls.remove(&request_id) {
                        call.cancellation.cancel();
                    }
                }
                Ok(UiToolState::Acknowledged)
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "冻结页面 owner、连接与单次 RPC 的输入"
    )]
    async fn run_ui_tool(
        &self,
        key: &CallKey,
        source: UiToolSource,
        scope: UiAppScope,
        title: String,
        name: String,
        arguments: BTreeMap<String, Value>,
        user_gesture: bool,
        cancellation: CancellationToken,
    ) -> UiToolState {
        let Some(connection_lifetime) = source.connection.lifetime() else {
            return failed("ui_tool_source_retired", false);
        };
        let registry = &self.mcp_service.registry;
        let invocation = match registry.resolve_app(
            &source.connection,
            &name,
            arguments.into_iter().collect(),
        ) {
            Ok(invocation) => invocation,
            Err(error) => return failed(failure_code(error.kind), false),
        };
        let scopes = match self.ui_tool_scopes(&scope).await {
            Ok(scopes) => scopes,
            Err(_) => return failed("ui_tool_scope_unavailable", false),
        };
        if let Err(error) = registry.validate_invocation(&invocation).await {
            return failed(failure_code(error.kind), false);
        }
        let default = if user_gesture {
            PermissionEffect::Allow
        } else {
            PermissionEffect::Ask
        };
        let effect = || {
            self.permission_coordinator.mcp_page_effect(
                &scopes,
                &invocation.server_key,
                &name,
                default,
            )
        };
        let approved = match effect() {
            Ok(PermissionEffect::Allow) => false,
            Ok(PermissionEffect::Ask) => {
                if self
                    .ui_tools
                    .is_session_granted(&scope, &invocation.server_key)
                    || self
                        .permission_coordinator
                        .is_mcp_always_allowed(&invocation.server_key)
                {
                    true
                } else {
                    let facts = McpAuthorizationFacts {
                        invocation: invocation.clone(),
                    };
                    let Ok(mut approval) =
                        self.approval_registry
                            .register_app(title, scope.clone(), &facts)
                    else {
                        return failed("ui_tool_approval_unavailable", false);
                    };
                    match self.ui_tools.set_waiting(
                        key,
                        approval.id().clone(),
                        &invocation.server_key,
                    ) {
                        SetWaitingOutcome::Cancelled => {
                            return failed("ui_tool_cancelled", false);
                        }
                        SetWaitingOutcome::AlreadyGranted => {
                            // 并发调用在注册审批窗口内已完成本会话放行：直接释放临时待决项并继续执行。
                            drop(approval);
                        }
                        SetWaitingOutcome::Waiting => {
                            if self
                                .permission_coordinator
                                .is_mcp_always_allowed(&invocation.server_key)
                            {
                                // 并发调用在注册审批窗口内已完成「始终允许」：直接释放临时待决项并继续执行。
                                drop(approval);
                            } else {
                                tokio::select! {
                                    biased;
                                    () = cancellation.cancelled() => return failed("ui_tool_cancelled", false),
                                    () = connection_lifetime.cancelled() => return failed("ui_tool_source_retired", false),
                                    decision = tokio::time::timeout(APPROVAL_TIMEOUT, approval.decision()) => match decision {
                                        Ok(Some(ApprovalDecision::AllowOnce | ApprovalDecision::AllowAlways)) => {}
                                        Ok(Some(ApprovalDecision::AllowSession)) => {
                                            let siblings = self
                                                .ui_tools
                                                .grant_session(&scope, &invocation.server_key);
                                            for sibling_id in siblings {
                                                if &sibling_id != approval.id() {
                                                    let _ = self
                                                        .approval_registry
                                                        .decide_app(&sibling_id, ApprovalDecision::AllowOnce);
                                                }
                                            }
                                        }
                                        Ok(Some(ApprovalDecision::Deny) | Some(ApprovalDecision::AllowWorkspace) | None) => {
                                            return failed("ui_tool_permission_denied", false);
                                        }
                                        Err(_) => return failed("ui_tool_approval_timeout", false),
                                    },
                                }
                            }
                        }
                    }
                    true
                }
            }
            Ok(PermissionEffect::Deny) | Err(_) => {
                return failed("ui_tool_permission_denied", false);
            }
        };
        if let Some(plugin) = source.plugin {
            let Ok((_, lease, revision)) =
                self.plugin.ui_entry(&plugin.name, &plugin.entry_id).await
            else {
                return failed("ui_tool_source_retired", false);
            };
            if format!("{}:{revision}:{}", lease.sha256, plugin.entry_id) != plugin.identity {
                return failed("ui_tool_source_retired", false);
            }
        }
        if let Some((owner, card_id)) = source.card
            && !self
                .store
                .get_message_card(owner, card_id)
                .await
                .is_ok_and(|card| card.is_some())
        {
            return failed("ui_tool_source_retired", false);
        }
        if self.ui_tool_scopes(&scope).await.is_err() {
            return failed("ui_tool_scope_unavailable", false);
        }
        if cancellation.is_cancelled() || connection_lifetime.is_cancelled() {
            return failed("ui_tool_cancelled", false);
        }
        if !match effect() {
            Ok(PermissionEffect::Allow) => true,
            Ok(PermissionEffect::Ask) => approved,
            Ok(PermissionEffect::Deny) | Err(_) => false,
        } {
            return failed("ui_tool_permission_denied", false);
        }
        let execute = registry.execute_app(&invocation, &cancellation);
        tokio::pin!(execute);
        let outcome = tokio::select! {
            result = &mut execute => result,
            () = connection_lifetime.cancelled() => {
                cancellation.cancel();
                execute.await
            }
        };
        match outcome {
            Ok(result) if !cancellation.is_cancelled() && !connection_lifetime.is_cancelled() => {
                UiToolState::Complete { result }
            }
            Ok(_) => failed("ui_tool_interrupted", true),
            Err(error) => failed(failure_code(error.kind), error.remote_may_have_executed),
        }
    }

    async fn ui_tool_scopes(&self, scope: &UiAppScope) -> RuntimeResult<Vec<PermissionFileScope>> {
        match scope {
            UiAppScope::Draft => Ok(vec![PermissionFileScope::Global]),
            UiAppScope::Session { session_id } => {
                let session = self.session(session_id).await?;
                session.ensure_active()?;
                Ok(session.permission_scopes())
            }
        }
    }
}

fn invalid() -> RuntimeError {
    RuntimeError::InvalidRequest {
        reason: "invalid or retired UI tool request",
    }
}

fn failed(reason: &str, remote_may_have_executed: bool) -> UiToolState {
    UiToolState::Failed {
        reason: reason.into(),
        remote_may_have_executed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_seen_evicts_oldest_completed_request_while_preserving_in_flight_calls() {
        let mut seen = BTreeSet::new();
        let mut seen_order = VecDeque::new();
        let mut active_calls: BTreeMap<String, ()> = BTreeMap::new();

        // Fill up to MAX_REQUESTS_PER_PAGE; mark req-0 as still in-flight.
        for idx in 0..MAX_REQUESTS_PER_PAGE {
            let id = format!("req-{idx}");
            assert!(record_seen_entry(
                &mut seen,
                &mut seen_order,
                &active_calls,
                id.clone()
            ));
            if idx == 0 {
                active_calls.insert(id, ());
            }
        }
        assert_eq!(seen.len(), MAX_REQUESTS_PER_PAGE);

        // Recording another request must skip in-flight req-0 and evict completed req-1.
        assert!(record_seen_entry(
            &mut seen,
            &mut seen_order,
            &active_calls,
            "req-next".to_owned()
        ));
        assert_eq!(seen.len(), MAX_REQUESTS_PER_PAGE);
        assert!(
            seen.contains("req-0"),
            "in-flight request must not be evicted"
        );
        assert!(
            !seen.contains("req-1"),
            "oldest completed request must be evicted"
        );
        assert!(seen.contains("req-next"));
    }

    #[test]
    fn record_seen_rejects_when_all_tracked_requests_are_still_in_flight() {
        let mut seen = BTreeSet::new();
        let mut seen_order = VecDeque::new();
        let mut active_calls: BTreeMap<String, ()> = BTreeMap::new();

        for idx in 0..MAX_REQUESTS_PER_PAGE {
            let id = format!("active-{idx}");
            assert!(record_seen_entry(
                &mut seen,
                &mut seen_order,
                &active_calls,
                id.clone()
            ));
            active_calls.insert(id, ());
        }
        assert!(!record_seen_entry(
            &mut seen,
            &mut seen_order,
            &active_calls,
            "overflow".to_owned()
        ));
        assert!(!seen.contains("overflow"));
    }
}
