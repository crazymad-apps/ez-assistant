//! 确认按删除对象签发。持久标记先于取消，Store 的续办不依赖主控仍存在。
use super::*;
use assistant_protocol::{
    AssistantDeletionImpact, AssistantId, DeleteAssistantRequest, PrepareDeleteAssistantRequest,
    PrepareDeleteAssistantResult,
};

fn storage_error(e: crate::StoreError) -> RuntimeError {
    RuntimeError::from_store("assistant deletion", e)
}
/// 长时间不停的工具不应让删除任务持续高频轮询。
const DELETE_POLL_CEILING: std::time::Duration = std::time::Duration::from_millis(500);

fn unavailable() -> RuntimeError {
    RuntimeError::InternalStateUnavailable {
        component: "assistant deletion",
    }
}

impl AssistantRuntime {
    /// 从命令进入起的等待预算，受理和清理共用一个截止时间。
    #[cfg(not(test))]
    pub const ASSISTANT_DELETE_REQUEST_TIMEOUT: std::time::Duration =
        std::time::Duration::from_secs(10);
    #[cfg(test)]
    pub const ASSISTANT_DELETE_REQUEST_TIMEOUT: std::time::Duration =
        std::time::Duration::from_millis(300);

    async fn assistant_scope(
        &self,
        id: &AssistantId,
    ) -> RuntimeResult<crate::AssistantDeletionScope> {
        self.store
            .assistant_deletion_scope(id.clone())
            .await
            .map_err(storage_error)?
            .ok_or(RuntimeError::AssistantNotFound)
    }

    /// 删除前需要收束的会话。定时执行会话由所属计划的删除流程取消并清理，不在其中。
    async fn deletion_sessions(
        &self,
        id: &AssistantId,
    ) -> RuntimeResult<Vec<Arc<SessionController>>> {
        let mut sessions = Vec::new();
        for session in self.assistant_scope(id).await?.sessions {
            if super::schedule::is_scheduled_session(&session) {
                continue;
            }
            sessions.push(self.session_loader.load_scoped(&session, true).await?);
        }
        Ok(sessions)
    }

    pub(super) fn assistant_session_busy(
        &self,
        session: &SessionController,
        include_queue: bool,
    ) -> RuntimeResult<bool> {
        let state = session.lock_state()?;
        Ok(state.active_run.is_some()
            || state.executing_command.is_some()
            || state.active_compaction.is_some()
            || state.active_title_generation.is_some()
            || state.is_queue_driver_running
            || (include_queue
                && (!state.queue_item_ids.is_empty() || !state.goal_inputs.is_empty()))
            || self.background_runs.has_session(session.id())
            || self.child_tasks.has_live_child(session.id())?)
    }

    pub async fn prepare_delete_assistant(
        &self,
        request: PrepareDeleteAssistantRequest,
    ) -> RuntimeResult<PrepareDeleteAssistantResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let scope = self.assistant_scope(&request.assistant_id).await?;
        let mut has_active_work = false;
        for id in &scope.sessions {
            // 定时执行会话只在执行与收尾期间存在，不对外加载。
            if super::schedule::is_scheduled_session(id) {
                has_active_work = true;
                break;
            }
            let session = self.session_loader.load_scoped(id, true).await?;
            if self.assistant_session_busy(&session, true)? {
                has_active_work = true;
                break;
            }
        }
        let (schedule_count, reporting_schedule_count) = self
            .assistant_schedule_impact(&request.assistant_id)
            .await?;
        let channels = self
            .assistant_channels(Some(&request.assistant_id))
            .await?
            .into_iter()
            .map(|channel| channel.platform)
            .collect();
        let confirmation_count = self
            .contact_confirmations
            .count_for_assistant(&request.assistant_id)?;
        let (token, expires_at_ms) =
            self.issue_delete_confirmation(DeleteTarget::Assistant(request.assistant_id))?;
        Ok(PrepareDeleteAssistantResult {
            impact: AssistantDeletionImpact {
                has_active_work,
                message_count: scope.message_count,
                file_count: scope.file_count,
                schedule_count,
                reporting_schedule_count,
                channels,
                contact_count: scope.contact_count,
                confirmation_count,
            },
            confirmation_token: token,
            expires_at_ms,
        })
    }

    /// 删除助理，返回所属 Session。达到请求期限后，已持久受理的清理由后台继续。
    pub async fn delete_assistant(
        self: &Arc<Self>,
        request: DeleteAssistantRequest,
    ) -> RuntimeResult<Vec<SessionId>> {
        self.delete_assistant_with_notification(
            request,
            tokio::time::Instant::now() + Self::ASSISTANT_DELETE_REQUEST_TIMEOUT,
            |_| {},
        )
        .await
    }

    /// 持久受理后通知宿主回收 Session 的原生资源，即使 HTTP 等待者已经离开。
    pub async fn delete_assistant_with_notification(
        self: &Arc<Self>,
        request: DeleteAssistantRequest,
        deadline: tokio::time::Instant,
        on_accepted: impl FnOnce(Vec<SessionId>) + Send + 'static,
    ) -> RuntimeResult<Vec<SessionId>> {
        let (marked_tx, marked_rx) = tokio::sync::oneshot::channel();
        let (finished_tx, finished_rx) = tokio::sync::oneshot::channel();
        let runtime = self.clone();
        let assistant_id = request.assistant_id.clone();
        self.tasks.spawn(
            async move {
                let result = tokio::select! {
                    result = runtime.delete_confirmed_assistant(request, deadline, marked_tx, on_accepted) => result,
                    () = runtime.root_cancellation.cancelled() => Err(RuntimeError::InternalStateUnavailable {
                        component: "assistant deletion interrupted by shutdown",
                    }),
                };
                if let Err(error) = &result {
                    eprintln!(
                        "event=assistant_deletion_failed assistant_id={} code={:?}",
                        assistant_id.as_str(),
                        error.to_protocol_info().code
                    );
                }
                let _ = finished_tx.send(result);
            },
            async {},
        );
        let accepted = tokio::time::timeout_at(deadline, marked_rx)
            .await
            .map_err(|_| RuntimeError::AssistantDeletionTimeout)?;
        match tokio::time::timeout_at(deadline, finished_rx).await {
            Ok(result) => result.map_err(|_| unavailable())?,
            Err(_) => accepted.map_err(|_| RuntimeError::AssistantDeletionTimeout),
        }
    }

    async fn delete_confirmed_assistant(
        &self,
        request: DeleteAssistantRequest,
        deadline: tokio::time::Instant,
        marked: tokio::sync::oneshot::Sender<Vec<SessionId>>,
        on_accepted: impl FnOnce(Vec<SessionId>),
    ) -> RuntimeResult<Vec<SessionId>> {
        let id = request.assistant_id;
        let (sessions, plans) = {
            // 所有可取消的接纳等待都在提交标记以前。尚在排队就超时的请求不能稍后自行删除。
            let (_operation, _gate, _binding, sessions) =
                tokio::time::timeout_at(deadline, async {
                    let operation = self.operation_gate.write().await;
                    self.ensure_running()?;
                    let gate = self.assistant_mutation_gate.lock().await;
                    let sessions = self.deletion_sessions(&id).await;
                    let binding = self.model_binding_gate.write().await;
                    Ok::<_, RuntimeError>((operation, gate, binding, sessions))
                })
                .await
                .map_err(|_| RuntimeError::AssistantDeletionTimeout)??;
            if tokio::time::Instant::now() >= deadline {
                return Err(RuntimeError::AssistantDeletionTimeout);
            }
            let target = self.consume_delete_confirmation(&request.confirmation_token)?;
            if !matches!(target, DeleteTarget::Assistant(owner) if owner == id) {
                return Err(RuntimeError::InvalidRequest {
                    reason: "delete confirmation is invalid or expired",
                });
            }
            let sessions = sessions?;
            // 标记一旦提交给 Store，等待者超时不能取消写入或阻断后续收敛。
            self.store
                .mark_assistant_deleting(id.clone(), now_ms()?)
                .await
                .map_err(storage_error)?;
            if self.contact_confirmations.clear_assistant(&id)? > 0 {
                self.publish(RuntimeEvent::AssistantConfirmationsChanged {
                    assistant_id: id.clone(),
                });
            }
            // 主人计划中以该助理为汇报目标的改为不汇报。
            self.invalidate_report_targets(assistant_protocol::ScheduleReportTarget::Assistant {
                assistant_id: id.clone(),
            })
            .await;
            // 名下计划写删除标记并停掉调度，正在执行的计划随之取消。等待清理放在会话收束之后。
            let plans = self.stop_assistant_schedules(&id).await?;
            let ids = sessions.iter().map(|s| s.id().clone()).collect::<Vec<_>>();
            let _ = marked.send(ids.clone());
            on_accepted(ids);
            for session in &sessions {
                let _mutation = session.mutation().await;
                let mut state = session.lock_state()?;
                state.assistant_deleting = true;
                if let Some(cancel) = state
                    .active_compaction
                    .as_ref()
                    .and_then(|c| c.cancellation.as_ref())
                {
                    cancel.cancel();
                }
                if let Some(title) = &state.active_title_generation {
                    title.cancellation.cancel();
                }
            }
            self.publish(RuntimeEvent::AssistantDeleted {
                assistant_id: id.clone(),
            });
            (sessions, plans)
        };
        for token in self
            .request_active_run_cancellation(sessions.clone())
            .await?
        {
            token.cancel();
        }
        // 父 Run 取消会级联 child；后台工具另有独立生命周期，可能在 Run 结算期间登记。
        let mut pause = std::time::Duration::from_millis(20);
        loop {
            let mut busy = false;
            for session in &sessions {
                self.background_runs.request_session_stop(session.id());
                if session.lock_state()?.tool_cleanup_unconfirmed
                    || self
                        .background_runs
                        .session_cleanup_unconfirmed(session.id())
                {
                    return Err(unavailable());
                }
                busy |= self.assistant_session_busy(session, false)?;
            }
            if !busy {
                break;
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(DELETE_POLL_CEILING);
        }
        // 计划的执行会话属于本助理，先让计划续删完成，避免与下面的会话清理交错。
        // 等待超时不阻断删除：Store 的完成步骤会再次收尾，剩余计划由计划维护续删。
        for plan in plans {
            if let Err(error) = self.wait_for_schedule_deletion(&plan).await {
                eprintln!(
                    "event=assistant_schedule_deletion_pending assistant_id={id} schedule_id={plan} error={error}"
                );
            }
        }
        let _operation = self.operation_gate.write().await;
        // 最终事务先提交未答请求的通知，再逐个获取接收方的会话锁并唤醒队列。
        // 若进程在提交后退出，接收方的持久输入仍可在下次启动时领取。
        let notices = self
            .store
            .finish_assistant_deletion(id.clone())
            .await
            .map_err(storage_error)?;
        // 名下订阅与事件已在同一事务中删除；读取失败只影响空闲回收，下次订阅变化时更正。
        if let Err(error) = self.refresh_enabled_subscriptions().await {
            eprintln!("event=subscription_refresh_failed assistant_id={id} error={error}");
        }
        // 存储已在同一事务中把归属它的终端改为未归属，这里同步内存登记。
        if let Ok(mut devices) = self.devices.write() {
            for device in devices.values_mut() {
                if device.assistant_id.as_ref() == Some(&id) {
                    device.assistant_id = None;
                }
            }
        }
        self.clear_workspace_creator(&id);
        let mut removed = Vec::with_capacity(sessions.len());
        for session in sessions {
            self.retire_deleted_session(session.id())?;
            removed.push(session.id().clone());
        }
        for accepted in notices {
            let target_id = accepted.session_id().clone();
            if let Err(error) = self.wake_peer_deletion_notice(&target_id, accepted).await {
                eprintln!(
                    "event=peer_deletion_wake_failed assistant_id={id} session_id={target_id} error={error}"
                );
            }
        }
        Ok(removed)
    }

    async fn wake_peer_deletion_notice(
        &self,
        id: &SessionId,
        accepted: crate::AcceptedInput,
    ) -> RuntimeResult<()> {
        let target = self.prepared_session(id).await?;
        let _gate = target.mutation().await;
        let mut state = target.lock_state()?;
        if !state.inputs.contains_key(accepted.input_id()) && !accepted.is_duplicate() {
            super::input::projection::project_accepted_input(&mut state, accepted, None)?;
        }
        state.resume_required = false;
        drop(state);
        self.wake_queue(target.clone())
    }
}
