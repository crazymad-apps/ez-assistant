//! 工作台应用上下文注册表、只读读取工具（`read_ui_app_context`）与受控操控工具（`act_ui_app`）。
//!
//! 职责边界：
//! - 仅在进程内存中保存每个会话打开的应用工作台轻目录、最新 `ui/update-model-context` 状态
//!   与插件主动声明的语义动作清单（`declared_actions`），不持久化；
//! - 目录以 `WORKBENCH_APPS_V1` 隐藏上下文附着在用户当轮输入上，不改动 System Prompt（零缓存失效）；
//! - 刷新/重连时基于逻辑 `tab_id` 路由，并严格按 `generation` 丢弃旧页面残留上报，防止串台；
//! - 按需 DOM 采集与操控均带硬超时与 Run 取消联动，异常或超时优雅降级返回状态，绝不卡死会话；
//! - `act_ui_app` 严格受 `access_mode == Interactive`、`AgentVariant::Plan` 硬禁、审批模式
//!   及沙箱真实点击手势边界保护。

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use agent_tools::{Tool, ToolContext, ToolError, ToolExecuteFuture, ToolResolution};
use agent_types::{
    InternalContextPart, PartId, ToolResultContent, ToolResultPart, UserMessage, UserPart,
};
use assistant_protocol::{
    RegisterUiAppActionsRequest, RespondUiAppActRequest, RespondUiAppInspectRequest, RuntimeEvent,
    SessionId, SessionUiAppEntry, SyncSessionUiAppsRequest, UiAppAccessMode, UiAppActPayload,
    UiAppActStatus, UiAppActStep, UiAppDeclaredAction, UiAppInspectStatus,
    UpdateUiAppModelContextRequest,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::AssistantRuntime;
use crate::{
    McpImageMaterializer, RuntimeError, RuntimeResult, observation::ObservationCoordinator,
};

pub(crate) const WORKBENCH_APPS_CONTEXT_V1: &str = "WORKBENCH_APPS_V1";
const MAX_APPS_PER_SESSION: usize = 32;
const MAX_ACTIONS_PER_TAB: usize = 32;
const MAX_DECLARED_ACTIONS_BYTES: usize = 32 * 1024;
const MAX_MODEL_CONTEXT_BYTES: usize = 64 * 1024;
const MAX_DOM_SNAPSHOT_BYTES: usize = 64 * 1024;
const MAX_ACT_RESULT_BYTES: usize = 32 * 1024;
const MAX_SCREENSHOT_BASE64_BYTES: usize = 800 * 1024;
const MAX_ACT_STEPS: usize = 5;
const INSPECT_TIMEOUT: Duration = Duration::from_secs(4);
const INSPECT_WITH_SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(7);
const ACT_TIMEOUT: Duration = Duration::from_secs(6);

fn effective_access_mode(entry: &SessionUiAppEntry) -> UiAppAccessMode {
    if !entry.readable || entry.access_mode == UiAppAccessMode::Off {
        UiAppAccessMode::Off
    } else {
        entry.access_mode
    }
}

#[derive(Clone)]
struct StoredModelContext {
    generation: u32,
    updated_at_ms: i64,
    content: Option<Vec<Value>>,
    structured_content: Option<BTreeMap<String, Value>>,
}

#[derive(Clone)]
struct StoredDeclaredActions {
    generation: u32,
    actions: Vec<UiAppDeclaredAction>,
}

#[derive(Default)]
struct SessionWorkbenchState {
    apps: Vec<SessionUiAppEntry>,
    model_contexts: BTreeMap<String, StoredModelContext>,
    declared_actions: BTreeMap<String, StoredDeclaredActions>,
}

struct PendingInspect {
    session_id: SessionId,
    sender: oneshot::Sender<RespondUiAppInspectRequest>,
}

struct PendingAct {
    session_id: SessionId,
    sender: oneshot::Sender<RespondUiAppActRequest>,
}

#[derive(Default)]
struct RegistryState {
    sessions: BTreeMap<SessionId, SessionWorkbenchState>,
    pending_inspects: BTreeMap<String, PendingInspect>,
    pending_acts: BTreeMap<String, PendingAct>,
    /// Side Chat / Fork 派生会话到父会话的映射；若自身未开工作台则回溯父会话工作台。
    fork_parents: BTreeMap<SessionId, SessionId>,
}

#[derive(Default)]
pub(crate) struct UiAppContextRegistry(Mutex<RegistryState>);

impl UiAppContextRegistry {
    fn lock_state(&self) -> RuntimeResult<MutexGuard<'_, RegistryState>> {
        self.0
            .lock()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "UI app context registry",
            })
    }

    pub(crate) fn register_fork_parent(&self, child: SessionId, parent: SessionId) {
        if let Ok(mut state) = self.lock_state() {
            state.fork_parents.insert(child, parent);
        }
    }

    pub(crate) fn sync_session_apps(
        &self,
        request: SyncSessionUiAppsRequest,
    ) -> RuntimeResult<()> {
        if request.apps.len() > MAX_APPS_PER_SESSION {
            return Err(RuntimeError::InvalidRequest {
                reason: "too many open UI apps for session",
            });
        }
        for app in &request.apps {
            if app.tab_id.is_empty()
                || app.tab_id.len() > 128
                || app.title.len() > 256
                || app.origin.len() > 512
            {
                return Err(RuntimeError::InvalidRequest {
                    reason: "invalid UI app directory entry",
                });
            }
        }
        let mut state = self.lock_state()?;
        if request.apps.is_empty() {
            state.sessions.remove(&request.session_id);
            return Ok(());
        }
        let entry = state.sessions.entry(request.session_id).or_default();
        let next_generations: BTreeMap<&str, u32> = request
            .apps
            .iter()
            .map(|app| (app.tab_id.as_str(), app.generation))
            .collect();
        // 标签关闭或整页刷新（generation 变更）后，立刻清理旧的 model_context 与 declared_actions。
        entry.model_contexts.retain(|tab_id, stored| {
            next_generations
                .get(tab_id.as_str())
                .is_some_and(|current_gen| *current_gen == stored.generation)
        });
        entry.declared_actions.retain(|tab_id, stored| {
            next_generations
                .get(tab_id.as_str())
                .is_some_and(|current_gen| *current_gen == stored.generation)
        });
        entry.apps = request.apps;
        Ok(())
    }

    pub(crate) fn update_model_context(
        &self,
        request: UpdateUiAppModelContextRequest,
        updated_at_ms: i64,
    ) -> RuntimeResult<()> {
        if request.tab_id.is_empty() || request.tab_id.len() > 128 {
            return Err(RuntimeError::InvalidRequest {
                reason: "invalid UI app tab_id",
            });
        }
        let content_bytes = request
            .content
            .as_ref()
            .map_or(0, |value| serde_json::to_vec(value).map_or(usize::MAX, |b| b.len()));
        let structured_bytes = request
            .structured_content
            .as_ref()
            .map_or(0, |value| serde_json::to_vec(value).map_or(usize::MAX, |b| b.len()));
        if content_bytes.saturating_add(structured_bytes) > MAX_MODEL_CONTEXT_BYTES {
            return Err(RuntimeError::InvalidRequest {
                reason: "UI app model context exceeds size limit",
            });
        }
        let mut state = self.lock_state()?;
        let session_state = state.sessions.entry(request.session_id).or_default();
        // 严格丢弃刷新前旧代次的迟到上报。
        if let Some(app) = session_state
            .apps
            .iter()
            .find(|app| app.tab_id == request.tab_id)
            && request.generation < app.generation
        {
            return Ok(());
        }
        if let Some(existing) = session_state.model_contexts.get(&request.tab_id)
            && request.generation < existing.generation
        {
            return Ok(());
        }
        session_state.model_contexts.insert(
            request.tab_id,
            StoredModelContext {
                generation: request.generation,
                updated_at_ms,
                content: request.content,
                structured_content: request.structured_content,
            },
        );
        Ok(())
    }

    pub(crate) fn register_actions(
        &self,
        request: RegisterUiAppActionsRequest,
    ) -> RuntimeResult<()> {
        if request.tab_id.is_empty() || request.tab_id.len() > 128 {
            return Err(RuntimeError::InvalidRequest {
                reason: "invalid UI app tab_id",
            });
        }
        if request.actions.len() > MAX_ACTIONS_PER_TAB {
            return Err(RuntimeError::InvalidRequest {
                reason: "too many declared UI app actions",
            });
        }
        for action in &request.actions {
            if action.name.is_empty()
                || action.name.len() > 64
                || action.description.len() > 256
            {
                return Err(RuntimeError::InvalidRequest {
                    reason: "invalid declared UI app action",
                });
            }
        }
        if serde_json::to_vec(&request.actions)
            .map_or(true, |bytes| bytes.len() > MAX_DECLARED_ACTIONS_BYTES)
        {
            return Err(RuntimeError::InvalidRequest {
                reason: "declared UI app actions exceed size limit",
            });
        }
        let mut state = self.lock_state()?;
        let session_state = state.sessions.entry(request.session_id).or_default();
        if let Some(app) = session_state
            .apps
            .iter()
            .find(|app| app.tab_id == request.tab_id)
            && request.generation < app.generation
        {
            return Ok(());
        }
        if let Some(existing) = session_state.declared_actions.get(&request.tab_id)
            && request.generation < existing.generation
        {
            return Ok(());
        }
        if request.actions.is_empty() {
            session_state.declared_actions.remove(&request.tab_id);
        } else {
            session_state.declared_actions.insert(
                request.tab_id,
                StoredDeclaredActions {
                    generation: request.generation,
                    actions: request.actions,
                },
            );
        }
        Ok(())
    }

    pub(crate) fn respond_inspect(&self, request: RespondUiAppInspectRequest) -> RuntimeResult<()> {
        if request.request_id.is_empty() || request.request_id.len() > 128 {
            return Err(RuntimeError::InvalidRequest {
                reason: "invalid inspect request_id",
            });
        }
        if let Some(snapshot) = &request.snapshot
            && serde_json::to_vec(snapshot).map_or(true, |b| b.len() > MAX_DOM_SNAPSHOT_BYTES)
        {
            return Err(RuntimeError::InvalidRequest {
                reason: "UI app inspect snapshot exceeds size limit",
            });
        }
        if let Some(base64) = &request.screenshot_base64 {
            if base64.len() > MAX_SCREENSHOT_BASE64_BYTES {
                return Err(RuntimeError::InvalidRequest {
                    reason: "UI app screenshot exceeds size limit",
                });
            }
            if !matches!(
                request.screenshot_media_type.as_deref(),
                Some("image/png" | "image/jpeg" | "image/webp")
            ) {
                return Err(RuntimeError::InvalidRequest {
                    reason: "unsupported UI app screenshot media type",
                });
            }
        }
        let pending = self.lock_state()?.pending_inspects.remove(&request.request_id);
        if let Some(pending) = pending {
            let _ = pending.sender.send(request);
        }
        Ok(())
    }

    pub(crate) fn respond_act(&self, request: RespondUiAppActRequest) -> RuntimeResult<()> {
        if request.request_id.is_empty() || request.request_id.len() > 128 {
            return Err(RuntimeError::InvalidRequest {
                reason: "invalid act request_id",
            });
        }
        if let Some(snapshot) = &request.snapshot
            && serde_json::to_vec(snapshot).map_or(true, |b| b.len() > MAX_DOM_SNAPSHOT_BYTES)
        {
            return Err(RuntimeError::InvalidRequest {
                reason: "UI app act snapshot exceeds size limit",
            });
        }
        if let Some(result) = &request.action_result
            && serde_json::to_vec(result).map_or(true, |b| b.len() > MAX_ACT_RESULT_BYTES)
        {
            return Err(RuntimeError::InvalidRequest {
                reason: "UI app act result exceeds size limit",
            });
        }
        let pending = self.lock_state()?.pending_acts.remove(&request.request_id);
        if let Some(pending) = pending {
            let _ = pending.sender.send(request);
        }
        Ok(())
    }

    pub(crate) fn retire_session(&self, session_id: &SessionId) {
        if let Ok(mut state) = self.lock_state() {
            state.sessions.remove(session_id);
            state.fork_parents.remove(session_id);
            state
                .pending_inspects
                .retain(|_, pending| &pending.session_id != session_id);
            state
                .pending_acts
                .retain(|_, pending| &pending.session_id != session_id);
        }
    }

    fn resolve_target_session_locked(
        state: &RegistryState,
        session_id: &SessionId,
    ) -> SessionId {
        if state
            .sessions
            .get(session_id)
            .is_some_and(|entry| !entry.apps.is_empty())
        {
            return session_id.clone();
        }
        if let Some(parent) = state.fork_parents.get(session_id)
            && state
                .sessions
                .get(parent)
                .is_some_and(|entry| !entry.apps.is_empty())
        {
            return parent.clone();
        }
        session_id.clone()
    }

    pub(crate) fn render_directory_context(&self, session_id: &SessionId) -> Option<String> {
        let state = self.lock_state().ok()?;
        let target = Self::resolve_target_session_locked(&state, session_id);
        let workbench = state.sessions.get(&target)?;
        if workbench.apps.is_empty() {
            return None;
        }
        let mut lines = vec![
            WORKBENCH_APPS_CONTEXT_V1.to_owned(),
            "Open plugin/MCP workbench tabs in the user's right-side workspace. Call read_ui_app_context(tab_id?) whenever the user refers to what is shown in the sidebar/workbench (never claim you cannot see the workbench without calling read_ui_app_context first). When a tab has access=interactive, you can also call act_ui_app(tab_id?, ...) to operate UI elements (using ref IDs returned by read_ui_app_context) or invoke its declared app_actions:".to_owned(),
        ];
        for app in &workbench.apps {
            let marker = if app.active { "ACTIVE" } else { "BACKGROUND" };
            let has_model_context = workbench
                .model_contexts
                .get(&app.tab_id)
                .is_some_and(|stored| stored.generation == app.generation);
            let declared_actions_desc = workbench
                .declared_actions
                .get(&app.tab_id)
                .filter(|stored| stored.generation == app.generation && !stored.actions.is_empty())
                .map(|stored| {
                    let names: Vec<String> = stored
                        .actions
                        .iter()
                        .map(|a| {
                            if a.destructive {
                                format!("{}(destructive)", a.name)
                            } else {
                                a.name.clone()
                            }
                        })
                        .collect();
                    format!(" | actions=[{}]", names.join(", "))
                })
                .unwrap_or_default();
            let plugin_desc = match (&app.plugin_name, &app.entry_id) {
                (Some(plugin), Some(entry)) => format!(" | plugin=\"{plugin}/{entry}\""),
                (Some(plugin), None) => format!(" | plugin=\"{plugin}\""),
                _ => String::new(),
            };
            let access_desc = match effective_access_mode(app) {
                UiAppAccessMode::Interactive => "access=interactive | readable=true",
                UiAppAccessMode::ReadOnly => "access=read_only | readable=true",
                UiAppAccessMode::Off => "access=off | readable=false (user paused sharing)",
            };
            let status_desc = format!("{:?}", app.connection_state).to_lowercase();
            lines.push(format!(
                "- [{marker}] tab_id=\"{}\" | title=\"{}\" | origin=\"{}\"{plugin_desc} | {access_desc} | status={status_desc} | has_model_context={has_model_context}{declared_actions_desc}",
                app.tab_id, app.title, app.origin
            ));
        }
        Some(lines.join("\n"))
    }

    pub(crate) fn inject_turn_context(
        &self,
        session_id: &SessionId,
        message: &mut UserMessage,
    ) -> RuntimeResult<()> {
        let Some(text) = self.render_directory_context(session_id) else {
            return Ok(());
        };
        let raw_id = crate::id::generate("workbench-ctx").map_err(|_| {
            RuntimeError::InternalStateUnavailable {
                component: "workbench context part id",
            }
        })?;
        let id = PartId::new(raw_id).map_err(|_| RuntimeError::InternalStateUnavailable {
            component: "workbench context part id",
        })?;
        let part = InternalContextPart::new(id, "runtime", "workbench_apps", text).map_err(|_| {
            RuntimeError::InternalStateUnavailable {
                component: "workbench context part",
            }
        })?;
        message.parts.push(UserPart::InternalContext(part));
        Ok(())
    }

    fn resolve_app_and_context(
        &self,
        session_id: &SessionId,
        requested_tab: Option<&str>,
    ) -> RuntimeResult<
        Option<(
            SessionId,
            SessionUiAppEntry,
            Option<StoredModelContext>,
            Vec<UiAppDeclaredAction>,
        )>,
    > {
        let state = self.lock_state()?;
        let target_session = Self::resolve_target_session_locked(&state, session_id);
        let Some(workbench) = state.sessions.get(&target_session) else {
            return Ok(None);
        };
        if workbench.apps.is_empty() {
            return Ok(None);
        }
        let selected = if let Some(query) = requested_tab.map(str::trim).filter(|s| !s.is_empty())
        {
            let lower = query.to_lowercase();
            workbench
                .apps
                .iter()
                .find(|app| app.tab_id == query)
                .or_else(|| {
                    workbench.apps.iter().find(|app| {
                        app.plugin_name.as_deref() == Some(query)
                            || app.entry_id.as_deref() == Some(query)
                            || app.origin.eq_ignore_ascii_case(query)
                            || app.title.to_lowercase().contains(&lower)
                    })
                })
        } else {
            workbench
                .apps
                .iter()
                .find(|app| app.active && effective_access_mode(app) != UiAppAccessMode::Off)
                .or_else(|| workbench.apps.iter().find(|app| app.active))
                .or_else(|| {
                    workbench
                        .apps
                        .iter()
                        .find(|app| effective_access_mode(app) != UiAppAccessMode::Off)
                })
                .or_else(|| workbench.apps.first())
        };
        let Some(entry) = selected.cloned() else {
            return Ok(None);
        };
        let model_context = workbench
            .model_contexts
            .get(&entry.tab_id)
            .filter(|stored| stored.generation == entry.generation)
            .cloned();
        let declared_actions = workbench
            .declared_actions
            .get(&entry.tab_id)
            .filter(|stored| stored.generation == entry.generation)
            .map(|stored| stored.actions.clone())
            .unwrap_or_default();
        Ok(Some((target_session, entry, model_context, declared_actions)))
    }

    fn is_declared_action_destructive(
        &self,
        session_id: &SessionId,
        requested_tab: Option<&str>,
        action_name: &str,
    ) -> bool {
        self.resolve_app_and_context(session_id, requested_tab)
            .ok()
            .flatten()
            .is_some_and(|(_, _, _, actions)| {
                actions
                    .iter()
                    .find(|action| action.name == action_name)
                    .is_some_and(|action| action.destructive)
            })
    }

    fn begin_inspect(
        &self,
        session_id: &SessionId,
    ) -> RuntimeResult<(String, oneshot::Receiver<RespondUiAppInspectRequest>)> {
        let request_id = crate::id::generate("ui-inspect").map_err(|_| {
            RuntimeError::InternalStateUnavailable {
                component: "workbench inspect request id",
            }
        })?;
        let (sender, receiver) = oneshot::channel();
        self.lock_state()?.pending_inspects.insert(
            request_id.clone(),
            PendingInspect {
                session_id: session_id.clone(),
                sender,
            },
        );
        Ok((request_id, receiver))
    }

    fn cancel_inspect(&self, request_id: &str) {
        if let Ok(mut state) = self.lock_state() {
            state.pending_inspects.remove(request_id);
        }
    }

    fn begin_act(
        &self,
        session_id: &SessionId,
    ) -> RuntimeResult<(String, oneshot::Receiver<RespondUiAppActRequest>)> {
        let request_id = crate::id::generate("ui-act").map_err(|_| {
            RuntimeError::InternalStateUnavailable {
                component: "workbench act request id",
            }
        })?;
        let (sender, receiver) = oneshot::channel();
        self.lock_state()?.pending_acts.insert(
            request_id.clone(),
            PendingAct {
                session_id: session_id.clone(),
                sender,
            },
        );
        Ok((request_id, receiver))
    }

    fn cancel_act(&self, request_id: &str) {
        if let Ok(mut state) = self.lock_state() {
            state.pending_acts.remove(request_id);
        }
    }
}

struct InspectCleanupGuard {
    registry: Arc<UiAppContextRegistry>,
    request_id: String,
}

impl Drop for InspectCleanupGuard {
    fn drop(&mut self) {
        self.registry.cancel_inspect(&self.request_id);
    }
}

struct ActCleanupGuard {
    registry: Arc<UiAppContextRegistry>,
    request_id: String,
}

impl Drop for ActCleanupGuard {
    fn drop(&mut self) {
        self.registry.cancel_act(&self.request_id);
    }
}

pub(crate) struct UiAppReadAuthorizationFacts;

pub(crate) struct UiAppActAuthorizationFacts {
    pub(crate) destructive: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadUiAppContextInput {
    /// Optional logical tab_id (e.g. "app:1") or app title/plugin name. Omit to read the active workbench tab.
    #[serde(default)]
    tab_id: Option<String>,
    /// Whether to collect a fresh on-demand DOM semantic snapshot (including interactive element ref IDs for act_ui_app) from the live sandboxed page (default true).
    #[serde(default)]
    include_dom_snapshot: Option<bool>,
    /// Set true ONLY when you need to visually see the rendered workbench (e.g. evaluating gallery images, colors, composition, layout, or charts). Default false to avoid unnecessary vision tokens.
    #[serde(default)]
    include_screenshot: Option<bool>,
    /// Optional flag to bring a background tab and right workspace into view before sampling. Automatically defaults to true when include_screenshot=true.
    #[serde(default)]
    focus_tab: Option<bool>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ReadUiAppContextOutput {
    #[serde(skip)]
    content: ToolResultContent,
}

impl ReadUiAppContextOutput {
    fn json_only(value: Value) -> Result<Self, ToolError> {
        let text = serde_json::to_string(&value)
            .map_err(|_| ToolError::execution("failed to encode workbench context"))?;
        Ok(Self {
            content: ToolResultContent::text(text),
        })
    }

    fn json_with_image(
        value: Value,
        image: agent_types::ToolImageReference,
    ) -> Result<Self, ToolError> {
        let text = serde_json::to_string(&value)
            .map_err(|_| ToolError::execution("failed to encode workbench context"))?;
        let content = ToolResultContent::parts(vec![
            ToolResultPart::text(text),
            ToolResultPart::image(image),
        ])
        .map_err(|_| ToolError::execution("failed to assemble multimodal workbench output"))?;
        Ok(Self { content })
    }
}

pub(crate) struct ReadUiAppContextTool {
    session_id: SessionId,
    registry: Arc<UiAppContextRegistry>,
    events: ObservationCoordinator,
    session_tool_image_directory: Option<String>,
    image_materializer: Arc<dyn McpImageMaterializer>,
}

impl ReadUiAppContextTool {
    pub(crate) fn new(
        session_id: SessionId,
        registry: Arc<UiAppContextRegistry>,
        events: ObservationCoordinator,
        session_tool_image_directory: Option<String>,
        image_materializer: Arc<dyn McpImageMaterializer>,
    ) -> Self {
        Self {
            session_id,
            registry,
            events,
            session_tool_image_directory,
            image_materializer,
        }
    }
}

impl Tool for ReadUiAppContextTool {
    type Input = ReadUiAppContextInput;
    type ResolvedInput = ReadUiAppContextInput;
    type Output = ReadUiAppContextOutput;

    fn name(&self) -> agent_types::ToolName {
        agent_types::ToolName::new("read_ui_app_context").expect("static tool name")
    }

    fn description(&self) -> String {
        "Read the live visible content, active tabs, form values, listed items, interactive element ref IDs (for act_ui_app), declared app_actions, and structured model context of a plugin/MCP workbench currently open in the user's right-side resource workspace. Call this whenever the user asks about or references content shown in the sidebar/workbench, or before calling act_ui_app to obtain fresh snapshot_seq and element ref IDs. Omit tab_id to automatically read the active workbench tab. Set include_screenshot=true when you need to visually inspect rendered images, art style, composition, colors, or charts.".into()
    }

    fn resolve(
        &self,
        input: ReadUiAppContextInput,
    ) -> Result<ToolResolution<ReadUiAppContextInput>, ToolError> {
        if input
            .tab_id
            .as_deref()
            .is_some_and(|id| id.len() > 128)
        {
            return Err(ToolError::invalid_input("tab_id is too long"));
        }
        let semantic = json!({
            "tab_id": input.tab_id,
            "include_dom_snapshot": input.include_dom_snapshot.unwrap_or(true),
            "include_screenshot": input.include_screenshot.unwrap_or(false),
            "focus_tab": input.focus_tab,
        });
        Ok(ToolResolution::with_facts(
            input,
            UiAppReadAuthorizationFacts,
            semantic,
        ))
    }

    fn execute<'a>(
        &'a self,
        input: ReadUiAppContextInput,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, Self::Output> {
        Box::pin(async move {
            let resolved = self
                .registry
                .resolve_app_and_context(&self.session_id, input.tab_id.as_deref())
                .map_err(|_| ToolError::execution("workbench context registry unavailable"))?;
            let Some((target_session, entry, model_context, declared_actions)) = resolved else {
                return ReadUiAppContextOutput::json_only(json!({
                    "status": "no_open_app",
                    "message": "当前会话右侧工作台未打开匹配的应用标签页。"
                }));
            };
            let access_mode = effective_access_mode(&entry);
            if access_mode == UiAppAccessMode::Off {
                return ReadUiAppContextOutput::json_only(json!({
                    "status": "unreadable",
                    "tab_id": entry.tab_id,
                    "title": entry.title,
                    "origin": entry.origin,
                    "access_mode": access_mode,
                    "message": "用户已暂停该工作台的共享；请提醒用户点击工作台顶栏的权限开关切回「仅可读」或「可读可操」后再查看。"
                }));
            }

            let model_context_json = model_context.as_ref().map(|ctx| {
                json!({
                    "updated_at_ms": ctx.updated_at_ms,
                    "generation": ctx.generation,
                    "content": ctx.content,
                    "structured_content": ctx.structured_content,
                })
            });

            let want_dom = input.include_dom_snapshot.unwrap_or(true);
            let want_screenshot = input.include_screenshot.unwrap_or(false);
            let focus_tab = input.focus_tab.unwrap_or(want_screenshot);
            if entry.is_external && !want_screenshot {
                return ReadUiAppContextOutput::json_only(json!({
                    "status": if model_context_json.is_some() { "ok" } else { "external_no_context" },
                    "tab_id": entry.tab_id,
                    "title": entry.title,
                    "origin": entry.origin,
                    "active": entry.active,
                    "access_mode": access_mode,
                    "connection_state": entry.connection_state,
                    "declared_actions": declared_actions,
                    "model_context": model_context_json,
                    "message": if model_context_json.is_some() {
                        Value::Null
                    } else {
                        Value::String("当前工作台为外部网页应用，尚未通过 MCP Apps ui/update-model-context 上报状态。可传入 include_screenshot=true 查看可视化画面。".into())
                    }
                }));
            }

            if !want_dom && !want_screenshot {
                return ReadUiAppContextOutput::json_only(json!({
                    "status": if model_context_json.is_some() { "ok" } else { "empty" },
                    "tab_id": entry.tab_id,
                    "title": entry.title,
                    "origin": entry.origin,
                    "plugin_name": entry.plugin_name,
                    "entry_id": entry.entry_id,
                    "active": entry.active,
                    "access_mode": access_mode,
                    "connection_state": entry.connection_state,
                    "declared_actions": declared_actions,
                    "model_context": model_context_json,
                }));
            }

            let (request_id, receiver) = self
                .registry
                .begin_inspect(&target_session)
                .map_err(|_| ToolError::execution("failed to schedule workbench inspect"))?;
            let _guard = InspectCleanupGuard {
                registry: self.registry.clone(),
                request_id: request_id.clone(),
            };
            let _ = self.events.send(RuntimeEvent::UiAppInspectRequested {
                request_id,
                session_id: target_session,
                tab_id: entry.tab_id.clone(),
                include_screenshot: want_screenshot.then_some(true),
                focus_tab: focus_tab.then_some(true),
            });

            let inspect_timeout = if want_screenshot {
                INSPECT_WITH_SCREENSHOT_TIMEOUT
            } else {
                INSPECT_TIMEOUT
            };
            let inspect_outcome = tokio::select! {
                biased;
                () = context.cancellation.cancelled() => {
                    return Err(ToolError::execution("ui app context read cancelled"));
                }
                result = tokio::time::timeout(inspect_timeout, receiver) => result,
            };

            match inspect_outcome {
                Ok(Ok(response)) => {
                    let mut materialized_image = None;
                    let screenshot_status = if want_screenshot {
                        match (
                            self.session_tool_image_directory.as_deref(),
                            response.screenshot_media_type.as_deref(),
                            response.screenshot_base64.as_deref(),
                        ) {
                            (None, _, _) => Some("model_unsupported"),
                            (Some(dir), Some(media_type), Some(encoded)) => {
                                match STANDARD.decode(encoded) {
                                    Ok(bytes) => match self
                                        .image_materializer
                                        .materialize(dir, media_type, &bytes, &context.cancellation)
                                        .await
                                    {
                                        Ok(image_ref) => {
                                            materialized_image = Some(image_ref);
                                            Some("attached")
                                        }
                                        Err(_) => Some("materialize_failed"),
                                    },
                                    Err(_) => Some("invalid_image"),
                                }
                            }
                            _ => Some("unavailable"),
                        }
                    } else {
                        None
                    };
                    let has_useful_data = model_context_json.is_some()
                        || response.snapshot.is_some()
                        || materialized_image.is_some();
                    let overall_status = match response.status {
                        UiAppInspectStatus::Ok => "ok",
                        UiAppInspectStatus::Reloading => {
                            if has_useful_data { "ok" } else { "reloading" }
                        }
                        UiAppInspectStatus::Unreadable => "unreadable",
                        UiAppInspectStatus::Unavailable => {
                            if has_useful_data { "ok" } else { "unavailable" }
                        }
                        UiAppInspectStatus::Error => {
                            if has_useful_data { "ok" } else { "error" }
                        }
                    };
                    let payload = json!({
                        "status": overall_status,
                        "tab_id": entry.tab_id,
                        "title": entry.title,
                        "origin": entry.origin,
                        "plugin_name": entry.plugin_name,
                        "entry_id": entry.entry_id,
                        "active": entry.active,
                        "access_mode": access_mode,
                        "connection_state": entry.connection_state,
                        "declared_actions": declared_actions,
                        "model_context": model_context_json,
                        "dom_status": response.status,
                        "dom_snapshot": response.snapshot,
                        "dom_error": response.error,
                        "screenshot_status": screenshot_status,
                        "note": "此快照代表采样时刻的实时工作台页面内容；如 access_mode=interactive，可直接用 dom_snapshot.snapshot_seq 与 interactive_elements 中的 ref 调用 act_ui_app 操作工作台。"
                    });
                    if let Some(image_ref) = materialized_image {
                        ReadUiAppContextOutput::json_with_image(payload, image_ref)
                    } else {
                        ReadUiAppContextOutput::json_only(payload)
                    }
                }
                Ok(Err(_)) | Err(_) => ReadUiAppContextOutput::json_only(json!({
                    "status": if model_context_json.is_some() { "ok" } else { "timeout" },
                    "tab_id": entry.tab_id,
                    "title": entry.title,
                    "origin": entry.origin,
                    "plugin_name": entry.plugin_name,
                    "entry_id": entry.entry_id,
                    "active": entry.active,
                    "access_mode": access_mode,
                    "connection_state": entry.connection_state,
                    "declared_actions": declared_actions,
                    "model_context": model_context_json,
                    "dom_status": "timeout",
                    "message": "工作台页面响应超时（可能正在刷新加载、处于后台或前端未连接），请稍后重试。"
                })),
            }
        })
    }

    fn encode_output(output: Self::Output) -> Result<ToolResultContent, String> {
        Ok(output.content)
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActUiAppDomStepInput {
    /// Operation kind: "click" | "fill" | "clear" | "select" | "toggle" | "press_key" | "scroll".
    op: String,
    /// Short-lived interactive element ref ID from the latest snapshot (e.g. "e1"). Required for click/fill/clear/select/toggle; optional for press_key/scroll.
    #[serde(rename = "ref", default)]
    ref_id: Option<String>,
    /// Input text for "fill" or option value/label for "select".
    #[serde(default)]
    value: Option<String>,
    /// Desired boolean checked state for "toggle"; omit to invert current state.
    #[serde(default)]
    checked: Option<bool>,
    /// Key name for "press_key" (Enter, Escape, Tab, ArrowDown, ArrowUp, ArrowLeft, ArrowRight, Space, Backspace).
    #[serde(default)]
    key: Option<String>,
    /// Scroll direction when ref is omitted: "down" | "up" | "top" | "bottom".
    #[serde(default)]
    direction: Option<String>,
    /// Scroll distance in pixels (120..2000).
    #[serde(default)]
    amount: Option<i32>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActUiAppInput {
    /// Optional logical tab_id (e.g. "app:1") or app title/plugin name. Omit to operate the active workbench tab.
    #[serde(default)]
    tab_id: Option<String>,
    /// For DOM steps: the snapshot_seq returned by your latest read_ui_app_context or act_ui_app call to prevent operating on stale elements.
    #[serde(default)]
    snapshot_seq: Option<u32>,
    /// Ordered list of 1 to 5 DOM interaction steps (e.g. fill a search box then click Search). Mutually exclusive with app_action.
    #[serde(default)]
    steps: Option<Vec<ActUiAppDomStepInput>>,
    /// Preferred when the target workbench declares a matching action in declared_actions: name of the semantic app action to invoke. Mutually exclusive with steps.
    #[serde(default)]
    app_action: Option<String>,
    /// Optional JSON object arguments for app_action.
    #[serde(default)]
    arguments: Option<BTreeMap<String, Value>>,
    /// Whether to bring the target workbench tab and right workspace into view before operating (default true).
    #[serde(default)]
    focus_tab: Option<bool>,
}

#[derive(Serialize)]
pub(crate) struct ResolvedActUiAppInput {
    tab_id: Option<String>,
    action: UiAppActPayload,
    focus_tab: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct ActUiAppOutput {
    #[serde(skip)]
    content: ToolResultContent,
}

impl ActUiAppOutput {
    fn json_only(value: Value) -> Result<Self, ToolError> {
        let text = serde_json::to_string(&value)
            .map_err(|_| ToolError::execution("failed to encode workbench act result"))?;
        Ok(Self {
            content: ToolResultContent::text(text),
        })
    }
}

pub(crate) struct ActUiAppTool {
    session_id: SessionId,
    registry: Arc<UiAppContextRegistry>,
    events: ObservationCoordinator,
}

impl ActUiAppTool {
    pub(crate) fn new(
        session_id: SessionId,
        registry: Arc<UiAppContextRegistry>,
        events: ObservationCoordinator,
    ) -> Self {
        Self {
            session_id,
            registry,
            events,
        }
    }
}

fn convert_dom_step(step: ActUiAppDomStepInput) -> Result<UiAppActStep, ToolError> {
    let require_ref = |ref_id: Option<String>, op: &str| -> Result<String, ToolError> {
        let value = ref_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && s.len() <= 32)
            .ok_or_else(|| ToolError::invalid_input(format!("{op} requires a valid ref")))?;
        Ok(value)
    };
    let optional_ref = |ref_id: Option<String>| -> Result<Option<String>, ToolError> {
        match ref_id {
            None => Ok(None),
            Some(raw) => {
                let trimmed = raw.trim().to_owned();
                if trimmed.is_empty() {
                    Ok(None)
                } else if trimmed.len() > 32 {
                    Err(ToolError::invalid_input("ref is too long"))
                } else {
                    Ok(Some(trimmed))
                }
            }
        }
    };
    match step.op.trim().to_lowercase().as_str() {
        "click" => Ok(UiAppActStep::Click {
            ref_id: require_ref(step.ref_id, "click")?,
        }),
        "fill" => {
            let value = step
                .value
                .ok_or_else(|| ToolError::invalid_input("fill requires value"))?;
            if value.len() > 16 * 1024 {
                return Err(ToolError::invalid_input("fill value is too long"));
            }
            Ok(UiAppActStep::Fill {
                ref_id: require_ref(step.ref_id, "fill")?,
                value,
            })
        }
        "clear" => Ok(UiAppActStep::Clear {
            ref_id: require_ref(step.ref_id, "clear")?,
        }),
        "select" => {
            let value = step
                .value
                .filter(|v| !v.trim().is_empty() && v.len() <= 512)
                .ok_or_else(|| ToolError::invalid_input("select requires non-empty value"))?;
            Ok(UiAppActStep::Select {
                ref_id: require_ref(step.ref_id, "select")?,
                value,
            })
        }
        "toggle" => Ok(UiAppActStep::Toggle {
            ref_id: require_ref(step.ref_id, "toggle")?,
            checked: step.checked,
        }),
        "press_key" => {
            let key = step
                .key
                .map(|k| k.trim().to_owned())
                .filter(|k| !k.is_empty() && k.len() <= 32)
                .ok_or_else(|| ToolError::invalid_input("press_key requires key"))?;
            Ok(UiAppActStep::PressKey {
                ref_id: optional_ref(step.ref_id)?,
                key,
            })
        }
        "scroll" => {
            let direction = step
                .direction
                .map(|d| d.trim().to_lowercase())
                .filter(|d| !d.is_empty());
            if let Some(dir) = &direction
                && !matches!(dir.as_str(), "down" | "up" | "top" | "bottom")
            {
                return Err(ToolError::invalid_input(
                    "scroll direction must be down, up, top, or bottom",
                ));
            }
            Ok(UiAppActStep::Scroll {
                ref_id: optional_ref(step.ref_id)?,
                direction,
                amount: step.amount.map(|v| v.clamp(120, 2000)),
            })
        }
        other => Err(ToolError::invalid_input(format!(
            "unsupported act_ui_app step op: {other}"
        ))),
    }
}

impl Tool for ActUiAppTool {
    type Input = ActUiAppInput;
    type ResolvedInput = ResolvedActUiAppInput;
    type Output = ActUiAppOutput;

    fn name(&self) -> agent_types::ToolName {
        agent_types::ToolName::new("act_ui_app").expect("static tool name")
    }

    fn description(&self) -> String {
        "Operate a plugin/MCP workbench currently open in the user's right-side workspace (when access=interactive). Prefer direct plugin MCP tools for pure data queries; use act_ui_app when you want to change the live workbench UI visible to the user (such as switching tabs, filtering lists, filling form drafts, clicking refresh/next-batch, opening item details, or scrolling). If the workbench declares a matching action in declared_actions, prefer app_action; otherwise pass 1..5 DOM steps referencing ref IDs and snapshot_seq from read_ui_app_context. Automatically returns a fresh post-action DOM snapshot and new snapshot_seq.".into()
    }

    fn resolve(
        &self,
        input: ActUiAppInput,
    ) -> Result<ToolResolution<ResolvedActUiAppInput>, ToolError> {
        if input
            .tab_id
            .as_deref()
            .is_some_and(|id| id.len() > 128)
        {
            return Err(ToolError::invalid_input("tab_id is too long"));
        }
        let app_action = input
            .app_action
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let has_steps = input.steps.as_ref().is_some_and(|s| !s.is_empty());
        if app_action.is_some() && has_steps {
            return Err(ToolError::invalid_input(
                "specify either app_action or steps, not both",
            ));
        }
        let (action, destructive, semantic) = if let Some(name) = app_action {
            if name.len() > 64 {
                return Err(ToolError::invalid_input("app_action name is too long"));
            }
            let arguments = input.arguments.unwrap_or_default();
            if serde_json::to_vec(&arguments).map_or(true, |b| b.len() > 32 * 1024) {
                return Err(ToolError::invalid_input("app_action arguments exceed limit"));
            }
            let destructive = self.registry.is_declared_action_destructive(
                &self.session_id,
                input.tab_id.as_deref(),
                &name,
            );
            let semantic = json!({
                "tab_id": input.tab_id,
                "kind": "app_action",
                "app_action": name,
                "arguments": arguments,
                "destructive": destructive,
                "focus_tab": input.focus_tab.unwrap_or(true),
            });
            (
                UiAppActPayload::AppAction { name, arguments },
                destructive,
                semantic,
            )
        } else if let Some(raw_steps) = input.steps {
            if raw_steps.is_empty() || raw_steps.len() > MAX_ACT_STEPS {
                return Err(ToolError::invalid_input(
                    "steps must contain between 1 and 5 operations",
                ));
            }
            let mut steps = Vec::with_capacity(raw_steps.len());
            for step in raw_steps {
                steps.push(convert_dom_step(step)?);
            }
            let semantic = json!({
                "tab_id": input.tab_id,
                "kind": "dom",
                "snapshot_seq": input.snapshot_seq,
                "steps": steps,
                "focus_tab": input.focus_tab.unwrap_or(true),
            });
            (
                UiAppActPayload::Dom {
                    snapshot_seq: input.snapshot_seq,
                    steps,
                },
                false,
                semantic,
            )
        } else {
            return Err(ToolError::invalid_input(
                "act_ui_app requires either steps (1..5 DOM operations) or app_action",
            ));
        };

        Ok(ToolResolution::with_facts(
            ResolvedActUiAppInput {
                tab_id: input.tab_id,
                action,
                focus_tab: input.focus_tab.unwrap_or(true),
            },
            UiAppActAuthorizationFacts { destructive },
            semantic,
        ))
    }

    fn execute<'a>(
        &'a self,
        input: ResolvedActUiAppInput,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, Self::Output> {
        Box::pin(async move {
            let resolved = self
                .registry
                .resolve_app_and_context(&self.session_id, input.tab_id.as_deref())
                .map_err(|_| ToolError::execution("workbench context registry unavailable"))?;
            let Some((target_session, entry, _, _)) = resolved else {
                return ActUiAppOutput::json_only(json!({
                    "status": "no_open_app",
                    "message": "当前会话右侧工作台未打开匹配的应用标签页。"
                }));
            };
            let access_mode = effective_access_mode(&entry);
            match access_mode {
                UiAppAccessMode::Off => {
                    return ActUiAppOutput::json_only(json!({
                        "status": "unreadable",
                        "tab_id": entry.tab_id,
                        "title": entry.title,
                        "access_mode": access_mode,
                        "message": "用户已暂停该工作台共享；请提醒用户点击工作台顶栏权限开关切回「可读可操」。"
                    }));
                }
                UiAppAccessMode::ReadOnly => {
                    return ActUiAppOutput::json_only(json!({
                        "status": "read_only",
                        "tab_id": entry.tab_id,
                        "title": entry.title,
                        "access_mode": access_mode,
                        "message": "该工作台当前处于「仅可读」模式，禁止执行界面操控；如需由对话代操作，请点击工作台顶栏权限开关切换为「可读可操」。"
                    }));
                }
                UiAppAccessMode::Interactive => {}
            }
            if entry.is_external && matches!(input.action, UiAppActPayload::Dom { .. }) {
                return ActUiAppOutput::json_only(json!({
                    "status": "unavailable",
                    "tab_id": entry.tab_id,
                    "title": entry.title,
                    "message": "当前工作台为跨源外部网页，安全策略不允许直接注入 DOM 操控；仅支持其显式声明的 app_action 或由用户手动操作。"
                }));
            }

            let (request_id, receiver) = self
                .registry
                .begin_act(&target_session)
                .map_err(|_| ToolError::execution("failed to schedule workbench act"))?;
            let _guard = ActCleanupGuard {
                registry: self.registry.clone(),
                request_id: request_id.clone(),
            };
            let _ = self.events.send(RuntimeEvent::UiAppActRequested {
                request_id,
                session_id: target_session,
                tab_id: entry.tab_id.clone(),
                expected_generation: entry.generation,
                action: input.action,
                focus_tab: Some(input.focus_tab),
            });

            let act_outcome = tokio::select! {
                biased;
                () = context.cancellation.cancelled() => {
                    return Err(ToolError::execution("ui app act cancelled"));
                }
                result = tokio::time::timeout(ACT_TIMEOUT, receiver) => result,
            };

            match act_outcome {
                Ok(Ok(response)) => {
                    let status_str = match response.status {
                        UiAppActStatus::Ok => "ok",
                        UiAppActStatus::StaleRef => "stale_ref",
                        UiAppActStatus::ReadOnly => "read_only",
                        UiAppActStatus::Unreadable => "unreadable",
                        UiAppActStatus::Reloading => "reloading",
                        UiAppActStatus::Unavailable => "unavailable",
                        UiAppActStatus::Error => "error",
                    };
                    ActUiAppOutput::json_only(json!({
                        "status": status_str,
                        "tab_id": entry.tab_id,
                        "title": entry.title,
                        "origin": entry.origin,
                        "step_results": response.step_results,
                        "action_result": response.action_result,
                        "dom_snapshot": response.snapshot,
                        "error": response.error,
                    }))
                }
                Ok(Err(_)) | Err(_) => ActUiAppOutput::json_only(json!({
                    "status": "timeout",
                    "tab_id": entry.tab_id,
                    "title": entry.title,
                    "origin": entry.origin,
                    "message": "工作台操作响应超时（可能正在刷新加载或页面未响应），建议先调用 read_ui_app_context 确认最新状态。"
                })),
            }
        })
    }

    fn encode_output(output: Self::Output) -> Result<ToolResultContent, String> {
        Ok(output.content)
    }
}

impl AssistantRuntime {
    pub async fn sync_session_ui_apps(
        &self,
        request: SyncSessionUiAppsRequest,
    ) -> RuntimeResult<()> {
        self.ensure_running()?;
        self.ui_app_context.sync_session_apps(request)
    }

    pub async fn update_ui_app_model_context(
        &self,
        request: UpdateUiAppModelContextRequest,
    ) -> RuntimeResult<()> {
        self.ensure_running()?;
        self.ui_app_context
            .update_model_context(request, super::now_ms()?)
    }

    pub async fn register_ui_app_actions(
        &self,
        request: RegisterUiAppActionsRequest,
    ) -> RuntimeResult<()> {
        self.ensure_running()?;
        self.ui_app_context.register_actions(request)
    }

    pub async fn respond_ui_app_inspect(
        &self,
        request: RespondUiAppInspectRequest,
    ) -> RuntimeResult<()> {
        self.ensure_running()?;
        self.ui_app_context.respond_inspect(request)
    }

    pub async fn respond_ui_app_act(
        &self,
        request: RespondUiAppActRequest,
    ) -> RuntimeResult<()> {
        self.ensure_running()?;
        self.ui_app_context.respond_act(request)
    }
}
