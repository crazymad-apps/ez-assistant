use super::*;
use crate::{AssistantLookup, NewAssistant, StoredAssistant};
use assistant_protocol::{AssistantListItem, AssistantSnapshot};

impl State {
    // 持有 volatile store 的唯一写锁；所有可失败的身份检查先于 Session 和资料登记。
    pub(super) fn insert_assistant(
        &mut self,
        new: NewAssistant,
        controller_session_id: SessionId,
    ) -> Result<(), StoreError> {
        if self.assistants.contains_key(&new.snapshot.assistant_id)
            || self
                .assistants
                .values()
                .any(|(_, key)| key == &new.idempotency_key)
        {
            return Err(conflict("assistant already exists"));
        }
        self.assistants.insert(
            new.snapshot.assistant_id.clone(),
            (
                StoredAssistant {
                    item: AssistantListItem {
                        assistant: new.snapshot,
                        last_message: None,
                    },
                    controller_session_id,
                    deleting: false,
                },
                new.idempotency_key,
            ),
        );
        Ok(())
    }
}

impl VolatileRuntimeStore {
    pub(super) fn assistants(
        &self,
        lookup: AssistantLookup,
    ) -> StoreFuture<'_, Vec<StoredAssistant>> {
        Box::pin(async move {
            let state = self.lock()?;
            let mut list: Vec<_> = state
                .assistants
                .values()
                .filter(|(a, key)| match &lookup {
                    AssistantLookup::Active => !a.deleting,
                    AssistantLookup::Id(id) => id == &a.item.assistant.assistant_id,
                    AssistantLookup::CreateKey(k) => k == key,
                })
                .map(|(a, _)| a.clone())
                .collect();
            list.sort_by_key(|a| {
                (
                    std::cmp::Reverse(
                        a.item
                            .last_message
                            .as_ref()
                            .map_or(a.item.assistant.created_at_ms, |m| m.created_at_ms),
                    ),
                    a.item.assistant.assistant_id.clone(),
                )
            });
            Ok(list)
        })
    }
    pub(super) fn update_assistant(&self, a: AssistantSnapshot) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let (record, _) = state
                .assistants
                .get_mut(&a.assistant_id)
                .filter(|(a, _)| !a.deleting)
                .ok_or_else(|| conflict("assistant is no longer available"))?;
            let id = a.assistant_id.clone();
            let cleared = a.avatar_hash.is_none();
            record.item.assistant = a;
            if cleared {
                state.assistant_avatars.remove(&id);
            }
            Ok(())
        })
    }
}

impl VolatileRuntimeStore {
    pub(super) fn assistant_deletion_scope_inner(
        &self,
        id: assistant_protocol::AssistantId,
    ) -> Result<Option<crate::AssistantDeletionScope>, StoreError> {
        let state = self.lock()?;
        Ok(state
            .assistants
            .get(&id)
            .filter(|(a, _)| !a.deleting)
            .map(|_| crate::AssistantDeletionScope {
                sessions: state
                    .sessions
                    .values()
                    .filter(|s| s.assistant_id.as_ref() == Some(&id))
                    .map(|s| s.session_id.clone())
                    .collect(),
                message_count: state
                    .chat_messages
                    .iter()
                    .filter(|m| m.assistant == id)
                    .count() as u64,
                file_count: state
                    .chat_files
                    .values()
                    .filter(|f| f.assistant == id)
                    .count() as u64,
                contact_count: state
                    .contacts
                    .values()
                    .filter(|c| {
                        c.assistant_id == id
                            && c.group_reception.is_none()
                            && state
                                .chat_messages
                                .iter()
                                .any(|m| m.message.contact_id.as_ref() == Some(&c.contact_id))
                    })
                    .count() as u64,
            }))
    }

    pub(super) fn mark_assistant_deleting_inner(
        &self,
        id: assistant_protocol::AssistantId,
        _now: i64,
    ) -> Result<(), StoreError> {
        let mut state = self.lock()?;
        state
            .assistants
            .get_mut(&id)
            .filter(|(a, _)| !a.deleting)
            .ok_or_else(|| conflict("assistant is no longer active"))?
            .0
            .deleting = true;
        Ok(())
    }
    pub(super) fn finish_assistant_deletion_inner(
        &self,
        id: assistant_protocol::AssistantId,
    ) -> Result<Vec<crate::AcceptedInput>, StoreError> {
        let mut state = self.lock()?;
        if !state.assistants.get(&id).is_some_and(|(a, _)| a.deleting) {
            return Err(conflict("assistant deletion has no marked owner"));
        }
        // 与 Host 一致：名下计划（含其联系人的计划）标记删除（易失 Store 直接移除），
        // 指向该助理的计划改为不汇报。
        state.schedules.retain(|_, plan| match &plan.owner {
            assistant_protocol::ScheduleOwner::User => true,
            assistant_protocol::ScheduleOwner::Assistant { assistant_id }
            | assistant_protocol::ScheduleOwner::Contact { assistant_id, .. } => {
                assistant_id != &id
            }
        });
        state
            .channels
            .retain(|_, channel| channel.assistant_id != id);
        state
            .contacts
            .retain(|_, contact| contact.assistant_id != id);
        state.assistant_memories.remove(&id);
        let remaining: std::collections::BTreeSet<_> = state.contacts.keys().cloned().collect();
        state
            .contact_memories
            .retain(|contact, _| remaining.contains(contact));
        state
            .memory_requests
            .retain(|_, request| request.assistant_id != id);
        state.matters.retain(|_, matter| matter.assistant_id != id);
        for device in state.devices.values_mut() {
            if device.assistant_id.as_ref() == Some(&id) {
                device.assistant_id = None;
            }
        }
        state.matter_digests.remove(&id);
        state
            .subscriptions
            .retain(|_, held| held.subscription.assistant_id != id);
        state.remove_group_member(&id);
        let target = assistant_protocol::ScheduleReportTarget::Assistant {
            assistant_id: id.clone(),
        };
        for plan in state.schedules.values_mut() {
            if plan.settings.report_target == target {
                plan.settings.report_target = assistant_protocol::ScheduleReportTarget::None;
                plan.settings.report_target_invalidated = true;
            }
        }
        let mut pending = Vec::new();
        let mut affected = BTreeSet::new();
        let answered: BTreeSet<_> = state
            .peer_messages
            .values()
            .filter_map(|m| m.reply_to.as_ref())
            .collect();
        for message in state.peer_messages.values() {
            if message.from == id || message.to == id {
                affected.insert(message.chain.clone());
            }
            if message.to != id
                || message.reply_to.is_some()
                || answered.contains(&message.message_id)
            {
                continue;
            }
            let Some((peer, _)) = state
                .assistants
                .get(&message.from)
                .filter(|(a, _)| !a.deleting)
            else {
                continue;
            };
            let session = state
                .sessions
                .get(&peer.controller_session_id)
                .ok_or_else(|| conflict("peer controller is missing"))?;
            pending.push(
                crate::NewStoredInput::peer_deleted(
                    session.session_id.clone(),
                    session.current_variant,
                    message.chain.clone(),
                    message.message_id.clone(),
                    &id,
                    &message.summary,
                )
                .map_err(|_| conflict("invalid peer deletion notification"))?,
            );
        }
        let mut notices = Vec::new();
        for input in pending {
            notices.push(Self::accept_input_locked(&mut state, input, true)?);
        }
        state
            .peer_messages
            .retain(|_, m| m.from != id && m.to != id);
        for m in state.peer_messages.values() {
            affected.remove(&m.chain);
        }
        state
            .paused_chains
            .retain(|chain, _| !affected.contains(chain));
        let sessions: Vec<_> = state
            .sessions
            .values()
            .filter(|s| s.assistant_id.as_ref() == Some(&id))
            .map(|s| s.session_id.clone())
            .collect();
        for session in sessions {
            super::session::purge_session(&mut state, &session);
        }
        state.chat_files.retain(|_, f| f.assistant != id);
        state.chat_messages.retain(|m| m.assistant != id);
        state.chat_deliveries.retain(|d| d.assistant != id);
        state.assistant_avatars.remove(&id);
        state.assistants.remove(&id);
        Ok(notices)
    }
    pub(super) async fn set_assistant_avatar_inner(
        &self,
        id: assistant_protocol::AssistantId,
        upload: crate::StagedBlobUpload,
        now: i64,
    ) -> Result<(), StoreError> {
        let bytes = tokio::fs::read(upload.staging_path).await.map_err(|e| {
            StoreError::with_source(StoreErrorKind::Unavailable, "avatar staging unavailable", e)
        })?;
        let avatar = crate::StoredAssistantAvatar {
            bytes,
            hash: upload.blob_hash,
            media_type: upload
                .media_type
                .ok_or_else(|| conflict("avatar requires media type"))?,
        };
        let mut state = self.lock()?;
        let record = &mut state
            .assistants
            .get_mut(&id)
            .filter(|(a, _)| !a.deleting)
            .ok_or_else(|| conflict("assistant is no longer active"))?
            .0
            .item
            .assistant;
        record.avatar_hash = Some(avatar.hash.clone());
        record.updated_at_ms = now;
        state.assistant_avatars.insert(id, avatar);
        Ok(())
    }
    pub(super) fn assistant_avatar_inner(
        &self,
        id: assistant_protocol::AssistantId,
    ) -> Result<Option<crate::StoredAssistantAvatar>, StoreError> {
        let state = self.lock()?;
        Ok(state
            .assistants
            .get(&id)
            .filter(|(a, _)| !a.deleting)
            .and_then(|_| state.assistant_avatars.get(&id))
            .cloned())
    }
}
