//! 个人助理管理契约。内部主控的 Session 身份只在 Runtime 与 Store 之间传递。
use crate::{
    AgentCapabilityReference, AssistantId, CustomAgentSelection, IdempotencyKey, ModelSelection,
};
use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

#[derive(Clone, Default, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(default)]
pub struct AssistantCapabilities {
    pub deny_shell: bool,
    pub deny_file_access: bool,
    pub mcp_allowlist: Vec<AgentCapabilityReference>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantSnapshot {
    pub assistant_id: AssistantId,
    pub name: String,
    pub avatar_hash: Option<String>,
    pub model_selection: Option<ModelSelection>,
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
    Assistant,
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
    pub idempotency_key: IdempotencyKey,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub notifications_muted: Option<bool>,
}

fn read_selection<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<ModelSelection>>, D::Error> {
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
    pub parts: Vec<AssistantChatPart>,
    pub reply_to_message_id: Option<AssistantMessageId>,
    pub created_at_ms: i64,
    pub owner_status: Option<AssistantOwnerStatus>,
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
