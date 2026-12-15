//! 助理事项与定时汇总进度的 SQLite 权威实现（v0.36.0 F05）。

use assistant_protocol::{AssistantContactId, AssistantId, SessionId};
use assistant_runtime::{
    AcceptedInput, MATTER_ASSISTANT_MISSING, MATTER_LIMIT_REACHED, MATTER_MISSING,
    MAX_OPEN_MATTERS, MatterChange, MatterDigestCommit, MatterDigestState, MatterFilter,
    MatterQuery, MatterStatus, StoreError, StoreErrorKind, StoredInputState, StoredMatter,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use super::{
    StorageEngine, StorageResult, conflict, database_write_error, filesystem::to_i64, invalid_data,
    invalid_data_with_source,
};

const COLUMNS: &str = "matter_id, assistant_id, requester_contact_id, place_contact_id, summary,
     status, progress, promises, created_at_ms, updated_at_ms, revision";

impl StorageEngine {
    pub(super) fn assistant_matters(&self, query: MatterQuery) -> StorageResult<Vec<StoredMatter>> {
        let (clause, contact) = filter_clause(&query.filter);
        let sql = format!(
            "SELECT {COLUMNS} FROM assistant_matters
             WHERE assistant_id=?1 AND {clause} AND updated_at_ms > ?3
             ORDER BY updated_at_ms DESC, matter_id DESC LIMIT ?4"
        );
        let mut statement = self
            .connection
            .prepare(&sql)
            .map_err(|source| invalid_data_with_source("matters are unavailable", source))?;
        let rows = statement
            .query_map(
                params![
                    query.assistant_id.as_str(),
                    contact,
                    query.updated_after_ms.unwrap_or(i64::MIN),
                    i64::from(query.limit),
                ],
                decode_matter,
            )
            .map_err(|source| invalid_data_with_source("matters are unavailable", source))?;
        rows.map(|row| row.map_err(|source| invalid_data_with_source("matter is invalid", source)))
            .collect()
    }

    pub(super) fn save_matter(&mut self, change: MatterChange) -> StorageResult<StoredMatter> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|source| database_write_error("matter transaction could not start", source))?;
        let saved = match change {
            MatterChange::Create { matter } => {
                ensure_active(&transaction, &matter.assistant_id)?;
                if matter.status.is_open()
                    && open_count(&transaction, &matter.assistant_id)? >= MAX_OPEN_MATTERS
                {
                    return Err(invalid_input(MATTER_LIMIT_REACHED));
                }
                transaction
                    .execute(
                        &format!(
                            "INSERT INTO assistant_matters ({COLUMNS})
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)"
                        ),
                        params![
                            matter.matter_id,
                            matter.assistant_id.as_str(),
                            matter.requester_contact_id.as_ref().map(|id| id.as_str()),
                            matter.place_contact_id.as_str(),
                            matter.summary,
                            matter.status.as_str(),
                            matter.progress,
                            matter.promises,
                            matter.created_at_ms,
                            matter.updated_at_ms,
                            to_i64(matter.revision, "matter revision is too large")?,
                        ],
                    )
                    .map_err(|source| {
                        database_write_error("matter could not be created", source)
                    })?;
                matter
            }
            MatterChange::Update {
                assistant_id,
                matter_id,
                filter,
                expected_revision,
                summary,
                status,
                progress,
                promises,
                updated_at_ms,
            } => {
                ensure_active(&transaction, &assistant_id)?;
                let existing = load_matter(&transaction, &assistant_id, &matter_id)?
                    .filter(|matter| filter.admits(matter))
                    .ok_or_else(|| invalid_input(MATTER_MISSING))?;
                if existing.revision != expected_revision {
                    return Err(conflict("matter revision changed"));
                }
                if status.is_open()
                    && !existing.status.is_open()
                    && open_count(&transaction, &assistant_id)? >= MAX_OPEN_MATTERS
                {
                    return Err(invalid_input(MATTER_LIMIT_REACHED));
                }
                let revision = expected_revision
                    .checked_add(1)
                    .ok_or_else(|| conflict("matter revision exhausted"))?;
                transaction
                    .execute(
                        "UPDATE assistant_matters SET summary=?3, status=?4, progress=?5,
                             promises=?6, updated_at_ms=?7, revision=?8
                         WHERE assistant_id=?1 AND matter_id=?2",
                        params![
                            assistant_id.as_str(),
                            matter_id,
                            summary,
                            status.as_str(),
                            progress,
                            promises,
                            updated_at_ms,
                            to_i64(revision, "matter revision is too large")?,
                        ],
                    )
                    .map_err(|source| {
                        database_write_error("matter could not be updated", source)
                    })?;
                StoredMatter {
                    summary,
                    status,
                    progress,
                    promises,
                    updated_at_ms,
                    revision,
                    ..existing
                }
            }
        };
        transaction
            .commit()
            .map_err(|source| database_write_error("matter could not be saved", source))?;
        Ok(saved)
    }

    pub(super) fn matter_digest_states(&self) -> StorageResult<Vec<MatterDigestState>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT a.assistant_id, s.session_id, a.digest_interval_minutes,
                        a.digest_watermark_ms, a.digest_last_run_ms
                 FROM assistants a
                 JOIN sessions s ON s.assistant_id = a.assistant_id AND s.role = 'controller'
                    AND s.contact_id IS NULL
                 WHERE a.deleting_at_ms IS NULL
                 ORDER BY a.assistant_id",
            )
            .map_err(|source| invalid_data_with_source("digest states are unavailable", source))?;
        let rows = statement
            .query_map([], |row| {
                Ok(MatterDigestState {
                    assistant_id: AssistantId::new(row.get::<_, String>(0)?)
                        .map_err(to_sql_decode_error)?,
                    controller_session_id: SessionId::new(row.get::<_, String>(1)?)
                        .map_err(to_sql_decode_error)?,
                    interval_minutes: u32::try_from(row.get::<_, i64>(2)?)
                        .map_err(to_sql_decode_error)?,
                    watermark_ms: row.get(3)?,
                    last_run_ms: row.get(4)?,
                })
            })
            .map_err(|source| invalid_data_with_source("digest states are unavailable", source))?;
        rows.map(|row| {
            row.map_err(|source| invalid_data_with_source("digest state is invalid", source))
        })
        .collect()
    }

    /// 水位、运行时间与送给主控的输入在同一事务提交。
    pub(super) fn commit_matter_digest(
        &mut self,
        commit: MatterDigestCommit,
    ) -> StorageResult<Option<AcceptedInput>> {
        if let Some(input) = &commit.input {
            self.ensure_new_input_identity(
                &input.session_id,
                &input.input_id,
                None,
                &input.message.id,
            )?;
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|source| database_write_error("digest transaction could not start", source))?;
        let updated = transaction
            .execute(
                "UPDATE assistants SET digest_watermark_ms=MAX(digest_watermark_ms, ?2),
                     digest_last_run_ms=?3
                 WHERE assistant_id=?1 AND deleting_at_ms IS NULL",
                params![
                    commit.assistant_id.as_str(),
                    commit.watermark_ms,
                    commit.ran_at_ms
                ],
            )
            .map_err(|source| database_write_error("digest progress could not be saved", source))?;
        if updated == 0 {
            return Ok(None);
        }
        if let Some(input) = &commit.input {
            super::input_state::apply_input_acceptance(
                &transaction,
                input,
                self.allow_legacy_history,
                super::input_state::AcceptancePhase::Admit,
            )?;
        }
        transaction
            .commit()
            .map_err(|source| database_write_error("digest could not be committed", source))?;
        let Some(input) = commit.input else {
            return Ok(None);
        };
        let stored = self
            .load_input_for_id(&input.session_id, &input.input_id)?
            .filter(|stored| stored.state == StoredInputState::Queued)
            .ok_or_else(|| invalid_data("accepted digest input is missing"))?;
        Ok(Some(AcceptedInput::Control {
            input: Box::new(stored),
            run: None,
            is_duplicate: false,
        }))
    }
}

fn filter_clause(filter: &MatterFilter) -> (&'static str, Option<&str>) {
    match filter {
        MatterFilter::All => ("?2 IS NULL", None),
        MatterFilter::Requester(id) => ("requester_contact_id=?2", Some(id.as_str())),
        MatterFilter::Place(id) => ("place_contact_id=?2", Some(id.as_str())),
    }
}

fn invalid_input(message: &'static str) -> StoreError {
    StoreError::new(StoreErrorKind::InvalidInput, message)
}

fn ensure_active(transaction: &Transaction<'_>, id: &AssistantId) -> StorageResult<()> {
    let active = transaction
        .query_row(
            "SELECT 1 FROM assistants WHERE assistant_id=?1 AND deleting_at_ms IS NULL",
            [id.as_str()],
            |_| Ok(()),
        )
        .optional()
        .map_err(|source| invalid_data_with_source("assistant is unavailable", source))?;
    active.ok_or_else(|| invalid_input(MATTER_ASSISTANT_MISSING))
}

fn open_count(transaction: &Transaction<'_>, id: &AssistantId) -> StorageResult<usize> {
    let count: i64 = transaction
        .query_row(
            "SELECT COUNT(*) FROM assistant_matters
             WHERE assistant_id=?1 AND status IN ('open', 'waiting_owner')",
            [id.as_str()],
            |row| row.get(0),
        )
        .map_err(|source| invalid_data_with_source("matters are unavailable", source))?;
    Ok(usize::try_from(count).unwrap_or(usize::MAX))
}

fn load_matter(
    transaction: &Transaction<'_>,
    assistant_id: &AssistantId,
    matter_id: &str,
) -> StorageResult<Option<StoredMatter>> {
    transaction
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM assistant_matters WHERE assistant_id=?1 AND matter_id=?2"
            ),
            params![assistant_id.as_str(), matter_id],
            decode_matter,
        )
        .optional()
        .map_err(|source| invalid_data_with_source("matter is invalid", source))
}

fn decode_matter(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredMatter> {
    let contact = |value: String| AssistantContactId::new(value).map_err(to_sql_decode_error);
    let status: String = row.get(5)?;
    Ok(StoredMatter {
        matter_id: row.get(0)?,
        assistant_id: AssistantId::new(row.get::<_, String>(1)?).map_err(to_sql_decode_error)?,
        requester_contact_id: row.get::<_, Option<String>>(2)?.map(contact).transpose()?,
        place_contact_id: contact(row.get(3)?)?,
        summary: row.get(4)?,
        status: MatterStatus::parse(&status).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                5,
                rusqlite::types::Type::Text,
                "unknown matter status".into(),
            )
        })?,
        progress: row.get(6)?,
        promises: row.get(7)?,
        created_at_ms: row.get(8)?,
        updated_at_ms: row.get(9)?,
        revision: u64::try_from(row.get::<_, i64>(10)?).map_err(to_sql_decode_error)?,
    })
}

fn to_sql_decode_error(error: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
}
