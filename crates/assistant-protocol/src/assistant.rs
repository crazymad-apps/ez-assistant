//! 个人助理管理契约。内部主控的 Session 身份只在 Runtime 与 Store 之间传递。
use crate::{
    AssistantId, CustomAgentSelection, IdempotencyKey, ModelSelection, ReasoningEffortKey,
};
use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

#[derive(Clone, Default, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(default)]
pub struct AssistantCapabilities {
    pub deny_shell: bool,
    pub deny_file_access: bool,
    /// 独立安装的 MCP Server 名称；插件自带的 MCP 只看 `plugin_allowlist`。
    pub mcp_allowlist: Vec<String>,
    /// 独立安装的 Skill 名称；插件自带的 Skill 只看 `plugin_allowlist`。
    pub skill_allowlist: Vec<String>,
    /// 插件名称；放行后插件自带的 MCP、Skill 与卡片整体可用，与协作模式的启用方式一致。
    pub plugin_allowlist: Vec<String>,
}

impl AssistantCapabilities {
    /// 独立来源按名称匹配，插件来源只按插件整体匹配。
    pub fn permits_mcp(&self, server: &str, plugin: Option<&str>) -> bool {
        match plugin {
            Some(plugin) => self.permits_plugin(plugin),
            None => self.mcp_allowlist.iter().any(|n| n == server),
        }
    }

    pub fn permits_skill(&self, name: &str, plugin: Option<&str>) -> bool {
        match plugin {
            Some(plugin) => self.permits_plugin(plugin),
            None => self.skill_allowlist.iter().any(|n| n == name),
        }
    }

    pub fn permits_plugin(&self, plugin: &str) -> bool {
        self.plugin_allowlist.iter().any(|p| p == plugin)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantSnapshot {
    pub assistant_id: AssistantId,
    pub name: String,
    pub avatar_hash: Option<String>,
    /// 聊天模型；空值跟随全局默认。
    pub model_selection: Option<ModelSelection>,
    /// 聊天模型的思考强度；空值使用模型默认，模型不支持时执行取不高于它的档位。
    #[serde(default)]
    pub reasoning_effort: Option<ReasoningEffortKey>,
    /// 工作会话和助理定时任务使用的模型；空值与聊天模型相同。
    #[serde(default)]
    pub work_model_selection: Option<ModelSelection>,
    /// 工作模型的思考强度；工作模型为空时不生效，跟随聊天模型的设置。
    #[serde(default)]
    pub work_reasoning_effort: Option<ReasoningEffortKey>,
    /// 主人写给助理的工作说明，在它的所有聊天中生效。
    #[serde(default)]
    pub work_instructions: String,
    /// 定期整理同事和群里事项的间隔（分钟）；0 表示关闭。
    #[serde(default = "default_digest_interval")]
    pub digest_interval_minutes: u32,
    /// v0.37.0：托管渠道。没有指定去向、也不是在回应主人某条来信的消息发到这里。
    #[serde(default)]
    pub default_channel: AssistantDefaultChannel,
    pub specialist_agents: Vec<CustomAgentSelection>,
    pub capabilities: AssistantCapabilities,
    /// 主人在右侧栏开启的消息免打扰；只抑制系统通知，私聊和列表照常更新。
    #[serde(default)]
    pub notifications_muted: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AssistantChatSender {
    Owner,
    /// 外部渠道上的联系人（本组织成员），只出现在该联系人的私聊记录中。
    Contact,
    Assistant,
}

/// 助理接待的一位联系人或一个群；只读投影，账号标识不出 Host。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantContactSnapshot {
    pub contact_id: crate::AssistantContactId,
    pub channel_id: crate::AssistantChannelId,
    pub platform: crate::AssistantChannelPlatform,
    pub display_name: String,
    pub last_message_at_ms: Option<i64>,
    /// 有值表示这是一个群，内容是该群自己的接待设置；个人联系人缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub group_reception: Option<crate::AssistantChannelReception>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListAssistantContactsRequest {
    pub assistant_id: AssistantId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListAssistantContactsResult {
    pub contacts: Vec<AssistantContactSnapshot>,
}

/// 待主人确认的关卡方向：委托（接待会话 → 主人主控）或交付（主人主控 → 接待会话）。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AssistantConfirmationKind {
    Delegation,
    Delivery,
}

/// 待确认事项的用途，供界面显示标题；旧客户端不认识时按 `kind` 显示。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AssistantConfirmationPurpose {
    /// 要交给后台工作办理。
    Work,
    /// 要询问主人。
    Ask,
    /// 后台工作的结果或提问。
    WorkResult,
    /// 主人的答复。
    OwnerReply,
    /// 分身要为联系人新建或修改定时任务（v0.37.2）；修改后放行只替换每次要做的事。
    Schedule,
    /// 订阅（v0.37.2）：`kind` 为委托时是新建或修改订阅，修改后放行只替换处理说明；为交付时是一批待送达的事件。
    Subscription,
}

/// 待确认事项随附的一个文件投影；预览与下载由确认 ID 与下标定位，不暴露物理路径。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantConfirmationFile {
    pub original_name: String,
    pub size_bytes: u64,
    pub media_type: Option<String>,
}

/// 一项等待主人确认的委托或交付；只存在于运行中的 Runtime 内存，Host 重启即清空。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantConfirmationSnapshot {
    pub confirmation_id: crate::AssistantConfirmationId,
    pub assistant_id: AssistantId,
    pub kind: AssistantConfirmationKind,
    /// v0.36.0 起提供；缺省时按 `kind` 理解。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub purpose: Option<AssistantConfirmationPurpose>,
    pub contact_id: crate::AssistantContactId,
    pub contact_name: String,
    pub platform: crate::AssistantChannelPlatform,
    pub message: String,
    pub files: Vec<AssistantConfirmationFile>,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListAssistantConfirmationsRequest {
    pub assistant_id: AssistantId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListAssistantConfirmationsResult {
    pub confirmations: Vec<AssistantConfirmationSnapshot>,
}

/// 分身申请对助理记忆做的变更。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AssistantMemoryRequestAction {
    Create,
    Update,
    Delete,
}

/// 一条待主人处理的助理记忆变更申请。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantMemoryRequestSnapshot {
    pub request_id: String,
    pub contact_id: crate::AssistantContactId,
    pub contact_name: String,
    pub source_session_id: crate::SessionId,
    pub action: AssistantMemoryRequestAction,
    /// 修改与删除的目标条目。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub target_memory_id: Option<String>,
    /// 提出申请时目标条目的分类、正文与修订。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub original_category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub original_content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub original_revision: Option<u64>,
    /// 目标条目的当前内容；已被删除时为空。修订与 `original_revision` 不同即“原条目已变化”。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub current: Option<crate::PinnedMemorySnapshot>,
    /// 新增与修改的建议内容。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub proposed_category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub proposed_content: Option<String>,
    pub reason: String,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListAssistantMemoryRequestsRequest {
    pub assistant_id: AssistantId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListAssistantMemoryRequestsResult {
    pub requests: Vec<AssistantMemoryRequestSnapshot>,
}

/// 主人对一条记忆申请的处理。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AssistantMemoryRequestDecision {
    /// 按建议执行；修改与删除要求目标条目自申请后未变。
    Approve,
    /// 以主人编辑后的内容执行；不适用于删除。
    ApproveEdited {
        category: String,
        content: String,
    },
    Reject,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ResolveAssistantMemoryRequestRequest {
    pub assistant_id: AssistantId,
    pub request_id: String,
    pub decision: AssistantMemoryRequestDecision,
}

/// 处理结果。`applied` 为假表示目标已变化或助理记忆已满，申请保留，客户端据最新列表重试。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ResolveAssistantMemoryRequestResult {
    pub applied: bool,
    pub requests: Vec<AssistantMemoryRequestSnapshot>,
    pub collection: crate::PinnedMemoryCollectionSnapshot,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ClearContactMemoriesRequest {
    pub assistant_id: AssistantId,
    pub contact_id: crate::AssistantContactId,
}

/// 主人对一项待确认委托或交付的处理动作。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AssistantConfirmationAction {
    /// 关卡一（委托）：同意放行，可附给主控的补充说明。
    Approve {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        note: Option<String>,
    },
    /// 关卡二（交付）：发送给接待会话，可修改交付正文。
    Send {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        text: Option<String>,
    },
    /// 拒绝该项委托或交付，可填写原因（交付拒绝原因会附在主控回执中）。
    Reject {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        reason: Option<String>,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ResolveAssistantConfirmationRequest {
    pub confirmation_id: crate::AssistantConfirmationId,
    pub action: AssistantConfirmationAction,
}

/// 待确认事项的处理结果。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AssistantConfirmationOutcome {
    /// 已放行并原子投递给目标会话与发送方回执。
    Forwarded,
    /// 已拒绝并已通知发送方。
    Rejected,
    /// 提交后附件被改写或不可读，未送出，已通知发送方重新提交。
    AttachmentChanged,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ResolveAssistantConfirmationResult {
    pub confirmation_id: crate::AssistantConfirmationId,
    pub outcome: AssistantConfirmationOutcome,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantMessagePreview {
    pub sender: AssistantChatSender,
    pub preview: String,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantListItem {
    #[serde(flatten)]
    pub assistant: AssistantSnapshot,
    pub last_message: Option<AssistantMessagePreview>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListAssistantsResult {
    pub assistants: Vec<AssistantListItem>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct CreateAssistantRequest {
    pub name: String,
    #[serde(default)]
    #[ts(as = "Option<Vec<CustomAgentSelection>>", optional)]
    pub specialist_agents: Vec<CustomAgentSelection>,
    #[serde(default)]
    #[ts(as = "Option<AssistantCapabilities>", optional)]
    pub capabilities: AssistantCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub model_selection: Option<ModelSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub reasoning_effort: Option<ReasoningEffortKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub work_model_selection: Option<ModelSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub work_reasoning_effort: Option<ReasoningEffortKey>,
    #[serde(default)]
    #[ts(as = "Option<String>", optional)]
    pub work_instructions: String,
    /// 省略时为每小时。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub digest_interval_minutes: Option<u32>,
    pub idempotency_key: IdempotencyKey,
}

/// v0.37.0：助理的托管渠道（默认渠道）。
///
/// 指向的连接断开或终端被移出时，消息留在内置私聊，设置本身保留。
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AssistantDefaultChannel {
    #[default]
    Builtin,
    /// 已连接的外部平台（钉钉、飞书）。
    Platform {
        platform: crate::AssistantChannelPlatform,
    },
    /// 该助理的一台语音终端。
    Device { device_id: crate::DeviceId },
}

/// 可选的汇总间隔（分钟），0 表示关闭。
pub const DIGEST_INTERVAL_CHOICES: [u32; 5] = [0, 30, 60, 120, 240];

pub const DEFAULT_DIGEST_INTERVAL_MINUTES: u32 = 60;

fn default_digest_interval() -> u32 {
    DEFAULT_DIGEST_INTERVAL_MINUTES
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct UpdateAssistantRequest {
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub clear_avatar: bool,
    pub assistant_id: AssistantId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub specialist_agents: Option<Vec<CustomAgentSelection>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub capabilities: Option<AssistantCapabilities>,
    /// 省略保留当前选择，显式 null 恢复跟随默认。
    #[serde(
        default,
        deserialize_with = "read_selection",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional = nullable, type = "ModelSelection | null")]
    pub model_selection: Option<Option<ModelSelection>>,
    /// 省略保留当前选择，显式 null 恢复为与聊天模型相同。
    #[serde(
        default,
        deserialize_with = "read_selection",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional = nullable, type = "ModelSelection | null")]
    pub work_model_selection: Option<Option<ModelSelection>>,
    /// 省略保留当前设置，显式 null 恢复模型默认；工作模型的思考强度相同。
    #[serde(
        default,
        deserialize_with = "read_selection",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional = nullable, type = "ReasoningEffortKey | null")]
    pub reasoning_effort: Option<Option<ReasoningEffortKey>>,
    #[serde(
        default,
        deserialize_with = "read_selection",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional = nullable, type = "ReasoningEffortKey | null")]
    pub work_reasoning_effort: Option<Option<ReasoningEffortKey>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub work_instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub digest_interval_minutes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub notifications_muted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_channel: Option<AssistantDefaultChannel>,
}

fn read_selection<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(d).map(Some)
}

use crate::{AssistantFileId, AssistantMessageId};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AssistantOwnerStatus {
    Delivered,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantChatFile {
    pub file_id: AssistantFileId,
    pub original_name: String,
    pub size_bytes: u64,
    pub media_type: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AssistantChatPart {
    Text { text: String },
    Image { file: AssistantChatFile },
    File { file: AssistantChatFile },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AssistantChatInputPart {
    Text { text: String },
    Image { file_id: AssistantFileId },
    File { file_id: AssistantFileId },
}

/// 群消息的发言人，与其私聊联系人是同一个人。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantChatSpeaker {
    pub contact_id: crate::AssistantContactId,
    pub display_name: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantChatMessage {
    pub message_id: AssistantMessageId,
    /// 主人发送时的请求键；客户端用正式历史核销待确认的同一条消息。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_idempotency_key: Option<IdempotencyKey>,
    pub sequence: i64,
    pub sender: AssistantChatSender,
    /// 联系人私聊所属的联系人；主人私聊缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub contact_id: Option<crate::AssistantContactId>,
    /// 群来信的发言人；群来信缺省表示主人发言。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub speaker: Option<AssistantChatSpeaker>,
    pub parts: Vec<AssistantChatPart>,
    pub reply_to_message_id: Option<AssistantMessageId>,
    pub created_at_ms: i64,
    pub owner_status: Option<AssistantOwnerStatus>,
    /// 外部渠道：主人来信表示来源平台，助理消息表示发布时冻结的目标平台；缺省为内置 IM。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub channel: Option<crate::AssistantChannelPlatform>,
    /// v0.37.0：`channel = device` 时的终端；桌面端按终端列表显示当前名称。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub channel_device_id: Option<crate::DeviceId>,
    /// 助理消息发往外部渠道时的投递汇总；内置 IM 落盘即完成，不带此字段。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub delivery: Option<AssistantChatDelivery>,
}

/// 一条外部投递消息的汇总结果，由各分段状态派生，不单独保存。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AssistantChatDeliveryState {
    /// 仍有分段等待发送或正在发送。
    Pending,
    Accepted,
    /// 部分分段已被平台接纳，其余明确失败。
    Partial,
    Failed,
    /// 至少一段已发出但结果未知，不会自动重发。
    Unknown,
}

/// 未送达的内容位置（从零计数的 `parts` 下标）与原因码。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantChatDeliveryIssue {
    pub part_index: u32,
    pub code: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantChatDelivery {
    pub state: AssistantChatDeliveryState,
    pub issues: Vec<AssistantChatDeliveryIssue>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SendAssistantMessageRequest {
    pub assistant_id: AssistantId,
    pub parts: Vec<AssistantChatInputPart>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reply_to_message_id: Option<AssistantMessageId>,
    pub idempotency_key: IdempotencyKey,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetAssistantChatRequest {
    pub assistant_id: AssistantId,
    /// 读取某位联系人的接待记录（只读）；缺省为主人私聊。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub contact_id: Option<crate::AssistantContactId>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub before_sequence: Option<i64>,
    #[serde(default)]
    #[ts(optional)]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantChatPage {
    pub messages: Vec<AssistantChatMessage>,
    pub next_cursor: Option<i64>,
    pub typing: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct PrepareDeleteAssistantRequest {
    pub assistant_id: AssistantId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantDeletionImpact {
    pub has_active_work: bool,
    pub message_count: u64,
    pub file_count: u64,
    /// 将随助理取消并删除的计划数。
    #[serde(default)]
    pub schedule_count: u64,
    /// 主人在定时任务页建立、以该助理为汇报目标的计划数；删除后改为不汇报。
    #[serde(default)]
    pub reporting_schedule_count: u64,
    /// 将随助理断开的外部渠道连接（平台）；外部平台上的历史不在本地删除范围内。
    #[serde(default)]
    pub channels: Vec<crate::AssistantChannelPlatform>,
    /// 将随助理清理的联系人数量。
    #[serde(default)]
    pub contact_count: u64,
    /// 将随助理清空的待确认事项数量。
    #[serde(default)]
    pub confirmation_count: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct PrepareDeleteAssistantResult {
    pub impact: AssistantDeletionImpact,
    pub confirmation_token: crate::DeleteConfirmationToken,
    pub expires_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct DeleteAssistantRequest {
    pub assistant_id: AssistantId,
    pub confirmation_token: crate::DeleteConfirmationToken,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct DeleteAssistantResult {
    pub assistant_id: AssistantId,
}

/// 右侧栏文件列表的分页位置：消息顺序号与该消息内的文件位置。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantChatFileCursor {
    pub sequence: i64,
    pub position: u32,
}

/// 按时间倒序读取私聊中已随消息发送的文件；`images_only` 只取图片。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListAssistantChatFilesRequest {
    pub assistant_id: AssistantId,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub images_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub before: Option<AssistantChatFileCursor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
}

/// 一个私聊文件及其所在消息，供预览、下载和定位到原消息。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantChatFileEntry {
    pub file: AssistantChatFile,
    pub message_id: AssistantMessageId,
    pub sequence: i64,
    pub position: u32,
    pub sender: AssistantChatSender,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListAssistantChatFilesResult {
    pub files: Vec<AssistantChatFileEntry>,
    pub next_cursor: Option<AssistantChatFileCursor>,
}

/// 按关键字搜索本私聊的消息文字和文件名，结果按时间倒序。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SearchAssistantChatRequest {
    pub assistant_id: AssistantId,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub before_sequence: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
}

/// 一条命中的消息。`excerpt` 是包含关键字的文字片段，`file` 是文件名命中的首个附件（客户端按
/// 媒体类型显示为缩略图或文件卡片），至少有一项。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantChatSearchHit {
    pub message_id: AssistantMessageId,
    pub sequence: i64,
    pub sender: AssistantChatSender,
    pub created_at_ms: i64,
    pub excerpt: Option<String>,
    pub file: Option<AssistantChatFile>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SearchAssistantChatResult {
    pub hits: Vec<AssistantChatSearchHit>,
    pub next_cursor: Option<i64>,
}

#[cfg(test)]
mod confirmation_tests {
    use super::*;
    use crate::{
        AssistantChannelPlatform, AssistantConfirmationId, AssistantContactId, RuntimeCommand,
        RuntimeCommandResult, RuntimeEvent,
    };

    #[test]
    fn confirmation_commands_and_event_round_trip_with_stable_tags() {
        let confirmation_id = AssistantConfirmationId::new("confirm-1").expect("confirmation id");
        let assistant_id = AssistantId::new("assistant-1").expect("assistant id");
        let contact_id = AssistantContactId::new("contact-1").expect("contact id");

        let list = RuntimeCommand::ListAssistantConfirmations(ListAssistantConfirmationsRequest {
            assistant_id: assistant_id.clone(),
        });
        let list_json = serde_json::to_value(&list).expect("serialize list");
        assert_eq!(list_json["type"], "list_assistant_confirmations");
        assert_eq!(
            serde_json::from_value::<RuntimeCommand>(list_json).expect("deserialize list"),
            list
        );

        for (action, tag) in [
            (
                AssistantConfirmationAction::Approve {
                    note: Some("先确认库存".to_owned()),
                },
                "approve",
            ),
            (
                AssistantConfirmationAction::Send {
                    text: Some("修订后的报价".to_owned()),
                },
                "send",
            ),
            (
                AssistantConfirmationAction::Reject {
                    reason: Some("不能对外透露".to_owned()),
                },
                "reject",
            ),
        ] {
            let resolve =
                RuntimeCommand::ResolveAssistantConfirmation(ResolveAssistantConfirmationRequest {
                    confirmation_id: confirmation_id.clone(),
                    action,
                });
            let json = serde_json::to_value(&resolve).expect("serialize resolve");
            assert_eq!(json["type"], "resolve_assistant_confirmation");
            assert_eq!(json["payload"]["action"]["type"], tag);
            assert_eq!(
                serde_json::from_value::<RuntimeCommand>(json).expect("deserialize resolve"),
                resolve
            );
        }

        let result =
            RuntimeCommandResult::ListAssistantConfirmations(ListAssistantConfirmationsResult {
                confirmations: vec![AssistantConfirmationSnapshot {
                    confirmation_id: confirmation_id.clone(),
                    assistant_id: assistant_id.clone(),
                    kind: AssistantConfirmationKind::Delegation,
                    purpose: Some(AssistantConfirmationPurpose::Ask),
                    contact_id,
                    contact_name: "张三".to_owned(),
                    platform: AssistantChannelPlatform::DingTalk,
                    message: "请问今年报价多少？".to_owned(),
                    files: vec![AssistantConfirmationFile {
                        original_name: "spec.pdf".to_owned(),
                        size_bytes: 128,
                        media_type: Some("application/pdf".to_owned()),
                    }],
                    created_at_ms: 1000,
                    expires_at_ms: 2000,
                }],
            });
        let result_json = serde_json::to_value(&result).expect("serialize result");
        assert_eq!(result_json["type"], "list_assistant_confirmations");
        assert_eq!(result_json["payload"]["confirmations"][0]["purpose"], "ask");
        // 旧 Host 不带用途时仍可读取。
        let mut legacy = result_json["payload"]["confirmations"][0].clone();
        legacy.as_object_mut().unwrap().remove("purpose");
        assert_eq!(
            serde_json::from_value::<AssistantConfirmationSnapshot>(legacy)
                .expect("snapshot without purpose")
                .purpose,
            None
        );
        assert_eq!(
            result_json["payload"]["confirmations"][0]["kind"],
            "delegation"
        );
        assert_eq!(
            serde_json::from_value::<RuntimeCommandResult>(result_json)
                .expect("deserialize result"),
            result
        );

        let resolved = RuntimeCommandResult::ResolveAssistantConfirmation(
            ResolveAssistantConfirmationResult {
                confirmation_id,
                outcome: AssistantConfirmationOutcome::AttachmentChanged,
            },
        );
        let resolved_json = serde_json::to_value(&resolved).expect("serialize resolved");
        assert_eq!(resolved_json["payload"]["outcome"], "attachment_changed");
        assert_eq!(
            serde_json::from_value::<RuntimeCommandResult>(resolved_json)
                .expect("deserialize resolved"),
            resolved
        );

        let event = RuntimeEvent::AssistantConfirmationsChanged { assistant_id };
        let event_json = serde_json::to_value(&event).expect("serialize event");
        assert_eq!(event_json["type"], "assistant_confirmations_changed");
        assert_eq!(
            serde_json::from_value::<RuntimeEvent>(event_json).expect("deserialize event"),
            event
        );
    }
}
