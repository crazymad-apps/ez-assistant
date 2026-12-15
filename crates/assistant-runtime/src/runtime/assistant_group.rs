//! 内置群（v0.36.0 F02）：主人与若干助理共用一条消息记录。
//!
//! 主人的群消息按转交记录交给成员助理与主人的对话，由该助理的私聊转交者与私聊来信串行处理；
//! 助理用 `publish_message` 回到群里。群不经接待会话，也不进外部渠道。

use super::{AssistantRuntime, now_ms};
use crate::{
    AssistantLookup, ChatPartLayout, GroupChange, GroupLookup, GroupRead, GroupReceipt,
    NewGroupMessage, RuntimeError, RuntimeResult, StoreError, StoreErrorKind, StoredGroup,
};
use assistant_protocol::{
    AssistantChatFile, AssistantFileId, AssistantGroupChatPage, AssistantGroupId,
    AssistantGroupMessage, AssistantGroupSnapshot, AssistantGroupTarget, AssistantId,
    AssistantMessageId, CreateAssistantGroupRequest, GetAssistantGroupChatRequest,
    ListAssistantGroupsResult, MAX_GROUP_NAME_CHARS, MIN_GROUP_ASSISTANTS, RuntimeEvent,
    SendAssistantGroupMessageRequest, UpdateAssistantGroupRequest,
};
use std::sync::Arc;

const GROUP_NOT_FOUND: RuntimeError = RuntimeError::InvalidRequest {
    reason: "assistant group was not found",
};

fn store_error(error: StoreError) -> RuntimeError {
    match (error.kind(), error.message()) {
        (StoreErrorKind::ResourceUnavailable, _) => RuntimeError::AssistantChatUploadUnavailable,
        (StoreErrorKind::InvalidInput, ChatPartLayout::INVALID_IMAGE) => {
            RuntimeError::InvalidRequest {
                reason: ChatPartLayout::INVALID_IMAGE,
            }
        }
        (StoreErrorKind::InvalidInput, crate::GROUP_MISSING) => GROUP_NOT_FOUND,
        (StoreErrorKind::InvalidInput, crate::GROUP_MEMBER_MISSING) => {
            RuntimeError::AssistantNotFound
        }
        _ => RuntimeError::from_store("assistant group", error),
    }
}

fn fresh_id(prefix: &str) -> RuntimeResult<String> {
    crate::id::generate(prefix).map_err(|_| RuntimeError::InternalStateUnavailable {
        component: "assistant group identity",
    })
}

pub(crate) fn group_message_id() -> RuntimeResult<AssistantMessageId> {
    let id = fresh_id(crate::GROUP_MESSAGE_ID_PREFIX.trim_end_matches('_'))?;
    AssistantMessageId::new(id).map_err(|_| RuntimeError::InternalStateUnavailable {
        component: "group message id",
    })
}

/// 群消息 ID 带固定前缀，与私聊消息区分。
pub(crate) fn is_group_message(id: &str) -> bool {
    id.starts_with(crate::GROUP_MESSAGE_ID_PREFIX)
}

fn checked_name(name: &str) -> RuntimeResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_GROUP_NAME_CHARS {
        return Err(RuntimeError::InvalidRequest {
            reason: "group name must be 1 to 40 characters",
        });
    }
    Ok(name.to_owned())
}

/// 去重并保持顺序。
fn distinct(ids: Vec<AssistantId>) -> Vec<AssistantId> {
    let mut seen = Vec::with_capacity(ids.len());
    for id in ids {
        if !seen.contains(&id) {
            seen.push(id);
        }
    }
    seen
}

impl AssistantRuntime {
    pub(super) async fn assistant_group(
        &self,
        id: &AssistantGroupId,
    ) -> RuntimeResult<StoredGroup> {
        self.store
            .assistant_groups(GroupLookup::Id(id.clone()))
            .await
            .map_err(store_error)?
            .pop()
            .ok_or(GROUP_NOT_FOUND)
    }

    pub async fn list_assistant_groups(&self) -> RuntimeResult<ListAssistantGroupsResult> {
        self.ensure_running()?;
        Ok(ListAssistantGroupsResult {
            groups: self
                .store
                .assistant_groups(GroupLookup::All)
                .await
                .map_err(store_error)?
                .iter()
                .map(StoredGroup::snapshot)
                .collect(),
        })
    }

    /// 至少两个助理；群名留空时用成员名称拼成。同一请求键重复提交返回首次结果。
    pub async fn create_assistant_group(
        &self,
        request: CreateAssistantGroupRequest,
    ) -> RuntimeResult<AssistantGroupSnapshot> {
        let _op = self.operation_gate.read().await;
        self.ensure_running()?;
        if let Some(existing) = self
            .store
            .assistant_groups(GroupLookup::CreateKey(request.idempotency_key.clone()))
            .await
            .map_err(store_error)?
            .pop()
        {
            return Ok(existing.snapshot());
        }
        let members = distinct(request.assistant_ids);
        if members.len() < MIN_GROUP_ASSISTANTS {
            return Err(RuntimeError::InvalidRequest {
                reason: "a group needs at least two assistants",
            });
        }
        let name = match request.name.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => checked_name(name)?,
            _ => {
                let active = self
                    .store
                    .assistants(AssistantLookup::Active)
                    .await
                    .map_err(store_error)?;
                let names: Vec<_> = members
                    .iter()
                    .filter_map(|id| {
                        active
                            .iter()
                            .find(|a| &a.item.assistant.assistant_id == id)
                            .map(|a| a.item.assistant.name.clone())
                    })
                    .collect();
                if names.len() != members.len() {
                    return Err(RuntimeError::AssistantNotFound);
                }
                names
                    .join("、")
                    .chars()
                    .take(MAX_GROUP_NAME_CHARS)
                    .collect()
            }
        };
        let group_id = AssistantGroupId::new(fresh_id("grp")?).map_err(|_| {
            RuntimeError::InternalStateUnavailable {
                component: "group id",
            }
        })?;
        let group = self
            .store
            .save_assistant_group(GroupChange::Create {
                group_id,
                name,
                members,
                idempotency_key: request.idempotency_key,
                created_at_ms: now_ms()?,
            })
            .await
            .map_err(store_error)?
            .ok_or(GROUP_NOT_FOUND)?;
        self.publish(RuntimeEvent::AssistantGroupsChanged);
        Ok(group.snapshot())
    }

    /// 改名、加入或移出成员；移出的成员不再收到该群消息，进行中的回复也发不进群。
    pub async fn update_assistant_group(
        &self,
        request: UpdateAssistantGroupRequest,
    ) -> RuntimeResult<AssistantGroupSnapshot> {
        let _op = self.operation_gate.read().await;
        self.ensure_running()?;
        let name = request.name.as_deref().map(checked_name).transpose()?;
        let group = self
            .store
            .save_assistant_group(GroupChange::Update {
                group_id: request.group_id,
                name,
                add: distinct(request.add),
                remove: request.remove,
                updated_at_ms: now_ms()?,
            })
            .await
            .map_err(store_error)?
            .ok_or(GROUP_NOT_FOUND)?;
        self.publish(RuntimeEvent::AssistantGroupsChanged);
        Ok(group.snapshot())
    }

    /// 解散：删除群、成员、消息与转交记录；各助理的对话不动。
    pub async fn delete_assistant_group(
        &self,
        target: AssistantGroupTarget,
    ) -> RuntimeResult<AssistantGroupTarget> {
        let _op = self.operation_gate.read().await;
        self.ensure_running()?;
        self.store
            .save_assistant_group(GroupChange::Delete {
                group_id: target.group_id.clone(),
            })
            .await
            .map_err(store_error)?;
        self.publish(RuntimeEvent::AssistantGroupsChanged);
        Ok(target)
    }

    pub async fn get_assistant_group_chat(
        &self,
        request: GetAssistantGroupChatRequest,
    ) -> RuntimeResult<AssistantGroupChatPage> {
        self.ensure_running()?;
        let limit = request.limit.unwrap_or(50);
        if !(1..=100).contains(&limit) || request.before_sequence.is_some_and(|n| n <= 0) {
            return Err(RuntimeError::InvalidRequest {
                reason: "invalid assistant group chat page",
            });
        }
        self.assistant_group(&request.group_id).await?;
        let mut messages = self
            .store
            .group_messages(GroupRead::Page {
                group_id: request.group_id,
                before: request.before_sequence,
                limit: limit + 1,
            })
            .await
            .map_err(store_error)?;
        let more = messages.len() > limit as usize;
        messages.truncate(limit as usize);
        let next_cursor = messages.last().filter(|_| more).map(|m| m.sequence);
        Ok(AssistantGroupChatPage {
            messages,
            next_cursor,
        })
    }

    /// 可靠接纳不等待模型；客户端取消等待时，已交给 Runtime 的提交仍负责唤醒转交。
    pub async fn send_assistant_group_message(
        self: &Arc<Self>,
        request: SendAssistantGroupMessageRequest,
    ) -> RuntimeResult<AssistantGroupMessage> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let runtime = self.clone();
        self.tasks.spawn(
            async move {
                let _ = tx.send(runtime.accept_group_message(request).await);
            },
            async {},
        );
        rx.await
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "group message acceptance",
            })?
    }

    async fn accept_group_message(
        self: &Arc<Self>,
        request: SendAssistantGroupMessageRequest,
    ) -> RuntimeResult<AssistantGroupMessage> {
        let _op = self.operation_gate.read().await;
        self.ensure_running()?;
        let group = self.assistant_group(&request.group_id).await?;
        let (parts, files) = super::assistant_chat::chat_layout(request.parts)?;
        let mentions = distinct(request.mentions);
        if !mentions.iter().all(|id| group.has_member(id)) {
            return Err(RuntimeError::InvalidRequest {
                reason: "mention only assistants in this group",
            });
        }
        if let Some(reply) = &request.reply_to_message_id {
            self.group_reply_target(&group.group_id, reply).await?;
        }
        let message = self
            .store
            .append_group_message(NewGroupMessage {
                group_id: group.group_id.clone(),
                message_id: group_message_id()?,
                receipt: GroupReceipt::Owner(request.idempotency_key),
                parts,
                files,
                mentions: (!mentions.is_empty()).then_some(mentions),
                reply_to: request.reply_to_message_id,
                created_at_ms: now_ms()?,
            })
            .await
            .map_err(store_error)?;
        self.group_chat_changed(&message);
        for member in &group.members {
            self.wake_chat_delivery(member.assistant_id.clone(), false);
        }
        Ok(message)
    }

    pub async fn begin_group_upload(&self, id: &AssistantGroupId) -> RuntimeResult<()> {
        self.ensure_running()?;
        self.assistant_group(id).await.map(|_| ())
    }

    /// 主人上传的群文件；发送消息时绑定，未发送的随聊天上传一起过期。
    pub async fn upload_group_file(
        &self,
        id: AssistantGroupId,
        upload: crate::StagedBlobUpload,
    ) -> RuntimeResult<AssistantChatFile> {
        let _op = self.operation_gate.read().await;
        self.ensure_running()?;
        self.store
            .save_group_file(crate::NewGroupFile {
                group_id: id,
                source: None,
                file_id: super::assistant_chat::file_id()?,
                content: crate::ChatFileSource::Upload(upload),
                created_at_ms: now_ms()?,
            })
            .await
            .map_err(store_error)
    }

    pub async fn resolve_group_file(
        &self,
        id: AssistantGroupId,
        file: AssistantFileId,
    ) -> RuntimeResult<crate::StoredChatFile> {
        self.ensure_running()?;
        self.store
            .get_group_file(id, file)
            .await
            .map_err(store_error)?
            .ok_or(RuntimeError::AssistantChatReferenceInvalid)
    }

    /// 引用必须是同一群的消息。
    pub(super) async fn group_reply_target(
        &self,
        group: &AssistantGroupId,
        reply: &AssistantMessageId,
    ) -> RuntimeResult<AssistantGroupMessage> {
        self.store
            .group_messages(GroupRead::Message(reply.clone()))
            .await
            .map_err(store_error)?
            .pop()
            .filter(|m| &m.group_id == group)
            .ok_or(RuntimeError::AssistantChatReferenceInvalid)
    }

    pub(super) fn group_chat_changed(&self, message: &AssistantGroupMessage) {
        self.publish(RuntimeEvent::AssistantGroupChatChanged {
            group_id: message.group_id.clone(),
            sequence: message.sequence,
        });
        self.publish(RuntimeEvent::AssistantGroupsChanged);
    }
}
