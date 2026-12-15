//! 内置群契约（v0.36.0 F02）：主人与若干助理共用一条消息记录。
//!
//! 群消息交给成员助理与主人的同一个对话处理，不经接待会话。
use crate::{
    AssistantChatInputPart, AssistantChatPart, AssistantGroupId, AssistantId, AssistantMessageId,
    AssistantOwnerStatus, IdempotencyKey,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// 新建群时至少要有的助理数。
pub const MIN_GROUP_ASSISTANTS: usize = 2;
/// 群名的字符上限。
pub const MAX_GROUP_NAME_CHARS: usize = 40;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AssistantGroupSender {
    Owner,
    /// 发言的助理；助理删除后保留原标识，客户端显示为已删除。
    Assistant {
        assistant_id: AssistantId,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantGroupMessage {
    pub message_id: AssistantMessageId,
    pub group_id: AssistantGroupId,
    /// 主人发送时的请求键；客户端用正式历史核销待确认的同一条消息。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_idempotency_key: Option<IdempotencyKey>,
    pub sequence: i64,
    pub sender: AssistantGroupSender,
    pub parts: Vec<AssistantChatPart>,
    /// 被 @ 的助理；缺省表示没有 @（主人的消息交给全部成员）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mentions: Option<Vec<AssistantId>>,
    pub reply_to_message_id: Option<AssistantMessageId>,
    pub created_at_ms: i64,
    /// 主人发言的转交结果：有助理转交失败为 `failed`，全部转交为 `delivered`，仍在转交时缺省。
    pub owner_status: Option<AssistantOwnerStatus>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantGroupSnapshot {
    pub group_id: AssistantGroupId,
    pub name: String,
    /// 当前成员（助理），按加入时间排列。
    pub members: Vec<AssistantId>,
    pub last_message: Option<AssistantGroupMessage>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListAssistantGroupsResult {
    /// 按最近消息（没有消息时按创建时间）倒序。
    pub groups: Vec<AssistantGroupSnapshot>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct CreateAssistantGroupRequest {
    /// 留空时用成员名称拼成。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    pub assistant_ids: Vec<AssistantId>,
    pub idempotency_key: IdempotencyKey,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct UpdateAssistantGroupRequest {
    pub group_id: AssistantGroupId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<AssistantId>>", optional)]
    pub add: Vec<AssistantId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<AssistantId>>", optional)]
    pub remove: Vec<AssistantId>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantGroupTarget {
    pub group_id: AssistantGroupId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct GetAssistantGroupChatRequest {
    pub group_id: AssistantGroupId,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub before_sequence: Option<i64>,
    #[serde(default)]
    #[ts(optional)]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantGroupChatPage {
    /// 与私聊相同，按序号倒序（最新在前）。
    pub messages: Vec<AssistantGroupMessage>,
    pub next_cursor: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SendAssistantGroupMessageRequest {
    pub group_id: AssistantGroupId,
    pub parts: Vec<AssistantChatInputPart>,
    /// 被 @ 的成员；缺省或为空表示没有 @，群里所有助理都回复。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<AssistantId>>", optional)]
    pub mentions: Vec<AssistantId>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reply_to_message_id: Option<AssistantMessageId>,
    pub idempotency_key: IdempotencyKey,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sender_and_mentions_serialize_compactly() {
        let sender = AssistantGroupSender::Assistant {
            assistant_id: AssistantId::new("assistant_a").unwrap(),
        };
        assert_eq!(
            serde_json::to_value(&sender).unwrap(),
            serde_json::json!({"type": "assistant", "assistant_id": "assistant_a"})
        );
        let request: SendAssistantGroupMessageRequest = serde_json::from_value(serde_json::json!({
            "group_id": "group_1",
            "parts": [{"type": "text", "text": "大家好"}],
            "idempotency_key": "k1"
        }))
        .unwrap();
        assert!(request.mentions.is_empty(), "no @ means everyone");
    }
}
