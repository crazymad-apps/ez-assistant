//! 私聊历史由 IM Store 持有。队列只接收渲染后的主人输入，模型回复必须显式发布。
mod browse;
mod delivery;
mod group;
pub(crate) mod outbound;
pub(crate) mod publish;

use super::{AssistantRuntime, assistant::lookup_assistant, now_ms};
use crate::{
    AssistantLookup, ChatFileSource, ChatPartLayout, ChatRead, ChatReceipt, NewChatFile,
    NewChatMessage, RuntimeError, RuntimeResult, StoreError, StoreErrorKind, StoredAssistant,
    StoredChatFile,
};
use assistant_protocol::{
    AssistantChatFile, AssistantChatInputPart, AssistantChatMessage, AssistantChatPage,
    AssistantFileId, AssistantId, AssistantMessageId, GetAssistantChatRequest, RuntimeEvent,
    SendAssistantMessageRequest,
};
use std::{collections::BTreeSet, sync::Arc};

fn store_error(error: StoreError) -> RuntimeError {
    if error.kind() == StoreErrorKind::InvalidInput {
        RuntimeError::AssistantChatReferenceInvalid
    } else {
        RuntimeError::from_store("assistant chat", error)
    }
}
fn fresh_id(prefix: &str) -> RuntimeResult<String> {
    crate::id::generate(prefix).map_err(|_| RuntimeError::InternalStateUnavailable {
        component: "assistant chat identity",
    })
}
fn message_id() -> RuntimeResult<AssistantMessageId> {
    AssistantMessageId::new(fresh_id("im")?).map_err(|_| RuntimeError::InternalStateUnavailable {
        component: "chat message id",
    })
}
pub(in crate::runtime) fn file_id() -> RuntimeResult<AssistantFileId> {
    AssistantFileId::new(fresh_id("imfile")?).map_err(|_| RuntimeError::InternalStateUnavailable {
        component: "chat file id",
    })
}

impl AssistantRuntime {
    /// 某位联系人的接待会话（带联系人的主控）；先查内存，未加载时回查 Store（支持重启后按需恢复）。
    pub(super) async fn reception_session_id(
        &self,
        assistant: &AssistantId,
        contact: &assistant_protocol::AssistantContactId,
    ) -> RuntimeResult<Option<assistant_protocol::SessionId>> {
        {
            let sessions =
                self.sessions
                    .read()
                    .map_err(|_| RuntimeError::InternalStateUnavailable {
                        component: "sessions",
                    })?;
            for session in sessions.values() {
                if session.assistant_id.as_ref() == Some(assistant)
                    && session.contact_id.as_ref() == Some(contact)
                    && session.role()? == crate::SessionRole::Controller
                {
                    return Ok(Some(session.id().clone()));
                }
            }
        }
        Ok(self
            .store
            .assistant_contacts(assistant.clone())
            .await
            .map_err(store_error)?
            .into_iter()
            .find(|c| &c.contact_id == contact)
            .and_then(|c| c.reception_session_id))
    }

    async fn chat_assistant(&self, id: &AssistantId) -> RuntimeResult<StoredAssistant> {
        self.ensure_running()?;
        lookup_assistant(self.store.as_ref(), AssistantLookup::Id(id.clone()))
            .await?
            .ok_or(RuntimeError::AssistantNotFound)
    }
    pub async fn begin_chat_upload(&self, id: &AssistantId) -> RuntimeResult<()> {
        self.chat_assistant(id).await.map(|_| ())
    }
    pub async fn upload_chat_file(
        &self,
        id: AssistantId,
        upload: crate::StagedBlobUpload,
    ) -> RuntimeResult<AssistantChatFile> {
        let _op = self.operation_gate.read().await;
        self.chat_assistant(&id).await?;
        self.store
            .save_chat_file(NewChatFile {
                assistant_id: id,
                source_session: None,
                file_id: file_id()?,
                source: ChatFileSource::Upload(upload),
                created_at_ms: now_ms()?,
            })
            .await
            .map_err(store_error)
    }
    pub async fn resolve_chat_file(
        &self,
        id: AssistantId,
        file: AssistantFileId,
    ) -> RuntimeResult<StoredChatFile> {
        self.chat_assistant(&id).await?;
        self.store
            .get_chat_file(id, file)
            .await
            .map_err(store_error)?
            .ok_or(RuntimeError::AssistantChatReferenceInvalid)
    }
    pub async fn get_assistant_chat(
        &self,
        request: GetAssistantChatRequest,
    ) -> RuntimeResult<AssistantChatPage> {
        let assistant = self.chat_assistant(&request.assistant_id).await?;
        let limit = request.limit.unwrap_or(50);
        if !(1..=100).contains(&limit) || request.before_sequence.is_some_and(|n| n <= 0) {
            return Err(RuntimeError::InvalidRequest {
                reason: "invalid assistant chat page",
            });
        }
        let mut messages = self
            .store
            .chat_messages(
                request.assistant_id.clone(),
                ChatRead::Page {
                    before: request.before_sequence,
                    limit: limit + 1,
                    contact: request.contact_id.clone(),
                },
            )
            .await
            .map_err(store_error)?;
        let more = messages.len() > limit as usize;
        messages.truncate(limit as usize);
        let next_cursor = messages.last().filter(|_| more).map(|m| m.sequence);
        let session = match &request.contact_id {
            None => Some(assistant.controller_session_id.clone()),
            Some(contact) => {
                self.reception_session_id(&request.assistant_id, contact)
                    .await?
            }
        };
        let typing = match session {
            Some(session) => self
                .sessions
                .read()
                .map_err(|_| RuntimeError::InternalStateUnavailable {
                    component: "sessions",
                })?
                .get(&session)
                .map(|s| s.lock_state().map(|s| s.active_run.is_some()))
                .transpose()?
                .unwrap_or(false),
            None => false,
        };
        Ok(AssistantChatPage {
            messages,
            next_cursor,
            typing,
        })
    }

    /// 可靠接纳不等待模型或压缩。客户端取消等待时，已交给 Runtime 的提交仍负责唤醒转交任务。
    pub async fn send_assistant_message(
        self: &Arc<Self>,
        request: SendAssistantMessageRequest,
    ) -> RuntimeResult<AssistantChatMessage> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let runtime = self.clone();
        self.tasks.spawn(
            async move {
                let result = runtime.accept_chat(request).await;
                let _ = tx.send(result);
            },
            async {},
        );
        rx.await
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "chat acceptance",
            })?
    }
    async fn accept_chat(
        self: &Arc<Self>,
        request: SendAssistantMessageRequest,
    ) -> RuntimeResult<AssistantChatMessage> {
        let _op = self.operation_gate.read().await;
        self.chat_assistant(&request.assistant_id).await?;
        let (parts, files) = chat_layout(request.parts)?;
        self.append_owner_message(
            request.assistant_id,
            None,
            None,
            ChatReceipt::Owner(request.idempotency_key),
            parts,
            files,
            request.reply_to_message_id,
            None,
        )
        .await
    }

    /// 可靠保存一条人类一侧来信并唤醒该助理的转交者：`contact` 为空是主人私聊，否则是该联系人或群的
    /// 接待记录；`speaker` 只用于群成员发言。内置 IM 与外部渠道共用；调用方已持有 `operation_gate` 读锁并确认助理有效。
    /// 相同回执重复提交返回首次保存的消息，不重复唤醒转交。
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn append_owner_message(
        self: &Arc<Self>,
        id: AssistantId,
        contact: Option<assistant_protocol::AssistantContactId>,
        speaker: Option<assistant_protocol::AssistantContactId>,
        receipt: ChatReceipt,
        parts: Vec<ChatPartLayout>,
        files: Vec<AssistantFileId>,
        reply_to: Option<AssistantMessageId>,
        channel: Option<crate::ChatChannel>,
    ) -> RuntimeResult<AssistantChatMessage> {
        let message = self
            .store
            .append_chat_message(NewChatMessage {
                assistant_id: id.clone(),
                message_id: message_id()?,
                receipt,
                parts,
                files,
                reply_to,
                created_at_ms: now_ms()?,
                contact_id: contact,
                speaker_id: speaker,
                channel,
                deliveries: Vec::new(),
            })
            .await
            .map_err(|error| match error.kind() {
                StoreErrorKind::ResourceUnavailable => RuntimeError::AssistantChatUploadUnavailable,
                StoreErrorKind::InvalidInput
                    if error.message() == ChatPartLayout::INVALID_IMAGE =>
                {
                    eprintln!(
                        "event=assistant_chat_image_rejected assistant_id={id} cause={:?}",
                        std::error::Error::source(&error)
                    );
                    RuntimeError::InvalidRequest {
                        reason: error.message(),
                    }
                }
                _ => store_error(error),
            })?;
        self.publish(RuntimeEvent::AssistantChatChanged {
            assistant_id: id.clone(),
            sequence: message.sequence,
            contact_id: message.contact_id.clone(),
            silent: false,
        });
        if message.contact_id.is_some() {
            self.publish(RuntimeEvent::AssistantContactsChanged {
                assistant_id: id.clone(),
            });
        }
        self.wake_chat_delivery(id, false);
        Ok(message)
    }
}

/// 把客户端或渠道提交的有序内容拆成版面与文件绑定；空白文字被忽略，同一文件不能出现两次。
pub(super) fn chat_layout(
    input: Vec<AssistantChatInputPart>,
) -> RuntimeResult<(Vec<ChatPartLayout>, Vec<AssistantFileId>)> {
    let mut parts = Vec::new();
    let mut files = Vec::new();
    for part in input {
        parts.push(match part {
            AssistantChatInputPart::Text { text } if !text.trim().is_empty() => {
                ChatPartLayout::Text { text }
            }
            AssistantChatInputPart::Text { .. } => continue,
            AssistantChatInputPart::Image { file_id } => {
                files.push(file_id);
                ChatPartLayout::Image
            }
            AssistantChatInputPart::File { file_id } => {
                files.push(file_id);
                ChatPartLayout::File
            }
        });
    }
    if parts.is_empty() || files.iter().collect::<BTreeSet<_>>().len() != files.len() {
        return Err(RuntimeError::InvalidRequest {
            reason: "send text or distinct chat files",
        });
    }
    Ok((parts, files))
}
