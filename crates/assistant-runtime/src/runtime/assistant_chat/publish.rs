//! 工具装配冻结所属助理、Run 和文件边界；只在执行内提交发布，Tool Result 只返回消息 ID。
use super::*;
use crate::{
    ArtifactFiles, RuntimeStore, StoredAttachment, observation::ObservationCoordinator,
    session::SessionController,
};
use agent_tools::{
    AbsolutePath, FileBatchAuthorizationFacts, FileOperation, Tool, ToolContext, ToolError,
    ToolExecuteFuture, ToolResolution,
};
use agent_types::ToolName;
use assistant_protocol::{AttachmentId, SessionResourceLocator, SessionResourceRoot};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    error::Error,
    path::{Component, Path},
    sync::{
        RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

/// 随发布工具装配到助理主控的本轮提示，已有助理下一轮也使用相同的私聊规则。
pub(crate) const IM_REPLY_INSTRUCTIONS: &str = "\
You are talking to the owner in a private IM chat. Only publish_message sends something they can see.
For EVERY owner-facing reply, including a greeting or a quick answer, call publish_message with a text part in parts. An ordinary final answer is private and never reaches the owner. If the owner explicitly requests silence or no update is appropriate, finish privately with exactly NO_REPLY. For work that will take time, such as reviewing files, researching or preparing a document, first send one short acknowledgement in their language (e.g. 好的，我先核对两份报价。). Send it as a separate publish_message call and wait for its receipt before starting the work. Continue working immediately. If you already acknowledged this task, continue from there.
Write conversational plain text. Lead with the answer, usually in one or two short sentences. Chat bubbles display text literally. Keep Markdown headings, emphasis, tables and code fences in documents. When more explanation belongs in chat, send a few short messages, one point per message, waiting for each publish_message receipt to preserve reading order.
For a report, a draft or other long material, create a Markdown (.md) file, or a genuine Word (.docx) document when requested or more appropriate. Use the available file tools and attach the finished file in a file part with a brief text takeaway. Use an image part to display a picture in the chat. Keep text, image and file parts in reading order. If file creation or delivery fails, explain the blocker briefly. Only claim delivery after publication succeeds.";

/// 单次主人来信的执行状态。工具取得 IM 回执才置位，同一 Run 的续跑和压缩共用它。
#[derive(Default)]
pub(crate) struct ChatReply {
    published: AtomicBool,
    reminded: AtomicBool,
}

impl ChatReply {
    pub(crate) async fn for_input(
        session: &SessionController,
        store: &dyn RuntimeStore,
        input: &assistant_protocol::InputId,
    ) -> RuntimeResult<Option<Arc<Self>>> {
        let Some(assistant) = &session.assistant_id else {
            return Ok(None);
        };
        let key = session
            .lock_state()?
            .inputs
            .get(input)
            .and_then(|record| record.stored.idempotency_key.clone());
        let Some(key) = key.filter(|key| key.as_str().starts_with("im_")) else {
            return Ok(None);
        };
        let id = AssistantMessageId::new(key.as_str())
            .map_err(|_| RuntimeError::AssistantChatReferenceInvalid)?;
        let owner = store
            .chat_messages(assistant.clone(), ChatRead::Message(id))
            .await
            .map_err(store_error)?
            .iter()
            .any(|message| message.sender == assistant_protocol::AssistantChatSender::Owner);
        Ok(owner.then(|| Arc::new(Self::default())))
    }

    /// 允许明确静默。若模型把正文留在内部，给同一 Run 一次显式发布机会。
    pub(crate) fn needs_reminder(&self, text: &str) -> RuntimeResult<bool> {
        if self.published.load(Ordering::Acquire) || text.trim() == "NO_REPLY" {
            return Ok(false);
        }
        if self.reminded.swap(true, Ordering::AcqRel) {
            return Err(RuntimeError::AssistantReplyUnpublished);
        }
        Ok(true)
    }
}

pub(crate) const PUBLICATION_REMINDER: &str = "主人还没有收到本轮回复。上一条普通正文只保存在内部。请立即调用 publish_message 用 parts 中的 text 项把简短答复发到私聊。已完成的操作无需再次执行。仅在确实应当静默时，以 NO_REPLY 结束。";

pub(crate) struct PublishTool {
    pub assistant: AssistantId,
    pub run: assistant_protocol::RunId,
    pub reply: Option<Arc<ChatReply>>,
    pub session: Arc<SessionController>,
    pub store: Arc<dyn RuntimeStore>,
    pub resources: Option<Arc<dyn ArtifactFiles>>,
    pub attachments: Arc<RwLock<BTreeMap<AttachmentId, StoredAttachment>>>,
    pub restricted: bool,
    pub events: ObservationCoordinator,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublishInput {
    /// Ordered content for one message. Use image to display a picture or file to deliver a download.
    parts: Vec<PublishPart>,
    reply_to_message_id: Option<String>,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum PublishPart {
    Text { text: String },
    Image { path: String },
    File { path: String },
}
#[derive(Serialize)]
pub(crate) struct PublishResolved {
    parts: Vec<ChatPartLayout>,
    reply: Option<AssistantMessageId>,
    files: Vec<PublishFile>,
}
#[derive(Serialize)]
pub(in crate::runtime) enum PublishFile {
    Attachment(AttachmentId),
    Resource(String, SessionResourceLocator),
}
pub(crate) struct PublishTextFacts;
impl PublishTool {
    fn storage_failure(&self, operation: &str, error: StoreError) -> ToolError {
        let cause = error.source().unwrap_or(&error);
        eprintln!(
            "event=assistant_publish_failed assistant_id={} run_id={} operation={operation} kind={:?} error={error} cause={cause}",
            self.assistant,
            self.run,
            error.kind()
        );
        ToolError::execution(format!("{operation}: {error}"))
    }
}

/// 文件定位与授权事实由发布和跨会话交接共用，执行时再打开已授权的资源。
pub(in crate::runtime) fn resolve_files(
    session: &SessionController,
    attachments: &RwLock<BTreeMap<AttachmentId, StoredAttachment>>,
    resources: Option<&dyn ArtifactFiles>,
    restricted: bool,
    raw_files: Vec<String>,
) -> Result<(Vec<PublishFile>, Vec<AbsolutePath>), ToolError> {
    let mut files = Vec::new();
    let mut paths = Vec::new();
    for raw in raw_files {
        let path = Path::new(&raw);
        if raw.is_empty()
            || raw.contains('\0')
            || path.components().any(|c| matches!(c, Component::ParentDir))
        {
            return Err(ToolError::invalid_input("invalid publish path"));
        }
        let absolute =
            AbsolutePath::new(Path::new(&session.environment().working_directory).join(path))
                .map_err(|_| ToolError::invalid_input("invalid publish path"))?;
        let attachment = attachments
            .read()
            .map_err(|_| ToolError::execution("attachment index unavailable"))?
            .values()
            .find(|a| {
                &a.session_id == session.id()
                    && Path::new(&a.agent_readable_path) == absolute.as_path()
            })
            .map(|a| a.attachment_id.clone());
        let source = if let Some(a) = attachment {
            PublishFile::Attachment(a)
        } else {
            let locator = resources
                .ok_or_else(|| ToolError::invalid_input("session files are unavailable"))?
                .locate(absolute.as_str())?;
            if restricted && locator.root != SessionResourceRoot::SessionPrivate {
                return Err(ToolError::invalid_input(
                    "only session-private files and attachments may be published",
                ));
            }
            let name = absolute
                .as_path()
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| ToolError::invalid_input("invalid file name"))?
                .to_owned();
            PublishFile::Resource(name, locator)
        };
        paths.push(absolute);
        files.push(source);
    }
    Ok((files, paths))
}

impl PublishFile {
    pub(in crate::runtime) async fn open(
        self,
        resources: Option<&dyn ArtifactFiles>,
    ) -> Result<ChatFileSource, ToolError> {
        Ok(match self {
            Self::Attachment(id) => ChatFileSource::SessionAttachment(id),
            Self::Resource(original_name, locator) => ChatFileSource::Opened {
                original_name,
                file: resources
                    .ok_or_else(|| ToolError::execution("file capability unavailable"))?
                    .open_for_publish(&locator)
                    .await?,
            },
        })
    }
}

impl Tool for PublishTool {
    type Input = PublishInput;
    type Output = String;
    type ResolvedInput = PublishResolved;
    fn name(&self) -> ToolName {
        ToolName::new("publish_message").expect("static tool name")
    }
    fn description(&self) -> String {
        "Publish one ordered message of text, inline images, or downloadable files from session resources to the owner's private chat. Each call creates one bubble and returns its message ID. Use the original IM message ID for an optional reply.".into()
    }
    fn resolve(
        &self,
        input: PublishInput,
    ) -> Result<ToolResolution<Self::ResolvedInput>, ToolError> {
        let semantic = serde_json::to_value(&input)
            .map_err(|_| ToolError::invalid_input("invalid publish input"))?;
        let mut parts = Vec::new();
        let mut raw_files = Vec::new();
        for part in input.parts {
            parts.push(match part {
                PublishPart::Text { text } if !text.trim().is_empty() => {
                    ChatPartLayout::Text { text }
                }
                PublishPart::Text { .. } => continue,
                PublishPart::Image { path } => {
                    raw_files.push(path);
                    ChatPartLayout::Image
                }
                PublishPart::File { path } => {
                    raw_files.push(path);
                    ChatPartLayout::File
                }
            });
        }
        if parts.is_empty() {
            return Err(ToolError::invalid_input("supply at least one content part"));
        }
        let (files, paths) = resolve_files(
            &self.session,
            &self.attachments,
            self.resources.as_deref(),
            self.restricted,
            raw_files,
        )?;
        let reply = input
            .reply_to_message_id
            .map(AssistantMessageId::new)
            .transpose()
            .map_err(|_| ToolError::invalid_input("invalid IM reply id"))?;
        let resolved = PublishResolved {
            parts,
            reply,
            files,
        };
        Ok(if paths.is_empty() {
            ToolResolution::with_facts(resolved, PublishTextFacts, semantic)
        } else {
            ToolResolution::with_facts(
                resolved,
                FileBatchAuthorizationFacts {
                    operation: FileOperation::Read,
                    paths,
                },
                semantic,
            )
        })
    }
    fn execute<'a>(
        &'a self,
        input: Self::ResolvedInput,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, String> {
        Box::pin(async move {
            let call = context
                .call_id()
                .ok_or_else(|| ToolError::execution("publish requires tool call identity"))?;
            let receipt = self
                .session
                .lock_state()
                .map_err(|_| ToolError::execution("session state unavailable"))?
                .journal
                .as_ref()
                .and_then(|journal| {
                    journal.pending_tool_position(&self.run, call, "publish_message")
                })
                .map(|(exchange, index)| {
                    ChatReceipt::Publish(ChatReceipt::publish_key(exchange, index))
                })
                .ok_or_else(|| {
                    ToolError::execution("publication requires a pending tool exchange")
                })?;
            if let Some(existing) = self
                .store
                .chat_messages(self.assistant.clone(), ChatRead::Receipt(receipt.clone()))
                .await
                .map_err(|e| self.storage_failure("read publication receipt", e))?
                .pop()
            {
                if let Some(reply) = &self.reply {
                    reply.published.store(true, Ordering::Release);
                }
                return Ok(existing.message_id.to_string());
            }
            let now =
                now_ms().map_err(|_| ToolError::execution("publication clock unavailable"))?;
            let mut files = Vec::new();
            for selected in input.files {
                if context.cancellation.is_cancelled() {
                    return Err(ToolError::execution("publication cancelled"));
                }
                let source = selected.open(self.resources.as_deref()).await?;
                files.push(
                    self.store
                        .save_chat_file(NewChatFile {
                            assistant_id: self.assistant.clone(),
                            file_id: file_id().map_err(|_| {
                                ToolError::execution("could not allocate chat file ID")
                            })?,
                            created_at_ms: now,
                            source,
                        })
                        .await
                        .map_err(|e| self.storage_failure("save publication attachment", e))?
                        .file_id,
                );
            }
            if context.cancellation.is_cancelled() {
                return Err(ToolError::execution("publication cancelled"));
            }
            let message = self
                .store
                .append_chat_message(NewChatMessage {
                    assistant_id: self.assistant.clone(),
                    message_id: message_id()
                        .map_err(|_| ToolError::execution("could not allocate chat message ID"))?,
                    receipt,
                    parts: input.parts,
                    files,
                    reply_to: input.reply,
                    created_at_ms: now,
                })
                .await
                .map_err(|e| self.storage_failure("append published message", e))?;
            if let Some(reply) = &self.reply {
                reply.published.store(true, Ordering::Release);
            }
            let _ = self.events.send(RuntimeEvent::AssistantChatChanged {
                assistant_id: self.assistant.clone(),
                sequence: message.sequence,
            });
            Ok(message.message_id.to_string())
        })
    }
}
