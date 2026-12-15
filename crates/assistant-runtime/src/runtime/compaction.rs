//! 独立手动 compact 命令与自动/手动共用的 Session 易失压缩状态。

use std::sync::Arc;

use agent_types::ConversationSnapshot;
use assistant_protocol::{
    CancelSessionCompactionRequest, CancelSessionCompactionResult, CompactSessionOutcome,
    CompactSessionRequest, CompactSessionResult, SessionCompactionFinishedOutcome,
    SessionCompactionSnapshot, SessionCompactionTriggerSnapshot,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::AssistantRuntime;
use crate::{
    ContextReplacement, ContextReplacementTarget, RuntimeError, RuntimeResult, RuntimeStore,
    SessionHistoryCompactionFinish, SessionHistoryCompactionFinishKind,
    SessionHistoryCompactionPreparation, SessionHistoryCompactionPreparationResult, StoreErrorKind,
    context_compaction::{
        ManualCompactionCandidate, RuntimeCompactionError, RuntimeContextCompactor,
        SessionCompactionGuard, commit_context_replacement, install_session_replacement,
        validate_session_replacement,
    },
    observation::ObservationCoordinator,
    session::SessionController,
};

struct ManualCompactionContext {
    session: Arc<SessionController>,
    store: Arc<dyn RuntimeStore>,
    events: ObservationCoordinator,
    compactor: RuntimeContextCompactor,
    prepared_model: Arc<crate::config::PreparedModel>,
    config_registry: Arc<crate::config::ConfigRegistry>,
    operation_id: assistant_protocol::IdempotencyKey,
    source_generation: u64,
    source: ConversationSnapshot,
    product_history: ConversationSnapshot,
    cancellation: CancellationToken,
    guard: SessionCompactionGuard,
}

impl AssistantRuntime {
    /// 手动 compact 是 Runtime 自持有任务；HTTP future 丢失不会中止已登记的操作。
    /// 登记期间按 operation → model binding → Session mutation 获取门禁；任务已托管且
    /// active_compaction 已发布后释放全部门禁再等结果，模型等待只占当前 Session 的消费位。
    pub async fn compact_session(
        &self,
        request: CompactSessionRequest,
    ) -> RuntimeResult<CompactSessionResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let session = self.prepared_session(&request.session_id).await?;
        session
            .ensure_conversation_loaded(self.store.as_ref())
            .await?;
        let selection = session.model_selection()?;
        // 只复用当前模型或读取固定配置，短接纳阶段核验引用；不进行在线发现。
        let (compactor, prepared) = self
            .compile_session_compactor(&session, selection.as_ref())
            .await?;
        let _binding = self.model_binding_gate.read().await;
        let mutation = session.mutation().await;
        if session.model_selection()? != selection {
            return Err(RuntimeError::ConfigurationConflict);
        }
        prepared.ensure_current(&self.config_registry)?;
        session.ensure_healthy()?;
        session.ensure_active()?;
        session.ensure_idle()?;
        if self
            .child_tasks
            .active_count_for_session(&request.session_id)?
            != 0
            || !self.approval_registry.list(&request.session_id)?.is_empty()
        {
            return Err(RuntimeError::SessionNotIdle {
                session_id: request.session_id,
            });
        }
        let mode = prepared.model.context_management_mode();
        if let Some(journal) = session
            .prepare_journal_for_mode(
                self.store.as_ref(),
                mode,
                self.model_factory.configuration_source() == crate::ModelSource::External,
            )
            .await?
        {
            let (model_selection, reasoning_effort, server_history_key) = {
                let state = session.lock_state()?;
                (
                    state.model_selection.clone(),
                    state.reasoning_effort,
                    state.server_history_key.clone(),
                )
            };
            // 空闲会话接纳已更新参数，复用模型绑定提交；不生成交接摘要或改写历史。
            self.store
                .set_session_model(crate::ModelChange {
                    session_id: request.session_id.clone(),
                    model_selection,
                    reasoning_effort,
                    server_history_key,
                    context_management_mode: Some(mode),
                    changed_at_ms: super::now_ms()?,
                })
                .await
                .map_err(|source| {
                    RuntimeError::from_store("apply compaction parameters", source)
                })?;
            let mut state = session.lock_state()?;
            state.context_management_mode = Some(mode);
            state.persisted_message_count = journal.message_count();
            state.journal = Some(journal);
            state.model_binding = Some(prepared.clone());
            state.context_measurements.clear();
        }
        let prepared_at_ms = super::now_ms()?;
        match self
            .store
            .prepare_session_compaction(SessionHistoryCompactionPreparation {
                operation_id: request.operation_id.clone(),
                session_id: request.session_id.clone(),
                expected_generation: request.expected_generation,
                created_at_ms: prepared_at_ms,
            })
            .await
            .map_err(|source| {
                if source.kind() == StoreErrorKind::Conflict {
                    RuntimeError::SnapshotStale
                } else {
                    RuntimeError::from_store("prepare session compaction", source)
                }
            })? {
            SessionHistoryCompactionPreparationResult::Completed(outcome) => {
                return Ok(CompactSessionResult {
                    session: session.summary()?,
                    outcome,
                });
            }
            SessionHistoryCompactionPreparationResult::Prepared => {}
        }

        let source_state = (|| -> RuntimeResult<(ConversationSnapshot, u64)> {
            let state = session.lock_state()?;
            let journal = state
                .journal
                .as_ref()
                .ok_or(RuntimeError::InternalStateUnavailable {
                    component: "manual compaction conversation",
                })?;
            if journal.has_pending() || state.body_generation != request.expected_generation {
                return Err(RuntimeError::SnapshotStale);
            }
            Ok((journal.snapshot(), state.body_generation))
        })();
        let (source, source_generation) = match source_state {
            Ok(source) => source,
            Err(error) => {
                let _ = self
                    .store
                    .finish_session_compaction(SessionHistoryCompactionFinish {
                        operation_id: request.operation_id,
                        session_id: request.session_id,
                        expected_generation: request.expected_generation,
                        kind: SessionHistoryCompactionFinishKind::Interrupted,
                        finished_at_ms: prepared_at_ms,
                    })
                    .await;
                return Err(error);
            }
        };
        let product_history = match self.store.load_conversation(&request.session_id).await {
            Ok(history) => history,
            Err(source_error) => {
                let _ = self
                    .store
                    .finish_session_compaction(SessionHistoryCompactionFinish {
                        operation_id: request.operation_id,
                        session_id: request.session_id,
                        expected_generation: source_generation,
                        kind: SessionHistoryCompactionFinishKind::Interrupted,
                        finished_at_ms: prepared_at_ms,
                    })
                    .await;
                return Err(RuntimeError::from_store(
                    "load manual compaction product history",
                    source_error,
                ));
            }
        };
        let cancellation = self.root_cancellation.child_token();
        let guard = match SessionCompactionGuard::begin(
            session.clone(),
            self.event_sender.clone(),
            SessionCompactionSnapshot {
                compaction_id: request.operation_id.as_str().to_owned(),
                trigger: SessionCompactionTriggerSnapshot::Manual,
                source_generation,
                started_at_ms: prepared_at_ms,
                cancellable: true,
            },
            Some(cancellation.clone()),
        ) {
            Ok(guard) => guard,
            Err(_) => {
                let _ = self
                    .store
                    .finish_session_compaction(SessionHistoryCompactionFinish {
                        operation_id: request.operation_id,
                        session_id: request.session_id.clone(),
                        expected_generation: source_generation,
                        kind: SessionHistoryCompactionFinishKind::Interrupted,
                        finished_at_ms: prepared_at_ms,
                    })
                    .await;
                return Err(RuntimeError::SessionCompactionInProgress {
                    session_id: request.session_id,
                });
            }
        };
        let context = ManualCompactionContext {
            session: session.clone(),
            store: self.store.clone(),
            events: self.event_sender.clone(),
            compactor,
            prepared_model: prepared,
            config_registry: self.config_registry.clone(),
            operation_id: request.operation_id.clone(),
            source_generation,
            source,
            product_history,
            cancellation,
            guard,
        };
        let panic_store = self.store.clone();
        let panic_finish = SessionHistoryCompactionFinish {
            operation_id: request.operation_id,
            session_id: request.session_id,
            expected_generation: source_generation,
            kind: SessionHistoryCompactionFinishKind::Interrupted,
            finished_at_ms: prepared_at_ms,
        };
        let (reply, result) = oneshot::channel();
        self.tasks.spawn(
            async move {
                let outcome = run_manual_compaction(context).await;
                let _ = reply.send(outcome);
            },
            async move {
                let _ = panic_store.finish_session_compaction(panic_finish).await;
            },
        );
        drop(mutation);
        // 配置和输入已冻结，Session 压缩状态负责阻止上下文改写，提交时再核验快照。
        // 不跨模型等待保留全局读门，否则排队写者会连带阻塞其他会话及取消/关闭命令。
        drop(_binding);
        drop(_operation);
        result
            .await
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "manual compaction task",
            })?
    }

    pub async fn cancel_session_compaction(
        &self,
        request: CancelSessionCompactionRequest,
    ) -> RuntimeResult<CancelSessionCompactionResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let session = self.session(&request.session_id).await?;
        let cancellation = {
            let state = session.lock_state()?;
            state
                .active_compaction
                .as_ref()
                .filter(|active| {
                    active.snapshot.compaction_id == request.operation_id.as_str()
                        && active.snapshot.cancellable
                })
                .and_then(|active| active.cancellation.clone())
                .ok_or_else(|| RuntimeError::SessionCompactionNotFound {
                    session_id: request.session_id.clone(),
                })?
        };
        cancellation.cancel();
        Ok(CancelSessionCompactionResult {
            session_id: request.session_id,
            operation_id: request.operation_id,
        })
    }
}

async fn run_manual_compaction(
    mut context: ManualCompactionContext,
) -> RuntimeResult<CompactSessionResult> {
    let outcome = execute_manual_compaction(&mut context).await;
    if let Err(error) = &outcome {
        let committed = matches!(error, RuntimeError::ContextCompactionFailed { source }
            if source.downcast_ref::<RuntimeCompactionError>().is_some_and(RuntimeCompactionError::is_committed));
        if !committed {
            let _ = context
                .store
                .finish_session_compaction(finish_request(
                    &context,
                    SessionHistoryCompactionFinishKind::Interrupted,
                ))
                .await;
        }
        let _ = context
            .guard
            .finish(SessionCompactionFinishedOutcome::Failed {
                code: error.to_protocol_info().code,
            });
    }
    outcome
}

async fn execute_manual_compaction(
    context: &mut ManualCompactionContext,
) -> RuntimeResult<CompactSessionResult> {
    context.compactor = context
        .compactor
        .with_rebuilt_prompt(&context.session)
        .await?;
    let candidate = context
        .compactor
        .compact_manual(
            context.source.clone(),
            context.product_history.clone(),
            context.cancellation.clone(),
        )
        .await;
    match candidate {
        Ok(ManualCompactionCandidate::NoOp) => {
            finish_without_replacement(
                context,
                SessionHistoryCompactionFinishKind::NoOp,
                SessionCompactionFinishedOutcome::NoOp,
            )
            .await?;
            result(&context.session, CompactSessionOutcome::NoOp)
        }
        Err(error) if error.is_cancelled() || context.cancellation.is_cancelled() => {
            finish_without_replacement(
                context,
                SessionHistoryCompactionFinishKind::Cancelled,
                SessionCompactionFinishedOutcome::Cancelled,
            )
            .await?;
            result(&context.session, CompactSessionOutcome::Cancelled)
        }
        Err(error) => Err(error.into_runtime_error()),
        Ok(ManualCompactionCandidate::Replacement {
            conversation,
            compacted_message_count,
            retained_message_count,
        }) => {
            commit_manual_replacement(
                context,
                conversation,
                compacted_message_count,
                retained_message_count,
            )
            .await
        }
    }
}

async fn finish_without_replacement(
    context: &mut ManualCompactionContext,
    kind: SessionHistoryCompactionFinishKind,
    event_outcome: SessionCompactionFinishedOutcome,
) -> RuntimeResult<()> {
    context
        .store
        .finish_session_compaction(finish_request(context, kind))
        .await
        .map_err(|source| RuntimeError::from_store("finish session compaction", source))?;
    context.guard.finish(event_outcome)?;
    Ok(())
}

async fn commit_manual_replacement(
    context: &mut ManualCompactionContext,
    conversation: ConversationSnapshot,
    compacted_message_count: u64,
    retained_message_count: u64,
) -> RuntimeResult<CompactSessionResult> {
    let session = context.session.clone();
    let _mutation = session.mutation().await;
    if context.cancellation.is_cancelled() {
        finish_without_replacement(
            context,
            SessionHistoryCompactionFinishKind::Cancelled,
            SessionCompactionFinishedOutcome::Cancelled,
        )
        .await?;
        return result(&context.session, CompactSessionOutcome::Cancelled);
    }
    let target = ContextReplacementTarget::IdleSession {
        session_id: session.id().clone(),
        expected_generation: context.source_generation,
        operation_id: context.operation_id.clone(),
        compacted_message_count,
        retained_message_count,
    };
    let committed = commit_context_replacement(
        context.store.as_ref(),
        ContextReplacement {
            target: target.clone(),
            conversation: conversation.clone(),
            system_prompt: context.compactor.rebuilt_prompt(),
            changed_at_ms: super::now_ms()?,
        },
        context.source_generation,
        &context.cancellation,
        &session,
        || {
            validate_session_replacement(
                &session,
                &context.source,
                context.source_generation,
                &target,
                context.operation_id.as_str(),
            )?;
            if context.prepared_model.model.context_management_mode()
                == agent_model::ContextManagementMode::ServerCompaction
            {
                context
                    .prepared_model
                    .ensure_current(&context.config_registry)?;
            }
            Ok(())
        },
        |committed| {
            install_session_replacement(
                &session,
                conversation,
                context.compactor.rebuilt_prompt(),
                committed,
                &context.events,
            )?;
            context
                .guard
                .finish(SessionCompactionFinishedOutcome::Compacted {
                    source_generation: committed.source_generation,
                    result_generation: committed.result_generation,
                })
        },
    )
    .await;
    let committed = match committed {
        Ok(committed) => committed,
        Err(error) if error.is_cancelled() => {
            finish_without_replacement(
                context,
                SessionHistoryCompactionFinishKind::Cancelled,
                SessionCompactionFinishedOutcome::Cancelled,
            )
            .await?;
            return result(&session, CompactSessionOutcome::Cancelled);
        }
        Err(error) => return Err(error.into_runtime_error()),
    };
    result(
        &session,
        CompactSessionOutcome::Compacted {
            source_generation: committed.source_generation,
            result_generation: committed.result_generation,
            compacted_message_count,
            retained_message_count,
        },
    )
    .map_err(|source| {
        let _ = session.mark_faulted();
        RuntimeCompactionError::after_commit(committed, source).into_runtime_error()
    })
}

fn finish_request(
    context: &ManualCompactionContext,
    kind: SessionHistoryCompactionFinishKind,
) -> SessionHistoryCompactionFinish {
    SessionHistoryCompactionFinish {
        operation_id: context.operation_id.clone(),
        session_id: context.session.id().clone(),
        expected_generation: context.source_generation,
        kind,
        finished_at_ms: super::now_ms().unwrap_or_default(),
    }
}

fn result(
    session: &SessionController,
    outcome: CompactSessionOutcome,
) -> RuntimeResult<CompactSessionResult> {
    Ok(CompactSessionResult {
        session: session.summary()?,
        outcome,
    })
}
