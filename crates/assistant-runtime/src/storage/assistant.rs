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
    Page { before: Option<i64>, limit: u32 },
    Message(AssistantMessageId),
    Receipt(ChatReceipt),
    Pending { after: i64, limit: u32 },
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
}

#[derive(Clone, Debug)]
pub struct StoredAssistantAvatar {
    pub hash: String,
    pub media_type: String,
    pub bytes: Vec<u8>,
}

pub const MAX_ASSISTANT_AVATAR_BYTES: u64 = 1024 * 1024;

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
