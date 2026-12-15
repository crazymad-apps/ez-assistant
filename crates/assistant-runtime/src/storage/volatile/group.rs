//! 内置群（与 Host 语义一致）。

use super::*;
use crate::{
    ChatPartLayout, GroupChange, GroupHandoff, GroupLookup, GroupRead, GroupReceipt,
    NewGroupMessage, PendingGroupHandoff, StoredGroup, StoredGroupMember,
};
use assistant_protocol::{
    AssistantChatPart, AssistantGroupId, AssistantGroupMessage, AssistantGroupSender, AssistantId,
    AssistantOwnerStatus,
};

pub(super) struct Group {
    group_id: AssistantGroupId,
    name: String,
    key: IdempotencyKey,
    members: Vec<StoredGroupMember>,
    created_at_ms: i64,
    updated_at_ms: i64,
}

pub(super) struct Message {
    message: AssistantGroupMessage,
    tool_call: Option<(AssistantId, String)>,
}

pub(super) struct GroupFile {
    group: AssistantGroupId,
    stored: crate::StoredChatFile,
    bound: bool,
    created_at: i64,
}

fn missing_group() -> StoreError {
    StoreError::new(StoreErrorKind::InvalidInput, crate::GROUP_MISSING)
}
fn missing_member() -> StoreError {
    StoreError::new(StoreErrorKind::InvalidInput, crate::GROUP_MEMBER_MISSING)
}

/// 成员是群消息的接收者：不是发言人本人，且消息未 @（仅主人消息）或 @ 了它。
fn targets(message: &AssistantGroupMessage, member: &AssistantId) -> bool {
    let own = matches!(&message.sender,
        AssistantGroupSender::Assistant { assistant_id } if assistant_id == member);
    !own && match &message.mentions {
        None => message.sender == AssistantGroupSender::Owner,
        Some(mentions) => mentions.contains(member),
    }
}

impl State {
    fn active_assistant(&self, id: &AssistantId) -> bool {
        self.assistants.get(id).is_some_and(|(a, _)| !a.deleting)
    }

    /// 主人发言的转交汇总：有成员停在这条为失败，接收成员都已读到为已转交，否则缺省。
    fn with_group_status(&self, mut message: AssistantGroupMessage) -> AssistantGroupMessage {
        if message.sender == AssistantGroupSender::Owner {
            let members: Vec<_> = self
                .groups
                .get(&message.group_id)
                .map(|g| {
                    g.members
                        .iter()
                        .filter(|m| targets(&message, &m.assistant_id))
                        .collect()
                })
                .unwrap_or_default();
            message.owner_status = if members
                .iter()
                .any(|m| m.failed_sequence == Some(message.sequence))
            {
                Some(AssistantOwnerStatus::Failed)
            } else if members.iter().all(|m| m.seen_sequence >= message.sequence) {
                Some(AssistantOwnerStatus::Delivered)
            } else {
                None
            };
        }
        message
    }

    fn stored_group(&self, group: &Group) -> StoredGroup {
        let last_message = self
            .group_messages
            .iter()
            .rev()
            .find(|m| m.message.group_id == group.group_id)
            .map(|m| self.with_group_status(m.message.clone()));
        StoredGroup {
            group_id: group.group_id.clone(),
            name: group.name.clone(),
            members: group.members.clone(),
            last_message,
            created_at_ms: group.created_at_ms,
            updated_at_ms: group.updated_at_ms,
        }
    }

    fn last_group_sequence(&self) -> i64 {
        self.group_messages.last().map_or(0, |m| m.message.sequence)
    }

    /// 未绑定到消息的群文件按截止时间过期。
    pub(super) fn expire_group_files(&mut self, cutoff: i64) {
        self.group_files
            .retain(|_, f| f.bound || f.created_at > cutoff);
    }

    /// 删除助理时移出它所在的全部群；它发过的群消息保留。
    pub(super) fn remove_group_member(&mut self, id: &AssistantId) {
        for group in self.groups.values_mut() {
            group.members.retain(|m| &m.assistant_id != id);
        }
    }
}

impl VolatileRuntimeStore {
    pub(super) fn assistant_groups(
        &self,
        lookup: GroupLookup,
    ) -> StoreFuture<'_, Vec<StoredGroup>> {
        Box::pin(async move {
            let state = self.lock()?;
            let mut groups: Vec<_> = state
                .groups
                .values()
                .filter(|g| match &lookup {
                    GroupLookup::All => true,
                    GroupLookup::Id(id) => &g.group_id == id,
                    GroupLookup::CreateKey(key) => &g.key == key,
                })
                .map(|g| state.stored_group(g))
                .collect();
            groups.sort_by_key(|g| {
                std::cmp::Reverse(
                    g.last_message
                        .as_ref()
                        .map_or(g.created_at_ms, |m| m.created_at_ms),
                )
            });
            Ok(groups)
        })
    }

    pub(super) fn save_assistant_group(
        &self,
        change: GroupChange,
    ) -> StoreFuture<'_, Option<StoredGroup>> {
        Box::pin(async move {
            let mut state = self.lock()?;
            match change {
                GroupChange::Create {
                    group_id,
                    name,
                    members,
                    idempotency_key,
                    created_at_ms,
                } => {
                    if let Some(existing) = state.groups.values().find(|g| g.key == idempotency_key)
                    {
                        return Ok(Some(state.stored_group(existing)));
                    }
                    if !members.iter().all(|id| state.active_assistant(id)) {
                        return Err(missing_member());
                    }
                    let seen = state.last_group_sequence();
                    let group = Group {
                        group_id: group_id.clone(),
                        name,
                        key: idempotency_key,
                        members: members
                            .into_iter()
                            .map(|assistant_id| StoredGroupMember {
                                assistant_id,
                                seen_sequence: seen,
                                failed_sequence: None,
                            })
                            .collect(),
                        created_at_ms,
                        updated_at_ms: created_at_ms,
                    };
                    let stored = state.stored_group(&group);
                    state.groups.insert(group_id, group);
                    Ok(Some(stored))
                }
                GroupChange::Update {
                    group_id,
                    name,
                    add,
                    remove,
                    updated_at_ms,
                } => {
                    if !add.iter().all(|id| state.active_assistant(id)) {
                        return Err(missing_member());
                    }
                    let seen = state.last_group_sequence();
                    let group = state.groups.get_mut(&group_id).ok_or_else(missing_group)?;
                    if let Some(name) = name {
                        group.name = name;
                    }
                    group.members.retain(|m| !remove.contains(&m.assistant_id));
                    for assistant_id in add {
                        if !group.members.iter().any(|m| m.assistant_id == assistant_id) {
                            group.members.push(StoredGroupMember {
                                assistant_id,
                                seen_sequence: seen,
                                failed_sequence: None,
                            });
                        }
                    }
                    group.updated_at_ms = updated_at_ms;
                    let group = &state.groups[&group_id];
                    Ok(Some(state.stored_group(group)))
                }
                GroupChange::Delete { group_id } => {
                    state.groups.remove(&group_id).ok_or_else(missing_group)?;
                    state
                        .group_messages
                        .retain(|m| m.message.group_id != group_id);
                    state.group_files.retain(|_, f| f.group != group_id);
                    Ok(None)
                }
            }
        })
    }

    pub(super) fn group_messages(
        &self,
        read: GroupRead,
    ) -> StoreFuture<'_, Vec<AssistantGroupMessage>> {
        Box::pin(async move {
            let state = self.lock()?;
            let rows = state.group_messages.iter().map(|m| &m.message);
            let messages: Vec<_> = match read {
                GroupRead::Page {
                    group_id,
                    before,
                    limit,
                } => rows
                    .rev()
                    .filter(|m| m.group_id == group_id && before.is_none_or(|n| m.sequence < n))
                    .take(limit as usize)
                    .cloned()
                    .collect(),
                GroupRead::Message(id) => rows.filter(|m| m.message_id == id).cloned().collect(),
                GroupRead::Unseen {
                    group_id,
                    assistant_id,
                    before,
                    limit,
                } => {
                    let Some(seen) = state.groups.get(&group_id).and_then(|g| {
                        g.members
                            .iter()
                            .find(|m| m.assistant_id == assistant_id)
                            .map(|m| m.seen_sequence)
                    }) else {
                        return Ok(Vec::new());
                    };
                    let mut unseen: Vec<_> = rows
                        .rev()
                        .filter(|m| {
                            m.group_id == group_id && m.sequence > seen && m.sequence < before
                        })
                        .take(limit as usize)
                        .cloned()
                        .collect();
                    unseen.reverse();
                    unseen
                }
            };
            Ok(messages
                .into_iter()
                .map(|m| state.with_group_status(m))
                .collect())
        })
    }

    pub(super) fn append_group_message(
        &self,
        new: NewGroupMessage,
    ) -> StoreFuture<'_, AssistantGroupMessage> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let group = state.groups.get(&new.group_id).ok_or_else(missing_group)?;
            let members: Vec<_> = group
                .members
                .iter()
                .map(|m| m.assistant_id.clone())
                .collect();
            // 重复回执返回首次结果；主人重发让失败的转交重新待转交。
            let existing = state.group_messages.iter().find(|m| match &new.receipt {
                GroupReceipt::Owner(key) => {
                    m.message.group_id == new.group_id
                        && m.message.client_idempotency_key.as_ref() == Some(key)
                }
                GroupReceipt::Assistant {
                    assistant_id,
                    tool_call_id,
                } => m
                    .tool_call
                    .as_ref()
                    .is_some_and(|(a, t)| a == assistant_id && t == tool_call_id),
            });
            if let Some(existing) = existing {
                let message = existing.message.clone();
                if let Some(group) = state.groups.get_mut(&message.group_id) {
                    for member in &mut group.members {
                        if member.failed_sequence == Some(message.sequence) {
                            member.failed_sequence = None;
                        }
                    }
                }
                return Ok(state.with_group_status(message));
            }
            let (sender, key, tool_call) = match new.receipt {
                GroupReceipt::Owner(key) => (AssistantGroupSender::Owner, Some(key), None),
                GroupReceipt::Assistant {
                    assistant_id,
                    tool_call_id,
                } => {
                    if !members.contains(&assistant_id) {
                        return Err(missing_member());
                    }
                    (
                        AssistantGroupSender::Assistant {
                            assistant_id: assistant_id.clone(),
                        },
                        None,
                        Some((assistant_id, tool_call_id)),
                    )
                }
            };
            let mut files = Vec::new();
            for id in &new.files {
                let file = state
                    .group_files
                    .get(id)
                    .filter(|f| {
                        f.group == new.group_id
                            && !f.bound
                            && files.iter().all(|(seen, _)| seen != id)
                    })
                    .ok_or_else(|| {
                        StoreError::new(
                            StoreErrorKind::ResourceUnavailable,
                            "group upload is no longer available",
                        )
                    })?;
                files.push((id.clone(), file.stored.file.clone()));
            }
            let parts = ChatPartLayout::with_files(
                new.parts,
                files.iter().map(|(_, f)| f.clone()).collect(),
            )?;
            if parts.iter().any(|part| {
                matches!(part, AssistantChatPart::Image { file } if !matches!(
                    file.media_type.as_deref(),
                    Some("image/png" | "image/jpeg" | "image/webp" | "image/gif")
                ))
            }) {
                return Err(StoreError::new(
                    StoreErrorKind::InvalidInput,
                    ChatPartLayout::INVALID_IMAGE,
                ));
            }
            for (id, _) in &files {
                state.group_files.get_mut(id).expect("validated file").bound = true;
            }
            let message = AssistantGroupMessage {
                message_id: new.message_id.clone(),
                group_id: new.group_id,
                client_idempotency_key: key,
                sequence: state.last_group_sequence() + 1,
                sender,
                parts,
                mentions: new.mentions,
                reply_to_message_id: new.reply_to,
                created_at_ms: new.created_at_ms,
                owner_status: None,
            };
            state.group_messages.push(Message {
                message: message.clone(),
                tool_call,
            });
            Ok(state.with_group_status(message))
        })
    }

    pub(super) fn save_group_file(
        &self,
        new: crate::NewGroupFile,
    ) -> StoreFuture<'_, assistant_protocol::AssistantChatFile> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let group = state.groups.get(&new.group_id).ok_or_else(missing_group)?;
            let session = match &new.source {
                None => None,
                Some((assistant, session)) => {
                    if !group.members.iter().any(|m| &m.assistant_id == assistant) {
                        return Err(missing_member());
                    }
                    state
                        .sessions
                        .get(session)
                        .filter(|s| s.assistant_id.as_ref() == Some(assistant))
                        .ok_or_else(super::assistant_chat::invalid_ref)?;
                    Some(session.clone())
                }
            };
            let (name, size, media, hash, path) =
                state.file_source(session.as_ref(), new.content)?;
            let file = assistant_protocol::AssistantChatFile {
                file_id: new.file_id.clone(),
                original_name: name,
                size_bytes: size,
                media_type: media,
            };
            state.group_files.insert(
                new.file_id,
                GroupFile {
                    group: new.group_id,
                    stored: crate::StoredChatFile {
                        file: file.clone(),
                        blob_hash: hash,
                        blob_path: path,
                    },
                    bound: false,
                    created_at: new.created_at_ms,
                },
            );
            Ok(file)
        })
    }

    pub(super) fn get_group_file(
        &self,
        group_id: AssistantGroupId,
        file_id: assistant_protocol::AssistantFileId,
    ) -> StoreFuture<'_, Option<crate::StoredChatFile>> {
        Box::pin(async move {
            Ok(self
                .lock()?
                .group_files
                .get(&file_id)
                .filter(|f| f.group == group_id)
                .map(|f| f.stored.clone()))
        })
    }

    pub(super) fn link_group_file(
        &self,
        link: crate::GroupFileLink,
    ) -> StoreFuture<'_, crate::StoredAttachment> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let member = state.groups.get(&link.group_id).is_some_and(|g| {
                g.members
                    .iter()
                    .any(|m| m.assistant_id == link.assistant_id)
            });
            if !member {
                return Err(missing_member());
            }
            state
                .sessions
                .get(&link.session_id)
                .filter(|s| {
                    s.assistant_id.as_ref() == Some(&link.assistant_id)
                        && s.role == crate::SessionRole::Controller
                })
                .ok_or_else(super::assistant_chat::invalid_ref)?;
            let file = state
                .group_files
                .get(&link.file_id)
                .filter(|f| f.group == link.group_id)
                .ok_or_else(super::assistant_chat::invalid_ref)?
                .stored
                .clone();
            state.link_attachment(
                &link.session_id,
                &file,
                link.attachment_id,
                link.created_at_ms,
            )
        })
    }

    pub(super) fn pending_group_handoffs(
        &self,
        assistant_id: AssistantId,
    ) -> StoreFuture<'_, Vec<PendingGroupHandoff>> {
        Box::pin(async move {
            let state = self.lock()?;
            Ok(state
                .group_messages
                .iter()
                .filter_map(|m| {
                    let group = state.groups.get(&m.message.group_id)?;
                    let member = group
                        .members
                        .iter()
                        .find(|member| member.assistant_id == assistant_id)?;
                    (m.message.sequence > member.seen_sequence
                        && targets(&m.message, &assistant_id))
                    .then(|| PendingGroupHandoff {
                        group_name: group.name.clone(),
                        message: state.with_group_status(m.message.clone()),
                        failed: member.failed_sequence == Some(m.message.sequence),
                    })
                })
                .collect())
        })
    }

    pub(super) fn record_group_handoff(&self, handoff: GroupHandoff) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let Some((group, sequence)) = state
                .group_messages
                .iter()
                .find(|m| m.message.message_id == handoff.message_id)
                .map(|m| (m.message.group_id.clone(), m.message.sequence))
            else {
                return Ok(());
            };
            let Some(member) = state.groups.get_mut(&group).and_then(|g| {
                g.members
                    .iter_mut()
                    .find(|m| m.assistant_id == handoff.assistant_id)
            }) else {
                return Ok(());
            };
            if handoff.input_id.is_some() {
                member.seen_sequence = member.seen_sequence.max(sequence);
                if member.failed_sequence.is_some_and(|f| f <= sequence) {
                    member.failed_sequence = None;
                }
            } else {
                member.failed_sequence = Some(sequence);
            }
            Ok(())
        })
    }
}
