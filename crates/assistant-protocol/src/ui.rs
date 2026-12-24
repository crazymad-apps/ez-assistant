//! 插件 UI 声明与跨层入口身份；声明不授予页面能力。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::McpUiCsp;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum PluginUiEntryKind {
    Card,
    App,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum PluginUiResource {
    Package { path: String },
    Mcp { server: String, uri: String },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "kebab-case")]
pub enum PluginUiCapability {
    SaveSnapshot,
    OpenApp,
    PostMessage,
    SetComposerDraft,
    SendMessage,
    CallTool,
}

/// format_version=2 的入口声明；只有按声明用途挂载的实例才能协商已实现能力。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(deny_unknown_fields)]
pub struct PluginUiEntry {
    pub id: String,
    pub title: String,
    pub kind: PluginUiEntryKind,
    pub resource: PluginUiResource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub icon: Option<String>,
    #[ts(type = "unknown")]
    pub input_schema: Value,
    #[serde(default)]
    pub capabilities: Vec<PluginUiCapability>,
    #[serde(default)]
    pub csp: McpUiCsp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub snapshot_schema: Option<String>,
    #[serde(default)]
    pub readable_snapshot_schemas: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(deny_unknown_fields)]
pub struct PluginUi {
    pub entries: Vec<PluginUiEntry>,
}

/// 应用入口身份，不含 HTML、凭据或活动页面权限。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiAppTarget {
    Plugin {
        name: String,
        entry_id: String,
    },
    Mcp {
        target: crate::McpServerTarget,
        resource_uri: String,
        entry_id: String,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct UiAppSummary {
    pub target: UiAppTarget,
    pub entry: PluginUiEntry,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListUiAppsResult {
    pub apps: Vec<UiAppSummary>,
    /// 部分来源读取失败时仍保留成功项；不把失败伪装为空目录。
    pub unavailable_sources: Vec<String>,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ReadUiAppRequest {
    pub target: UiAppTarget,
    #[ts(type = "Record<string, unknown>")]
    pub arguments: std::collections::BTreeMap<String, Value>,
    /// 受信客户端只在挂载应用时提供作用域。定位检查可以省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mount: Option<UiAppScope>,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ReadUiAppResult {
    /// 当前连接／包与设置身份，用于复用页面前核对来源。
    pub source_identity: String,
    pub resource: crate::McpUiResource,
    pub entry: PluginUiEntry,
    /// 已挂载插件入口的包内图标，仅供客户端作为图片显示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub icon_data_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tool_instance_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiAppScope {
    Draft,
    Session { session_id: crate::SessionId },
}

/// 受信客户端绑定的页面句柄和请求生命周期。内嵌页面只提供工具名和参数。
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct UiToolRequest {
    pub instance_id: String,
    pub action: UiToolAction,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiToolAction {
    Start {
        request_id: String,
        name: String,
        #[ts(type = "Record<string, unknown>")]
        arguments: std::collections::BTreeMap<String, Value>,
        /// 受信客户端为当前沙箱的单次真实点击提供的事实。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        user_gesture: Option<bool>,
    },
    Poll {
        request_id: String,
    },
    Decide {
        request_id: String,
        approval_id: crate::ApprovalId,
        decision: crate::ApprovalDecision,
    },
    Cancel {
        request_id: String,
    },
    Release,
}

/// 页面审批没有 Run，来源和会话作用域由实际挂载句柄决定。
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct UiToolApproval {
    pub approval_id: crate::ApprovalId,
    pub app_title: String,
    pub scope: UiAppScope,
    pub input: crate::ToolInputProjection,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiToolState {
    Pending,
    Approval {
        approval: UiToolApproval,
    },
    Complete {
        #[ts(type = "unknown")]
        result: Value,
    },
    Failed {
        reason: String,
        remote_may_have_executed: bool,
    },
    Acknowledged,
}

macro_rules! private_payload_debug {
    ($($ty:ty),+ $(,)?) => { $(
        impl std::fmt::Debug for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_struct(stringify!($ty)).finish_non_exhaustive()
            }
        }
    )+ };
}
private_payload_debug!(UiToolRequest, UiToolState);

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum SessionUiAppConnectionState {
    #[default]
    Connecting,
    Connected,
    Error,
    Disconnected,
}

/// 用户对单个工作台标签页授予主对话的访问权限级别。
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum UiAppAccessMode {
    /// 允许主对话读取内容并执行界面操作（默认）。
    #[default]
    Interactive,
    /// 仅允许主对话读取内容，禁止界面操作。
    ReadOnly,
    /// 对主对话隐藏该工作台，禁止读取与操作。
    Off,
}

/// 客户端在指定会话工作台中打开的单个应用标签页轻目录项。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(deny_unknown_fields)]
pub struct SessionUiAppEntry {
    /// 跨刷新稳定的逻辑标签标识（例如 `app:<appId>`）。
    pub tab_id: String,
    pub title: String,
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub plugin_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub entry_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub server_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tool_instance_id: Option<String>,
    pub active: bool,
    pub readable: bool,
    #[serde(default)]
    pub access_mode: UiAppAccessMode,
    pub is_external: bool,
    pub generation: u32,
    pub connection_state: SessionUiAppConnectionState,
}

/// 客户端同步某会话当前已打开的应用工作台目录（仅内存运行态，不落盘）。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(deny_unknown_fields)]
pub struct SyncSessionUiAppsRequest {
    pub session_id: crate::SessionId,
    pub apps: Vec<SessionUiAppEntry>,
}

/// 应用通过标准 MCP Apps `ui/update-model-context` 推送的结构化状态。
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(deny_unknown_fields)]
pub struct UpdateUiAppModelContextRequest {
    pub session_id: crate::SessionId,
    pub tab_id: String,
    pub generation: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    #[ts(type = "Array<Record<string, unknown>>")]
    pub content: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    #[ts(type = "Record<string, unknown>")]
    pub structured_content: Option<std::collections::BTreeMap<String, Value>>,
}

/// 插件工作台主动声明的语义级前端动作（轨道 A，免受 DOM 结构变动影响）。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(deny_unknown_fields)]
pub struct UiAppDeclaredAction {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    #[ts(type = "Record<string, unknown>")]
    pub input_schema: Option<std::collections::BTreeMap<String, Value>>,
    #[serde(default)]
    pub destructive: bool,
}

/// 客户端同步某工作台页面声明的语义级前端动作清单（按 generation 隔离，不落盘）。
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(deny_unknown_fields)]
pub struct RegisterUiAppActionsRequest {
    pub session_id: crate::SessionId,
    pub tab_id: String,
    pub generation: u32,
    pub actions: Vec<UiAppDeclaredAction>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum UiAppInspectStatus {
    Ok,
    Reloading,
    Unreadable,
    Unavailable,
    Error,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct UiAppDomFormField {
    pub label: String,
    pub field_type: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub placeholder: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct UiAppDomItem {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image_alt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image_src: Option<String>,
    pub in_viewport: bool,
}

/// 沙箱闭包分配的短期可交互元素句柄，供 `act_ui_app` 精确引用而无需猜 CSS Selector。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct UiAppInteractiveElement {
    #[serde(rename = "ref")]
    pub ref_id: String,
    pub kind: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub selected: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub disabled: Option<bool>,
    pub in_viewport: bool,
}

/// 沙箱受信任脚本按需采集的只读、脱敏 DOM 语义快照（附带短期 Ref-ID 交互清单）。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct UiAppDomSnapshot {
    pub captured_at_ms: i64,
    #[serde(default)]
    pub snapshot_seq: u32,
    pub loading: bool,
    #[serde(default)]
    pub active_tabs: Vec<String>,
    #[serde(default)]
    pub headings: Vec<String>,
    #[serde(default)]
    pub forms: Vec<UiAppDomFormField>,
    #[serde(default)]
    pub visible_items: Vec<UiAppDomItem>,
    #[serde(default)]
    pub interactive_elements: Vec<UiAppInteractiveElement>,
    pub summary_text: String,
    pub truncated: bool,
}

/// 客户端对 `UiAppInspectRequested` 事件的一次性回包。
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(deny_unknown_fields)]
pub struct RespondUiAppInspectRequest {
    pub request_id: String,
    pub status: UiAppInspectStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub snapshot: Option<UiAppDomSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub screenshot_media_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub screenshot_base64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

/// 通用 DOM 零改造操控单步动作原语。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum UiAppActStep {
    Click {
        #[serde(rename = "ref")]
        ref_id: String,
    },
    Fill {
        #[serde(rename = "ref")]
        ref_id: String,
        value: String,
    },
    Clear {
        #[serde(rename = "ref")]
        ref_id: String,
    },
    Select {
        #[serde(rename = "ref")]
        ref_id: String,
        value: String,
    },
    Toggle {
        #[serde(rename = "ref")]
        ref_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        checked: Option<bool>,
    },
    PressKey {
        #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        ref_id: Option<String>,
        key: String,
    },
    Scroll {
        #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        ref_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        direction: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        amount: Option<i32>,
    },
}

/// 双轨工作台操控载荷：支持插件标准语义动作（`app_action`）或通用 DOM Ref-ID 步骤（`dom`）。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UiAppActPayload {
    Dom {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        snapshot_seq: Option<u32>,
        steps: Vec<UiAppActStep>,
    },
    AppAction {
        name: String,
        #[serde(default)]
        #[ts(type = "Record<string, unknown>")]
        arguments: std::collections::BTreeMap<String, Value>,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum UiAppActStatus {
    Ok,
    StaleRef,
    ReadOnly,
    Unreadable,
    Reloading,
    Unavailable,
    Error,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct UiAppActStepResult {
    pub index: u32,
    pub op: String,
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ref_id: Option<String>,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

/// 客户端对 `UiAppActRequested` 事件的一次性回包（自动携带后置 DOM 快照与新 Ref-ID）。
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(deny_unknown_fields)]
pub struct RespondUiAppActRequest {
    pub request_id: String,
    pub status: UiAppActStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub step_results: Option<Vec<UiAppActStepResult>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    #[ts(type = "Record<string, unknown>")]
    pub action_result: Option<std::collections::BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub snapshot: Option<UiAppDomSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

private_payload_debug!(
    UpdateUiAppModelContextRequest,
    RegisterUiAppActionsRequest,
    RespondUiAppInspectRequest,
    RespondUiAppActRequest
);

impl std::fmt::Debug for ReadUiAppRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadUiAppRequest")
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}
impl std::fmt::Debug for ReadUiAppResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadUiAppResult").finish_non_exhaustive()
    }
}
