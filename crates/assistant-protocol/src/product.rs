//! Desktop 使用的分页、组合查询与安全展示投影。
//!
//! 这些类型描述产品领域事实，不包含页面展开状态、像素布局、凭据或 Runtime 私有存储结构。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    ApprovalId, ApprovalSnapshot, AttachmentId, AttachmentSummary, ChildTaskId, ChildTaskSnapshot,
    ConfigurationStatus, GoalId, InputId, MessageId, ModelSelection, PartId, ReasoningEffortKey,
    RunId, RunSnapshot, RunStatus, RuntimeErrorInfo, RuntimeLifecycle, SessionId, SessionLifecycle,
    SessionSummary, TodoItemId, TokenUsageSnapshot, ToolActivityStatus, ToolCallId,
    WorkspaceSummary,
};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ReasoningEffortOptionSnapshot {
    pub key: ReasoningEffortKey,
    pub label: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum ImageHandlingMode {
    Native,
    Tool,
    Unavailable,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ComposerCapabilitiesSnapshot {
    /// 当前显式或默认二元引用；失效时保留引用并报告原因。
    pub selected_model: Option<crate::ModelSelection>,
    pub model_error: Option<crate::RuntimeErrorInfo>,
    pub reasoning_effort_options: Vec<ReasoningEffortOptionSnapshot>,
    pub image_handling: ImageHandlingMode,
    /// 当前冻结模型是否支持 Goal 所需的 Tool Call。
    #[serde(default)]
    pub goal_supported: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum TodoItemStatusSnapshot {
    Pending,
    InProgress,
    Completed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct WorkPlanItemSnapshot {
    pub id: TodoItemId,
    pub text: String,
    pub status: TodoItemStatusSnapshot,
}

/// Session 当前唯一工作计划；它与 Goal 是否自动续跑正交。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct WorkPlanSnapshot {
    pub revision: u64,
    pub objective: String,
    pub items: Vec<WorkPlanItemSnapshot>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum GoalStateSnapshot {
    Running,
    Paused,
    Completed,
}

/// Goal 暂停原因；Blocked summary 是 Agent 提交的安全、有限摘要，不包含 objective 正文。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GoalPauseReasonSnapshot {
    Blocked { summary: String },
    UserStopped,
    RunLimitReached,
    ConsecutiveFailures,
    RecoveryRequired,
    Forked,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GoalBudgetSnapshot {
    pub max_runs: u32,
    pub max_consecutive_failures: u32,
    pub used_runs: u32,
    /// Goal 累计用量，仅用于统计，不构成执行上限。
    pub used_total_tokens: u64,
    pub consecutive_failures: u32,
    /// false 表示至少一次 Provider 未报告完整 usage；Runtime 不对缺失 token 做猜测。
    pub usage_complete: bool,
}

/// Desktop 展示所需的 Goal 最小投影；不包含恢复 payload、注入正文或内容哈希。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GoalSnapshot {
    pub goal_id: GoalId,
    pub objective_message_id: MessageId,
    pub objective_preview: String,
    pub attachment_count: u32,
    /// Goal 续跑沿用的服务身份；展示不查询当前目录，旧目标缺省为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mcp_server_key: Option<crate::McpServerKey>,
    pub state: GoalStateSnapshot,
    pub pause_reason: Option<GoalPauseReasonSnapshot>,
    pub generation: u64,
    pub turn: u32,
    pub budget: GoalBudgetSnapshot,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub completed_at_ms: Option<i64>,
}

/// 带有 Runtime 观察水位的权威快照。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ObservedSnapshot<T> {
    /// Host 在本次读取时的墙钟，仅供客户端校准活动显示，不改变事件水位语义。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub observed_at_ms: Option<i64>,
    /// 快照完成时已经纳入投影的最后一个事件序号。
    pub observed_sequence: u64,
    /// 领域投影。
    pub value: T,
}

/// 当前 Desktop 可以依赖的产品能力。
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ApplicationCapabilities {
    pub conversation_paging: bool,
    /// 是否支持跨会话正文检索和按消息定位。
    pub conversation_search: bool,
    pub tool_detail: bool,
    pub queue_control: bool,
    pub approval_queue: bool,
    pub child_task_view: bool,
    /// Runtime 是否已经完整装配 MCP 发现与调用网关。
    #[serde(default)]
    pub mcp_tools: bool,
    /// Runtime 是否已经完整装配 MCP 设置管理命令。
    #[serde(default)]
    pub mcp_management: bool,
    /// Runtime 是否已经支持可靠 Session Command 队列。
    #[serde(default)]
    pub session_commands: bool,
    /// 完整用户消息编辑链路在 Desktop 和 Host Web 接通后启用。
    #[serde(default)]
    pub user_message_edit: bool,
    /// 介入界面接通后由 Host 开启。
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub input_intervention: bool,
}

/// Desktop 首屏所需的稳定组合投影。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ApplicationSnapshot {
    pub runtime_lifecycle: RuntimeLifecycle,
    pub configuration: ConfigurationStatus,
    pub providers: Vec<crate::ProviderSummary>,
    pub model_settings: crate::ModelSettings,
    /// 按侧栏顺序返回的活动项目页。
    pub workspaces: Vec<WorkspaceSummary>,
    pub workspaces_next_offset: Option<u32>,
    pub session_groups: Vec<SessionGroupSnapshot>,
    pub pinned_sessions: Vec<SessionSummary>,
    /// 当前按稳定顺序选定的主控；创建失败或配置不可用时为 unavailable。
    #[serde(default)]
    pub controller_availability: crate::ControllerAvailabilitySnapshot,
    /// 除当前主控外还恢复出的 Controller 数量，只作为数据诊断。
    #[serde(default)]
    pub additional_controller_count: u64,
    pub capabilities: ApplicationCapabilities,
}

/// Conversation 的业务所有者。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConversationOwner {
    MainSession {
        session_id: SessionId,
    },
    ChildTask {
        session_id: SessionId,
        child_task_id: ChildTaskId,
    },
}

/// 一页可靠 Conversation 历史。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ConversationPage {
    pub owner: ConversationOwner,
    /// cursor 所绑定的 Conversation 代次。
    pub generation: u64,
    /// 从旧到新排序的产品会话项。
    pub items: Vec<ConversationItem>,
    /// 本页所显示父 Run 的子任务投影，用于消息树，独立于右栏分页。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ChildTaskTreeItemSnapshot>>", optional)]
    pub child_tasks: Vec<ChildTaskTreeItemSnapshot>,
    /// 用于继续向更早历史加载的不透明 cursor。
    pub previous_cursor: Option<String>,
    pub has_more: bool,
}

/// Conversation 中的用户消息、助手消息或已有 Context Summary 分割项。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConversationItem {
    ShellSwitchResult {
        message_id: MessageId,
        /// 切换领取或失败结算时的旧绑定，不能从当前会话状态倒推。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        previous_shell: Option<crate::ShellKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        run_id: Option<RunId>,
        shell: crate::ShellKind,
        success: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        error: Option<crate::RuntimeErrorInfo>,
    },
    User(UserMessageSnapshot),
    Assistant(AssistantMessageSnapshot),
    /// Runtime 控制指令的可靠结算，不渲染为普通用户气泡。
    SkillRefreshResult {
        message_id: MessageId,
        success: bool,
        skill_count: u32,
    },
    ControlResult {
        message_id: MessageId,
        result: crate::McpRefreshControlResultSnapshot,
    },
    /// 复用规范 Conversation 中已有的 Context Summary，只改变产品呈现。
    ContextSummary {
        message_id: MessageId,
        text: String,
    },
    /// 只由助理调试读取产生：Runtime 以隐藏 user 消息注入的内部上下文。通用读取不返回。
    InternalContext {
        message_id: MessageId,
        parts: Vec<InternalContextPartSnapshot>,
    },
}

/// 一段内部上下文；`kind` 为 Runtime 的来源类别（如 `controller_delivery`），普通文字为 `text`。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct InternalContextPartSnapshot {
    pub kind: String,
    pub text: String,
}

/// 可见 Input 的产品来源；旧记录与旧客户端缺省为真实用户。
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConversationInputSourceSnapshot {
    /// 兼容未记录渠道信息的既有用户消息。
    #[default]
    User,
    /// Desktop 客户端直接提交的输入。
    Desktop {
        modality: InputModalitySnapshot,
        requested_output: OutputPreferenceSnapshot,
    },
    /// 已认证智能终端提交的输入；名称是消息接受时冻结的展示快照。
    Device {
        device_id: crate::DeviceId,
        device_name: String,
        modality: InputModalitySnapshot,
        requested_output: OutputPreferenceSnapshot,
    },
    ControllerDelivery {
        controller_session_id: SessionId,
        controller_run_id: RunId,
    },
    ScheduleReport {
        execution_id: crate::ScheduleExecutionId,
        files: Vec<crate::ScheduleResultFile>,
    },
    ProxyReport {
        source_session_id: SessionId,
        source_run_id: RunId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        source_goal_id: Option<GoalId>,
        source_run_status: RunStatus,
    },
}

/// Channel 输入已经由 Host 转换为正文后的业务模态。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum InputModalitySnapshot {
    Text,
    SpeechTranscript,
}

/// 一轮 Channel 输入冻结的期望输出形态。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum OutputPreferenceSnapshot {
    Text,
    Audio,
    TextAndAudio,
}

/// 可靠提交的用户消息。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct UserMessageSnapshot {
    /// 继承消息保留原 Input 身份用于阅读，不能据此恢复或重新输入原执行。
    #[serde(default)]
    pub inherited: bool,
    pub message_id: MessageId,
    /// 历史记录无法恢复归属时保持为空。
    pub input_id: Option<InputId>,
    pub text: String,
    pub attachment_ids: Vec<AttachmentId>,
    /// 仅为此条消息投影的附件摘要，供正文和历史编辑直接读取。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<AttachmentSummary>>", optional)]
    pub attachments: Vec<AttachmentSummary>,
    /// 用户随本条消息提交的有序冻结引用。
    #[serde(default)]
    pub quotes: Vec<QuotedTextSnapshot>,
    #[serde(default)]
    pub source: ConversationInputSourceSnapshot,
    /// 用户接受输入时冻结的单个 Skill 标签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub skill: Option<crate::SkillActivationTagSnapshot>,
    /// 用户随本条 Input 冻结的 MCP Server 标签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mcp_selection: Option<crate::McpSelectionTagSnapshot>,
    pub created_at_ms: Option<i64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum QuotedTextSourceRoleSnapshot {
    User,
    Assistant,
}

/// Desktop 展示引用、提交和应用内来源定位所需的冻结内容。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct QuotedTextSnapshot {
    pub quote_id: PartId,
    pub exact: String,
    pub prefix: String,
    pub suffix: String,
    pub source_owner: ConversationOwner,
    pub source_generation: u64,
    pub source_message_id: MessageId,
    pub text_start_utf16: u32,
    pub text_end_utf16: u32,
    pub source_role: QuotedTextSourceRoleSnapshot,
    pub source_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_created_at_ms: Option<i64>,
    /// Runtime 接受输入时核对 direct locator 后写入；false 不影响冻结内容。
    #[serde(default)]
    pub source_available: bool,
}

/// 用户对助手消息的反馈。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum MessageFeedback {
    Positive,
    Negative,
}

/// 可靠提交的助手消息。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantMessageSnapshot {
    /// 继承的 Run／Step 身份仅供阅读，不属于本会话可控制的执行。
    #[serde(default)]
    pub inherited: bool,
    /// 仅保留截至分支点的内容，不展示来源后续终态或完整耗时。
    #[serde(default)]
    pub partial: bool,
    /// 关联 Run 被接受的可靠时间；不是这条消息的创建时间，无归属时保持未知。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run_created_at_ms: Option<i64>,
    /// 所属 attempt 可靠领取后的开始时间，不包含排队等待。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run_started_at_ms: Option<i64>,
    pub message_id: MessageId,
    pub run_id: Option<RunId>,
    pub attempt: Option<u32>,
    /// 所属 Run 的可靠 step；旧记录缺失时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub step: Option<u32>,
    pub created_at_ms: Option<i64>,
    /// 所属 Run 的可靠结束时间；Turn 工具栏只在 Run 终结后展示该时间。
    pub finished_at_ms: Option<i64>,
    pub status: Option<RunStatus>,
    /// 按实际发生顺序排列，不生成额外 step 或摘要。
    pub segments: Vec<AssistantSegment>,
    pub usage: Option<TokenUsageSnapshot>,
    pub can_fork: bool,
    pub fork_point: Option<MessageId>,
    pub feedback: Option<MessageFeedback>,
}

/// 可见 reasoning 的 Provider 来源；不表示宿主生成的摘要。
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum ReasoningSource {
    #[default]
    Raw,
    Summary,
}

impl ReasoningSource {
    pub fn is_raw(&self) -> bool {
        *self == Self::Raw
    }
}

/// 活动 Run 当前 Step 的 reasoning 观察片段；可靠历史仍归 Conversation。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ReasoningPartSnapshot {
    pub part_id: PartId,
    pub text: String,
    #[serde(default, skip_serializing_if = "ReasoningSource::is_raw")]
    #[ts(as = "Option<ReasoningSource>", optional)]
    pub source: ReasoningSource,
}

/// 助手消息内保持原始顺序的显示片段。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AssistantSegment {
    Reasoning {
        part_id: PartId,
        text: String,
        #[serde(default, skip_serializing_if = "ReasoningSource::is_raw")]
        #[ts(as = "Option<ReasoningSource>", optional)]
        source: ReasoningSource,
    },
    Text {
        part_id: PartId,
        text: String,
    },
    ToolGroup {
        tools: Vec<ToolEventSnapshot>,
    },
}

/// 消息列表中的低干扰工具事件。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ToolEventSnapshot {
    pub call_id: ToolCallId,
    pub tool_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mcp_identity: Option<crate::McpToolIdentity>,
    pub status: ToolActivityStatus,
    pub summary: Option<String>,
    /// 经过 Runtime 脱敏、限流和结构化的输入。
    pub input: ToolInputProjection,
}

/// Runtime 唯一安全边界生成的工具输入投影。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ToolInputProjection {
    pub value: ToolInputSnapshot,
    pub redacted: bool,
    pub truncated: bool,
}

/// 工具详情中经过脱敏和结构化的输入。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolInputSnapshot {
    General {
        summary: String,
    },
    Delegation {
        title: String,
        task_summary: String,
    },
    File {
        operation: String,
        path: String,
    },
    Files {
        operation: String,
        paths: Vec<String>,
    },
    Shell {
        command: String,
        working_directory: String,
        timeout_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        wait_ms: Option<u64>,
        process_mode: String,
    },
    Mcp {
        identity: crate::McpToolIdentity,
        arguments_json: String,
    },
    ImageInspection {
        image_paths: Vec<String>,
        goal: String,
        background: Option<String>,
    },
    /// 老记录缺少可安全恢复的输入事实。
    Unavailable,
}

/// `inspect_images` 内部那一次辅助模型调用的可靠执行事实。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ImageInspectionDetailSnapshot {
    pub auxiliary_model: ModelSelection,
    pub elapsed_ms: u64,
    pub usage: Option<TokenUsageSnapshot>,
}

/// 工具结果中可引用的文件。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum ToolFileResourceOrigin {
    WorkspaceFile,
    SessionPrivateFile,
    SessionToolImage,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum ToolFileResourceState {
    Available,
    Unavailable,
}

/// 工具结果中可再次由 Runtime 解析的稳定文件引用。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ToolFileReference {
    pub resource_ref_id: crate::ResourceRefId,
    pub origin: ToolFileResourceOrigin,
    pub display_name: String,
    pub display_path: Option<String>,
    pub size_bytes: Option<u64>,
    pub media_type: Option<String>,
    pub state: ToolFileResourceState,
}

/// 主会话中由可靠工具事件产生的文件引用。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ConversationFileReference {
    pub message_id: MessageId,
    pub call_id: ToolCallId,
    pub file: ToolFileReference,
}

/// Runtime 校验 Recall 不透明引用后提供给桌面端的安全导航目标。
///
/// WebView 只消费该投影，不接触也不解析带签名的 Recall reference。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct RecallNavigationTarget {
    pub owner: ConversationOwner,
    pub message_id: MessageId,
    pub lifecycle: crate::SessionLifecycle,
}

/// Recall 工具详情中的单条正文及其可选来源导航。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct RecallToolDetailItem {
    pub content: String,
    pub role: Option<String>,
    pub created_at_ms: Option<i64>,
    pub navigation: Option<RecallNavigationTarget>,
}

/// Recall Source 的非致命失败；不阻止其他候选继续展示。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct RecallToolDetailFailure {
    pub source_id: String,
    pub kind: String,
    pub message: String,
}

/// `recall_memory` 的桌面专用详情投影。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct RecallToolDetailSnapshot {
    pub items: Vec<RecallToolDetailItem>,
    pub failures: Vec<RecallToolDetailFailure>,
    pub truncated: bool,
}

/// 点击工具事件后按需读取的详情。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ToolDetailSnapshot {
    pub owner: ConversationOwner,
    pub message_id: MessageId,
    pub run_id: Option<RunId>,
    pub call_id: ToolCallId,
    pub tool_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mcp_identity: Option<crate::McpToolIdentity>,
    pub status: ToolActivityStatus,
    pub input: ToolInputProjection,
    /// 经过同一安全边界脱敏和限流的请求 JSON；用于详情代码块，不替代结构化输入投影。
    pub request_json: Option<String>,
    pub result_summary: Option<String>,
    /// 有界、格式化后的完整结果 JSON；纯文本结果保持为空。
    pub result_json: Option<String>,
    /// 仅 `recall_memory` 提供；引用已由 Runtime 校验并转换为安全导航目标。
    pub recall: Option<RecallToolDetailSnapshot>,
    /// 仅 `inspect_images` 成功结果提供；正文仍是直接文本 Tool Result。
    #[serde(default)]
    pub image_inspection: Option<ImageInspectionDetailSnapshot>,
    pub stdout: Option<String>,
    pub stderr: Option<String>,
    pub error: Option<RuntimeErrorInfo>,
    pub files: Vec<ToolFileReference>,
    pub output_truncated: bool,
    pub historical_fields_missing: bool,
}

/// Provider 已确认 token 的可缺省合计。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct UsageTotals {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
}

/// 当前上下文窗口的占用。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ContextUsageSnapshot {
    /// 压缩后尚未获得匹配当前窗口的计量或正常响应；旧客户端可忽略此提示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub calibration_pending: Option<bool>,
    /// 计量来源可信度；estimated 包含 usage 基线与增量估算。
    pub accuracy: ContextUsageAccuracy,
    /// 当前 owner 冻结的唯一机制，不包含 Provider 状态或作用域。
    pub mode: ContextManagementModeSnapshot,
    pub used_tokens: Option<u64>,
    pub window_tokens: u64,
    /// 0..=10000 表示 0.00%..=100.00%，避免 wire 浮点误差。
    pub usage_basis_points: Option<u16>,
}

/// 当前窗口计量的可信度；未知时数值为空，不等于零占用。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "assistant-protocol.ts")]
pub enum ContextUsageAccuracy {
    Exact,
    Estimated,
    Unknown,
}

/// 会话或子任务的压缩机制投影，不承载模型/Runtime 实现。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "assistant-protocol.ts")]
pub enum ContextManagementModeSnapshot {
    LocalSummary,
    ServerCompaction,
}

/// 只属于主会话、不聚合子任务的用量投影。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SessionUsageSnapshot {
    pub accumulated: Option<UsageTotals>,
    pub previous_turn: Option<UsageTotals>,
    /// 最近一次主会话模型请求的缓存命中率；0..=10000 表示 0.00%..=100.00%。
    #[serde(default)]
    pub latest_cache_hit_basis_points: Option<u16>,
    /// 主会话全部模型请求按 token 加权后的缓存命中率。
    #[serde(default)]
    pub overall_cache_hit_basis_points: Option<u16>,
    /// 标题等不属于主 Agent Turn 的模型调用累计；尚无请求时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auxiliary: Option<AuxiliaryUsageSnapshot>,
    pub context: Option<ContextUsageSnapshot>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AuxiliaryUsageSnapshot {
    pub request_count: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
}

/// 一个子任务自身产生的用量；不与父会话或 sibling 聚合。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ChildTaskUsageSnapshot {
    /// 子任务当前有效上下文；未知窗口或缺少可靠计量时不提供。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub context: Option<ContextUsageSnapshot>,
    pub accumulated: Option<UsageTotals>,
}

/// 主消息列表中连续任务树的一行稳定投影。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ChildTaskTreeItemSnapshot {
    pub task: ChildTaskSnapshot,
    pub usage: ChildTaskUsageSnapshot,
    pub pending_approval_count: u64,
    pub can_cancel: bool,
}

/// 进入子 Agent 二级消息列表所需的组合投影。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ChildTaskViewSnapshot {
    pub task: ChildTaskTreeItemSnapshot,
    pub approval_ids: Vec<ApprovalId>,
    pub conversation: ConversationPage,
}

/// 输入队列当前为何不继续自动串行。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum QueueExecutionState {
    Automatic,
    PausedByUser,
    ResumeRequired,
}

/// 一条尚未进入规范 Conversation 的输入。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct QueuedInputSnapshot {
    pub input_id: InputId,
    /// 该输入请求的 Shell 切换目标；尚未改变会话绑定。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent_shell_target: Option<crate::ShellKind>,
    pub text_preview: String,
    pub submitted_at_ms: i64,
    pub position: u32,
    pub is_prioritized: bool,
    #[serde(default)]
    pub source: ConversationInputSourceSnapshot,
    /// Goal 存在时该用户输入只暂存于 Queue，必须由用户显式选择恢复或退出 Goal 后处理。
    #[serde(default)]
    pub held_by_goal: bool,
    /// 与 Input 一起冻结且不会被当前文件或开关替换的 Skill 标签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub skill: Option<crate::SkillActivationTagSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mcp_selection: Option<crate::McpSelectionTagSnapshot>,
}

/// Session 的有序输入队列。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct QueueSnapshot {
    pub revision: u64,
    pub state: QueueExecutionState,
    pub items: Vec<crate::QueuedSessionItemSnapshot>,
}

/// Session 的有序审批队列；主、子 Agent 审批共享该队列。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ApprovalQueueSnapshot {
    pub revision: u64,
    pub items: Vec<ApprovalSnapshot>,
    pub resolving_approval_id: Option<ApprovalId>,
}

/// 正式 Session 的 Workspace 当前名称与创建时冻结目录。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SessionWorkspaceSnapshot {
    pub workspace_id: crate::WorkspaceId,
    /// Workspace 当前名称；编辑后可立即更新。
    pub label: String,
    /// Session 创建时冻结的主目录。
    pub primary_directory: String,
    /// Session 创建时冻结的有序附加目录。
    pub additional_directories: Vec<String>,
    /// 当前 Workspace 目录是否仍与 Session 冻结目录一致。
    pub directories_match_current: bool,
}

/// 主会话页面读取所需的组合投影。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SessionViewSnapshot {
    pub session: SessionSummary,
    /// 已提交的会话 Shell 绑定；Unix 不持有多 Shell 绑定时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent_shell_kind: Option<crate::ShellKind>,
    /// 当前进程中正在执行的标题旁路调用；重启后由 pending 事实按需重建。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title_generation: Option<crate::SessionTitleGenerationSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workspace: Option<SessionWorkspaceSnapshot>,
    /// 发起 clear/compact 时使用的当前权威 Conversation generation。
    pub conversation_generation: u64,
    pub composer_capabilities: ComposerCapabilitiesSnapshot,
    #[serde(default)]
    pub work_plan: Option<WorkPlanSnapshot>,
    #[serde(default)]
    pub goal: Option<GoalSnapshot>,
    pub active_run: Option<RunSnapshot>,
    pub queue: QueueSnapshot,
    pub approvals: ApprovalQueueSnapshot,
    #[serde(default)]
    pub file_references: Vec<ConversationFileReference>,
    /// 仅用于执行协调的最新 Run 和已接纳 Run；历史使用 ListRuns。
    pub runs: Vec<RunSnapshot>,
    /// 按创建时间最新的 Run 时刻，用于识别过期输入回执。
    #[serde(default)]
    #[ts(optional)]
    pub latest_run_created_at_ms: Option<i64>,
    pub usage: SessionUsageSnapshot,
    /// 当前可操作及审批中的子任务，历史树随 Conversation Page 投影。
    pub child_tasks: Vec<ChildTaskTreeItemSnapshot>,
    #[serde(default)]
    pub active_skills: Vec<crate::ActiveSkillSnapshot>,
    pub conversation: ConversationPage,
}

/// 当前里程碑预留的查询与 mutation 请求/结果形状。
///
/// 这些类型先稳定跨层契约；对应 `RuntimeCommand` variant 在 M1 权威实现同时启用，避免 Host
/// 出现可路由却没有业务实现的命令。
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetApplicationSnapshotRequest {
    /// 从头读取的项目数量。缺省使用侧栏默认页大小，刷新时可传入已加载的条数。
    #[serde(default)]
    #[ts(optional)]
    pub workspaces_limit: Option<u32>,
    /// 缺省返回项目页与独立会话的活动首页；空数组表示不读取分组。
    #[serde(default)]
    #[ts(optional)]
    pub session_groups: Option<Vec<SessionGroupRequest>>,
}

/// 侧栏中的会话归属；省略分组条件的列表查询仍表示全局搜索。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "assistant-protocol.ts")]
pub enum SessionGroup {
    Workspace { workspace_id: crate::WorkspaceId },
    Unbound,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SessionGroupRequest {
    pub group: SessionGroup,
    pub filter: crate::SessionListFilter,
    #[serde(default)]
    #[ts(optional)]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SessionGroupSnapshot {
    pub group: SessionGroup,
    pub filter: crate::SessionListFilter,
    pub sessions: Vec<SessionSummary>,
    pub next_offset: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetApplicationSnapshotResult {
    pub snapshot: ObservedSnapshot<ApplicationSnapshot>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetSessionViewRequest {
    pub session_id: SessionId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetSessionViewResult {
    pub snapshot: ObservedSnapshot<SessionViewSnapshot>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetChildTaskViewRequest {
    pub session_id: SessionId,
    pub child_task_id: ChildTaskId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetChildTaskViewResult {
    pub snapshot: ObservedSnapshot<ChildTaskViewSnapshot>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListConversationPageRequest {
    pub owner: ConversationOwner,
    pub cursor: Option<String>,
    /// 省略时读取 10 个完整 Run 批次。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub turn_limit: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListConversationPageResult {
    pub snapshot: ObservedSnapshot<ConversationPage>,
}

/// 一项缩略导航只有可靠消息身份。没有可预览回复时，助手 ID 为空。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ConversationNavigationItem {
    pub user_message_id: MessageId,
    pub assistant_message_id: Option<MessageId>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ConversationNavigationPage {
    pub owner: ConversationOwner,
    pub generation: u64,
    pub items: Vec<ConversationNavigationItem>,
    pub previous_cursor: Option<String>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListConversationNavigationRequest {
    pub owner: ConversationOwner,
    pub cursor: Option<String>,
    /// 省略时读取 128 项，允许 1 到 256 项。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListConversationNavigationResult {
    pub snapshot: ObservedSnapshot<ConversationNavigationPage>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetConversationMessagePreviewRequest {
    pub owner: ConversationOwner,
    pub generation: u64,
    pub message_id: MessageId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ConversationMessagePreview {
    pub owner: ConversationOwner,
    pub generation: u64,
    pub message_id: MessageId,
    pub text: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetConversationMessagePreviewResult {
    pub snapshot: ObservedSnapshot<ConversationMessagePreview>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetConversationPageAroundRunRequest {
    pub session_id: SessionId,
    pub run_id: RunId,
    /// 省略时读取 10 个完整 Run 批次。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub turn_limit: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetConversationPageAroundRunResult {
    pub snapshot: ObservedSnapshot<ConversationPage>,
    pub anchor_message_id: MessageId,
}

/// Desktop 历史搜索的业务范围。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum ConversationHistoryScope {
    /// 当前 Session 主会话及其全部子任务会话。
    Session,
    /// 与当前 Session 绑定到同一 Workspace 的全部会话。
    Workspace,
    /// Runtime 中全部仍可访问的活动及归档会话。
    Global,
}

/// 历史搜索命中的来源类型。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum ConversationHistoryMatchKind {
    Title,
    Message,
}

/// 查询历史会话标题和正文。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SearchConversationHistoryRequest {
    /// 发起搜索的 Session，用于解析 Session/Workspace 范围。
    pub session_id: SessionId,
    pub query: String,
    pub scope: ConversationHistoryScope,
    /// 产品层分页偏移；客户端不得解析为存储序号。
    pub offset: u32,
    pub limit: u32,
}

/// 一条可导航的历史搜索命中。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ConversationHistoryHit {
    pub owner: ConversationOwner,
    pub session_title: String,
    pub child_task_title: Option<String>,
    /// 标题命中没有具体消息锚点。
    pub message_id: Option<MessageId>,
    pub created_at_ms: Option<i64>,
    pub snippet: String,
    pub match_kind: ConversationHistoryMatchKind,
    pub lifecycle: SessionLifecycle,
}

/// 一页历史搜索结果。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SearchConversationHistoryResult {
    pub items: Vec<ConversationHistoryHit>,
    pub next_offset: Option<u32>,
    /// 部分派生索引仍在重建时，已就绪结果仍可展示。
    pub partial: bool,
    pub failed_owners: Vec<ConversationOwner>,
}

/// 读取命中消息附近、只用于用户查看的正文窗口。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetConversationRecallWindowRequest {
    pub session_id: SessionId,
    pub owner: ConversationOwner,
    pub message_id: MessageId,
    pub before: u32,
    pub after: u32,
}

/// 一段只读搜索上下文；不会写入 Agent 上下文。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetConversationRecallWindowResult {
    pub owner: ConversationOwner,
    pub generation: u64,
    pub anchor_message_id: MessageId,
    pub items: Vec<ConversationItem>,
    pub has_more_before: bool,
    pub has_more_after: bool,
}

/// 按稳定 Message ID 读取包含目标消息的一页标准 Conversation。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetConversationPageAroundMessageRequest {
    pub owner: ConversationOwner,
    pub message_id: MessageId,
    /// 省略时读取 10 个完整 Run 批次。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub turn_limit: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetConversationPageAroundMessageResult {
    pub snapshot: ObservedSnapshot<ConversationPage>,
    pub anchor_message_id: MessageId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetToolDetailRequest {
    pub owner: ConversationOwner,
    pub message_id: MessageId,
    pub call_id: ToolCallId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetToolDetailResult {
    pub snapshot: ObservedSnapshot<ToolDetailSnapshot>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct PrioritizeQueuedInputRequest {
    pub session_id: SessionId,
    pub input_id: InputId,
    pub expected_revision: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct PrioritizeQueuedInputResult {
    pub queue: QueueSnapshot,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct InterruptRunRequest {
    pub session_id: SessionId,
    pub run_id: RunId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct InterruptRunResult {
    pub run: RunSnapshot,
    pub queue: QueueSnapshot,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ResumeQueuedInputRequest {
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub input_id: Option<InputId>,
    pub expected_revision: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ResumeQueuedInputResult {
    pub queue: QueueSnapshot,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct RejectApprovalAndStopRunRequest {
    pub session_id: SessionId,
    pub approval_id: ApprovalId,
    pub expected_queue_revision: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct RejectApprovalAndStopRunResult {
    pub run: RunSnapshot,
    pub approvals: ApprovalQueueSnapshot,
}

/// 防止未来新增 credential 字段时静默进入 Desktop 生成类型。
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_context_is_optional_on_the_wire_without_turning_unknown_into_zero() {
        let old = serde_json::json!({ "accumulated": null });
        let parsed: ChildTaskUsageSnapshot = serde_json::from_value(old.clone()).unwrap();
        assert!(parsed.context.is_none());
        assert_eq!(serde_json::to_value(parsed).unwrap(), old);
        let measured = ChildTaskUsageSnapshot {
            accumulated: None,
            context: Some(ContextUsageSnapshot {
                calibration_pending: None,
                accuracy: ContextUsageAccuracy::Estimated,
                mode: ContextManagementModeSnapshot::LocalSummary,
                used_tokens: Some(123),
                window_tokens: 8192,
                usage_basis_points: Some(150),
            }),
        };
        assert_eq!(
            serde_json::from_value::<ChildTaskUsageSnapshot>(
                serde_json::to_value(&measured).unwrap()
            )
            .unwrap(),
            measured
        );
    }

    #[test]
    fn application_capabilities_default_new_mcp_fields_for_older_snapshots() {
        let capabilities = serde_json::from_value::<ApplicationCapabilities>(serde_json::json!({
            "conversation_paging": true,
            "conversation_search": true,
            "tool_detail": true,
            "queue_control": true,
            "approval_queue": true,
            "child_task_view": true
        }))
        .expect("deserialize older capability snapshot");

        assert!(!capabilities.mcp_tools);
        assert!(!capabilities.mcp_management);
        assert!(!capabilities.session_commands);
    }

    #[test]
    fn product_projection_schema_contains_no_credentials() {
        let source = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packages/assistant-protocol/src/generated/assistant-protocol.ts"
        ));
        // 精确匹配字段标识，has_api_key 是安全布尔摘要，不能被 api_key 的子串检查误报。
        let identifiers = source.to_ascii_lowercase();
        for forbidden in ["access_token", "api_key", "authorization"] {
            assert!(
                !identifiers
                    .split(|character: char| !character.is_ascii_alphanumeric() && character != '_')
                    .any(|identifier| identifier == forbidden),
                "generated bindings contain forbidden field {forbidden}"
            );
        }
    }

    #[test]
    fn conversation_item_preserves_segment_order_on_the_wire() {
        let message = AssistantMessageSnapshot {
            inherited: false,
            partial: false,
            run_created_at_ms: None,
            run_started_at_ms: None,
            message_id: MessageId::new("message-1").expect("message id"),
            run_id: None,
            attempt: None,
            step: None,
            created_at_ms: None,
            finished_at_ms: None,
            status: None,
            segments: vec![
                AssistantSegment::Reasoning {
                    source: Default::default(),
                    part_id: PartId::new("reasoning-1").expect("part id"),
                    text: "inspect".to_owned(),
                },
                AssistantSegment::Text {
                    part_id: PartId::new("text-1").expect("part id"),
                    text: "working".to_owned(),
                },
                AssistantSegment::ToolGroup { tools: Vec::new() },
                AssistantSegment::Reasoning {
                    source: Default::default(),
                    part_id: PartId::new("reasoning-2").expect("part id"),
                    text: "verify".to_owned(),
                },
            ],
            usage: None,
            can_fork: false,
            fork_point: None,
            feedback: None,
        };

        let value = serde_json::to_value(message).expect("serialize message");
        let types = value["segments"]
            .as_array()
            .expect("segments")
            .iter()
            .map(|segment| segment["type"].as_str().expect("segment type"))
            .collect::<Vec<_>>();
        assert_eq!(types, ["reasoning", "text", "tool_group", "reasoning"]);
    }

    #[test]
    fn observed_conversation_page_round_trips_with_an_opaque_cursor() {
        let snapshot = ObservedSnapshot {
            observed_at_ms: None,
            observed_sequence: 17,
            value: ConversationPage {
                child_tasks: Vec::new(),
                owner: ConversationOwner::MainSession {
                    session_id: SessionId::new("session-1").expect("session id"),
                },
                generation: 3,
                items: Vec::new(),
                previous_cursor: Some("opaque:do-not-parse".to_owned()),
                has_more: true,
            },
        };
        let value = serde_json::to_value(&snapshot).expect("serialize snapshot");
        assert_eq!(value["observed_sequence"], 17);
        assert_eq!(value["value"]["owner"]["type"], "main_session");
        assert_eq!(value["value"]["previous_cursor"], "opaque:do-not-parse");
        assert_eq!(
            serde_json::from_value::<ObservedSnapshot<ConversationPage>>(value)
                .expect("deserialize snapshot"),
            snapshot
        );
    }

    #[test]
    fn session_tool_image_origin_has_a_stable_public_wire_value() {
        let value = serde_json::to_value(ToolFileResourceOrigin::SessionToolImage)
            .expect("serialize origin");
        assert_eq!(value, "session_tool_image");
        assert_eq!(
            serde_json::from_value::<ToolFileResourceOrigin>(value).expect("deserialize origin"),
            ToolFileResourceOrigin::SessionToolImage
        );
    }
}
