//! 订阅与待送达事件的 SQLite 权威实现（v0.37.2 F03）。

use assistant_protocol::{AssistantContactId, AssistantId, InputId, SubscriptionId};
use assistant_runtime::{
    AcceptedInput, CrossSessionInputBinding, MAX_PENDING_SUBSCRIPTION_EVENTS, NewSubscriptionEvent,
    PendingSubscriptionEvent, SUBSCRIPTION_EVENT_ID_RETENTION_MS, StoredInputState,
    StoredSubscription, SubscriptionBatch, SubscriptionChange, SubscriptionEventAdmission,
    SubscriptionQuery, SubscriptionState,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use super::{
    StorageEngine, StorageResult, database_write_error, internal_error, invalid_data,
    invalid_data_with_source,
};

const DISCARD_PENDING: &str =
    "DELETE FROM assistant_subscription_events WHERE subscription_id=?1 AND event_json IS NOT NULL";

impl StorageEngine {
    pub(super) fn subscriptions(
        &self,
        query: SubscriptionQuery,
    ) -> StorageResult<Vec<SubscriptionState>> {
        let (clause, first, second) = match &query {
            SubscriptionQuery::All => ("?1 IS NULL AND ?2 IS NULL", None, None),
            SubscriptionQuery::Id(id) => (
                "s.subscription_id=?1 AND ?2 IS NULL",
                Some(id.as_str()),
                None,
            ),
            SubscriptionQuery::Owner {
                assistant_id,
                contact_id,
            } => (
                "s.assistant_id=?1 AND s.contact_id IS ?2",
                Some(assistant_id.as_str()),
                contact_id.as_ref().map(AssistantContactId::as_str),
            ),
        };
        let sql = format!(
            "SELECT s.subscription_id, s.assistant_id, s.contact_id, s.name, s.instructions,
                    s.interval_minutes, s.enabled, s.token_digest, s.last_event_at_ms,
                    s.last_delivered_at_ms, s.last_input_id, s.created_at_ms,
                    (SELECT COUNT(*) FROM assistant_subscription_events e
                      WHERE e.subscription_id=s.subscription_id AND e.event_json IS NOT NULL),
                    (SELECT MIN(e.received_at_ms) FROM assistant_subscription_events e
                      WHERE e.subscription_id=s.subscription_id AND e.event_json IS NOT NULL),
                    (EXISTS(SELECT 1 FROM inputs i WHERE i.input_id=s.last_input_id AND i.state='queued')
                      OR EXISTS(SELECT 1 FROM runs r WHERE r.input_id=s.last_input_id
                                AND r.status IN ('accepted','running','cancelling')))
             FROM assistant_subscriptions s WHERE {clause}
             ORDER BY s.created_at_ms, s.subscription_id"
        );
        let mut statement = self.connection.prepare(&sql).map_err(read_error)?;
        let rows = statement
            .query_map(params![first, second], decode_state)
            .map_err(read_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(read_error)
    }

    pub(super) fn save_subscription(&mut self, change: SubscriptionChange) -> StorageResult<bool> {
        let transaction = self.subscription_transaction()?;
        let changed = match change {
            SubscriptionChange::Create(subscription) => transaction.execute(
                "INSERT INTO assistant_subscriptions(
                    subscription_id, assistant_id, contact_id, name, instructions,
                    interval_minutes, enabled, token_digest, created_at_ms)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9
                 WHERE EXISTS(SELECT 1 FROM assistants
                              WHERE assistant_id=?2 AND deleting_at_ms IS NULL)",
                params![
                    subscription.subscription_id.as_str(),
                    subscription.assistant_id.as_str(),
                    subscription
                        .contact_id
                        .as_ref()
                        .map(AssistantContactId::as_str),
                    subscription.name,
                    subscription.instructions,
                    subscription.interval_minutes,
                    subscription.enabled,
                    subscription.token_digest,
                    subscription.created_at_ms,
                ],
            ),
            SubscriptionChange::Configure {
                subscription_id,
                name,
                instructions,
                interval_minutes,
            } => transaction.execute(
                "UPDATE assistant_subscriptions SET name=?2, instructions=?3, interval_minutes=?4
                 WHERE subscription_id=?1",
                params![
                    subscription_id.as_str(),
                    name,
                    instructions,
                    interval_minutes
                ],
            ),
            SubscriptionChange::SetEnabled {
                subscription_id,
                enabled,
            } => {
                if !enabled {
                    transaction
                        .execute(DISCARD_PENDING, [subscription_id.as_str()])
                        .map_err(write_error)?;
                }
                transaction.execute(
                    "UPDATE assistant_subscriptions SET enabled=?2 WHERE subscription_id=?1",
                    params![subscription_id.as_str(), enabled],
                )
            }
            SubscriptionChange::ReplaceToken {
                subscription_id,
                token_digest,
            } => transaction.execute(
                "UPDATE assistant_subscriptions SET token_digest=?2 WHERE subscription_id=?1",
                params![subscription_id.as_str(), token_digest],
            ),
            SubscriptionChange::DiscardPending {
                subscription_id,
                rows: None,
            } => transaction.execute(DISCARD_PENDING, [subscription_id.as_str()]),
            SubscriptionChange::DiscardPending {
                subscription_id,
                rows: Some(rows),
            } => {
                let mut discarded = 0;
                for row in rows {
                    discarded += transaction
                        .execute(
                            &format!("{DISCARD_PENDING} AND event_row=?2"),
                            params![subscription_id.as_str(), row],
                        )
                        .map_err(write_error)?;
                }
                Ok(discarded)
            }
            SubscriptionChange::Delete { subscription_id } => transaction.execute(
                "DELETE FROM assistant_subscriptions WHERE subscription_id=?1",
                [subscription_id.as_str()],
            ),
        }
        .map_err(write_error)?;
        transaction.commit().map_err(write_error)?;
        Ok(changed > 0)
    }

    pub(super) fn accept_subscription_event(
        &mut self,
        event: NewSubscriptionEvent,
    ) -> StorageResult<SubscriptionEventAdmission> {
        let id = event.subscription_id.as_str();
        let encoded = serde_json::to_string(&event.event)
            .map_err(|e| internal_error("subscription event could not be encoded", e))?;
        let transaction = self.subscription_transaction()?;
        let enabled: Option<bool> = transaction
            .query_row(
                "SELECT enabled FROM assistant_subscriptions WHERE subscription_id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()
            .map_err(read_error)?;
        if enabled != Some(true) {
            return Ok(SubscriptionEventAdmission::Unavailable);
        }
        transaction
            .execute(
                "DELETE FROM assistant_subscription_events
                 WHERE subscription_id=?1 AND event_json IS NULL AND received_at_ms<?2",
                params![
                    id,
                    event.received_at_ms - SUBSCRIPTION_EVENT_ID_RETENTION_MS
                ],
            )
            .map_err(write_error)?;
        let (duplicate, pending): (bool, i64) = transaction
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM assistant_subscription_events
                               WHERE subscription_id=?1 AND event_id=?2),
                        (SELECT COUNT(*) FROM assistant_subscription_events
                          WHERE subscription_id=?1 AND event_json IS NOT NULL)",
                params![id, event.event_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(read_error)?;
        if duplicate {
            return Ok(SubscriptionEventAdmission::Duplicate);
        }
        if usize::try_from(pending).unwrap_or(usize::MAX) >= MAX_PENDING_SUBSCRIPTION_EVENTS {
            return Ok(SubscriptionEventAdmission::Full);
        }
        transaction
            .execute(
                "INSERT INTO assistant_subscription_events(
                    subscription_id, event_id, event_json, received_at_ms) VALUES(?1, ?2, ?3, ?4)",
                params![id, event.event_id, encoded, event.received_at_ms],
            )
            .map_err(write_error)?;
        transaction
            .execute(
                "UPDATE assistant_subscriptions SET last_event_at_ms=?2 WHERE subscription_id=?1",
                params![id, event.received_at_ms],
            )
            .map_err(write_error)?;
        transaction.commit().map_err(write_error)?;
        Ok(SubscriptionEventAdmission::Accepted)
    }

    pub(super) fn pending_subscription_events(
        &self,
        id: SubscriptionId,
        limit: u32,
    ) -> StorageResult<Vec<PendingSubscriptionEvent>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT event_row, event_json FROM assistant_subscription_events
                 WHERE subscription_id=?1 AND event_json IS NOT NULL ORDER BY event_row LIMIT ?2",
            )
            .map_err(read_error)?;
        let rows = statement
            .query_map(params![id.as_str(), limit], |row| {
                let encoded: String = row.get(1)?;
                Ok(PendingSubscriptionEvent {
                    row: row.get(0)?,
                    event: serde_json::from_str(&encoded).map_err(decode_error)?,
                })
            })
            .map_err(read_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(read_error)
    }

    /// 消息、已送达标记与送达进度在同一事务提交。
    pub(super) fn commit_subscription_batch(
        &mut self,
        batch: SubscriptionBatch,
    ) -> StorageResult<Option<AcceptedInput>> {
        let input = batch.input;
        let id = batch.subscription_id.as_str();
        if !matches!(
            input.cross_session.as_ref().map(|envelope| &envelope.binding),
            Some(CrossSessionInputBinding::SubscriptionEvents { subscription_id })
                if subscription_id == &batch.subscription_id
        ) {
            return Err(invalid_data("subscription batch binding is invalid"));
        }
        self.ensure_new_input_identity(
            &input.session_id,
            &input.input_id,
            None,
            &input.message.id,
        )?;
        let legacy_history = self.allow_legacy_history;
        let transaction = self.subscription_transaction()?;
        let updated = transaction
            .execute(
                "UPDATE assistant_subscriptions SET last_delivered_at_ms=?2, last_input_id=?3
                 WHERE subscription_id=?1 AND enabled=1",
                params![id, batch.delivered_at_ms, input.input_id.as_str()],
            )
            .map_err(write_error)?;
        if updated == 0 {
            return Ok(None);
        }
        for row in &batch.rows {
            let marked = transaction
                .execute(
                    "UPDATE assistant_subscription_events SET event_json=NULL
                     WHERE subscription_id=?1 AND event_row=?2 AND event_json IS NOT NULL",
                    params![id, row],
                )
                .map_err(write_error)?;
            if marked == 0 {
                return Ok(None);
            }
        }
        // 没有事件 ID 的行不用于去重，送达后不再保留。
        transaction
            .execute(
                "DELETE FROM assistant_subscription_events
                 WHERE subscription_id=?1 AND event_json IS NULL AND event_id IS NULL",
                [id],
            )
            .map_err(write_error)?;
        super::input_state::apply_input_acceptance(
            &transaction,
            &input,
            legacy_history,
            super::input_state::AcceptancePhase::Admit,
        )?;
        transaction.commit().map_err(write_error)?;
        let stored = self
            .load_input_for_id(&input.session_id, &input.input_id)?
            .filter(|stored| stored.state == StoredInputState::Queued)
            .ok_or_else(|| invalid_data("accepted subscription input is missing"))?;
        Ok(Some(AcceptedInput::Control {
            input: Box::new(stored),
            run: None,
            is_duplicate: false,
        }))
    }

    fn subscription_transaction(&mut self) -> StorageResult<Transaction<'_>> {
        self.connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(write_error)
    }
}

fn decode_state(row: &rusqlite::Row<'_>) -> rusqlite::Result<SubscriptionState> {
    Ok(SubscriptionState {
        subscription: StoredSubscription {
            subscription_id: SubscriptionId::new(row.get::<_, String>(0)?).map_err(decode_error)?,
            assistant_id: AssistantId::new(row.get::<_, String>(1)?).map_err(decode_error)?,
            contact_id: row
                .get::<_, Option<String>>(2)?
                .map(AssistantContactId::new)
                .transpose()
                .map_err(decode_error)?,
            name: row.get(3)?,
            instructions: row.get(4)?,
            interval_minutes: row.get(5)?,
            enabled: row.get(6)?,
            token_digest: row.get(7)?,
            last_event_at_ms: row.get(8)?,
            last_delivered_at_ms: row.get(9)?,
            last_input_id: row
                .get::<_, Option<String>>(10)?
                .map(InputId::new)
                .transpose()
                .map_err(decode_error)?,
            created_at_ms: row.get(11)?,
        },
        pending_count: row.get(12)?,
        oldest_pending_at_ms: row.get(13)?,
        last_input_active: row.get(14)?,
    })
}

fn decode_error(source: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(source))
}

fn read_error(source: rusqlite::Error) -> super::StoreError {
    invalid_data_with_source("subscriptions are unavailable", source)
}

fn write_error(source: rusqlite::Error) -> super::StoreError {
    database_write_error("subscription could not be saved", source)
}

#[cfg(test)]
mod tests {
    use assistant_runtime::SubscriptionEvent;

    use super::*;

    /// 主人驳回一批事件时只删除这一批，其余仍待送达；被删除的事件 ID 可重新推送。
    #[test]
    fn discarding_one_batch_keeps_the_rest_pending() {
        let home = tempfile::tempdir().unwrap();
        let mut engine = StorageEngine::open(home.path()).unwrap();
        engine
            .connection
            .execute_batch(
                "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
                 VALUES('a','A','[]','{}',1,1);",
            )
            .unwrap();
        let id = SubscriptionId::new("sub").unwrap();
        assert!(
            engine
                .save_subscription(SubscriptionChange::Create(Box::new(StoredSubscription {
                    subscription_id: id.clone(),
                    assistant_id: AssistantId::new("a").unwrap(),
                    contact_id: None,
                    name: "盯盘".into(),
                    instructions: None,
                    interval_minutes: 5,
                    enabled: true,
                    token_digest: "digest".into(),
                    last_event_at_ms: None,
                    last_delivered_at_ms: None,
                    last_input_id: None,
                    created_at_ms: 1,
                })))
                .unwrap()
        );
        let event = |event_id: &str| NewSubscriptionEvent {
            subscription_id: id.clone(),
            event_id: Some(event_id.into()),
            event: SubscriptionEvent {
                title: None,
                text: event_id.into(),
                url: None,
                occurred_at_ms: 1,
            },
            received_at_ms: 1,
        };
        for name in ["first", "second"] {
            assert_eq!(
                engine.accept_subscription_event(event(name)).unwrap(),
                SubscriptionEventAdmission::Accepted
            );
        }
        let pending = engine.pending_subscription_events(id.clone(), 10).unwrap();
        engine
            .save_subscription(SubscriptionChange::DiscardPending {
                subscription_id: id.clone(),
                rows: Some(vec![pending[0].row]),
            })
            .unwrap();
        let left = engine.pending_subscription_events(id.clone(), 10).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].event.text, "second");
        for (name, expected) in [
            ("first", SubscriptionEventAdmission::Accepted),
            ("second", SubscriptionEventAdmission::Duplicate),
        ] {
            assert_eq!(
                engine.accept_subscription_event(event(name)).unwrap(),
                expected
            );
        }

        // 已送达事件的 ID 保留 7 天，期满后可再次接收。
        engine
            .connection
            .execute(
                "UPDATE assistant_subscription_events SET event_json=NULL",
                [],
            )
            .unwrap();
        for (received_at_ms, expected) in [
            (
                1 + SUBSCRIPTION_EVENT_ID_RETENTION_MS,
                SubscriptionEventAdmission::Duplicate,
            ),
            (
                2 + SUBSCRIPTION_EVENT_ID_RETENTION_MS,
                SubscriptionEventAdmission::Accepted,
            ),
        ] {
            let later = NewSubscriptionEvent {
                received_at_ms,
                ..event("first")
            };
            assert_eq!(engine.accept_subscription_event(later).unwrap(), expected);
        }
    }
}
