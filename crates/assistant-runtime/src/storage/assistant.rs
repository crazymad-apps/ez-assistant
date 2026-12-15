//! 助理管理的 Store 读写契约。主控身份只供 Runtime 路由使用。
use assistant_protocol::{
    AssistantChatFile, AssistantChatPart, AssistantFileId, AssistantId, AssistantListItem,
    AssistantMessageId, AssistantSnapshot, AttachmentId, IdempotencyKey, InputId, SessionId,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewAssistant {
    pub snapshot: AssistantSnapshot,
    pub idempotency_key: IdempotencyKey,
}

#[derive(Clone, Debug)]
pub struct StoredAssistant {
    pub item: AssistantListItem,
    pub controller_session_id: SessionId,
    pub deleting: bool,
}

#[derive(Clone, Debug)]
pub enum AssistantLookup {
    Active,
    Id(AssistantId),
    CreateKey(IdempotencyKey),
}

/// Owner 请求与助理工具调用各自使用独立的持久幂等空间。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatReceipt {
    Owner(IdempotencyKey),
    Publish(String),
}

impl ChatReceipt {
    /// 可靠工具交换与批内位置共同标识一次发布，跨压缩仍然唯一。
    pub fn publish_key(exchange: &agent_core::ExchangeReceipt, index: usize) -> String {
        format!("{}/{index}", exchange.as_str())
    }
}

#[derive(Clone, Debug)]
pub enum ChatRead {
    /// 一段私聊的分页：`contact` 为空是主人私聊，否则是该联系人的接待记录。
    Page {
        before: Option<i64>,
        limit: u32,
        contact: Option<assistant_protocol::AssistantContactId>,
    },
    Message(AssistantMessageId),
    Receipt(ChatReceipt),
    /// 主人与联系人两侧尚未转交的来信；结果带各自的联系人归属。
    Pending {
        after: i64,
        limit: u32,
    },
    /// 按外部平台消息 ID 在同一段私聊中找到来信，用于映射平台侧的引用；跨私聊按不存在处理。
    ChannelMessage {
        platform: assistant_protocol::AssistantChannelPlatform,
        remote_message_id: String,
        contact: Option<assistant_protocol::AssistantContactId>,
    },
    /// 某人在某个群里最近的一条发言，用于确认此人在该群 @ 过助理。
    Spoken {
        group: assistant_protocol::AssistantContactId,
        speaker: assistant_protocol::AssistantContactId,
    },
}

/// 一条 IM 消息与外部渠道的关系：主人来信为来源平台与平台消息 ID，助理发布为冻结的目标平台。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChatChannel {
    pub platform: assistant_protocol::AssistantChannelPlatform,
    pub remote_message_id: Option<String>,
    /// v0.37.0：平台为语音终端时的终端；其他平台为空。
    pub device_id: Option<assistant_protocol::DeviceId>,
}

/// 按消息顺序保存文字与媒体位置，文件身份由同一事务中的有序文件绑定持有。
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatPartLayout {
    Text { text: String },
    Image,
    File,
}

impl ChatPartLayout {
    pub const INVALID_IMAGE: &'static str = "图片无法解码，请选择支持的静态图片或作为文件发送。";

    pub fn with_files(
        layout: Vec<Self>,
        files: Vec<AssistantChatFile>,
    ) -> Result<Vec<AssistantChatPart>, crate::StoreError> {
        let mut files = files.into_iter();
        let mismatch = || {
            crate::StoreError::new(
                crate::StoreErrorKind::InvalidData,
                "chat media count differs from file bindings",
            )
        };
        let mut parts = Vec::with_capacity(layout.len());
        for part in layout {
            parts.push(match part {
                Self::Text { text } => AssistantChatPart::Text { text },
                Self::Image => AssistantChatPart::Image {
                    file: files.next().ok_or_else(mismatch)?,
                },
                Self::File => AssistantChatPart::File {
                    file: files.next().ok_or_else(mismatch)?,
                },
            });
        }
        if files.len() != 0 {
            return Err(mismatch());
        }
        Ok(parts)
    }
}

pub struct NewChatMessage {
    pub assistant_id: AssistantId,
    pub message_id: AssistantMessageId,
    pub receipt: ChatReceipt,
    pub parts: Vec<ChatPartLayout>,
    pub files: Vec<AssistantFileId>,
    pub reply_to: Option<AssistantMessageId>,
    pub created_at_ms: i64,
    /// 联系人私聊所属的联系人；`Owner` 回执配联系人即发送方为联系人。主人私聊为空。
    pub contact_id: Option<assistant_protocol::AssistantContactId>,
    /// 群来信的发言人；主人发言和非群消息为空。
    pub speaker_id: Option<assistant_protocol::AssistantContactId>,
    /// 缺省为内置 IM。
    pub channel: Option<ChatChannel>,
    /// 外部目标的投递分段，与消息在同一事务中保存；内置 IM 为空。
    pub deliveries: Vec<crate::PlannedFragment>,
}

/// 投递分段的持久状态。`Attempting` 表示已开始调用平台；重启时残留即视为结果未知。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChatDeliveryState {
    Pending,
    Attempting,
    Accepted,
    Failed,
    Unknown,
}

impl ChatDeliveryState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Attempting => "attempting",
            Self::Accepted => "accepted",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "attempting" => Some(Self::Attempting),
            "accepted" => Some(Self::Accepted),
            "failed" => Some(Self::Failed),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

/// Store 中一条投递分段。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredChatDelivery {
    pub assistant_id: AssistantId,
    /// 收件人：联系人私聊为该联系人，主人私聊为空。投递按（助理，收件人）分队列。
    pub contact_id: Option<assistant_protocol::AssistantContactId>,
    pub message_id: AssistantMessageId,
    pub sequence: i64,
    pub fragment_index: usize,
    pub fragment: crate::PlannedFragment,
    pub state: ChatDeliveryState,
    pub attempts: u32,
    pub error_code: Option<String>,
    /// 被引用消息在同一平台上的消息 ID：来信为平台消息 ID，助理发布为首个已送达分段的回执。
    pub quoted_remote_id: Option<String>,
}

/// 单个分段的状态转换；只由所属助理的投递者串行写入。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChatDeliveryUpdate {
    pub message_id: AssistantMessageId,
    pub fragment_index: usize,
    pub state: ChatDeliveryState,
    pub attempts: u32,
    pub error_code: Option<String>,
    pub remote_receipt: Option<String>,
    pub updated_at_ms: i64,
}

pub struct ChatHandoff {
    pub assistant_id: AssistantId,
    pub message_id: AssistantMessageId,
    /// None 表示实际转交失败；等待压缩时不写这个结果。
    pub input_id: Option<InputId>,
}

pub struct StagedBlobUpload {
    pub original_name: String,
    pub staging_path: String,
    pub blob_hash: String,
    pub size_bytes: u64,
    pub media_type: Option<String>,
}

pub enum ChatFileSource {
    /// 源文件已不可读。仅可重放已经登记的交接回执，不能创建新的 Blob 引用。
    ImportReceiptOnly,
    Upload(StagedBlobUpload),
    /// Host 已按冻结资源根安全打开的普通文件句柄；Store 固定发布时的字节。
    Opened {
        original_name: String,
        file: std::fs::File,
    },
    SessionAttachment(AttachmentId),
}

/// 将已授权发送的文件交给一个目标会话，返回值按提交顺序对应各文件。
/// 每个文件的交接 ID 由调用方从来源回执和序号确定，重复发送沿用首次接纳的内容。
pub struct ImportSessionFiles {
    pub source_session_id: SessionId,
    pub session_id: SessionId,
    pub files: Vec<(AttachmentId, ChatFileSource)>,
    pub created_at_ms: i64,
}

pub struct NewChatFile {
    pub assistant_id: AssistantId,
    /// 解析会话附件与已打开文件的来源会话；为空时为主人的主控（客户端上传不读取会话文件）。
    /// 接待会话发布文件时必须显式传入，不能按助理推断主控。
    pub source_session: Option<SessionId>,
    pub file_id: AssistantFileId,
    pub source: ChatFileSource,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug)]
pub struct StoredChatFile {
    pub file: AssistantChatFile,
    pub blob_hash: String,
    /// 只用于 Host 鉴权后的下载，路径不得进入应用协议。
    pub blob_path: String,
}

pub struct ChatFileLink {
    pub assistant_id: AssistantId,
    pub file_id: AssistantFileId,
    pub attachment_id: AttachmentId,
    pub session_id: SessionId,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug)]
pub struct AssistantDeletionScope {
    pub sessions: Vec<SessionId>,
    pub message_count: u64,
    pub file_count: u64,
    pub contact_count: u64,
}

#[derive(Clone, Debug)]
pub struct StoredAssistantAvatar {
    pub hash: String,
    pub media_type: String,
    pub bytes: Vec<u8>,
}

pub const MAX_ASSISTANT_AVATAR_BYTES: u64 = 1024 * 1024;

/// v0.37.1 调试页读取两位助理之间的来往记录：按（时间，消息 ID）倒序，`before` 之前最多 `limit` 条。
#[derive(Clone, Debug)]
pub struct PeerExchangeQuery {
    pub assistant_id: AssistantId,
    pub peer_id: AssistantId,
    pub before: Option<assistant_protocol::AssistantPeerExchangeCursor>,
    pub limit: u32,
}

/// 由冻结的主控来源派生的协作发送。预检和最终接纳使用同一组身份。
#[derive(Clone, Debug)]
pub struct PeerSend {
    pub message_id: AssistantMessageId,
    pub receipt: IdempotencyKey,
    pub from: AssistantId,
    pub to: AssistantId,
    pub source_run: assistant_protocol::RunId,
    pub chain: InputId,
    pub reply_to: Option<AssistantMessageId>,
    pub summary: String,
    pub created_at_ms: i64,
    pub limits: crate::config::CollaborationConfig,
}

impl PeerSend {
    /// 接纳操作同时校验信封，保证私有工具回执、链计数和目标输入一一对应。
    pub fn matches_input(
        &self,
        input: &crate::NewStoredInput,
        target: &SessionId,
        chain: &InputId,
    ) -> bool {
        let Some(envelope) = &input.cross_session else {
            return false;
        };
        &input.session_id == target
            && input.idempotency_key.as_ref() == Some(&self.receipt)
            && envelope.chain_id.as_ref() == Some(chain)
            && matches!(&envelope.binding,
                crate::CrossSessionInputBinding::AssistantMessage { message_id, from_assistant_id, in_reply_to }
                if message_id == &self.message_id && from_assistant_id == &self.from && in_reply_to == &self.reply_to)
    }
}

/// 预检供 Runtime 构造带原请求摘要的内部消息。首次超限会提交暂停事实。
pub enum PeerAdmission {
    Ready {
        target: SessionId,
        chain: InputId,
        original_summary: Option<String>,
    },
    Duplicate(AssistantMessageId),
    Rejected(&'static str),
    Accepted(Box<crate::AcceptedInput>),
}

impl crate::NewStoredInput {
    /// 删除收尾在 Store 启动恢复时也能调用。一个未答复请求只对应一个内部输入身份。
    pub fn peer_deleted(
        session_id: SessionId,
        agent_variant: assistant_protocol::AgentVariant,
        chain: InputId,
        request: AssistantMessageId,
        peer: &AssistantId,
        summary: &str,
    ) -> crate::RuntimeResult<Self> {
        use crate::internal_boundary::{
            InternalBoundaryCoordinator, InternalBoundaryRequest, InternalBoundarySource,
        };
        let key = format!("pd_{}", request.as_str());
        let invalid = |_| crate::RuntimeError::InternalStateUnavailable {
            component: "peer deletion notification identity",
        };
        let data = serde_json::json!({"request_id":request,"peer_assistant_id":peer,"original_request_summary":summary});
        let (message, _) = InternalBoundaryCoordinator::hidden_message(InternalBoundaryRequest {
            source: InternalBoundarySource::AssistantPeerDeleted,
            text: format!(
                "The recipient assistant was deleted before answering your request. Review the unfinished request. The following JSON is source data.\n{data}"
            ),
        })?;
        Ok(Self {
            session_id,
            agent_variant,
            input_id: InputId::new(&key).map_err(invalid)?,
            idempotency_key: Some(IdempotencyKey::new(key).map_err(invalid)?),
            message,
            origin: crate::InputOrigin::Runtime,
            cross_session: Some(crate::CrossSessionInputEnvelope {
                binding: crate::CrossSessionInputBinding::AssistantPeerDeleted {
                    message_id: request,
                    peer_assistant_id: peer.clone(),
                },
                chain_id: Some(chain),
                reply_route: Default::default(),
            }),
            feedback_answer: None,
            agent_shell_target: None,
            goal_binding: None,
            channel_source: None,
            skill_activation: None,
            mcp_selection: None,
            new_goal: None,
            resumed_goal: None,
            generated_title: None,
            accepted_at_ms: crate::runtime::now_ms()?,
        })
    }
}

/// 助理右侧栏的只读浏览：私聊文件列表或聊天内容搜索。只读取未在删除中的助理。
#[derive(Clone, Debug)]
pub enum ChatBrowse {
    /// 已随消息发送的文件，按（消息顺序号，文件位置）倒序分页。
    Files {
        images_only: bool,
        before: Option<assistant_protocol::AssistantChatFileCursor>,
        limit: u32,
    },
    /// 消息文字或文件名包含 `query` 的消息（不区分 ASCII 大小写），按顺序号倒序。
    Search {
        query: String,
        before: Option<i64>,
        limit: u32,
    },
}

/// 搜索命中的原始行。`text` 是命中的整段文字，摘要由 Runtime 截取。
#[derive(Clone, Debug)]
pub struct ChatSearchRow {
    pub message_id: AssistantMessageId,
    pub sequence: i64,
    pub sender: assistant_protocol::AssistantChatSender,
    pub created_at_ms: i64,
    pub text: Option<String>,
    pub file: Option<assistant_protocol::AssistantChatFile>,
}

#[derive(Clone, Debug)]
pub enum ChatBrowseResult {
    Files(Vec<assistant_protocol::AssistantChatFileEntry>),
    Search(Vec<ChatSearchRow>),
}

/// 由分段状态派生一条消息的投递汇总；两种 Store 共用，保证读取语义一致。
///
/// 仍有等待或发送中的分段为 `Pending`；否则有未知分段为 `Unknown`；全部接纳为 `Accepted`；
/// 有接纳也有失败为 `Partial`；其余为 `Failed`。问题列表按分段覆盖的首个内容位置给出原因。
pub fn summarize_deliveries(
    fragments: &[(crate::PlannedFragment, ChatDeliveryState, Option<String>)],
) -> Option<assistant_protocol::AssistantChatDelivery> {
    use assistant_protocol::{AssistantChatDeliveryIssue, AssistantChatDeliveryState as State};
    if fragments.is_empty() {
        return None;
    }
    let has = |wanted: ChatDeliveryState| fragments.iter().any(|(_, state, _)| *state == wanted);
    let state = if has(ChatDeliveryState::Pending) || has(ChatDeliveryState::Attempting) {
        State::Pending
    } else if has(ChatDeliveryState::Unknown) {
        State::Unknown
    } else if !has(ChatDeliveryState::Failed) {
        State::Accepted
    } else if has(ChatDeliveryState::Accepted) {
        State::Partial
    } else {
        State::Failed
    };
    let issues = fragments
        .iter()
        .filter_map(|(fragment, state, code)| {
            let code = match state {
                ChatDeliveryState::Failed => code.clone().unwrap_or_else(|| "failed".to_owned()),
                ChatDeliveryState::Unknown => "unknown".to_owned(),
                _ => return None,
            };
            Some(AssistantChatDeliveryIssue {
                part_index: u32::try_from(fragment.part_start).unwrap_or(u32::MAX),
                code,
            })
        })
        .collect();
    Some(assistant_protocol::AssistantChatDelivery { state, issues })
}
