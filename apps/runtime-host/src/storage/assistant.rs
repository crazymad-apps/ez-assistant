//! 助理资料与主控在用户域内关联；查询列表时只读最近一条 IM，不加载 Agent 历史。
use super::{
    StorageEngine, StorageResult, conflict, database_write_error, invalid_data,
    invalid_data_with_source,
    mode::{parse_reasoning_effort, reasoning_effort_value},
};
use assistant_protocol::{
    AssistantCapabilities, AssistantChatSender, AssistantId, AssistantListItem,
    AssistantMessagePreview, AssistantSnapshot, SessionId,
};
use assistant_runtime::{AssistantLookup, NewAssistant, StoredAssistant};
use rusqlite::{Transaction, params};

pub(super) fn insert(tx: &Transaction<'_>, assistant: &NewAssistant) -> StorageResult<()> {
    let snapshot = &assistant.snapshot;
    tx.execute(
        "INSERT INTO assistants(
             assistant_id, name, specialist_agents_json, capabilities_json, model_selection_json,
             create_idempotency_key, created_at_ms, updated_at_ms, work_model_selection_json,
             work_instructions, digest_interval_minutes, default_channel, reasoning_effort,
             work_reasoning_effort
         ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            snapshot.assistant_id.as_str(),
            snapshot.name,
            encode(&snapshot.specialist_agents)?,
            encode(&snapshot.capabilities)?,
            snapshot.model_selection.as_ref().map(encode).transpose()?,
            assistant.idempotency_key.as_str(),
            snapshot.created_at_ms,
            snapshot.updated_at_ms,
            snapshot
                .work_model_selection
                .as_ref()
                .map(encode)
                .transpose()?,
            snapshot.work_instructions,
            snapshot.digest_interval_minutes,
            stored_default_channel(&snapshot.default_channel),
            snapshot.reasoning_effort.map(reasoning_effort_value),
            snapshot.work_reasoning_effort.map(reasoning_effort_value),
        ],
    )
    .map_err(|error| database_write_error("assistant could not be created", error))?;
    Ok(())
}

fn encode<T: serde::Serialize>(value: &T) -> StorageResult<String> {
    serde_json::to_string(value)
        .map_err(|e| invalid_data_with_source("invalid assistant settings", e))
}
fn decode<T: serde::de::DeserializeOwned>(value: String, field: &'static str) -> StorageResult<T> {
    serde_json::from_str(&value).map_err(|e| invalid_data_with_source(field, e))
}

impl StorageEngine {
    pub(super) fn pending_capability_backfills(&mut self) -> StorageResult<Vec<AssistantId>> {
        let mut statement = self
            .connection
            .prepare("SELECT assistant_id FROM assistant_capability_backfill ORDER BY assistant_id")
            .map_err(lifecycle_error)?;
        let ids = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(lifecycle_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(lifecycle_error)?;
        ids.into_iter()
            .map(|id| {
                AssistantId::new(id).map_err(|_| invalid_data("invalid backfill assistant id"))
            })
            .collect()
    }

    pub(super) fn finish_capability_backfill(
        &mut self,
        id: &AssistantId,
        capabilities: Option<&AssistantCapabilities>,
    ) -> StorageResult<()> {
        let tx = self.connection.transaction().map_err(lifecycle_error)?;
        if let Some(capabilities) = capabilities {
            tx.execute(
                "UPDATE assistants SET capabilities_json=?2
                 WHERE assistant_id=?1 AND deleting_at_ms IS NULL",
                params![id.as_str(), encode(capabilities)?],
            )
            .map_err(|error| {
                database_write_error("assistant capabilities could not be updated", error)
            })?;
        }
        tx.execute(
            "DELETE FROM assistant_capability_backfill WHERE assistant_id=?1",
            [id.as_str()],
        )
        .map_err(lifecycle_error)?;
        tx.commit().map_err(lifecycle_error)
    }

    pub(super) fn update_assistant(&mut self, snapshot: AssistantSnapshot) -> StorageResult<()> {
        let released_avatar = snapshot.avatar_hash.is_none() && self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM assistants WHERE assistant_id=?1 AND avatar_blob_hash IS NOT NULL)",
            [snapshot.assistant_id.as_str()], |r| r.get::<_,bool>(0)
        ).map_err(lifecycle_error)?;
        let changed = self.connection.execute(
            "UPDATE assistants SET name = ?2, specialist_agents_json = ?3, capabilities_json = ?4,
                 model_selection_json = ?5, updated_at_ms = ?6, avatar_blob_hash = ?7,
                 notifications_muted = ?8, work_model_selection_json = ?9,
                 work_instructions = ?10, digest_interval_minutes = ?11, default_channel = ?12,
                 reasoning_effort = ?13, work_reasoning_effort = ?14
             WHERE assistant_id = ?1 AND deleting_at_ms IS NULL",
            params![
                snapshot.assistant_id.as_str(),
                snapshot.name,
                encode(&snapshot.specialist_agents)?,
                encode(&snapshot.capabilities)?,
                snapshot.model_selection.as_ref().map(encode).transpose()?,
                snapshot.updated_at_ms,
                snapshot.avatar_hash,
                snapshot.notifications_muted,
                snapshot
                    .work_model_selection
                    .as_ref()
                    .map(encode)
                    .transpose()?,
                snapshot.work_instructions,
                snapshot.digest_interval_minutes,
                stored_default_channel(&snapshot.default_channel),
                snapshot.reasoning_effort.map(reasoning_effort_value),
                snapshot.work_reasoning_effort.map(reasoning_effort_value),
            ],
        ).map_err(|error| database_write_error("assistant could not be updated", error))?;
        if changed != 1 {
            return Err(conflict("assistant is no longer available"));
        }
        if released_avatar {
            self.collect_released_blobs();
        }
        Ok(())
    }

    pub(super) fn assistants(
        &self,
        lookup: AssistantLookup,
    ) -> StorageResult<Vec<StoredAssistant>> {
        let (predicate, value) = match &lookup {
            AssistantLookup::Active => ("a.deleting_at_ms IS NULL", None),
            AssistantLookup::Id(id) => ("a.assistant_id=?1", Some(id.as_str())),
            AssistantLookup::CreateKey(key) => ("a.create_idempotency_key=?1", Some(key.as_str())),
        };
        let sql = format!(
            "SELECT a.assistant_id, a.name, a.avatar_blob_hash, a.model_selection_json,
                    a.specialist_agents_json, a.capabilities_json, a.created_at_ms, a.updated_at_ms,
                    s.session_id, a.deleting_at_ms IS NOT NULL, m.sender, substr(CASE WHEN json_extract(CASE WHEN json_valid(m.parts_json) THEN m.parts_json END,'$[0].type') = 'text' THEN json_extract(m.parts_json,'$[0].text')
                    WHEN trim(m.body_text) = '' THEN COALESCE((
                        SELECT (CASE json_extract(CASE WHEN json_valid(m.parts_json) THEN m.parts_json END,'$[0].type') WHEN 'image' THEN '[图片] ' ELSE '[文件] ' END) || original_name FROM assistant_chat_files
                        WHERE message_id=m.message_id ORDER BY position LIMIT 1
                    ), m.body_text) ELSE m.body_text END, 1, 160),
                    m.created_at_ms, a.notifications_muted, a.work_model_selection_json,
                    a.work_instructions, a.digest_interval_minutes, a.default_channel,
                    a.reasoning_effort, a.work_reasoning_effort
             FROM assistants a
             JOIN sessions s ON s.assistant_id = a.assistant_id AND s.role = 'controller'
                AND s.contact_id IS NULL
             LEFT JOIN assistant_chat_messages m ON m.sequence = (
                 SELECT MAX(sequence) FROM assistant_chat_messages
                 WHERE assistant_id = a.assistant_id AND contact_id IS NULL
             )
             WHERE {predicate} ORDER BY COALESCE(m.created_at_ms, a.created_at_ms) DESC, a.assistant_id"
        );
        let read_error = |e| invalid_data_with_source("assistant records could not be read", e);
        let mut statement = self.connection.prepare(&sql).map_err(read_error)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(value))
            .map_err(read_error)?;
        let mut result = Vec::new();
        while let Some(row) = rows.next().map_err(read_error)? {
            let id: String = row.get(0).map_err(read_error)?;
            match read_assistant(row, &id) {
                Ok(assistant) => result.push(assistant),
                Err(error) if matches!(lookup, AssistantLookup::Active) => {
                    eprintln!("event=assistant_record_unreadable assistant_id={id} error={error}");
                }
                Err(error) => return Err(error),
            }
        }
        Ok(result)
    }
}

fn read_assistant(row: &rusqlite::Row<'_>, id: &str) -> StorageResult<StoredAssistant> {
    let read_error = |e| invalid_data_with_source("assistant record could not be read", e);
    let sender: Option<String> = row.get(10).map_err(read_error)?;
    let preview = row.get(11).map_err(read_error)?;
    let time = row.get(12).map_err(read_error)?;
    let last_message = match (sender.as_deref(), preview, time) {
        (None, None, None) => None,
        (Some(sender), Some(preview), Some(created_at_ms)) => Some(AssistantMessagePreview {
            sender: match sender {
                "owner" => AssistantChatSender::Owner,
                "assistant" => AssistantChatSender::Assistant,
                _ => return Err(invalid_data("invalid IM sender")),
            },
            preview,
            created_at_ms,
        }),
        _ => return Err(invalid_data("incomplete IM preview")),
    };
    let model: Option<String> = row.get(3).map_err(read_error)?;
    let work_model: Option<String> = row.get(14).map_err(read_error)?;
    Ok(StoredAssistant {
        controller_session_id: SessionId::new(row.get::<_, String>(8).map_err(read_error)?)
            .map_err(|_| invalid_data("invalid assistant controller"))?,
        deleting: row.get(9).map_err(read_error)?,
        item: AssistantListItem {
            last_message,
            assistant: AssistantSnapshot {
                assistant_id: AssistantId::new(id)
                    .map_err(|_| invalid_data("invalid assistant id"))?,
                name: row.get(1).map_err(read_error)?,
                avatar_hash: row.get(2).map_err(read_error)?,
                model_selection: model
                    .map(|json| decode(json, "invalid assistant model selection"))
                    .transpose()?,
                work_model_selection: work_model
                    .map(|json| decode(json, "invalid assistant model selection"))
                    .transpose()?,
                reasoning_effort: parse_reasoning_effort(row.get(18).map_err(read_error)?)?,
                work_reasoning_effort: parse_reasoning_effort(row.get(19).map_err(read_error)?)?,
                work_instructions: row.get(15).map_err(read_error)?,
                digest_interval_minutes: row.get(16).map_err(read_error)?,
                default_channel: read_default_channel(row.get(17).map_err(read_error)?),
                specialist_agents: decode(
                    row.get(4).map_err(read_error)?,
                    "invalid assistant specialist selection",
                )?,
                capabilities: decode(
                    row.get(5).map_err(read_error)?,
                    "invalid assistant capabilities",
                )?,
                notifications_muted: row.get(13).map_err(read_error)?,
                created_at_ms: row.get(6).map_err(read_error)?,
                updated_at_ms: row.get(7).map_err(read_error)?,
            },
        },
    })
}

fn lifecycle_error(error: rusqlite::Error) -> assistant_runtime::StoreError {
    database_write_error("assistant lifecycle storage operation failed", error)
}

impl StorageEngine {
    fn assistant_sessions(&self, id: &AssistantId) -> StorageResult<Vec<SessionId>> {
        let mut stmt = self
            .connection
            .prepare("SELECT session_id FROM sessions WHERE assistant_id=?1 ORDER BY session_id")
            .map_err(lifecycle_error)?;
        stmt.query_map([id.as_str()], |r| r.get::<_, String>(0))
            .map_err(lifecycle_error)?
            .map(|row| {
                SessionId::new(row.map_err(lifecycle_error)?)
                    .map_err(|_| invalid_data("invalid assistant session"))
            })
            .collect()
    }

    pub(super) fn assistant_deletion_scope(
        &self,
        id: AssistantId,
    ) -> StorageResult<Option<assistant_runtime::AssistantDeletionScope>> {
        use rusqlite::OptionalExtension;
        let counts = self
            .connection
            .query_row(
                "SELECT (SELECT count(*) FROM assistant_chat_messages WHERE assistant_id=?1),
                    (SELECT count(*) FROM assistant_chat_files WHERE assistant_id=?1),
                    (SELECT count(*) FROM assistant_contacts c WHERE c.assistant_id=?1 AND c.group_reception_json IS NULL
                        AND EXISTS(SELECT 1 FROM assistant_chat_messages m WHERE m.contact_id=c.contact_id))
             FROM assistants WHERE assistant_id=?1 AND deleting_at_ms IS NULL",
                [id.as_str()],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(lifecycle_error)?;
        counts
            .map(|(message_count, file_count, contact_count)| {
                Ok(assistant_runtime::AssistantDeletionScope {
                    sessions: self.assistant_sessions(&id)?,
                    message_count: super::non_negative_u64(
                        message_count,
                        "invalid chat message count",
                    )?,
                    file_count: super::non_negative_u64(file_count, "invalid chat file count")?,
                    contact_count: super::non_negative_u64(
                        contact_count,
                        "invalid assistant contact count",
                    )?,
                })
            })
            .transpose()
    }

    pub(super) fn mark_assistant_deleting(
        &mut self,
        id: AssistantId,
        now: i64,
    ) -> StorageResult<()> {
        let changed = self.connection.execute(
            "UPDATE assistants SET deleting_at_ms=?2 WHERE assistant_id=?1 AND deleting_at_ms IS NULL",
            params![id.as_str(), now],
        ).map_err(lifecycle_error)?;
        if changed != 1 {
            return Err(conflict("assistant is no longer active"));
        }
        Ok(())
    }

    pub(super) fn recover_assistant_deletions(&mut self) -> StorageResult<()> {
        let ids = self
            .connection
            .prepare("SELECT assistant_id FROM assistants WHERE deleting_at_ms IS NOT NULL")
            .map_err(lifecycle_error)?
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(lifecycle_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(lifecycle_error)?;
        for id in ids {
            let result = AssistantId::new(&id)
                .map_err(|_| invalid_data("invalid deleting assistant"))
                .and_then(|id| self.finish_assistant_deletion(id));
            if let Err(error) = result {
                eprintln!(
                    "event=assistant_deletion_recovery_failed assistant_id={id:?} kind={:?} error={error}",
                    error.kind()
                );
            }
        }
        Ok(())
    }

    /// 删除助理的计划收尾，正常删除与启动续办共用，可重复执行。
    ///
    /// 名下计划先写删除标记，能清理的当场清理；仍有执行未收尾的计划保留标记，由 Runtime
    /// 的计划维护稍后续删，不阻塞助理删除（计划归属列不设外键）。指向该助理的主人计划
    /// 改为不汇报并标记失效。
    fn retire_assistant_schedules(&mut self, id: &AssistantId) -> StorageResult<()> {
        self.connection
            .execute(
                "UPDATE schedules SET deleting=1, next_due_at_ms=NULL WHERE owner_assistant_id=?1",
                [id.as_str()],
            )
            .map_err(lifecycle_error)?;
        let plans = self
            .connection
            .prepare("SELECT schedule_id FROM schedules WHERE owner_assistant_id=?1")
            .map_err(lifecycle_error)?
            .query_map([id.as_str()], |row| row.get::<_, String>(0))
            .map_err(lifecycle_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(lifecycle_error)?;
        for plan in plans {
            let plan = assistant_protocol::ScheduleId::new(plan)
                .map_err(|_| invalid_data("invalid assistant schedule id"))?;
            if !self.delete_schedule(plan.clone())? {
                eprintln!("event=assistant_schedule_deletion_deferred schedule_id={plan}");
            }
        }
        self.invalidate_schedule_targets(assistant_protocol::ScheduleReportTarget::Assistant {
            assistant_id: id.clone(),
        })?;
        Ok(())
    }

    pub(super) fn finish_assistant_deletion(
        &mut self,
        id: AssistantId,
    ) -> StorageResult<Vec<assistant_runtime::AcceptedInput>> {
        let deleting: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM assistants WHERE assistant_id=?1 AND deleting_at_ms IS NOT NULL)",
            [id.as_str()], |row| row.get(0),
        ).map_err(lifecycle_error)?;
        if !deleting {
            return Err(conflict("assistant deletion has no marked owner"));
        }
        self.retire_assistant_schedules(&id)?;
        for session in self.assistant_sessions(&id)? {
            self.remove_session_staged(&session, "assistant")?;
        }
        let tx = self.connection.transaction().map_err(lifecycle_error)?;
        let notices = super::assistant_collaboration::finish_deleted_peer(&tx, &id)?;
        for sql in [
            "DELETE FROM assistant_chat_files WHERE assistant_id=?1",
            "DELETE FROM assistant_chat_deliveries WHERE message_id IN
             (SELECT message_id FROM assistant_chat_messages WHERE assistant_id=?1)",
            "DELETE FROM assistant_chat_messages WHERE assistant_id=?1",
            "DELETE FROM assistant_contacts WHERE assistant_id=?1",
            "DELETE FROM assistant_channels WHERE assistant_id=?1",
            "DELETE FROM assistant_capability_backfill WHERE assistant_id=?1",
            "DELETE FROM pinned_memories WHERE assistant_id=?1",
            "DELETE FROM assistant_matters WHERE assistant_id=?1",
            "DELETE FROM assistant_subscriptions WHERE assistant_id=?1",
            // 移出所在的群；它发过的群消息保留。
            "DELETE FROM assistant_group_members WHERE assistant_id=?1",
            // 它新建的项目与文件保留，只去掉创建者标记。
            "UPDATE workspaces SET created_by_assistant_id=NULL WHERE created_by_assistant_id=?1",
            // 归属它的终端回到未归属，仍保持配对。
            "UPDATE devices SET assistant_id=NULL WHERE assistant_id=?1",
            "DELETE FROM assistants WHERE assistant_id=?1 AND deleting_at_ms IS NOT NULL",
        ] {
            tx.execute(sql, [id.as_str()]).map_err(lifecycle_error)?;
        }
        tx.commit().map_err(lifecycle_error)?;
        self.collect_released_blobs();
        Ok(notices)
    }

    pub(super) fn set_assistant_avatar(
        &mut self,
        id: AssistantId,
        upload: assistant_runtime::StagedBlobUpload,
        now: i64,
    ) -> StorageResult<()> {
        let (_, hash, size, media, relative) = self.import_chat_blob(upload)?;
        let tx = self.connection.transaction().map_err(lifecycle_error)?;
        tx.execute(
            "INSERT INTO attachment_blobs(blob_hash,size_bytes,relative_path,media_type,created_at_ms)
             VALUES(?1,?2,?3,?4,?5) ON CONFLICT(blob_hash) DO NOTHING",
            params![hash, size, relative, media, now],
        ).map_err(lifecycle_error)?;
        let changed = tx.execute(
            "UPDATE assistants SET avatar_blob_hash=?2,updated_at_ms=?3
             WHERE assistant_id=?1 AND deleting_at_ms IS NULL AND EXISTS(
                SELECT 1 FROM attachment_blobs WHERE blob_hash=?2 AND size_bytes=?4 AND relative_path=?5)",
            params![id.as_str(), hash, now, size, relative],
        ).map_err(lifecycle_error)?;
        if changed != 1 {
            return Err(conflict("avatar target or blob changed"));
        }
        tx.commit().map_err(lifecycle_error)?;
        self.collect_released_blobs();
        Ok(())
    }

    pub(super) fn assistant_avatar(
        &self,
        id: AssistantId,
    ) -> StorageResult<Option<assistant_runtime::StoredAssistantAvatar>> {
        use rusqlite::OptionalExtension;
        let row = self
            .connection
            .query_row(
                "SELECT b.blob_hash,b.relative_path,b.size_bytes FROM assistants a
             JOIN attachment_blobs b ON b.blob_hash=a.avatar_blob_hash
             WHERE a.assistant_id=?1 AND a.deleting_at_ms IS NULL",
                [id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(lifecycle_error)?;
        let Some((hash, relative, size)) = row else {
            return Ok(None);
        };
        let size = super::non_negative_u64(size, "invalid avatar size")?;
        let path = self.managed_blob_path(&hash, std::path::Path::new(&relative))?;
        if size > assistant_runtime::MAX_ASSISTANT_AVATAR_BYTES
            || !std::fs::symlink_metadata(&path).is_ok_and(|m| {
                m.is_file() && !crate::platform::is_reparse_or_link(&m) && m.len() == size
            })
        {
            return Err(invalid_data("invalid stored avatar"));
        }
        let media_type = crate::image::sniff_media_type(&path)
            .map_err(|_| invalid_data("invalid stored avatar type"))?;
        let bytes =
            std::fs::read(path).map_err(|e| super::internal_error("avatar read failed", e))?;
        Ok(Some(assistant_runtime::StoredAssistantAvatar {
            hash,
            media_type,
            bytes,
        }))
    }
}

/// 托管渠道的存储形式：NULL 为内置私聊，`dingtalk`／`feishu`，或 `device:<device_id>`。
fn stored_default_channel(channel: &assistant_protocol::AssistantDefaultChannel) -> Option<String> {
    match channel {
        assistant_protocol::AssistantDefaultChannel::Builtin => None,
        assistant_protocol::AssistantDefaultChannel::Platform { platform } => {
            Some(platform.as_str().to_owned())
        }
        assistant_protocol::AssistantDefaultChannel::Device { device_id } => {
            Some(format!("device:{device_id}"))
        }
    }
}

/// 无法识别的取值按内置私聊处理，不让一个设置阻断助理读取。
fn read_default_channel(value: Option<String>) -> assistant_protocol::AssistantDefaultChannel {
    let Some(value) = value else {
        return assistant_protocol::AssistantDefaultChannel::Builtin;
    };
    if let Some(id) = value.strip_prefix("device:") {
        return assistant_protocol::DeviceId::new(id).map_or(
            assistant_protocol::AssistantDefaultChannel::Builtin,
            |device_id| assistant_protocol::AssistantDefaultChannel::Device { device_id },
        );
    }
    assistant_protocol::AssistantChannelPlatform::parse(&value).map_or(
        assistant_protocol::AssistantDefaultChannel::Builtin,
        |platform| assistant_protocol::AssistantDefaultChannel::Platform { platform },
    )
}
