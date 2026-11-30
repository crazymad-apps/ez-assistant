//! 私聊历史由 IM Store 持有。队列只接收渲染后的主人输入，模型回复必须显式发布。
mod browse;
mod delivery;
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
fn file_id() -> RuntimeResult<AssistantFileId> {
    AssistantFileId::new(fresh_id("imfile")?).map_err(|_| RuntimeError::InternalStateUnavailable {
        component: "chat file id",
    })
}

impl AssistantRuntime {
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
                request.assistant_id,
                ChatRead::Page {
                    before: request.before_sequence,
                    limit: limit + 1,
                },
            )
            .await
            .map_err(store_error)?;
        let more = messages.len() > limit as usize;
        messages.truncate(limit as usize);
        let next_cursor = messages.last().filter(|_| more).map(|m| m.sequence);
        let typing = self
            .sessions
            .read()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "sessions",
            })?
            .get(&assistant.controller_session_id)
            .map(|s| s.lock_state().map(|s| s.active_run.is_some()))
            .transpose()?
            .unwrap_or(false);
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
        let id = request.assistant_id;
        let mut parts = Vec::new();
        let mut files = Vec::new();
        for part in request.parts {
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
        let message = self
            .store
            .append_chat_message(NewChatMessage {
                assistant_id: id.clone(),
                message_id: message_id()?,
                receipt: ChatReceipt::Owner(request.idempotency_key),
                parts,
                files,
                reply_to: request.reply_to_message_id,
                created_at_ms: now_ms()?,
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
        });
        self.wake_chat_delivery(id, false);
        Ok(message)
    }
}
