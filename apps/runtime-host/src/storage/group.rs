//! 内置群的 SQLite 权威实现（v0.36.0 F02）。
//!
//! 不另存转交记录：成员要处理的是序号大于其已读序号、且为未 @ 的主人消息或 @ 了它的群消息；
//! 转交成功推进已读序号，失败记下失败序号，该成员在该群的转交停在那里直到恢复或主人重试。

use assistant_protocol::{
    AssistantChatFile, AssistantChatPart, AssistantFileId, AssistantGroupId, AssistantGroupMessage,
    AssistantGroupSender, AssistantId, AssistantMessageId, AssistantOwnerStatus, IdempotencyKey,
};
use assistant_runtime::{
    ChatPartLayout, GROUP_MEMBER_MISSING, GROUP_MISSING, GroupChange, GroupFileLink, GroupHandoff,
    GroupLookup, GroupRead, GroupReceipt, NewGroupFile, NewGroupMessage, PendingGroupHandoff,
    StoreError, StoreErrorKind, StoredAttachment, StoredChatFile, StoredGroup, StoredGroupMember,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{StorageEngine, StorageResult, database_write_error, invalid_data_with_source};

/// 成员 `m` 是群消息 `x` 的接收者：不是发言人本人，且消息未 @（仅主人消息）或 @ 了它。
const TARGETS_MEMBER: &str =
    "(x.sender_assistant_id IS NULL OR x.sender_assistant_id <> m.assistant_id)
     AND ((x.sender = 'owner' AND x.mentions_json IS NULL)
          OR EXISTS (SELECT 1 FROM json_each(x.mentions_json) j WHERE j.value = m.assistant_id))";

/// 群消息列；转交汇总只对主人发言有意义：有成员停在这条为失败，仍有成员没读到时缺省，否则已转交。
fn message_columns() -> String {
    format!(
        "x.sequence, x.message_id, x.group_id, x.sender,
     x.sender_assistant_id, x.parts_json, x.mentions_json, x.reply_to_message_id,
     x.client_idempotency_key, x.created_at_ms,
     CASE WHEN x.sender <> 'owner' THEN NULL
          WHEN EXISTS (SELECT 1 FROM assistant_group_members m
                       WHERE m.group_id = x.group_id AND m.failed_sequence = x.sequence
                         AND {TARGETS_MEMBER}) THEN 'failed'
          WHEN EXISTS (SELECT 1 FROM assistant_group_members m
                       WHERE m.group_id = x.group_id AND m.seen_sequence < x.sequence
                         AND {TARGETS_MEMBER}) THEN NULL
          ELSE 'delivered' END"
    )
}

fn invalid_input(message: &'static str) -> StoreError {
    StoreError::new(StoreErrorKind::InvalidInput, message)
}

fn upload_unavailable() -> StoreError {
    StoreError::new(
        StoreErrorKind::ResourceUnavailable,
        "group upload is no longer available",
    )
}

fn read_error(source: rusqlite::Error) -> StoreError {
    invalid_data_with_source("assistant groups are unavailable", source)
}

fn write_error(source: rusqlite::Error) -> StoreError {
    database_write_error("assistant group could not be saved", source)
}

fn decode_error(error: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
}

fn decode_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<AssistantGroupMessage> {
    let sender = match row.get::<_, String>(3)?.as_str() {
        "owner" => AssistantGroupSender::Owner,
        _ => AssistantGroupSender::Assistant {
            assistant_id: AssistantId::new(row.get::<_, String>(4)?).map_err(decode_error)?,
        },
    };
    let parts: Vec<AssistantChatPart> =
        serde_json::from_str(&row.get::<_, String>(5)?).map_err(decode_error)?;
    let mentions: Option<Vec<AssistantId>> = row
        .get::<_, Option<String>>(6)?
        .map(|json| serde_json::from_str(&json))
        .transpose()
        .map_err(decode_error)?;
    Ok(AssistantGroupMessage {
        sequence: row.get(0)?,
        message_id: AssistantMessageId::new(row.get::<_, String>(1)?).map_err(decode_error)?,
        group_id: AssistantGroupId::new(row.get::<_, String>(2)?).map_err(decode_error)?,
        sender,
        parts,
        mentions,
        reply_to_message_id: row
            .get::<_, Option<String>>(7)?
            .map(AssistantMessageId::new)
            .transpose()
            .map_err(decode_error)?,
        client_idempotency_key: row
            .get::<_, Option<String>>(8)?
            .map(IdempotencyKey::new)
            .transpose()
            .map_err(decode_error)?,
        created_at_ms: row.get(9)?,
        owner_status: match row.get::<_, Option<String>>(10)?.as_deref() {
            Some("failed") => Some(AssistantOwnerStatus::Failed),
            Some(_) => Some(AssistantOwnerStatus::Delivered),
            None => None,
        },
    })
}

fn messages(
    connection: &Connection,
    clause: &str,
    params: impl rusqlite::Params,
) -> StorageResult<Vec<AssistantGroupMessage>> {
    let sql = format!(
        "SELECT {} FROM assistant_group_messages x WHERE {clause}",
        message_columns()
    );
    let mut statement = connection.prepare(&sql).map_err(read_error)?;
    let rows = statement
        .query_map(params, decode_message)
        .map_err(read_error)?;
    rows.map(|row| row.map_err(read_error)).collect()
}

fn load_group(connection: &Connection, id: &str) -> StorageResult<Option<StoredGroup>> {
    let Some((name, created_at_ms, updated_at_ms)) = connection
        .query_row(
            "SELECT name, created_at_ms, updated_at_ms FROM assistant_groups WHERE group_id=?1",
            [id],
            |row| Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(read_error)?
    else {
        return Ok(None);
    };
    let mut statement = connection
        .prepare(
            "SELECT assistant_id, seen_sequence, failed_sequence FROM assistant_group_members
             WHERE group_id=?1 ORDER BY joined_at_ms, rowid",
        )
        .map_err(read_error)?;
    let members = statement
        .query_map([id], |row| {
            Ok(StoredGroupMember {
                assistant_id: AssistantId::new(row.get::<_, String>(0)?).map_err(decode_error)?,
                seen_sequence: row.get(1)?,
                failed_sequence: row.get(2)?,
            })
        })
        .map_err(read_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(read_error)?;
    let last_message = messages(
        connection,
        "x.group_id=?1 ORDER BY x.sequence DESC LIMIT 1",
        [id],
    )?
    .pop();
    Ok(Some(StoredGroup {
        group_id: AssistantGroupId::new(id).map_err(|e| read_error(decode_error(e)))?,
        name,
        members,
        last_message,
        created_at_ms,
        updated_at_ms,
    }))
}

fn active_assistant(connection: &Connection, id: &AssistantId) -> StorageResult<bool> {
    Ok(connection
        .query_row(
            "SELECT 1 FROM assistants WHERE assistant_id=?1 AND deleting_at_ms IS NULL",
            [id.as_str()],
            |_| Ok(()),
        )
        .optional()
        .map_err(read_error)?
        .is_some())
}

/// 新成员从当前最新消息之后开始读。
fn latest_sequence(connection: &Connection) -> StorageResult<i64> {
    connection
        .query_row(
            "SELECT COALESCE(MAX(sequence), 0) FROM assistant_group_messages",
            [],
            |row| row.get(0),
        )
        .map_err(read_error)
}

impl StorageEngine {
    pub(super) fn assistant_groups(&self, lookup: GroupLookup) -> StorageResult<Vec<StoredGroup>> {
        let (clause, value) = match &lookup {
            GroupLookup::All => ("?1 IS NULL", None),
            GroupLookup::Id(id) => ("group_id=?1", Some(id.as_str())),
            GroupLookup::CreateKey(key) => ("create_idempotency_key=?1", Some(key.as_str())),
        };
        let ids: Vec<String> = self
            .connection
            .prepare(&format!(
                "SELECT group_id FROM assistant_groups WHERE {clause}"
            ))
            .map_err(read_error)?
            .query_map([value], |row| row.get(0))
            .map_err(read_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(read_error)?;
        let mut groups = Vec::with_capacity(ids.len());
        for id in ids {
            groups.extend(load_group(&self.connection, &id)?);
        }
        groups.sort_by_key(|g| {
            std::cmp::Reverse(
                g.last_message
                    .as_ref()
                    .map_or(g.created_at_ms, |m| m.created_at_ms),
            )
        });
        Ok(groups)
    }

    pub(super) fn save_assistant_group(
        &mut self,
        change: GroupChange,
    ) -> StorageResult<Option<StoredGroup>> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(write_error)?;
        let saved = match change {
            GroupChange::Create {
                group_id,
                name,
                members,
                idempotency_key,
                created_at_ms,
            } => {
                let existing: Option<String> = tx
                    .query_row(
                        "SELECT group_id FROM assistant_groups WHERE create_idempotency_key=?1",
                        [idempotency_key.as_str()],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(read_error)?;
                if let Some(existing) = existing {
                    return load_group(&tx, &existing);
                }
                for id in &members {
                    if !active_assistant(&tx, id)? {
                        return Err(invalid_input(GROUP_MEMBER_MISSING));
                    }
                }
                let seen = latest_sequence(&tx)?;
                tx.execute(
                    "INSERT INTO assistant_groups
                     (group_id, name, create_idempotency_key, created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?4)",
                    params![
                        group_id.as_str(),
                        name,
                        idempotency_key.as_str(),
                        created_at_ms
                    ],
                )
                .map_err(write_error)?;
                for id in &members {
                    tx.execute(
                        "INSERT INTO assistant_group_members
                         (group_id, assistant_id, joined_at_ms, seen_sequence)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![group_id.as_str(), id.as_str(), created_at_ms, seen],
                    )
                    .map_err(write_error)?;
                }
                Some(group_id)
            }
            GroupChange::Update {
                group_id,
                name,
                add,
                remove,
                updated_at_ms,
            } => {
                let changed = tx
                    .execute(
                        "UPDATE assistant_groups SET name=COALESCE(?2, name), updated_at_ms=?3
                         WHERE group_id=?1",
                        params![group_id.as_str(), name, updated_at_ms],
                    )
                    .map_err(write_error)?;
                if changed == 0 {
                    return Err(invalid_input(GROUP_MISSING));
                }
                for id in &add {
                    if !active_assistant(&tx, id)? {
                        return Err(invalid_input(GROUP_MEMBER_MISSING));
                    }
                }
                for id in &remove {
                    tx.execute(
                        "DELETE FROM assistant_group_members WHERE group_id=?1 AND assistant_id=?2",
                        params![group_id.as_str(), id.as_str()],
                    )
                    .map_err(write_error)?;
                }
                let seen = latest_sequence(&tx)?;
                for id in &add {
                    tx.execute(
                        "INSERT OR IGNORE INTO assistant_group_members
                         (group_id, assistant_id, joined_at_ms, seen_sequence)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![group_id.as_str(), id.as_str(), updated_at_ms, seen],
                    )
                    .map_err(write_error)?;
                }
                Some(group_id)
            }
            GroupChange::Delete { group_id } => {
                let id = group_id.as_str();
                for sql in [
                    "DELETE FROM assistant_group_files WHERE group_id=?1",
                    "DELETE FROM assistant_group_messages WHERE group_id=?1",
                    "DELETE FROM assistant_group_members WHERE group_id=?1",
                ] {
                    tx.execute(sql, [id]).map_err(write_error)?;
                }
                if tx
                    .execute("DELETE FROM assistant_groups WHERE group_id=?1", [id])
                    .map_err(write_error)?
                    == 0
                {
                    return Err(invalid_input(GROUP_MISSING));
                }
                None
            }
        };
        let group = match saved {
            Some(id) => load_group(&tx, id.as_str())?,
            None => None,
        };
        tx.commit().map_err(write_error)?;
        if group.is_none() {
            // 解散释放不再被引用的群文件内容。
            self.collect_released_blobs();
        }
        Ok(group)
    }

    pub(super) fn group_messages(
        &self,
        read: GroupRead,
    ) -> StorageResult<Vec<AssistantGroupMessage>> {
        match read {
            GroupRead::Page {
                group_id,
                before,
                limit,
            } => messages(
                &self.connection,
                "x.group_id=?1 AND x.sequence < ?2 ORDER BY x.sequence DESC LIMIT ?3",
                params![
                    group_id.as_str(),
                    before.unwrap_or(i64::MAX),
                    i64::from(limit)
                ],
            ),
            GroupRead::Message(id) => messages(&self.connection, "x.message_id=?1", [id.as_str()]),
            GroupRead::Unseen {
                group_id,
                assistant_id,
                before,
                limit,
            } => {
                let mut unseen = messages(
                    &self.connection,
                    "x.group_id=?1 AND x.sequence < ?3 AND x.sequence >
                     (SELECT seen_sequence FROM assistant_group_members
                      WHERE group_id=?1 AND assistant_id=?2)
                     ORDER BY x.sequence DESC LIMIT ?4",
                    params![
                        group_id.as_str(),
                        assistant_id.as_str(),
                        before,
                        i64::from(limit)
                    ],
                )?;
                unseen.reverse();
                Ok(unseen)
            }
        }
    }

    pub(super) fn append_group_message(
        &mut self,
        new: NewGroupMessage,
    ) -> StorageResult<AssistantGroupMessage> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(write_error)?;
        let group =
            load_group(&tx, new.group_id.as_str())?.ok_or_else(|| invalid_input(GROUP_MISSING))?;
        // 重复回执返回首次结果；主人重发让失败的转交重新待转交。
        let existing = match &new.receipt {
            GroupReceipt::Owner(key) => messages(
                &tx,
                "x.group_id=?1 AND x.client_idempotency_key=?2",
                params![new.group_id.as_str(), key.as_str()],
            )?,
            GroupReceipt::Assistant {
                assistant_id,
                tool_call_id,
            } => messages(
                &tx,
                "x.sender_assistant_id=?1 AND x.source_tool_call_id=?2",
                params![assistant_id.as_str(), tool_call_id],
            )?,
        }
        .pop();
        if let Some(existing) = existing {
            // 主人重试：停在这条的成员从它继续。
            tx.execute(
                "UPDATE assistant_group_members SET failed_sequence=NULL
                 WHERE group_id=?1 AND failed_sequence=?2",
                params![existing.group_id.as_str(), existing.sequence],
            )
            .map_err(write_error)?;
            let message = messages(&tx, "x.message_id=?1", [existing.message_id.as_str()])?
                .pop()
                .unwrap_or(existing);
            tx.commit().map_err(write_error)?;
            return Ok(message);
        }
        let (sender, sender_assistant, key, tool_call) = match &new.receipt {
            GroupReceipt::Owner(key) => ("owner", None, Some(key.as_str()), None),
            GroupReceipt::Assistant {
                assistant_id,
                tool_call_id,
            } => {
                if !group.has_member(assistant_id) {
                    return Err(invalid_input(GROUP_MEMBER_MISSING));
                }
                (
                    "assistant",
                    Some(assistant_id.as_str()),
                    None,
                    Some(tool_call_id.as_str()),
                )
            }
        };
        let mut metas = Vec::with_capacity(new.files.len());
        for id in &new.files {
            let meta = tx
                .query_row(
                    "SELECT f.file_id, f.original_name, b.size_bytes, b.media_type
                     FROM assistant_group_files f JOIN attachment_blobs b USING(blob_hash)
                     WHERE f.group_id=?1 AND f.file_id=?2 AND f.message_id IS NULL",
                    params![new.group_id.as_str(), id.as_str()],
                    |row| Ok(super::assistant_chat::file_meta(row)),
                )
                .optional()
                .map_err(read_error)?
                .transpose()?
                .ok_or_else(upload_unavailable)?;
            metas.push(meta);
        }
        let parts = ChatPartLayout::with_files(new.parts, metas)?;
        if parts.iter().any(|part| {
            matches!(part, AssistantChatPart::Image { file } if !matches!(
                file.media_type.as_deref(),
                Some("image/png" | "image/jpeg" | "image/webp" | "image/gif")
            ))
        }) {
            return Err(invalid_input(ChatPartLayout::INVALID_IMAGE));
        }
        let body = parts
            .iter()
            .filter_map(|part| match part {
                AssistantChatPart::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let parts_json = serde_json::to_string(&parts)
            .map_err(|_| invalid_input("group message parts are invalid"))?;
        let mentions_json = new
            .mentions
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|_| invalid_input("group mentions are invalid"))?;
        tx.execute(
            "INSERT INTO assistant_group_messages
             (message_id, group_id, sender, sender_assistant_id, parts_json, body_text,
              mentions_json, reply_to_message_id, client_idempotency_key, source_tool_call_id,
              created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                new.message_id.as_str(),
                new.group_id.as_str(),
                sender,
                sender_assistant,
                parts_json,
                body,
                mentions_json,
                new.reply_to.as_ref().map(|id| id.as_str()),
                key,
                tool_call,
                new.created_at_ms,
            ],
        )
        .map_err(write_error)?;
        for (position, file) in new.files.iter().enumerate() {
            let bound = tx
                .execute(
                    "UPDATE assistant_group_files SET message_id=?1, position=?2
                     WHERE group_id=?3 AND file_id=?4 AND message_id IS NULL",
                    params![
                        new.message_id.as_str(),
                        i64::try_from(position).map_err(|_| upload_unavailable())?,
                        new.group_id.as_str(),
                        file.as_str()
                    ],
                )
                .map_err(write_error)?;
            if bound != 1 {
                return Err(upload_unavailable());
            }
        }
        let message = messages(&tx, "x.message_id=?1", [new.message_id.as_str()])?
            .pop()
            .ok_or_else(|| invalid_input("group message was not saved"))?;
        tx.commit().map_err(write_error)?;
        Ok(message)
    }

    pub(super) fn save_group_file(
        &mut self,
        new: NewGroupFile,
    ) -> StorageResult<AssistantChatFile> {
        let group = load_group(&self.connection, new.group_id.as_str())?
            .ok_or_else(|| invalid_input(GROUP_MISSING))?;
        // 助理发布的来源会话必须属于该成员；主人上传没有来源会话。
        let session = match &new.source {
            None => String::new(),
            Some((assistant, session)) => {
                if !group.has_member(assistant) {
                    return Err(invalid_input(GROUP_MEMBER_MISSING));
                }
                self.connection
                    .query_row(
                        "SELECT session_id FROM sessions WHERE session_id=?1 AND assistant_id=?2",
                        params![session.as_str(), assistant.as_str()],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(read_error)?
                    .ok_or_else(|| invalid_input("group file source is invalid"))?
            }
        };
        let (name, hash, size, media_type, relative) =
            self.resolve_session_file_source(&session, new.content)?;
        let size_bytes =
            u64::try_from(size).map_err(|_| invalid_input("group file size is invalid"))?;
        let tx = self.connection.transaction().map_err(write_error)?;
        tx.execute(
            "INSERT INTO attachment_blobs(blob_hash,size_bytes,relative_path,media_type,created_at_ms)
             VALUES(?1,?2,?3,?4,?5) ON CONFLICT(blob_hash) DO NOTHING",
            params![hash, size, relative, media_type, new.created_at_ms],
        )
        .map_err(write_error)?;
        let inserted = tx
            .execute(
                "INSERT INTO assistant_group_files(file_id,group_id,original_name,blob_hash,created_at_ms)
                 SELECT ?1,?2,?3,blob_hash,?5 FROM attachment_blobs
                 WHERE blob_hash=?4 AND relative_path=?6 AND size_bytes=?7",
                params![
                    new.file_id.as_str(),
                    new.group_id.as_str(),
                    name,
                    hash,
                    new.created_at_ms,
                    relative,
                    size
                ],
            )
            .map_err(write_error)?;
        if inserted != 1 {
            return Err(invalid_input("inconsistent group blob metadata"));
        }
        tx.commit().map_err(write_error)?;
        Ok(AssistantChatFile {
            file_id: new.file_id,
            original_name: name,
            size_bytes,
            media_type,
        })
    }

    pub(super) fn get_group_file(
        &self,
        group_id: AssistantGroupId,
        file_id: AssistantFileId,
    ) -> StorageResult<Option<StoredChatFile>> {
        let row = self
            .connection
            .query_row(
                "SELECT f.file_id, f.original_name, b.size_bytes, b.media_type, b.blob_hash,
                        b.relative_path
                 FROM assistant_group_files f JOIN attachment_blobs b USING(blob_hash)
                 WHERE f.group_id=?1 AND f.file_id=?2",
                params![group_id.as_str(), file_id.as_str()],
                |row| {
                    Ok((
                        super::assistant_chat::file_meta(row),
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(read_error)?;
        let Some((file, hash, registered)) = row else {
            return Ok(None);
        };
        self.verified_chat_file(file?, hash, &registered).map(Some)
    }

    pub(super) fn link_group_file(
        &mut self,
        link: GroupFileLink,
    ) -> StorageResult<StoredAttachment> {
        let member: bool = self
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM assistant_group_members
                               WHERE group_id=?1 AND assistant_id=?2)",
                params![link.group_id.as_str(), link.assistant_id.as_str()],
                |row| row.get(0),
            )
            .map_err(read_error)?;
        if !member {
            return Err(invalid_input(GROUP_MEMBER_MISSING));
        }
        let dir: String = self
            .connection
            .query_row(
                "SELECT r.attachment_directory FROM session_resources r JOIN sessions s USING(session_id)
                 WHERE s.session_id=?1 AND s.assistant_id=?2 AND s.role='controller'",
                params![link.session_id.as_str(), link.assistant_id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(read_error)?
            .ok_or_else(|| invalid_input("group file target is invalid"))?;
        let file = self
            .get_group_file(link.group_id, link.file_id)?
            .ok_or_else(|| invalid_input("group file is missing"))?;
        self.attach_chat_file(
            &link.session_id,
            &dir,
            file,
            link.attachment_id,
            link.created_at_ms,
        )
    }

    pub(super) fn pending_group_handoffs(
        &self,
        assistant_id: AssistantId,
    ) -> StorageResult<Vec<PendingGroupHandoff>> {
        let sql = format!(
            "SELECT {}, g.name, COALESCE(m.failed_sequence = x.sequence, 0)
             FROM assistant_group_members m
             JOIN assistant_group_messages x
               ON x.group_id = m.group_id AND x.sequence > m.seen_sequence
             JOIN assistant_groups g ON g.group_id = m.group_id
             WHERE m.assistant_id=?1 AND {TARGETS_MEMBER}
             ORDER BY x.sequence",
            message_columns()
        );
        let mut statement = self.connection.prepare(&sql).map_err(read_error)?;
        let rows = statement
            .query_map([assistant_id.as_str()], |row| {
                Ok(PendingGroupHandoff {
                    message: decode_message(row)?,
                    group_name: row.get(11)?,
                    failed: row.get(12)?,
                })
            })
            .map_err(read_error)?;
        rows.map(|row| row.map_err(read_error)).collect()
    }

    pub(super) fn record_group_handoff(&mut self, handoff: GroupHandoff) -> StorageResult<()> {
        let sql = match handoff.input_id {
            None => {
                "UPDATE assistant_group_members SET failed_sequence = x.sequence
                 FROM (SELECT group_id, sequence FROM assistant_group_messages
                       WHERE message_id=?1) AS x
                 WHERE assistant_group_members.group_id = x.group_id
                   AND assistant_group_members.assistant_id=?2"
            }
            Some(_) => {
                "UPDATE assistant_group_members
                 SET seen_sequence = MAX(seen_sequence, x.sequence),
                     failed_sequence = CASE WHEN failed_sequence <= x.sequence THEN NULL
                                            ELSE failed_sequence END
                 FROM (SELECT group_id, sequence FROM assistant_group_messages
                       WHERE message_id=?1) AS x
                 WHERE assistant_group_members.group_id = x.group_id
                   AND assistant_group_members.assistant_id=?2"
            }
        };
        self.connection
            .execute(
                sql,
                params![handoff.message_id.as_str(), handoff.assistant_id.as_str()],
            )
            .map_err(write_error)?;
        Ok(())
    }
}
