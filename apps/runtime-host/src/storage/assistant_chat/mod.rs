//! IM 是独立的追加记录。所有筛选、引用和幂等键均限定在同一个助理。
mod browse;
mod files;

use super::{StorageEngine, StorageResult, database_write_error, invalid_data};
use assistant_protocol::{
    AssistantChatFile, AssistantChatMessage, AssistantChatSender, AssistantFileId, AssistantId,
    AssistantMessageId, AssistantOwnerStatus, IdempotencyKey,
};
use assistant_runtime::{
    ChatHandoff, ChatPartLayout, ChatRead, ChatReceipt, NewChatMessage, StoreError, StoreErrorKind,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

fn sql_error(source: rusqlite::Error) -> StoreError {
    database_write_error("assistant chat storage operation failed", source)
}
fn invalid_reference() -> StoreError {
    StoreError::new(
        StoreErrorKind::InvalidInput,
        "invalid assistant chat reference",
    )
}

/// 私聊使用自身消息 ID 作为接纳键。在接纳事务内记录关联，避免极快的 Run 先于转交回执结算。
pub(super) fn bind_input(
    db: &Connection,
    input: &assistant_runtime::NewStoredInput,
) -> StorageResult<()> {
    let Some(key) = input
        .idempotency_key
        .as_ref()
        .filter(|key| key.as_str().starts_with("im_"))
    else {
        return Ok(());
    };
    db.execute(
        "UPDATE assistant_chat_messages SET controller_input_id=?3, owner_failed=0
         WHERE assistant_id=(SELECT assistant_id FROM sessions WHERE session_id=?1)
           AND message_id=?2 AND sender IN ('owner','contact') AND controller_input_id IS NULL",
        params![
            input.session_id.as_str(),
            key.as_str(),
            input.input_id.as_str()
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

/// 与 Run 的失败终态一并提交；只有通过来信关联的 Run 能改变对应 IM 消息的状态。
pub(super) fn mark_run_failure(
    db: &Connection,
    session: &assistant_protocol::SessionId,
    run: &assistant_protocol::RunId,
) -> StorageResult<()> {
    db.execute(
        "UPDATE assistant_chat_messages SET owner_failed=1
         WHERE assistant_id=(SELECT assistant_id FROM sessions WHERE session_id=?1)
           AND controller_input_id=(SELECT input_id FROM runs WHERE run_id=?2)",
        params![session.as_str(), run.as_str()],
    )
    .map_err(sql_error)?;
    Ok(())
}

impl StorageEngine {
    pub(super) fn chat_messages(
        &self,
        assistant_id: AssistantId,
        read: ChatRead,
    ) -> StorageResult<Vec<AssistantChatMessage>> {
        read_messages(&self.connection, &assistant_id, &read)
    }

    /// 先回读幂等结果，再在同一事务核对引用和所有上传文件。中途失败回滚整条消息及其关联。
    pub(super) fn append_chat_message(
        &mut self,
        new: NewChatMessage,
    ) -> StorageResult<AssistantChatMessage> {
        if let Some(message) = read_messages(
            &self.connection,
            &new.assistant_id,
            &ChatRead::Receipt(new.receipt.clone()),
        )?
        .pop()
        {
            return Ok(message);
        }
        // 同一个 Store worker 串行处理命令，解码放在取回回执之后、持有数据库写锁之前。
        let media = new
            .parts
            .iter()
            .filter(|part| !matches!(part, ChatPartLayout::Text { .. }));
        for (part, file_id) in media.zip(&new.files) {
            if matches!(part, ChatPartLayout::Image) {
                let stored = self
                    .get_chat_file(new.assistant_id.clone(), file_id.clone())?
                    .ok_or_else(|| {
                        StoreError::new(
                            StoreErrorKind::ResourceUnavailable,
                            "chat upload is no longer available",
                        )
                    })?;
                crate::image::validate_chat_image(std::path::Path::new(&stored.blob_path))
                    .map_err(|error| {
                        StoreError::with_source(
                            StoreErrorKind::InvalidInput,
                            ChatPartLayout::INVALID_IMAGE,
                            std::io::Error::other(format!("file_id={file_id} reason={error}")),
                        )
                    })?;
            }
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if let Some(reply) = &new.reply_to {
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM assistant_chat_messages
                               WHERE assistant_id=?1 AND message_id=?2 AND contact_id IS ?3)",
                    params![
                        new.assistant_id.as_str(),
                        reply.as_str(),
                        new.contact_id.as_ref().map(|id| id.as_str())
                    ],
                    |row| row.get(0),
                )
                .map_err(sql_error)?;
            if !exists {
                return Err(invalid_reference());
            }
        }
        let (sender, owner_key, call_id) = match (&new.receipt, &new.contact_id) {
            (ChatReceipt::Owner(key), None) => ("owner", Some(key.as_str()), None),
            (ChatReceipt::Owner(key), Some(_)) => ("contact", Some(key.as_str()), None),
            (ChatReceipt::Publish(call), _) => ("assistant", None, Some(call.as_str())),
        };
        let inserted = tx
            .execute(
                "INSERT INTO assistant_chat_messages(message_id,assistant_id,sender,body_text,parts_json,
                    reply_to_message_id,client_idempotency_key,source_tool_call_id,created_at_ms,
                    channel_platform,channel_message_id,contact_id,speaker_contact_id,channel_device_id)
             SELECT ?1,assistant_id,?3,'',?4,?5,?6,?7,?8,?9,?10,?11,?12,?13 FROM assistants
             WHERE assistant_id=?2 AND deleting_at_ms IS NULL",
                params![
                    new.message_id.as_str(),
                    new.assistant_id.as_str(),
                    sender,
                    serde_json::to_string(&new.parts).map_err(|_| invalid_data("invalid chat parts"))?,
                    new.reply_to.as_ref().map(AssistantMessageId::as_str),
                    owner_key,
                    call_id,
                    new.created_at_ms,
                    new.channel.as_ref().map(|c| c.platform.as_str()),
                    new.channel.as_ref().and_then(|c| c.remote_message_id.as_deref()),
                    new.contact_id.as_ref().map(|id| id.as_str()),
                    new.speaker_id.as_ref().map(|id| id.as_str()),
                    new.channel.as_ref().and_then(|c| c.device_id.as_ref().map(|id| id.as_str())),
                ],
            )
            .map_err(sql_error)?;
        if inserted != 1 {
            return Err(invalid_reference());
        }
        for (position, file) in new.files.iter().enumerate() {
            let changed = tx
                .execute(
                    "UPDATE assistant_chat_files SET message_id=?1,position=?2
                 WHERE assistant_id=?3 AND file_id=?4 AND message_id IS NULL",
                    params![
                        new.message_id.as_str(),
                        i64::try_from(position).map_err(|_| invalid_reference())?,
                        new.assistant_id.as_str(),
                        file.as_str()
                    ],
                )
                .map_err(sql_error)?;
            if changed != 1 {
                return Err(StoreError::new(
                    StoreErrorKind::ResourceUnavailable,
                    "chat upload is no longer available",
                ));
            }
        }
        // 外部目标的分段与消息同一事务冻结；之后只由投递者更新状态与回执。
        for (index, fragment) in new.deliveries.iter().enumerate() {
            tx.execute(
                "INSERT INTO assistant_chat_deliveries(message_id,fragment_index,part_start,part_end,kind,state,updated_at_ms)
                 VALUES(?1,?2,?3,?4,?5,'pending',?6)",
                params![
                    new.message_id.as_str(),
                    i64::try_from(index).map_err(|_| invalid_reference())?,
                    i64::try_from(fragment.part_start).map_err(|_| invalid_reference())?,
                    i64::try_from(fragment.part_end).map_err(|_| invalid_reference())?,
                    fragment.kind.as_str(),
                    new.created_at_ms,
                ],
            )
            .map_err(sql_error)?;
        }
        let message = read_messages(&tx, &new.assistant_id, &ChatRead::Message(new.message_id))?
            .pop()
            .ok_or_else(invalid_reference)?;
        tx.commit().map_err(sql_error)?;
        Ok(message)
    }
    pub(super) fn pending_chat_deliveries(
        &mut self,
        assistant_id: AssistantId,
    ) -> StorageResult<Vec<assistant_runtime::StoredChatDelivery>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT d.message_id,m.sequence,d.fragment_index,d.part_start,d.part_end,d.kind,d.state,d.attempts,d.error_code,m.contact_id,
                    COALESCE(q.channel_message_id,
                        (SELECT r.remote_receipt FROM assistant_chat_deliveries r
                         WHERE r.message_id=q.message_id AND r.state='accepted' AND r.remote_receipt IS NOT NULL
                         ORDER BY r.fragment_index LIMIT 1))
                 FROM assistant_chat_deliveries d JOIN assistant_chat_messages m USING(message_id)
                 LEFT JOIN assistant_chat_messages q
                    ON q.message_id=m.reply_to_message_id AND q.channel_platform=m.channel_platform
                 WHERE m.assistant_id=?1 AND d.state='pending'
                 ORDER BY m.sequence,d.fragment_index",
            )
            .map_err(sql_error)?;
        let rows = statement
            .query_map([assistant_id.as_str()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, i64>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, Option<String>>(10)?,
                ))
            })
            .map_err(sql_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql_error)?;
        rows.into_iter()
            .map(
                |(
                    message_id,
                    sequence,
                    index,
                    start,
                    end,
                    kind,
                    state,
                    attempts,
                    error_code,
                    contact,
                    quoted_remote_id,
                )| {
                    let invalid = || invalid_data("invalid chat delivery row");
                    Ok(assistant_runtime::StoredChatDelivery {
                        assistant_id: assistant_id.clone(),
                        contact_id: contact
                            .map(assistant_protocol::AssistantContactId::new)
                            .transpose()
                            .map_err(|_| invalid())?,
                        message_id: AssistantMessageId::new(message_id).map_err(|_| invalid())?,
                        sequence,
                        fragment_index: usize::try_from(index).map_err(|_| invalid())?,
                        fragment: assistant_runtime::PlannedFragment {
                            part_start: usize::try_from(start).map_err(|_| invalid())?,
                            part_end: usize::try_from(end).map_err(|_| invalid())?,
                            kind: assistant_runtime::ChatFragmentKind::parse(&kind)
                                .ok_or_else(invalid)?,
                        },
                        state: assistant_runtime::ChatDeliveryState::parse(&state)
                            .ok_or_else(invalid)?,
                        attempts: u32::try_from(attempts).map_err(|_| invalid())?,
                        error_code,
                        quoted_remote_id,
                    })
                },
            )
            .collect()
    }

    pub(super) fn update_chat_delivery(
        &mut self,
        update: assistant_runtime::ChatDeliveryUpdate,
    ) -> StorageResult<()> {
        self.connection
            .execute(
                "UPDATE assistant_chat_deliveries SET state=?3,attempts=?4,error_code=?5,
                 remote_receipt=COALESCE(?6,remote_receipt),updated_at_ms=?7
                 WHERE message_id=?1 AND fragment_index=?2",
                params![
                    update.message_id.as_str(),
                    i64::try_from(update.fragment_index).map_err(|_| invalid_reference())?,
                    update.state.as_str(),
                    i64::from(update.attempts),
                    update.error_code,
                    update.remote_receipt,
                    update.updated_at_ms,
                ],
            )
            .map_err(sql_error)?;
        Ok(())
    }

    /// 启动时把残留的“发送中”改为“未知”：此前调用平台的结果已无法确认，绝不自动重发。
    pub(super) fn recover_chat_deliveries(&mut self) -> StorageResult<Vec<AssistantId>> {
        let tx = self.connection.transaction().map_err(sql_error)?;
        tx.execute(
            "UPDATE assistant_chat_deliveries SET state='unknown' WHERE state='attempting'",
            [],
        )
        .map_err(sql_error)?;
        let assistants = {
            let mut statement = tx
                .prepare(
                    "SELECT DISTINCT m.assistant_id FROM assistant_chat_deliveries d
                     JOIN assistant_chat_messages m USING(message_id) WHERE d.state='pending'",
                )
                .map_err(sql_error)?;
            statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(sql_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(sql_error)?
        };
        tx.commit().map_err(sql_error)?;
        assistants
            .into_iter()
            .map(|id| AssistantId::new(id).map_err(|_| invalid_data("invalid assistant id")))
            .collect()
    }

    pub(super) fn record_chat_handoff(&mut self, handoff: ChatHandoff) -> StorageResult<()> {
        // Run 可能先于转交回执结算。已绑定的失败状态只能由 Run 结算事实改变。
        self.connection.execute(
            "UPDATE assistant_chat_messages SET controller_input_id=?3,owner_failed=(?3 IS NULL)
             WHERE assistant_id=?1 AND message_id=?2 AND sender IN ('owner','contact') AND controller_input_id IS NULL",
            params![
                handoff.assistant_id.as_str(), handoff.message_id.as_str(),
                handoff.input_id.as_ref().map(|i| i.as_str()),
            ],
        ).map_err(sql_error)?;
        Ok(())
    }
    pub(super) fn expire_chat_files(&mut self, cutoff: i64) -> StorageResult<()> {
        let expired = self
            .connection
            .execute(
                "DELETE FROM assistant_chat_files WHERE message_id IS NULL AND created_at_ms<=?1",
                [cutoff],
            )
            .map_err(sql_error)?
            + self
                .connection
                .execute(
                    "DELETE FROM assistant_group_files WHERE message_id IS NULL AND created_at_ms<=?1",
                    [cutoff],
                )
                .map_err(sql_error)?;
        if expired > 0 {
            self.collect_released_blobs();
        }
        Ok(())
    }
}

fn read_messages(
    db: &Connection,
    id: &AssistantId,
    read: &ChatRead,
) -> StorageResult<Vec<AssistantChatMessage>> {
    let mut contact: Option<String> = None;
    let mut channel: Option<&'static str> = None;
    let (predicate, order, value, limit) = match read {
        ChatRead::Message(id) => (
            "message_id=?2",
            "DESC",
            rusqlite::types::Value::Text(id.to_string()),
            1,
        ),
        ChatRead::Receipt(ChatReceipt::Owner(key)) => (
            "client_idempotency_key=?2",
            "DESC",
            key.as_str().to_owned().into(),
            1,
        ),
        ChatRead::Receipt(ChatReceipt::Publish(call)) => {
            ("source_tool_call_id=?2", "DESC", call.clone().into(), 1)
        }
        ChatRead::Page {
            before,
            limit,
            contact: scope,
        } => {
            contact = scope.as_ref().map(|id| id.as_str().to_owned());
            (
                "contact_id IS ?4 AND (?2 IS NULL OR sequence<?2)",
                "DESC",
                (*before).into(),
                *limit,
            )
        }
        ChatRead::Pending { after, limit } => (
            "sender IN ('owner','contact') AND controller_input_id IS NULL AND sequence>?2",
            "ASC",
            (*after).into(),
            *limit,
        ),
        ChatRead::ChannelMessage {
            platform,
            remote_message_id,
            contact: scope,
        } => {
            channel = Some(platform.as_str());
            contact = scope.as_ref().map(|id| id.as_str().to_owned());
            (
                // 来信按平台消息 ID 匹配；助理发布按已送达分段的平台回执匹配。
                "contact_id IS ?4 AND channel_platform=?5 AND (channel_message_id=?2 OR message_id IN
                    (SELECT message_id FROM assistant_chat_deliveries WHERE remote_receipt=?2))",
                "DESC",
                remote_message_id.clone().into(),
                1,
            )
        }
        ChatRead::Spoken { group, speaker } => {
            contact = Some(group.as_str().to_owned());
            (
                "contact_id IS ?4 AND speaker_contact_id=?2",
                "DESC",
                speaker.as_str().to_owned().into(),
                1,
            )
        }
    };
    let mut statement = db.prepare(&format!(
            "SELECT message_id,sequence,sender,body_text,reply_to_message_id,created_at_ms,owner_failed,client_idempotency_key,parts_json,channel_platform,contact_id,
            speaker_contact_id,(SELECT c.display_name FROM assistant_contacts c WHERE c.contact_id=speaker_contact_id),channel_device_id
        FROM assistant_chat_messages WHERE assistant_id=?1 AND {predicate}
        AND (?4 IS NULL OR ?4 IS NOT NULL) AND (?5 IS NULL OR ?5 IS NOT NULL)
        AND EXISTS(SELECT 1 FROM assistants WHERE assistant_id=?1 AND deleting_at_ms IS NULL) ORDER BY sequence {order} LIMIT ?3")).map_err(sql_error)?;
    let mut rows = statement
        .query(params![id.as_str(), value, limit, contact, channel])
        .map_err(sql_error)?;
    let mut result = Vec::new();
    let mut file_query = db.prepare(
            "SELECT f.file_id,f.original_name,b.size_bytes,b.media_type FROM assistant_chat_files f JOIN attachment_blobs b USING(blob_hash)
        WHERE f.assistant_id=?1 AND f.message_id=?2 ORDER BY f.position").map_err(sql_error)?;
    let mut delivery_query = db
        .prepare(
            "SELECT part_start,part_end,kind,state,error_code FROM assistant_chat_deliveries
             WHERE message_id=?1 ORDER BY fragment_index",
        )
        .map_err(sql_error)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        let message_id = AssistantMessageId::new(row.get::<_, String>(0).map_err(sql_error)?)
            .map_err(|_| invalid_data("invalid chat message identity"))?;
        let fragments = delivery_query
            .query_map([message_id.as_str()], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(sql_error)?
            .map(|row| {
                let (start, end, kind, state, code) = row.map_err(sql_error)?;
                Ok((
                    assistant_runtime::PlannedFragment {
                        part_start: usize::try_from(start)
                            .map_err(|_| invalid_data("invalid delivery range"))?,
                        part_end: usize::try_from(end)
                            .map_err(|_| invalid_data("invalid delivery range"))?,
                        kind: assistant_runtime::ChatFragmentKind::parse(&kind)
                            .ok_or_else(|| invalid_data("invalid delivery kind"))?,
                    },
                    assistant_runtime::ChatDeliveryState::parse(&state)
                        .ok_or_else(|| invalid_data("invalid delivery state"))?,
                    code,
                ))
            })
            .collect::<StorageResult<Vec<_>>>()?;
        let mut files = Vec::new();
        let mut file_rows = file_query
            .query(params![id.as_str(), message_id.as_str()])
            .map_err(sql_error)?;
        while let Some(row) = file_rows.next().map_err(sql_error)? {
            files.push(file_meta(row)?);
        }
        let sender = match row.get::<_, String>(2).map_err(sql_error)?.as_str() {
            "owner" => AssistantChatSender::Owner,
            "contact" => AssistantChatSender::Contact,
            "assistant" => AssistantChatSender::Assistant,
            _ => return Err(invalid_data("invalid chat sender")),
        };
        let failed = row.get::<_, bool>(6).map_err(sql_error)?;
        let owner_status = (sender != AssistantChatSender::Assistant).then_some(if failed {
            AssistantOwnerStatus::Failed
        } else {
            AssistantOwnerStatus::Delivered
        });
        let client_idempotency_key = row.get::<_, Option<String>>(7).map_err(sql_error)?.and_then(|key| {
            IdempotencyKey::new(key).inspect_err(|error| {
                eprintln!("event=chat_receipt_unreadable assistant_id={id} message_id={message_id} error={error}");
            }).ok()
        });
        let serialized: Option<String> = row.get(8).map_err(sql_error)?;
        let layout = serialized.as_deref().and_then(|json| {
            match serde_json::from_str::<Vec<ChatPartLayout>>(json) {
                Ok(layout) if layout.iter().filter(|p| !matches!(p, ChatPartLayout::Text { .. })).count() == files.len() => Some(layout),
                result => {
                    let reason = result.err().map(|e| e.to_string()).unwrap_or_else(|| "unmatched media bindings".into());
                    eprintln!("event=chat_parts_unreadable assistant_id={id} message_id={message_id} reason={reason}");
                    None
                }
            }
        });
        let layout = match layout {
            Some(layout) => layout,
            None => {
                let body: String = row.get(3).map_err(sql_error)?;
                let mut layout = Vec::new();
                if !body.is_empty() {
                    layout.push(ChatPartLayout::Text { text: body });
                }
                if serialized.is_some() {
                    layout.push(ChatPartLayout::Text {
                        text: "这条消息的部分内容无法读取。".into(),
                    });
                }
                layout.extend(files.iter().map(|_| ChatPartLayout::File));
                layout
            }
        };
        let speaker = row
            .get::<_, Option<String>>(11)
            .map_err(sql_error)?
            .map(|id| {
                Ok::<_, StoreError>(assistant_protocol::AssistantChatSpeaker {
                    contact_id: assistant_protocol::AssistantContactId::new(id)
                        .map_err(|_| invalid_data("invalid chat speaker"))?,
                    display_name: row.get(12).map_err(sql_error)?,
                })
            })
            .transpose()?;
        result.push(AssistantChatMessage {
            message_id,
            client_idempotency_key,
            sequence: row.get(1).map_err(sql_error)?,
            sender,
            contact_id: row
                .get::<_, Option<String>>(10)
                .map_err(sql_error)?
                .map(assistant_protocol::AssistantContactId::new)
                .transpose()
                .map_err(|_| invalid_data("invalid chat contact"))?,
            speaker,
            parts: ChatPartLayout::with_files(layout, files)?,
            reply_to_message_id: row
                .get::<_, Option<String>>(4)
                .map_err(sql_error)?
                .map(AssistantMessageId::new)
                .transpose()
                .map_err(|_| invalid_data("invalid IM reply id"))?,
            created_at_ms: row.get(5).map_err(sql_error)?,
            owner_status,
            delivery: assistant_runtime::summarize_deliveries(&fragments),
            channel: row
                .get::<_, Option<String>>(9)
                .map_err(sql_error)?
                .map(|value| {
                    assistant_protocol::AssistantChannelPlatform::parse_any(&value)
                        .ok_or_else(|| invalid_data("invalid chat channel"))
                })
                .transpose()?,
            channel_device_id: row
                .get::<_, Option<String>>(13)
                .map_err(sql_error)?
                .map(assistant_protocol::DeviceId::new)
                .transpose()
                .map_err(|_| invalid_data("invalid chat device"))?,
        });
    }
    Ok(result)
}

pub(in crate::storage) fn file_meta(row: &rusqlite::Row<'_>) -> StorageResult<AssistantChatFile> {
    Ok(AssistantChatFile {
        file_id: AssistantFileId::new(row.get::<_, String>(0).map_err(sql_error)?)
            .map_err(|_| invalid_data("invalid chat file identity"))?,
        original_name: row.get(1).map_err(sql_error)?,
        size_bytes: u64::try_from(row.get::<_, i64>(2).map_err(sql_error)?)
            .map_err(|_| invalid_data("invalid chat file size"))?,
        media_type: row.get(3).map_err(sql_error)?,
    })
}
