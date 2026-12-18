//! v0.37.1 助理调试视图的查询契约。
//!
//! 只服务开发者在桌面端打开的调试页：按一个助理汇总它的主控、分身、工作会话与相关对象，
//! 读取对通用会话命令隐藏的会话，并允许清空这些会话。除清空外全部只读；
//! 其他产品界面不消费这些类型。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    AssistantContactId, AssistantContactSnapshot, AssistantGroupSnapshot, AssistantId,
    AssistantMessageId, AssistantReceptionMode, GetChildTaskViewRequest, GetChildTaskViewResult,
    GetConversationPageAroundMessageRequest, GetConversationPageAroundMessageResult,
    GetConversationPageAroundRunRequest, GetConversationPageAroundRunResult, GetSessionViewRequest,
    GetSessionViewResult, GetSystemContextRequest, GetSystemContextResult, GetToolDetailRequest,
    GetToolDetailResult, InputId, ListConversationPageRequest, ListConversationPageResult,
    MessageId, ScheduleSnapshot, SessionId, SessionSummary, WorkspaceId,
};

/// 会话在助理内部的职责。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AssistantDebugSessionKind {
    /// 与主人私聊并参与内置群的主控会话。
    Controller,
    /// 接待一位联系人或一个外部群的分身会话。
    Reception,
    /// 主控或分身拉起的工作会话。
    Work,
}

/// 图谱中的一张会话卡片。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantDebugSession {
    pub kind: AssistantDebugSessionKind,
    /// 分身及其工作会话所属的联系人或外部群；主控与主人一侧的工作会话为空。
    pub contact_id: Option<AssistantContactId>,
    pub summary: SessionSummary,
    /// 等待回答的提问数；状态读取失败时为空。
    pub pending_question_count: Option<u32>,
}

/// 图谱中的一位联系人或一个外部群。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantDebugContact {
    pub contact: AssistantContactSnapshot,
    /// 当前生效的接待方式：群取自己的设置，个人取所在渠道的设置。
    pub reception_mode: AssistantReceptionMode,
    /// 汇总水位之后更新过的登记事项数。
    pub unsummarized_matter_count: u32,
    /// 等待主人确认的委托与交付数。
    pub pending_confirmation_count: u32,
}

/// 与另一位助理的通信汇总，计数均从当前助理的角度。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantDebugPeer {
    pub assistant_id: AssistantId,
    pub requests_sent: u32,
    pub requests_received: u32,
    pub replies_sent: u32,
    pub replies_received: u32,
    pub last_exchanged_at_ms: i64,
    /// 双方参与的链中因上限暂停的条数。
    pub paused_chain_count: u32,
}

/// 图谱中工作会话所在的工作区。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantDebugWorkspace {
    pub workspace_id: WorkspaceId,
    pub label: String,
    /// 主人已从项目列表移除；会话仍按原名称分组。
    pub removed: bool,
}

/// 一个助理当前全部会话及其关系的快照。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantDebugGraph {
    pub assistant_id: AssistantId,
    /// 活动会话，以及最近归档的若干工作会话。
    pub sessions: Vec<AssistantDebugSession>,
    pub contacts: Vec<AssistantDebugContact>,
    pub peers: Vec<AssistantDebugPeer>,
    /// 该助理所在的内置群。
    pub groups: Vec<AssistantGroupSnapshot>,
    /// 该助理名下的定时计划。
    pub schedules: Vec<ScheduleSnapshot>,
    /// 汇总水位之后更新过的登记事项，最近更新在前。
    pub matters: Vec<AssistantDebugMatter>,
    /// `sessions` 用到的工作区。v0.37.2 起提供，旧 Host 缺省为空。
    #[serde(default)]
    pub workspaces: Vec<AssistantDebugWorkspace>,
}

/// 登记事项的状态。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AssistantDebugMatterStatus {
    Open,
    WaitingOwner,
    Done,
    Dropped,
}

/// 一条尚未汇总给助理的登记事项。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantDebugMatter {
    pub matter_id: String,
    /// 提出人；主人本人在群里提出时为空。
    pub requester_contact_id: Option<AssistantContactId>,
    /// 登记所在的单聊联系人或外部群。
    pub place_contact_id: AssistantContactId,
    pub summary: String,
    pub status: AssistantDebugMatterStatus,
    pub progress: String,
    pub promises: String,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetAssistantDebugGraphRequest {
    pub assistant_id: AssistantId,
}

/// 助理间消息的种类。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AssistantPeerMessageKind {
    Request,
    Reply,
}

/// 委托链暂停的原因，对应三项协作上限。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AssistantChainPauseReason {
    Assistants,
    RoundTrips,
    Messages,
}

/// 两位助理之间的一条来往记录。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantPeerExchange {
    pub message_id: AssistantMessageId,
    /// 是否由查询的助理发出。
    pub outgoing: bool,
    pub kind: AssistantPeerMessageKind,
    pub in_reply_to: Option<AssistantMessageId>,
    pub chain_id: InputId,
    pub chain_paused: Option<AssistantChainPauseReason>,
    /// 正文前 200 字。
    pub summary: String,
    pub created_at_ms: i64,
    /// 送达的会话（收件方主控）；收件助理已删除时为空。
    pub target_session_id: Option<SessionId>,
    /// 送达会话中承载全文的消息；仍在排队，或为 v0.37.1 之前的旧记录时为空。
    pub target_message_id: Option<MessageId>,
}

/// 来往记录的分页位置。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantPeerExchangeCursor {
    pub created_at_ms: i64,
    pub message_id: AssistantMessageId,
}

/// 按时间倒序读取两位助理之间的来往记录。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListAssistantPeerExchangesRequest {
    pub assistant_id: AssistantId,
    pub peer_id: AssistantId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub before: Option<AssistantPeerExchangeCursor>,
    /// 省略时 50 条，允许 1 到 200 条。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantPeerExchangePage {
    pub exchanges: Vec<AssistantPeerExchange>,
    pub next_cursor: Option<AssistantPeerExchangeCursor>,
}

/// 调试页对助理名下会话的一次读取。请求与结果沿用对应的通用读取；
/// 与通用读取的区别是可以读工作会话和分身会话，且会话条目包含内部内容。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum AssistantDebugReadRequest {
    SessionView(GetSessionViewRequest),
    ChildTaskView(GetChildTaskViewRequest),
    ConversationPage(ListConversationPageRequest),
    PageAroundMessage(GetConversationPageAroundMessageRequest),
    PageAroundRun(GetConversationPageAroundRunRequest),
    ToolDetail(GetToolDetailRequest),
    SystemContext(GetSystemContextRequest),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum AssistantDebugReadResult {
    SessionView(Box<GetSessionViewResult>),
    ChildTaskView(Box<GetChildTaskViewResult>),
    ConversationPage(ListConversationPageResult),
    PageAroundMessage(GetConversationPageAroundMessageResult),
    PageAroundRun(GetConversationPageAroundRunResult),
    ToolDetail(Box<GetToolDetailResult>),
    SystemContext(GetSystemContextResult),
}
