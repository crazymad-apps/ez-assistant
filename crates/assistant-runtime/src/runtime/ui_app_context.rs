//! 工作台应用上下文注册表与主 Agent 只读读取工具（`read_ui_app_context`）。
//!
//! 职责边界：
//! - 仅在进程内存中保存每个会话打开的应用工作台轻目录与最新 `ui/update-model-context` 状态，不持久化；
//! - 目录以 `WORKBENCH_APPS_V1` 隐藏上下文附着在用户当轮输入上，不改动 System Prompt（零缓存失效）；
//! - 刷新/重连时基于逻辑 `tab_id` 路由，并严格按 `generation` 丢弃旧页面残留上报，防止串台；
//! - 按需 DOM 采集带 4 秒硬超时与 Run 取消联动，异常或超时优雅降级返回状态，绝不卡死会话。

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
    RespondUiAppInspectRequest, RuntimeEvent, SessionId, SessionUiAppEntry,
    SyncSessionUiAppsRequest, UiAppInspectStatus, UpdateUiAppModelContextRequest,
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
const MAX_MODEL_CONTEXT_BYTES: usize = 64 * 1024;
const MAX_DOM_SNAPSHOT_BYTES: usize = 32 * 1024;
const MAX_SCREENSHOT_BASE64_BYTES: usize = 800 * 1024;
const INSPECT_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone)]
struct StoredModelContext {
    generation: u32,
    updated_at_ms: i64,
    content: Option<Vec<Value>>,
    structured_content: Option<BTreeMap<String, Value>>,
}

#[derive(Default)]
struct SessionWorkbenchState {
    apps: Vec<SessionUiAppEntry>,
    model_contexts: BTreeMap<String, StoredModelContext>,
}

struct PendingInspect {
    session_id: SessionId,
    sender: oneshot::Sender<RespondUiAppInspectRequest>,
}

#[derive(Default)]
struct RegistryState {
    sessions: BTreeMap<SessionId, SessionWorkbenchState>,
    pending_inspects: BTreeMap<String, PendingInspect>,
    /// Side Chat / Fork 派生会话到父会话的只读映射；若自身未开工作台则回溯父会话工作台。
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
        // 标签关闭或整页刷新（generation 变更）后，立刻清理旧的 model_context，防止幽灵数据串台。
        entry.model_contexts.retain(|tab_id, stored| {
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

    pub(crate) fn retire_session(&self, session_id: &SessionId) {
        if let Ok(mut state) = self.lock_state() {
            state.sessions.remove(session_id);
            state.fork_parents.remove(session_id);
            state
                .pending_inspects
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
            "Open plugin/MCP workbench tabs in the user's right-side workspace. Call read_ui_app_context(tab_id?) whenever the user refers to what is shown in the sidebar/workbench (never claim you cannot see the workbench without calling read_ui_app_context first):".to_owned(),
        ];
        for app in &workbench.apps {
            let marker = if app.active { "ACTIVE" } else { "BACKGROUND" };
            let has_model_context = workbench
                .model_contexts
                .get(&app.tab_id)
                .is_some_and(|stored| stored.generation == app.generation);
            let plugin_desc = match (&app.plugin_name, &app.entry_id) {
                (Some(plugin), Some(entry)) => format!(" | plugin=\"{plugin}/{entry}\""),
                (Some(plugin), None) => format!(" | plugin=\"{plugin}\""),
                _ => String::new(),
            };
            let readable_desc = if app.readable {
                "readable=true"
            } else {
                "readable=false (user paused sharing)"
            };
            let status_desc = format!("{:?}", app.connection_state).to_lowercase();
            lines.push(format!(
                "- [{marker}] tab_id=\"{}\" | title=\"{}\" | origin=\"{}\"{plugin_desc} | {readable_desc} | status={status_desc} | has_model_context={has_model_context}",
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

    fn resolve_app_and_model_context(
        &self,
        session_id: &SessionId,
        requested_tab: Option<&str>,
    ) -> RuntimeResult<Option<(SessionId, SessionUiAppEntry, Option<StoredModelContext>)>> {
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
                .find(|app| app.active && app.readable)
                .or_else(|| workbench.apps.iter().find(|app| app.active))
                .or_else(|| workbench.apps.iter().find(|app| app.readable))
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
        Ok(Some((target_session, entry, model_context)))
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

pub(crate) struct UiAppReadAuthorizationFacts;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadUiAppContextInput {
    /// Optional logical tab_id (e.g. "app:1") or app title/plugin name. Omit to read the active workbench tab.
    #[serde(default)]
    tab_id: Option<String>,
    /// Whether to collect a fresh on-demand DOM semantic snapshot from the live sandboxed page (default true).
    #[serde(default)]
    include_dom_snapshot: Option<bool>,
    /// Set true ONLY when you need to visually see the rendered workbench (e.g. evaluating gallery images, colors, composition, layout, or charts). Default false to avoid unnecessary vision tokens.
    #[serde(default)]
    include_screenshot: Option<bool>,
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
        "Read the live visible content, active tabs, form values, listed items, and structured model context of a plugin/MCP workbench currently open in the user's right-side resource workspace. Call this whenever the user asks about or references content shown in the sidebar/workbench (such as gallery images, forms, tables, selected tabs, or risk lists). Omit tab_id to automatically read the active workbench tab. Set include_screenshot=true when you need to visually inspect rendered images, art style, composition, colors, or charts.".into()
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
                .resolve_app_and_model_context(&self.session_id, input.tab_id.as_deref())
                .map_err(|_| ToolError::execution("workbench context registry unavailable"))?;
            let Some((target_session, entry, model_context)) = resolved else {
                return ReadUiAppContextOutput::json_only(json!({
                    "status": "no_open_app",
                    "message": "当前会话右侧工作台未打开匹配的应用标签页。"
                }));
            };
            if !entry.readable {
                return ReadUiAppContextOutput::json_only(json!({
                    "status": "unreadable",
                    "tab_id": entry.tab_id,
                    "title": entry.title,
                    "origin": entry.origin,
                    "message": "用户已暂停该工作台的「对话可读」共享；请提醒用户点击工作台顶栏的可读开关后再查看。"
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
            if entry.is_external && !want_screenshot {
                return ReadUiAppContextOutput::json_only(json!({
                    "status": if model_context_json.is_some() { "ok" } else { "external_no_context" },
                    "tab_id": entry.tab_id,
                    "title": entry.title,
                    "origin": entry.origin,
                    "active": entry.active,
                    "connection_state": entry.connection_state,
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
                    "connection_state": entry.connection_state,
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
            });

            let inspect_outcome = tokio::select! {
                biased;
                () = context.cancellation.cancelled() => {
                    return Err(ToolError::execution("ui app context read cancelled"));
                }
                result = tokio::time::timeout(INSPECT_TIMEOUT, receiver) => result,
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
                        "connection_state": entry.connection_state,
                        "model_context": model_context_json,
                        "dom_status": response.status,
                        "dom_snapshot": response.snapshot,
                        "dom_error": response.error,
                        "screenshot_status": screenshot_status,
                        "note": "此快照代表采样时刻的实时工作台页面内容；如用户随后进行了刷新或切换，可再次调用 read_ui_app_context 获取最新状态。"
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
                    "connection_state": entry.connection_state,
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

    pub async fn respond_ui_app_inspect(
        &self,
        request: RespondUiAppInspectRequest,
    ) -> RuntimeResult<()> {
        self.ensure_running()?;
        self.ui_app_context.respond_inspect(request)
    }
}
