//! 订阅与待送达事件的易失实现，语义与 Host 一致。

use assistant_protocol::{RunStatus, SubscriptionId};

use super::VolatileRuntimeStore;
use crate::{
    AcceptedInput, MAX_PENDING_SUBSCRIPTION_EVENTS, NewSubscriptionEvent, PendingSubscriptionEvent,
    SUBSCRIPTION_EVENT_ID_RETENTION_MS, StoreFuture, StoredInputState, StoredSubscription,
    SubscriptionBatch, SubscriptionChange, SubscriptionEvent, SubscriptionEventAdmission,
    SubscriptionQuery, SubscriptionState,
};

pub(super) struct HeldSubscription {
    pub(super) subscription: StoredSubscription,
    events: Vec<HeldEvent>,
}

struct HeldEvent {
    row: i64,
    event_id: Option<String>,
    /// 送达后为空，只留 ID 供去重。
    event: Option<SubscriptionEvent>,
    received_at_ms: i64,
}

impl HeldSubscription {
    fn discard_pending(&mut self, rows: Option<&[i64]>) {
        self.events.retain(|event| {
            event.event.is_none() || rows.is_some_and(|rows| !rows.contains(&event.row))
        });
    }
}

impl VolatileRuntimeStore {
    pub(super) fn subscriptions(
        &self,
        query: SubscriptionQuery,
    ) -> StoreFuture<'_, Vec<SubscriptionState>> {
        Box::pin(async move {
            let state = self.lock()?;
            let mut found: Vec<_> = state
                .subscriptions
                .values()
                .filter(|held| match &query {
                    SubscriptionQuery::All => true,
                    SubscriptionQuery::Id(id) => &held.subscription.subscription_id == id,
                    SubscriptionQuery::Owner {
                        assistant_id,
                        contact_id,
                    } => {
                        &held.subscription.assistant_id == assistant_id
                            && &held.subscription.contact_id == contact_id
                    }
                })
                .map(|held| {
                    let pending = held.events.iter().filter(|event| event.event.is_some());
                    let last_input_active =
                        held.subscription.last_input_id.as_ref().is_some_and(|id| {
                            state
                                .inputs
                                .get(id)
                                .is_some_and(|input| input.state == StoredInputState::Queued)
                                || state.runs.values().any(|run| {
                                    &run.input_id == id
                                        && matches!(
                                            run.status,
                                            RunStatus::Accepted
                                                | RunStatus::Running
                                                | RunStatus::Cancelling
                                        )
                                })
                        });
                    SubscriptionState {
                        subscription: held.subscription.clone(),
                        pending_count: pending.clone().count() as u32,
                        oldest_pending_at_ms: pending.map(|event| event.received_at_ms).min(),
                        last_input_active,
                    }
                })
                .collect();
            found.sort_by(|a, b| {
                let (a, b) = (&a.subscription, &b.subscription);
                (a.created_at_ms, &a.subscription_id).cmp(&(b.created_at_ms, &b.subscription_id))
            });
            Ok(found)
        })
    }

    pub(super) fn save_subscription(&self, change: SubscriptionChange) -> StoreFuture<'_, bool> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let id = match &change {
                SubscriptionChange::Create(subscription) => {
                    if !state
                        .assistants
                        .get(&subscription.assistant_id)
                        .is_some_and(|(a, _)| !a.deleting)
                    {
                        return Ok(false);
                    }
                    state.subscriptions.insert(
                        subscription.subscription_id.clone(),
                        HeldSubscription {
                            subscription: (**subscription).clone(),
                            events: Vec::new(),
                        },
                    );
                    return Ok(true);
                }
                SubscriptionChange::Delete { subscription_id } => {
                    return Ok(state.subscriptions.remove(subscription_id).is_some());
                }
                SubscriptionChange::Configure {
                    subscription_id, ..
                }
                | SubscriptionChange::SetEnabled {
                    subscription_id, ..
                }
                | SubscriptionChange::ReplaceToken {
                    subscription_id, ..
                }
                | SubscriptionChange::DiscardPending {
                    subscription_id, ..
                } => subscription_id.clone(),
            };
            let Some(held) = state.subscriptions.get_mut(&id) else {
                return Ok(false);
            };
            match change {
                SubscriptionChange::Configure {
                    name,
                    instructions,
                    interval_minutes,
                    ..
                } => {
                    held.subscription.name = name;
                    held.subscription.instructions = instructions;
                    held.subscription.interval_minutes = interval_minutes;
                }
                SubscriptionChange::SetEnabled { enabled, .. } => {
                    held.subscription.enabled = enabled;
                    if !enabled {
                        held.discard_pending(None);
                    }
                }
                SubscriptionChange::ReplaceToken { token_digest, .. } => {
                    held.subscription.token_digest = token_digest;
                }
                SubscriptionChange::DiscardPending { rows, .. } => {
                    held.discard_pending(rows.as_deref());
                }
                SubscriptionChange::Create(_) | SubscriptionChange::Delete { .. } => {}
            }
            Ok(true)
        })
    }

    pub(super) fn accept_subscription_event(
        &self,
        event: NewSubscriptionEvent,
    ) -> StoreFuture<'_, SubscriptionEventAdmission> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let row = state.subscription_event_rows + 1;
            let Some(held) = state
                .subscriptions
                .get_mut(&event.subscription_id)
                .filter(|held| held.subscription.enabled)
            else {
                return Ok(SubscriptionEventAdmission::Unavailable);
            };
            let expired = event.received_at_ms - SUBSCRIPTION_EVENT_ID_RETENTION_MS;
            held.events
                .retain(|old| old.event.is_some() || old.received_at_ms >= expired);
            if event.event_id.is_some()
                && held.events.iter().any(|old| old.event_id == event.event_id)
            {
                return Ok(SubscriptionEventAdmission::Duplicate);
            }
            if held.events.iter().filter(|e| e.event.is_some()).count()
                >= MAX_PENDING_SUBSCRIPTION_EVENTS
            {
                return Ok(SubscriptionEventAdmission::Full);
            }
            held.subscription.last_event_at_ms = Some(event.received_at_ms);
            held.events.push(HeldEvent {
                row,
                event_id: event.event_id,
                event: Some(event.event),
                received_at_ms: event.received_at_ms,
            });
            state.subscription_event_rows = row;
            Ok(SubscriptionEventAdmission::Accepted)
        })
    }

    pub(super) fn pending_subscription_events(
        &self,
        id: SubscriptionId,
        limit: u32,
    ) -> StoreFuture<'_, Vec<PendingSubscriptionEvent>> {
        Box::pin(async move {
            Ok(self
                .lock()?
                .subscriptions
                .get(&id)
                .into_iter()
                .flat_map(|held| &held.events)
                .filter_map(|held| {
                    Some(PendingSubscriptionEvent {
                        row: held.row,
                        event: held.event.clone()?,
                    })
                })
                .take(limit as usize)
                .collect())
        })
    }

    pub(super) fn commit_subscription_batch(
        &self,
        batch: SubscriptionBatch,
    ) -> StoreFuture<'_, Option<AcceptedInput>> {
        Box::pin(async move {
            let input_id = batch.input.input_id.clone();
            let current = self
                .lock()?
                .subscriptions
                .get(&batch.subscription_id)
                .is_some_and(|held| {
                    held.subscription.enabled
                        && batch.rows.iter().all(|row| {
                            held.events
                                .iter()
                                .any(|event| event.row == *row && event.event.is_some())
                        })
                });
            if !current {
                return Ok(None);
            }
            let accepted = self.accept_input(*batch.input).await?;
            if let Some(held) = self.lock()?.subscriptions.get_mut(&batch.subscription_id) {
                for event in &mut held.events {
                    if batch.rows.contains(&event.row) {
                        event.event = None;
                    }
                }
                held.events
                    .retain(|event| event.event.is_some() || event.event_id.is_some());
                held.subscription.last_delivered_at_ms = Some(batch.delivered_at_ms);
                held.subscription.last_input_id = Some(input_id);
            }
            Ok(Some(accepted))
        })
    }
}
