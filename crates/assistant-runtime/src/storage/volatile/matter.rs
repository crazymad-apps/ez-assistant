//! 助理事项与汇总进度（与 Host 语义一致）。

use super::*;
use crate::{MatterChange, MatterDigestCommit, MatterDigestState, MatterQuery, StoredMatter};

/// 易失 Store 中一个助理的汇总进度；间隔随助理设置保存。
#[derive(Clone, Copy, Default)]
pub(super) struct DigestProgress {
    pub(super) watermark_ms: i64,
    pub(super) last_run_ms: Option<i64>,
}

fn active(state: &State, id: &assistant_protocol::AssistantId) -> bool {
    state.assistants.get(id).is_some_and(|(a, _)| !a.deleting)
}

impl VolatileRuntimeStore {
    pub(super) fn assistant_matters(
        &self,
        query: MatterQuery,
    ) -> StoreFuture<'_, Vec<StoredMatter>> {
        Box::pin(async move {
            let state = self.lock()?;
            let mut matters: Vec<_> = state
                .matters
                .values()
                .filter(|m| m.assistant_id == query.assistant_id && query.filter.admits(m))
                .filter(|m| {
                    query
                        .updated_after_ms
                        .is_none_or(|after| m.updated_at_ms > after)
                })
                .cloned()
                .collect();
            matters.sort_by(|a, b| {
                b.updated_at_ms
                    .cmp(&a.updated_at_ms)
                    .then_with(|| b.matter_id.cmp(&a.matter_id))
            });
            matters.truncate(query.limit as usize);
            Ok(matters)
        })
    }

    pub(super) fn save_matter(&self, change: MatterChange) -> StoreFuture<'_, StoredMatter> {
        Box::pin(async move {
            let mut state = self.lock()?;
            match change {
                MatterChange::Create { matter } => {
                    if !active(&state, &matter.assistant_id) {
                        return Err(StoreError::new(
                            StoreErrorKind::InvalidInput,
                            crate::MATTER_ASSISTANT_MISSING,
                        ));
                    }
                    let open = state
                        .matters
                        .values()
                        .filter(|m| m.assistant_id == matter.assistant_id && m.status.is_open())
                        .count();
                    if matter.status.is_open() && open >= crate::MAX_OPEN_MATTERS {
                        return Err(StoreError::new(
                            StoreErrorKind::InvalidInput,
                            crate::MATTER_LIMIT_REACHED,
                        ));
                    }
                    if state.matters.contains_key(&matter.matter_id) {
                        return Err(conflict("matter already exists"));
                    }
                    state
                        .matters
                        .insert(matter.matter_id.clone(), matter.clone());
                    Ok(matter)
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
                    if !active(&state, &assistant_id) {
                        return Err(StoreError::new(
                            StoreErrorKind::InvalidInput,
                            crate::MATTER_ASSISTANT_MISSING,
                        ));
                    }
                    let reopening = status.is_open()
                        && state
                            .matters
                            .get(&matter_id)
                            .is_some_and(|m| !m.status.is_open());
                    let open = state
                        .matters
                        .values()
                        .filter(|m| m.assistant_id == assistant_id && m.status.is_open())
                        .count();
                    let matter = state
                        .matters
                        .get_mut(&matter_id)
                        .filter(|m| m.assistant_id == assistant_id && filter.admits(m))
                        .ok_or_else(|| {
                            StoreError::new(StoreErrorKind::InvalidInput, crate::MATTER_MISSING)
                        })?;
                    if matter.revision != expected_revision {
                        return Err(conflict("matter revision changed"));
                    }
                    if reopening && open >= crate::MAX_OPEN_MATTERS {
                        return Err(StoreError::new(
                            StoreErrorKind::InvalidInput,
                            crate::MATTER_LIMIT_REACHED,
                        ));
                    }
                    matter.summary = summary;
                    matter.status = status;
                    matter.progress = progress;
                    matter.promises = promises;
                    matter.updated_at_ms = updated_at_ms;
                    matter.revision += 1;
                    Ok(matter.clone())
                }
            }
        })
    }

    pub(super) fn matter_digest_states(&self) -> StoreFuture<'_, Vec<MatterDigestState>> {
        Box::pin(async move {
            let state = self.lock()?;
            Ok(state
                .assistants
                .values()
                .filter(|(a, _)| !a.deleting)
                .map(|(assistant, _)| {
                    let id = assistant.item.assistant.assistant_id.clone();
                    let progress = state.matter_digests.get(&id).copied().unwrap_or_default();
                    MatterDigestState {
                        assistant_id: id,
                        controller_session_id: assistant.controller_session_id.clone(),
                        interval_minutes: assistant.item.assistant.digest_interval_minutes,
                        watermark_ms: progress.watermark_ms,
                        last_run_ms: progress.last_run_ms,
                    }
                })
                .collect())
        })
    }

    pub(super) fn commit_matter_digest(
        &self,
        commit: MatterDigestCommit,
    ) -> StoreFuture<'_, Option<AcceptedInput>> {
        Box::pin(async move {
            if !active(&*self.lock()?, &commit.assistant_id) {
                return Ok(None);
            }
            let accepted = match commit.input {
                Some(input) => Some(self.accept_input(*input).await?),
                None => None,
            };
            let mut state = self.lock()?;
            let progress = state.matter_digests.entry(commit.assistant_id).or_default();
            progress.watermark_ms = progress.watermark_ms.max(commit.watermark_ms);
            progress.last_run_ms = Some(commit.ran_at_ms);
            Ok(accepted)
        })
    }
}
