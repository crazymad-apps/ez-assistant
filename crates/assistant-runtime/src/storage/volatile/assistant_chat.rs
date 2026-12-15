//! 进程内 Store 使用同一所有权、顺序和幂等规则；文件视图沿用 volatile 附件的元数据语义。
use super::*;
use crate::{
    ChatFileLink, ChatFileSource, ChatHandoff, ChatPartLayout, ChatRead, ChatReceipt, NewChatFile,
    NewChatMessage, StoredChatFile,
};
use assistant_protocol::{
    AssistantChatFile, AssistantChatMessage, AssistantChatPart, AssistantChatSender,
    AssistantFileId, AssistantId, AssistantOwnerStatus,
};
use std::collections::BTreeSet;

pub(super) struct Message {
    pub(super) assistant: AssistantId,
    pub(super) message: AssistantChatMessage,
    receipt: ChatReceipt,
    input: Option<InputId>,
    remote_message_id: Option<String>,
}
/// 易失 Store 中的一条外部投递分段。
pub(super) struct Delivery {
    pub(super) assistant: AssistantId,
    message_id: assistant_protocol::AssistantMessageId,
    sequence: i64,
    index: usize,
    fragment: crate::PlannedFragment,
    state: crate::ChatDeliveryState,
    attempts: u32,
    error: Option<String>,
}
pub(super) struct File {
    pub(super) assistant: AssistantId,
    stored: StoredChatFile,
    bound: bool,
    created_at: i64,
}
pub(super) fn invalid_ref() -> StoreError {
    StoreError::new(
        StoreErrorKind::InvalidInput,
        "invalid assistant chat reference",
    )
}

impl State {
    /// 解析聊天或群文件的来源：上传、已打开的文件，或 `session` 中已就绪的附件。
    pub(super) fn file_source(
        &self,
        session: Option<&SessionId>,
        source: ChatFileSource,
    ) -> Result<(String, u64, Option<String>, String, String), StoreError> {
        Ok(match source {
            ChatFileSource::ImportReceiptOnly => return Err(invalid_ref()),
            ChatFileSource::Upload(u) => (
                u.original_name,
                u.size_bytes,
                u.media_type,
                u.blob_hash,
                u.staging_path,
            ),
            ChatFileSource::SessionAttachment(id) => {
                let a = self
                    .attachments
                    .get(&id)
                    .filter(|a| Some(&a.session_id) == session)
                    .ok_or_else(invalid_ref)?;
                (
                    a.original_name.clone(),
                    a.size_bytes,
                    a.media_type.clone(),
                    a.blob_hash.clone(),
                    a.agent_readable_path.clone(),
                )
            }
            ChatFileSource::Opened {
                original_name,
                mut file,
            } => {
                let (hash, size, media) =
                    super::attachment_import::opened_hash(&original_name, &mut file)?;
                (original_name, size, media, hash, String::new())
            }
        })
    }

    /// 在会话里登记文件的附件视图；同一内容已登记时返回原附件。
    pub(super) fn link_attachment(
        &mut self,
        session_id: &SessionId,
        file: &StoredChatFile,
        attachment_id: assistant_protocol::AttachmentId,
        created_at_ms: i64,
    ) -> Result<StoredAttachment, StoreError> {
        if let Some(a) = self
            .attachments
            .values()
            .find(|a| &a.session_id == session_id && a.blob_hash == file.blob_hash)
        {
            return Ok(a.clone());
        }
        let session = self.sessions.get(session_id).ok_or_else(invalid_ref)?;
        let attachment = StoredAttachment {
            agent_readable_path: format!(
                "{}/{}/{}",
                session.environment.session_attachment_directory,
                attachment_id,
                file.file.original_name
            ),
            attachment_id,
            session_id: session_id.clone(),
            original_name: file.file.original_name.clone(),
            size_bytes: file.file.size_bytes,
            media_type: file.file.media_type.clone(),
            blob_hash: file.blob_hash.clone(),
            state: crate::StoredAttachmentState::Ready,
            created_at_ms,
        };
        self.attachments
            .insert(attachment.attachment_id.clone(), attachment.clone());
        Ok(attachment)
    }

    /// 读取时由分段状态派生投递汇总，与 Host Store 的读取语义一致。
    fn with_delivery(&self, mut message: AssistantChatMessage) -> AssistantChatMessage {
        let fragments: Vec<_> = self
            .chat_deliveries
            .iter()
            .filter(|d| d.message_id == message.message_id)
            .map(|d| (d.fragment, d.state, d.error.clone()))
            .collect();
        message.delivery = crate::summarize_deliveries(&fragments);
        message
    }

    /// 与 Input 接纳共用一把 Store 锁；领取后临时控制行会释放请求键，IM 只保存稳定 Input ID。
    pub(super) fn bind_chat_input(&mut self, input: &StoredInput) {
        let Some(key) = &input.idempotency_key else {
            return;
        };
        let Some(owner) = self
            .sessions
            .get(&input.session_id)
            .and_then(|s| s.assistant_id.as_ref())
        else {
            return;
        };
        if let Some(row) = self.chat_messages.iter_mut().find(|row| {
            &row.assistant == owner
                && row.message.message_id.as_str() == key.as_str()
                && row.input.is_none()
                && matches!(row.receipt, ChatReceipt::Owner(_))
        }) {
            row.input = Some(input.input_id.clone());
            row.message.owner_status = Some(AssistantOwnerStatus::Delivered);
        }
    }

    pub(super) fn mark_chat_run_failure(&mut self, session: &SessionId, input: &InputId) {
        let Some(owner) = self
            .sessions
            .get(session)
            .and_then(|s| s.assistant_id.as_ref())
        else {
            return;
        };
        if let Some(row) = self
            .chat_messages
            .iter_mut()
            .find(|row| &row.assistant == owner && row.input.as_ref() == Some(input))
        {
            row.message.owner_status = Some(AssistantOwnerStatus::Failed);
        }
    }
}

impl VolatileRuntimeStore {
    /// 与 Host 同口径：按消息倒序取文件；搜索匹配文字片段与文件名，不区分 ASCII 大小写。
    pub(super) fn browse_chat_inner(
        &self,
        assistant_id: AssistantId,
        browse: crate::ChatBrowse,
    ) -> Result<crate::ChatBrowseResult, StoreError> {
        use assistant_protocol::{AssistantChatFileEntry, AssistantChatPart};
        let state = self.lock()?;
        let active = state
            .assistants
            .get(&assistant_id)
            .is_some_and(|(a, _)| !a.deleting);
        let rows =
            state.chat_messages.iter().rev().filter(|r| {
                active && r.assistant == assistant_id && r.message.contact_id.is_none()
            });
        Ok(match browse {
            crate::ChatBrowse::Files {
                images_only,
                before,
                limit,
            } => {
                let mut files = Vec::new();
                for row in rows {
                    let message = &row.message;
                    let media = message.parts.iter().filter_map(|part| match part {
                        AssistantChatPart::Image { file } | AssistantChatPart::File { file } => {
                            Some(file)
                        }
                        AssistantChatPart::Text { .. } => None,
                    });
                    let mut entries = media
                        .enumerate()
                        .map(|(position, file)| AssistantChatFileEntry {
                            file: file.clone(),
                            message_id: message.message_id.clone(),
                            sequence: message.sequence,
                            position: position as u32,
                            sender: message.sender.clone(),
                            created_at_ms: message.created_at_ms,
                        })
                        .filter(|entry| {
                            !images_only
                                || entry
                                    .file
                                    .media_type
                                    .as_deref()
                                    .is_some_and(|t| t.starts_with("image/"))
                        })
                        .filter(|entry| {
                            before.is_none_or(|cursor| {
                                entry.sequence < cursor.sequence
                                    || (entry.sequence == cursor.sequence
                                        && entry.position > cursor.position)
                            })
                        })
                        .collect::<Vec<_>>();
                    files.append(&mut entries);
                    if files.len() >= limit as usize {
                        break;
                    }
                }
                files.truncate(limit as usize);
                crate::ChatBrowseResult::Files(files)
            }
            crate::ChatBrowse::Search {
                query,
                before,
                limit,
            } => {
                let needle = query.to_ascii_lowercase();
                let hit = |text: &str| text.to_ascii_lowercase().contains(&needle);
                let mut found = Vec::new();
                for row in rows.filter(|r| before.is_none_or(|n| r.message.sequence < n)) {
                    let message = &row.message;
                    let text = message.parts.iter().find_map(|part| match part {
                        AssistantChatPart::Text { text } if hit(text) => Some(text.clone()),
                        _ => None,
                    });
                    let file = message.parts.iter().find_map(|part| match part {
                        AssistantChatPart::Image { file } | AssistantChatPart::File { file }
                            if hit(&file.original_name) =>
                        {
                            Some(file.clone())
                        }
                        _ => None,
                    });
                    if text.is_none() && file.is_none() {
                        continue;
                    }
                    found.push(crate::ChatSearchRow {
                        message_id: message.message_id.clone(),
                        sequence: message.sequence,
                        sender: message.sender.clone(),
                        created_at_ms: message.created_at_ms,
                        text,
                        file,
                    });
                    if found.len() >= limit as usize {
                        break;
                    }
                }
                crate::ChatBrowseResult::Search(found)
            }
        })
    }

    pub(super) fn chat_messages_inner(
        &self,
        assistant_id: AssistantId,
        read: ChatRead,
    ) -> Result<Vec<AssistantChatMessage>, StoreError> {
        let state = self.lock()?;
        if !state
            .assistants
            .get(&assistant_id)
            .is_some_and(|(a, _)| !a.deleting)
        {
            return Ok(Vec::new());
        }
        let rows = state
            .chat_messages
            .iter()
            .filter(|r| r.assistant == assistant_id);
        let selected = match read {
            ChatRead::Page {
                before,
                limit,
                contact,
            } => rows
                .rev()
                .filter(|r| r.message.contact_id == contact)
                .filter(|r| before.is_none_or(|n| r.message.sequence < n))
                .take(limit as usize)
                .collect(),
            ChatRead::Message(id) => rows.filter(|r| r.message.message_id == id).collect(),
            ChatRead::Receipt(receipt) => rows.filter(|r| r.receipt == receipt).collect(),
            ChatRead::ChannelMessage {
                platform,
                remote_message_id,
                contact,
            } => rows
                .filter(|r| {
                    r.message.contact_id == contact
                        && r.message.channel == Some(platform)
                        && r.remote_message_id.as_deref() == Some(remote_message_id.as_str())
                })
                .collect(),
            ChatRead::Spoken { group, speaker } => rows
                .rev()
                .filter(|r| {
                    r.message.contact_id.as_ref() == Some(&group)
                        && r.message.speaker.as_ref().map(|s| &s.contact_id) == Some(&speaker)
                })
                .take(1)
                .collect(),
            ChatRead::Pending { after, limit } => rows
                .filter(|r| {
                    matches!(r.receipt, ChatReceipt::Owner(_))
                        && r.input.is_none()
                        && r.message.sequence > after
                })
                .take(limit as usize)
                .collect::<Vec<_>>(),
        };
        Ok(selected
            .into_iter()
            .map(|r| state.with_delivery(r.message.clone()))
            .collect())
    }
    pub(super) fn append_chat_message_inner(
        &self,
        new: NewChatMessage,
    ) -> Result<AssistantChatMessage, StoreError> {
        let mut state = self.lock()?;
        if !state
            .assistants
            .get(&new.assistant_id)
            .is_some_and(|(a, _)| !a.deleting)
        {
            return Err(invalid_ref());
        }
        if let Some(existing) = state
            .chat_messages
            .iter()
            .find(|r| r.assistant == new.assistant_id && r.receipt == new.receipt)
        {
            return Ok(existing.message.clone());
        }
        if new.reply_to.as_ref().is_some_and(|id| {
            !state.chat_messages.iter().any(|r| {
                r.assistant == new.assistant_id
                    && &r.message.message_id == id
                    && r.message.contact_id == new.contact_id
            })
        }) {
            return Err(invalid_ref());
        }
        let mut seen = BTreeSet::new();
        let mut files = Vec::new();
        for id in &new.files {
            let f = state
                .chat_files
                .get(id)
                .filter(|f| f.assistant == new.assistant_id && !f.bound && seen.insert(id))
                .ok_or_else(|| {
                    StoreError::new(
                        StoreErrorKind::ResourceUnavailable,
                        "chat upload is no longer available",
                    )
                })?;
            files.push(f.stored.file.clone());
        }
        let parts = ChatPartLayout::with_files(new.parts, files)?;
        for part in &parts {
            if let AssistantChatPart::Image { file } = part
                && !matches!(
                    file.media_type.as_deref(),
                    Some("image/png" | "image/jpeg" | "image/webp" | "image/gif")
                )
            {
                return Err(StoreError::new(
                    StoreErrorKind::InvalidInput,
                    ChatPartLayout::INVALID_IMAGE,
                ));
            }
        }
        for id in &new.files {
            state.chat_files.get_mut(id).expect("validated file").bound = true;
        }
        let owner = matches!(new.receipt, ChatReceipt::Owner(_));
        let speaker = new
            .speaker_id
            .as_ref()
            .and_then(|id| state.contacts.get(id))
            .map(|contact| assistant_protocol::AssistantChatSpeaker {
                contact_id: contact.contact_id.clone(),
                display_name: contact.display_name.clone(),
            });
        let message = AssistantChatMessage {
            message_id: new.message_id,
            client_idempotency_key: match &new.receipt {
                ChatReceipt::Owner(key) => Some(key.clone()),
                ChatReceipt::Publish(_) => None,
            },
            sequence: state.chat_messages.len() as i64 + 1,
            sender: match (owner, &new.contact_id) {
                (true, None) => AssistantChatSender::Owner,
                (true, Some(_)) => AssistantChatSender::Contact,
                (false, _) => AssistantChatSender::Assistant,
            },
            contact_id: new.contact_id.clone(),
            speaker,
            parts,
            reply_to_message_id: new.reply_to,
            created_at_ms: new.created_at_ms,
            owner_status: owner.then_some(AssistantOwnerStatus::Delivered),
            channel: new.channel.as_ref().map(|channel| channel.platform),
            channel_device_id: new
                .channel
                .as_ref()
                .and_then(|channel| channel.device_id.clone()),
            delivery: None,
        };
        for (index, fragment) in new.deliveries.iter().enumerate() {
            state.chat_deliveries.push(Delivery {
                assistant: new.assistant_id.clone(),
                message_id: message.message_id.clone(),
                sequence: message.sequence,
                index,
                fragment: *fragment,
                state: crate::ChatDeliveryState::Pending,
                attempts: 0,
                error: None,
            });
        }
        let message = state.with_delivery(message);
        let remote_message_id = new.channel.and_then(|channel| channel.remote_message_id);
        // 助理列表只预览主人私聊；联系人往来不刷新列表。
        if new.contact_id.is_none() {
            state
                .assistants
                .get_mut(&new.assistant_id)
                .expect("validated assistant")
                .0
                .item
                .last_message = Some(assistant_protocol::AssistantMessagePreview {
                sender: message.sender.clone(),
                preview: match message.parts.first() {
                    Some(AssistantChatPart::Text { text }) => text.clone(),
                    Some(AssistantChatPart::Image { file }) => {
                        format!("[图片] {}", file.original_name)
                    }
                    Some(AssistantChatPart::File { file }) => {
                        format!("[文件] {}", file.original_name)
                    }
                    None => String::new(),
                }
                .chars()
                .take(160)
                .collect(),
                created_at_ms: message.created_at_ms,
            });
        }
        state.chat_messages.push(Message {
            assistant: new.assistant_id,
            message: message.clone(),
            receipt: new.receipt,
            input: None,
            remote_message_id,
        });
        Ok(message)
    }
    pub(super) fn record_chat_handoff_inner(&self, handoff: ChatHandoff) -> Result<(), StoreError> {
        let mut state = self.lock()?;
        if let Some(r) = state.chat_messages.iter_mut().find(|r| {
            r.assistant == handoff.assistant_id
                && r.message.message_id == handoff.message_id
                && r.input.is_none()
        }) {
            r.message.owner_status = Some(if handoff.input_id.is_some() {
                AssistantOwnerStatus::Delivered
            } else {
                AssistantOwnerStatus::Failed
            });
            r.input = handoff.input_id;
        }
        Ok(())
    }
    pub(super) fn get_chat_file_inner(
        &self,
        id: AssistantId,
        file: AssistantFileId,
    ) -> Result<Option<StoredChatFile>, StoreError> {
        Ok(self
            .lock()?
            .chat_files
            .get(&file)
            .filter(|r| r.assistant == id)
            .map(|r| r.stored.clone()))
    }
    pub(super) fn save_chat_file_inner(
        &self,
        new: NewChatFile,
    ) -> Result<AssistantChatFile, StoreError> {
        let mut state = self.lock()?;
        let owner_controller = state
            .assistants
            .get(&new.assistant_id)
            .filter(|(a, _)| !a.deleting)
            .ok_or_else(invalid_ref)?
            .0
            .controller_session_id
            .clone();
        // 来源会话必须属于该助理；未指定时为主人的主控。
        let controller = &match &new.source_session {
            None => owner_controller,
            Some(session) => state
                .sessions
                .get(session)
                .filter(|s| s.assistant_id.as_ref() == Some(&new.assistant_id))
                .map(|s| s.session_id.clone())
                .ok_or_else(invalid_ref)?,
        };
        let (name, size, media, hash, path) = state.file_source(Some(controller), new.source)?;
        let file = AssistantChatFile {
            file_id: new.file_id.clone(),
            original_name: name,
            size_bytes: size,
            media_type: media,
        };
        state.chat_files.insert(
            new.file_id,
            File {
                assistant: new.assistant_id,
                stored: StoredChatFile {
                    file: file.clone(),
                    blob_hash: hash,
                    blob_path: path,
                },
                bound: false,
                created_at: new.created_at_ms,
            },
        );
        Ok(file)
    }
    pub(super) fn link_chat_file_inner(
        &self,
        link: ChatFileLink,
    ) -> Result<StoredAttachment, StoreError> {
        let mut state = self.lock()?;
        state
            .sessions
            .get(&link.session_id)
            .filter(|s| {
                s.assistant_id.as_ref() == Some(&link.assistant_id)
                    && s.role == SessionRole::Controller
            })
            .ok_or_else(invalid_ref)?;
        let file = state
            .chat_files
            .get(&link.file_id)
            .filter(|f| f.assistant == link.assistant_id)
            .ok_or_else(invalid_ref)?
            .stored
            .clone();
        state.link_attachment(
            &link.session_id,
            &file,
            link.attachment_id,
            link.created_at_ms,
        )
    }
    pub(super) fn expire_chat_files_inner(&self, cutoff: i64) -> Result<(), StoreError> {
        let mut state = self.lock()?;
        state
            .chat_files
            .retain(|_, f| f.bound || f.created_at > cutoff);
        state.expire_group_files(cutoff);
        Ok(())
    }
}

impl VolatileRuntimeStore {
    pub(super) fn pending_chat_deliveries_inner(
        &self,
        assistant_id: &AssistantId,
    ) -> Result<Vec<crate::StoredChatDelivery>, StoreError> {
        let state = self.lock()?;
        let mut pending: Vec<_> = state
            .chat_deliveries
            .iter()
            .filter(|d| {
                &d.assistant == assistant_id && d.state == crate::ChatDeliveryState::Pending
            })
            .map(|d| crate::StoredChatDelivery {
                assistant_id: d.assistant.clone(),
                contact_id: state
                    .chat_messages
                    .iter()
                    .find(|m| m.message.message_id == d.message_id)
                    .and_then(|m| m.message.contact_id.clone()),
                message_id: d.message_id.clone(),
                sequence: d.sequence,
                fragment_index: d.index,
                fragment: d.fragment,
                state: d.state,
                attempts: d.attempts,
                error_code: d.error.clone(),
                // 内存 Store 不承载平台回执，引用以摘要呈现。
                quoted_remote_id: None,
            })
            .collect();
        pending.sort_by_key(|d| (d.sequence, d.fragment_index));
        Ok(pending)
    }

    pub(super) fn update_chat_delivery_inner(
        &self,
        update: crate::ChatDeliveryUpdate,
    ) -> Result<(), StoreError> {
        let mut state = self.lock()?;
        if let Some(delivery) = state
            .chat_deliveries
            .iter_mut()
            .find(|d| d.message_id == update.message_id && d.index == update.fragment_index)
        {
            delivery.state = update.state;
            delivery.attempts = update.attempts;
            delivery.error = update.error_code;
        }
        Ok(())
    }

    pub(super) fn recover_chat_deliveries_inner(&self) -> Result<Vec<AssistantId>, StoreError> {
        let mut state = self.lock()?;
        let mut assistants = BTreeSet::new();
        for delivery in &mut state.chat_deliveries {
            if delivery.state == crate::ChatDeliveryState::Attempting {
                delivery.state = crate::ChatDeliveryState::Unknown;
            }
            if delivery.state == crate::ChatDeliveryState::Pending {
                assistants.insert(delivery.assistant.clone());
            }
        }
        Ok(assistants.into_iter().collect())
    }
}
