//! 助理外部渠道连接表。唯一约束冲突映射为 Runtime 可区分的稳定消息。

use super::{StorageEngine, StorageResult, database_write_error, invalid_data};
use assistant_protocol::{AssistantChannelId, AssistantChannelPlatform, AssistantId, SecretValue};
use assistant_runtime::{
    ChannelActivation, ChannelInsertConflict, ChannelOwnerBinding, NewAssistantChannel,
    NewAssistantContact, StoreError, StoreErrorKind, StoredAssistantChannel,
    StoredAssistantContact,
};
use rusqlite::{OptionalExtension, Row, params};

const COLUMNS: &str = "channel_id, assistant_id, platform, app_id, app_secret, owner_account,
    owner_display_name, owner_bound_at_ms, created_at_ms, updated_at_ms, stopped_at_ms, reception_json";

fn sql_error(source: rusqlite::Error) -> StoreError {
    database_write_error("assistant channel storage operation failed", source)
}

fn read_row(row: &Row<'_>) -> rusqlite::Result<RawChannel> {
    Ok(RawChannel {
        channel_id: row.get(0)?,
        assistant_id: row.get(1)?,
        platform: row.get(2)?,
        app_id: row.get(3)?,
        app_secret: row.get(4)?,
        owner_account: row.get(5)?,
        owner_display_name: row.get(6)?,
        owner_bound_at_ms: row.get(7)?,
        created_at_ms: row.get(8)?,
        updated_at_ms: row.get(9)?,
        stopped_at_ms: row.get(10)?,
        reception_json: row.get(11)?,
    })
}

struct RawChannel {
    channel_id: String,
    assistant_id: String,
    platform: String,
    app_id: String,
    app_secret: String,
    owner_account: Option<String>,
    owner_display_name: Option<String>,
    owner_bound_at_ms: Option<i64>,
    created_at_ms: i64,
    updated_at_ms: i64,
    stopped_at_ms: Option<i64>,
    reception_json: Option<String>,
}

impl RawChannel {
    fn into_stored(self) -> StorageResult<StoredAssistantChannel> {
        let owner = match (
            self.owner_account,
            self.owner_display_name,
            self.owner_bound_at_ms,
        ) {
            (Some(account), Some(display_name), Some(bound_at_ms)) => Some(ChannelOwnerBinding {
                account,
                display_name,
                bound_at_ms,
            }),
            (None, None, None) => None,
            _ => return Err(invalid_data("assistant channel owner binding is partial")),
        };
        Ok(StoredAssistantChannel {
            channel_id: AssistantChannelId::new(self.channel_id)
                .map_err(|_| invalid_data("invalid assistant channel id"))?,
            assistant_id: AssistantId::new(self.assistant_id)
                .map_err(|_| invalid_data("invalid assistant id"))?,
            platform: AssistantChannelPlatform::parse(&self.platform)
                .ok_or_else(|| invalid_data("unknown assistant channel platform"))?,
            app_id: self.app_id,
            app_secret: SecretValue::new(self.app_secret),
            owner,
            stopped_at_ms: self.stopped_at_ms,
            reception: match self.reception_json {
                None => Default::default(),
                Some(json) => serde_json::from_str(&json)
                    .map_err(|_| invalid_data("invalid assistant channel reception"))?,
            },
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
        })
    }
}

impl StorageEngine {
    pub(super) fn assistant_channels(&mut self) -> StorageResult<Vec<StoredAssistantChannel>> {
        let mut statement = self
            .connection
            .prepare(&format!(
                "SELECT {COLUMNS} FROM assistant_channels ORDER BY created_at_ms, channel_id"
            ))
            .map_err(sql_error)?;
        let rows = statement
            .query_map([], read_row)
            .map_err(sql_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql_error)?;
        rows.into_iter().map(RawChannel::into_stored).collect()
    }

    /// 在一个事务中复核助理仍有效并插入；两条唯一约束分别映射为稳定冲突消息。
    pub(super) fn insert_assistant_channel(
        &mut self,
        new: NewAssistantChannel,
    ) -> StorageResult<StoredAssistantChannel> {
        let tx = self.connection.transaction().map_err(sql_error)?;
        let active: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM assistants WHERE assistant_id=?1 AND deleting_at_ms IS NULL)",
                [new.assistant_id.as_str()],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if !active {
            return Err(StoreError::new(
                StoreErrorKind::Conflict,
                "assistant is missing or being deleted",
            ));
        }
        let platform = new.platform.as_str();
        let existing: Option<(String, String)> = tx
            .query_row(
                "SELECT assistant_id, app_id FROM assistant_channels
                 WHERE platform=?1 AND (assistant_id=?2 OR app_id=?3) LIMIT 1",
                params![platform, new.assistant_id.as_str(), new.app_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql_error)?;
        if let Some((assistant_id, _)) = existing {
            let message = if assistant_id == new.assistant_id.as_str() {
                ChannelInsertConflict::PLATFORM_MESSAGE
            } else {
                ChannelInsertConflict::APP_MESSAGE
            };
            return Err(StoreError::new(StoreErrorKind::Conflict, message));
        }
        tx.execute(
            "INSERT INTO assistant_channels(channel_id, assistant_id, platform, app_id, app_secret,
             created_at_ms, updated_at_ms) VALUES (?1,?2,?3,?4,?5,?6,?6)",
            params![
                new.channel_id.as_str(),
                new.assistant_id.as_str(),
                platform,
                new.app_id,
                new.app_secret.expose(),
                new.created_at_ms,
            ],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        Ok(StoredAssistantChannel {
            channel_id: new.channel_id,
            assistant_id: new.assistant_id,
            platform: new.platform,
            app_id: new.app_id,
            app_secret: new.app_secret,
            owner: None,
            stopped_at_ms: None,
            reception: Default::default(),
            created_at_ms: new.created_at_ms,
            updated_at_ms: new.created_at_ms,
        })
    }

    pub(super) fn set_channel_owner(
        &mut self,
        channel_id: AssistantChannelId,
        owner: Option<ChannelOwnerBinding>,
        updated_at_ms: i64,
    ) -> StorageResult<Option<StoredAssistantChannel>> {
        let tx = self.connection.transaction().map_err(sql_error)?;
        let changed = tx
            .execute(
                "UPDATE assistant_channels SET owner_account=?2, owner_display_name=?3,
                 owner_bound_at_ms=?4, updated_at_ms=?5 WHERE channel_id=?1",
                params![
                    channel_id.as_str(),
                    owner.as_ref().map(|o| o.account.as_str()),
                    owner.as_ref().map(|o| o.display_name.as_str()),
                    owner.as_ref().map(|o| o.bound_at_ms),
                    updated_at_ms,
                ],
            )
            .map_err(sql_error)?;
        if changed == 0 {
            return Ok(None);
        }
        let row = tx
            .query_row(
                &format!("SELECT {COLUMNS} FROM assistant_channels WHERE channel_id=?1"),
                [channel_id.as_str()],
                read_row,
            )
            .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        row.into_stored().map(Some)
    }

    pub(super) fn set_channel_reception(
        &mut self,
        channel_id: AssistantChannelId,
        reception: assistant_protocol::AssistantChannelReception,
        updated_at_ms: i64,
    ) -> StorageResult<Option<StoredAssistantChannel>> {
        let json = reception_json(&reception)?;
        let tx = self.connection.transaction().map_err(sql_error)?;
        let changed = tx
            .execute(
                "UPDATE assistant_channels SET reception_json=?2, updated_at_ms=?3 WHERE channel_id=?1",
                params![channel_id.as_str(), json, updated_at_ms],
            )
            .map_err(sql_error)?;
        if changed == 0 {
            return Ok(None);
        }
        let row = tx
            .query_row(
                &format!("SELECT {COLUMNS} FROM assistant_channels WHERE channel_id=?1"),
                [channel_id.as_str()],
                read_row,
            )
            .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        row.into_stored().map(Some)
    }

    /// 同连接同账号只有一位联系人；已存在时只更新展示名，返回原记录。
    pub(super) fn upsert_assistant_contact(
        &mut self,
        new: NewAssistantContact,
    ) -> StorageResult<StoredAssistantContact> {
        let tx = self.connection.transaction().map_err(sql_error)?;
        let changed = tx
            .execute(
                "INSERT INTO assistant_contacts(contact_id, channel_id, assistant_id, account,
                    display_name, created_at_ms, updated_at_ms, group_reception_json)
                 SELECT ?1, channel_id, assistant_id, ?3, ?4, ?5, ?5, ?6 FROM assistant_channels
                 WHERE channel_id=?2
                 ON CONFLICT(channel_id, account) DO UPDATE SET display_name=excluded.display_name,
                    updated_at_ms=excluded.updated_at_ms",
                params![
                    new.contact_id.as_str(),
                    new.channel_id.as_str(),
                    new.account,
                    new.display_name,
                    new.at_ms,
                    new.group_reception
                        .as_ref()
                        .map(reception_json)
                        .transpose()?,
                ],
            )
            .map_err(sql_error)?;
        if changed == 0 {
            return Err(StoreError::new(
                StoreErrorKind::Conflict,
                "assistant channel is missing",
            ));
        }
        let contact = read_contacts(
            &tx,
            "c.channel_id=?1 AND c.account=?2",
            params![new.channel_id.as_str(), new.account],
        )?
        .pop()
        .ok_or_else(|| invalid_data("assistant contact was not saved"))?;
        tx.commit().map_err(sql_error)?;
        Ok(contact)
    }

    /// 替换群的接待设置；个人联系人没有自己的设置，返回空。
    pub(super) fn set_group_reception(
        &mut self,
        contact_id: assistant_protocol::AssistantContactId,
        reception: assistant_protocol::AssistantChannelReception,
        updated_at_ms: i64,
    ) -> StorageResult<Option<StoredAssistantContact>> {
        self.connection
            .execute(
                "UPDATE assistant_contacts SET group_reception_json=?2, updated_at_ms=?3
                 WHERE contact_id=?1 AND group_reception_json IS NOT NULL",
                params![
                    contact_id.as_str(),
                    reception_json(&reception)?,
                    updated_at_ms
                ],
            )
            .map_err(sql_error)?;
        Ok(read_contacts(
            &self.connection,
            "c.contact_id=?1 AND c.group_reception_json IS NOT NULL",
            params![contact_id.as_str()],
        )?
        .pop())
    }

    pub(super) fn assistant_contacts(
        &mut self,
        assistant_id: AssistantId,
    ) -> StorageResult<Vec<StoredAssistantContact>> {
        read_contacts(
            &self.connection,
            "c.assistant_id=?1",
            params![assistant_id.as_str()],
        )
    }

    /// 停用或恢复连接；不删除任何行，联系人与接待数据随删除助理清理。
    pub(super) fn set_assistant_channel_activation(
        &mut self,
        activation: ChannelActivation,
    ) -> StorageResult<Option<StoredAssistantChannel>> {
        let tx = self.connection.transaction().map_err(sql_error)?;
        let (app_id, secret) = activation
            .credentials
            .as_ref()
            .map(|(app_id, secret)| (app_id, secret))
            .unzip();
        let taken: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM assistant_channels c JOIN assistant_channels o
                    ON o.platform=c.platform AND o.channel_id<>c.channel_id AND o.app_id=?2
                 WHERE c.channel_id=?1)",
                params![activation.channel_id.as_str(), app_id],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if taken {
            return Err(StoreError::new(
                StoreErrorKind::Conflict,
                ChannelInsertConflict::APP_MESSAGE,
            ));
        }
        // 钉钉账号只在一个组织内唯一，换用应用后需要重新配对；飞书账号全平台唯一，绑定继续有效。
        if let Some(app_id) = app_id {
            tx.execute(
                "UPDATE assistant_channels SET app_id=?2,
                 owner_account=IIF(platform='dingtalk', NULL, owner_account),
                 owner_display_name=IIF(platform='dingtalk', NULL, owner_display_name),
                 owner_bound_at_ms=IIF(platform='dingtalk', NULL, owner_bound_at_ms)
                 WHERE channel_id=?1 AND app_id<>?2",
                params![activation.channel_id.as_str(), app_id],
            )
            .map_err(sql_error)?;
        }
        let changed = tx
            .execute(
                "UPDATE assistant_channels SET stopped_at_ms=?2,
                 app_secret=COALESCE(?3, app_secret), updated_at_ms=?4 WHERE channel_id=?1",
                params![
                    activation.channel_id.as_str(),
                    activation.stopped_at_ms,
                    secret.map(SecretValue::expose),
                    activation.updated_at_ms,
                ],
            )
            .map_err(sql_error)?;
        if changed == 0 {
            return Ok(None);
        }
        let row = tx
            .query_row(
                &format!("SELECT {COLUMNS} FROM assistant_channels WHERE channel_id=?1"),
                [activation.channel_id.as_str()],
                read_row,
            )
            .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        row.into_stored().map(Some)
    }
}

fn reception_json(
    reception: &assistant_protocol::AssistantChannelReception,
) -> StorageResult<String> {
    serde_json::to_string(reception).map_err(|_| invalid_data("invalid assistant reception"))
}

/// 联系人连同其私聊的最近消息时间，最近来信在前。
fn read_contacts(
    db: &rusqlite::Connection,
    predicate: &str,
    params: impl rusqlite::Params,
) -> StorageResult<Vec<StoredAssistantContact>> {
    let mut statement = db
        .prepare(&format!(
            "SELECT c.contact_id, c.channel_id, c.assistant_id, c.account, c.display_name,
                    c.created_at_ms, c.updated_at_ms,
                    (SELECT MAX(m.created_at_ms) FROM assistant_chat_messages m
                     WHERE m.contact_id = c.contact_id),
                    (SELECT s.session_id FROM sessions s
                     WHERE s.assistant_id = c.assistant_id AND s.role = 'controller'
                       AND s.contact_id = c.contact_id
                     LIMIT 1),
                    c.group_reception_json
             FROM assistant_contacts c WHERE {predicate}
             ORDER BY COALESCE((SELECT MAX(m.created_at_ms) FROM assistant_chat_messages m
                                WHERE m.contact_id = c.contact_id), c.created_at_ms) DESC,
                      c.contact_id"
        ))
        .map_err(sql_error)?;
    let rows = statement
        .query_map(params, |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, Option<i64>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
            ))
        })
        .map_err(sql_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql_error)?;
    rows.into_iter()
        .map(
            |(
                contact,
                channel,
                assistant,
                account,
                display_name,
                created,
                updated,
                last,
                reception_session_id,
                group_reception,
            )| {
                Ok(StoredAssistantContact {
                    contact_id: assistant_protocol::AssistantContactId::new(contact)
                        .map_err(|_| invalid_data("invalid assistant contact id"))?,
                    channel_id: AssistantChannelId::new(channel)
                        .map_err(|_| invalid_data("invalid assistant channel id"))?,
                    assistant_id: AssistantId::new(assistant)
                        .map_err(|_| invalid_data("invalid assistant id"))?,
                    account,
                    display_name,
                    created_at_ms: created,
                    updated_at_ms: updated,
                    last_message_at_ms: last,
                    reception_session_id: reception_session_id
                        .map(assistant_protocol::SessionId::new)
                        .transpose()
                        .map_err(|_| invalid_data("invalid reception session id"))?,
                    group_reception: group_reception
                        .map(|json| serde_json::from_str(&json))
                        .transpose()
                        .map_err(|_| invalid_data("invalid assistant group reception"))?,
                })
            },
        )
        .collect()
}
