//! 内置群的存储 DTO（v0.36.0 F02）。
//!
//! 群有自己的成员与共享消息记录；主人的群消息按“每个要处理它的助理一条转交记录”交给
//! 各助理的主控。Store 只保证成员、消息与转交记录的一致，不判断谁该回复。

use assistant_protocol::{
    AssistantGroupId, AssistantGroupMessage, AssistantId, AssistantMessageId, IdempotencyKey,
    InputId,
};

/// 群不存在或已解散时 `InvalidInput` 的消息。
pub const GROUP_MISSING: &str = "assistant group does not exist";
/// 成员助理不存在、删除中，或发言助理不在群里时 `InvalidInput` 的消息。
pub const GROUP_MEMBER_MISSING: &str = "assistant is not a group member";

/// 群消息 ID 的前缀；Runtime 据此区分群消息与私聊消息。
pub const GROUP_MESSAGE_ID_PREFIX: &str = "gim_";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredGroupMember {
    pub assistant_id: AssistantId,
    /// 该助理已读到的群消息序号；转交成功时推进。
    pub seen_sequence: i64,
    /// 转交失败的那条群消息；该成员在该群的转交停在这里，恢复扫描或主人重试时从它继续。
    pub failed_sequence: Option<i64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredGroup {
    pub group_id: AssistantGroupId,
    pub name: String,
    /// 按加入时间排列。
    pub members: Vec<StoredGroupMember>,
    pub last_message: Option<AssistantGroupMessage>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl StoredGroup {
    pub fn snapshot(&self) -> assistant_protocol::AssistantGroupSnapshot {
        assistant_protocol::AssistantGroupSnapshot {
            group_id: self.group_id.clone(),
            name: self.name.clone(),
            members: self
                .members
                .iter()
                .map(|m| m.assistant_id.clone())
                .collect(),
            last_message: self.last_message.clone(),
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
        }
    }

    pub fn has_member(&self, id: &AssistantId) -> bool {
        self.members.iter().any(|m| &m.assistant_id == id)
    }
}

#[derive(Clone, Debug)]
pub enum GroupLookup {
    /// 全部群，按最近消息（没有消息时按创建时间）倒序。
    All,
    Id(AssistantGroupId),
    CreateKey(IdempotencyKey),
}

#[derive(Clone, Debug)]
pub enum GroupChange {
    /// 同一请求键重复创建返回首次结果；成员必须是活动助理。
    Create {
        group_id: AssistantGroupId,
        name: String,
        members: Vec<AssistantId>,
        idempotency_key: IdempotencyKey,
        created_at_ms: i64,
    },
    /// 移出的成员同时删除其待转交记录；加入的成员从当前消息之后开始读。
    Update {
        group_id: AssistantGroupId,
        name: Option<String>,
        add: Vec<AssistantId>,
        remove: Vec<AssistantId>,
        updated_at_ms: i64,
    },
    /// 删除群、成员、消息与群文件。
    Delete { group_id: AssistantGroupId },
}

#[derive(Clone, Debug)]
pub enum GroupRead {
    /// 按序号倒序的一页。
    Page {
        group_id: AssistantGroupId,
        before: Option<i64>,
        limit: u32,
    },
    /// 按消息 ID 读取任意群的一条消息。
    Message(AssistantMessageId),
    /// 某成员在 `before` 之前尚未读到的最近 `limit` 条，按序号正序。
    Unseen {
        group_id: AssistantGroupId,
        assistant_id: AssistantId,
        before: i64,
        limit: u32,
    },
}

#[derive(Clone, Debug)]
pub enum GroupReceipt {
    /// 主人发言；同群同键重复提交返回首次结果，并让转交失败的记录重新待转交。
    Owner(IdempotencyKey),
    /// 助理发布；同一助理同一次工具调用重复提交返回首次结果。
    Assistant {
        assistant_id: AssistantId,
        tool_call_id: String,
    },
}

#[derive(Debug)]
pub struct NewGroupMessage {
    pub group_id: AssistantGroupId,
    pub message_id: AssistantMessageId,
    pub receipt: GroupReceipt,
    pub parts: Vec<crate::ChatPartLayout>,
    /// 按版面顺序绑定的群文件；必须是本群尚未绑定的上传或发布。
    pub files: Vec<assistant_protocol::AssistantFileId>,
    /// 被 @ 的助理；`None` 表示没有 @。主人发言未 @ 时交给全部成员，@ 时只交给被 @ 的成员。
    pub mentions: Option<Vec<AssistantId>>,
    pub reply_to: Option<AssistantMessageId>,
    pub created_at_ms: i64,
}

/// 一条待交给某助理主控的群消息：序号大于该成员的已读序号，且为未 @ 的主人消息或 @ 了它的消息。
#[derive(Clone, Debug)]
pub struct PendingGroupHandoff {
    pub group_name: String,
    pub message: AssistantGroupMessage,
    /// 上次转交失败；转交者只在恢复扫描时重试，未重试前该成员在该群的后续消息也等着。
    pub failed: bool,
}

/// 转交结果：有输入时推进该成员的已读序号并清除失败，没有时记下失败序号。成员已移出时不写入。
#[derive(Clone, Debug)]
pub struct GroupHandoff {
    pub assistant_id: AssistantId,
    pub message_id: AssistantMessageId,
    pub input_id: Option<InputId>,
}

/// 一个群文件：主人上传或助理发布，发送时绑定到群消息；未绑定的上传按聊天文件的规则过期。
pub struct NewGroupFile {
    pub group_id: AssistantGroupId,
    /// 助理发布时的来源：助理与它的会话；主人上传为空。
    pub source: Option<(AssistantId, assistant_protocol::SessionId)>,
    pub file_id: assistant_protocol::AssistantFileId,
    pub content: crate::ChatFileSource,
    pub created_at_ms: i64,
}

/// 把群文件登记为某成员与主人对话的附件，供它读取。
#[derive(Clone, Debug)]
pub struct GroupFileLink {
    pub group_id: AssistantGroupId,
    pub file_id: assistant_protocol::AssistantFileId,
    pub assistant_id: AssistantId,
    pub session_id: assistant_protocol::SessionId,
    pub attachment_id: assistant_protocol::AttachmentId,
    pub created_at_ms: i64,
}
