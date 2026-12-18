//! 工作会话的提问沿用 Session 的问答记录。重启提醒与 Wait 通知只进入主控内部上下文。
use super::*;
use crate::{
    CrossSessionInputBinding as Binding, CrossSessionInputEnvelope, InputOrigin, NewStoredInput,
    feedback::{answer_message, invalid, validate_answers},
    internal_boundary::{
        InternalBoundaryCoordinator as Boundary, InternalBoundaryRequest as Request,
        InternalBoundarySource as Source,
    },
};
use assistant_protocol::{FeedbackAnswer, FeedbackMode, FeedbackRequestSnapshot, FeedbackStatus};

impl AssistantRuntime {
    /// Host 在本用户域就绪后调用；同一进程重新打开该域沿用稳定回执。
    /// 重启内插只发给存在未结束工作会话或启用中订阅的主控（含自行办理与委托办理方式下的接待会话）。
    pub async fn notify_assistants_of_restart(
        &self,
        instance_id: &str,
        started_at_ms: i64,
    ) -> RuntimeResult<()> {
        let key = IdempotencyKey::new(format!("host_restart_{instance_id}"))
            .map_err(|_| invalid("Host 启动标识无效"))?;
        let rows = self
            .store
            .assistants(AssistantLookup::Active)
            .await
            .map_err(|e| RuntimeError::from_store("find restart recipients", e))?;
        let channels = self
            .store
            .assistant_channels()
            .await
            .map_err(|e| RuntimeError::from_store("load channels for restart", e))?;
        for row in rows
            .into_iter()
            .filter(|r| r.item.assistant.created_at_ms <= started_at_ms)
        {
            let assistant_id = row.item.assistant.assistant_id.clone();
            let note = self.restart_note(&assistant_id, None).await;
            match self.has_active_work_sessions(&assistant_id, None).await {
                Ok(active) if active || note.is_some() => {
                    self.send_restart_reminder(
                        &assistant_id,
                        &row.controller_session_id,
                        &key,
                        note,
                    )
                    .await;
                }
                Ok(_) => {
                    self.wake_queued_controller_if_needed(
                        &assistant_id,
                        None,
                        &row.controller_session_id,
                    )
                    .await;
                }
                Err(error) => {
                    eprintln!(
                        "event=assistant_restart_work_check_failed assistant_id={assistant_id} session_id={} error={error}",
                        row.controller_session_id
                    );
                }
            }
            let contacts = match self.store.assistant_contacts(assistant_id.clone()).await {
                Ok(contacts) => contacts,
                Err(error) => {
                    eprintln!(
                        "event=assistant_restart_contacts_failed assistant_id={assistant_id} error={error}"
                    );
                    continue;
                }
            };
            for contact in contacts {
                let Some(reception_session_id) = contact.reception_session_id.clone() else {
                    continue;
                };
                // 自行办理与委托办理的接待会话都会安排后台工作。
                let self_service = channels
                    .iter()
                    .find(|channel| channel.channel_id == contact.channel_id)
                    .is_some_and(|channel| {
                        matches!(
                            contact.reception(channel).mode,
                            assistant_protocol::AssistantReceptionMode::SelfService
                                | assistant_protocol::AssistantReceptionMode::Delegate
                        )
                    });
                let reminded = if self_service {
                    let note = self
                        .restart_note(&assistant_id, Some(&contact.contact_id))
                        .await;
                    match self
                        .has_active_work_sessions(&assistant_id, Some(&contact.contact_id))
                        .await
                    {
                        Ok(active) if active || note.is_some() => {
                            self.send_restart_reminder(
                                &assistant_id,
                                &reception_session_id,
                                &key,
                                note,
                            )
                            .await;
                            true
                        }
                        Ok(_) => false,
                        Err(error) => {
                            eprintln!(
                                "event=assistant_restart_work_check_failed assistant_id={assistant_id} session_id={reception_session_id} error={error}"
                            );
                            false
                        }
                    }
                } else {
                    false
                };
                if !reminded {
                    self.wake_queued_controller_if_needed(
                        &assistant_id,
                        Some(&contact.contact_id),
                        &reception_session_id,
                    )
                    .await;
                }
            }
        }
        Ok(())
    }

    async fn wake_queued_controller_if_needed(
        &self,
        assistant_id: &AssistantId,
        contact_id: Option<&assistant_protocol::AssistantContactId>,
        controller_session_id: &SessionId,
    ) {
        let rows = match self
            .store
            .query_session_summaries(SessionSummaryQuery {
                assistant_id: Some(assistant_id.clone()),
                contact_id: contact_id.cloned(),
                session_id: Some(controller_session_id.clone()),
                role: Some(assistant_protocol::SessionRoleSnapshot::Controller),
                filter: assistant_protocol::SessionListFilter::Active,
                limit: 1,
                ..Default::default()
            })
            .await
        {
            Ok(rows) => rows,
            Err(error) => {
                eprintln!(
                    "event=assistant_restart_queue_check_failed assistant_id={assistant_id} session_id={controller_session_id} error={error}"
                );
                return;
            }
        };
        let has_queued = rows
            .first()
            .is_some_and(|row| row.queued_input_count > 0 || row.resume_required);
        if !has_queued {
            return;
        }
        // 已落库的跨会话输入（如同事来信、已放行的委托／交付或回执）在重启后需唤醒队列，但不额外注入重启内插。
        let wake = async {
            let session = self
                .session_loader
                .prepare_scoped(controller_session_id, true)
                .await?;
            let _gate = session.mutation().await;
            session.ensure_active()?;
            session.ensure_healthy()?;
            if session.assistant_id.is_none()
                || session.role()? != crate::SessionRole::Controller
                || session.lock_state()?.assistant_deleting
            {
                return Ok(());
            }
            session.lock_state()?.resume_required = false;
            self.wake_queue(session.clone())
        };
        if let Err(error) = wake.await {
            eprintln!(
                "event=assistant_restart_queue_wake_failed assistant_id={assistant_id} session_id={controller_session_id} error={error}"
            );
        }
    }

    async fn has_active_work_sessions(
        &self,
        assistant_id: &AssistantId,
        contact_id: Option<&assistant_protocol::AssistantContactId>,
    ) -> RuntimeResult<bool> {
        let rows = self
            .store
            .query_session_summaries(SessionSummaryQuery {
                assistant_id: Some(assistant_id.clone()),
                contact_id: contact_id.cloned(),
                role: Some(assistant_protocol::SessionRoleSnapshot::Standard),
                filter: assistant_protocol::SessionListFilter::Active,
                limit: 2 * crate::MAX_ASSISTANT_WORK_SESSIONS as u32,
                ..Default::default()
            })
            .await
            .map_err(|e| RuntimeError::from_store("check active work sessions for restart", e))?;
        Ok(rows.iter().any(|row| is_work_session(&row.session_id)))
    }

    /// 订阅读取失败只影响提醒内容，不阻塞其他助理的启动。
    async fn restart_note(
        &self,
        assistant_id: &AssistantId,
        contact_id: Option<&assistant_protocol::AssistantContactId>,
    ) -> Option<String> {
        self.restart_subscription_note(assistant_id, contact_id)
            .await
            .unwrap_or_else(|error| {
                eprintln!(
                    "event=assistant_restart_subscriptions_failed assistant_id={assistant_id} error={error}"
                );
                None
            })
    }

    async fn send_restart_reminder(
        &self,
        assistant_id: &AssistantId,
        controller_session_id: &SessionId,
        key: &IdempotencyKey,
        subscriptions: Option<String>,
    ) {
        let mut text = "The Runtime Host has restarted. Use list_work_sessions to check for unfinished tasks. Inspect the running flag, queue and unanswered questions against your conversation. Decide whether to answer, send revised instructions, or take no action. Use interrupt when superseding an unanswered question. A stopped session may already have completed. Keep this check internal.".to_owned();
        if let Some(note) = subscriptions {
            text.push('\n');
            text.push_str(&note);
        }
        let prompt = Request {
            source: Source::HostRestart,
            text,
        };
        // 单个损坏或正在删除的主控不能阻塞其他助理或整个用户域的启动。
        if let Err(error) = self
            .notify_work_controller(
                controller_session_id,
                key,
                Binding::AssistantHostRestart,
                None,
                prompt,
            )
            .await
        {
            eprintln!(
                "event=assistant_restart_notification_failed assistant_id={assistant_id} session_id={controller_session_id} error={error}"
            );
        }
    }

    pub(crate) async fn notify_work_question(
        self: &Arc<Self>,
        question: &FeedbackRequestSnapshot,
        chain: Option<InputId>,
    ) -> RuntimeResult<()> {
        let source = self
            .session_loader
            .cached(&question.session_id)?
            .ok_or(RuntimeError::ControllerUnavailable)?;
        let id = self
            .controller_tool_coordinator()
            .work_report_target(&source)
            .await?
            .ok_or(RuntimeError::ControllerUnavailable)?;
        let key = IdempotencyKey::new(format!("wq_{}", question.request_id))
            .map_err(|_| invalid("问题身份无效"))?;
        let data = serde_json::to_string(question).map_err(|_| invalid("问题无法编码"))?;
        let binding = Binding::WorkSessionQuestion {
            source_session_id: source.id().clone(),
            request_id: question.request_id.clone(),
        };
        let prompt = Request {
            source: Source::WorkSessionQuestion,
            text: format!(
                "A work session is waiting for your answer. Use answer_work_session_question.\n{data}"
            ),
        };
        // 委托办理开启关卡二时，提问先等主人确认；工作会话照常等待。
        if let (Some(owner), Some(contact)) = (&source.assistant_id, &source.contact_id)
            && let Some(gates) = self.work_result_gate(owner, contact).await?
        {
            let reception = self.session_loader.prepare_scoped(&id, true).await?;
            let (message, _) = Boundary::hidden_message(prompt)?;
            let input = self
                .assistant_internal_input(
                    &reception,
                    message,
                    key,
                    CrossSessionInputEnvelope {
                        binding,
                        chain_id: chain,
                        reply_route: Default::default(),
                    },
                )
                .await?;
            let summary = question
                .questions
                .iter()
                .map(|q| q.question.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            return self
                .hold_work_result(
                    super::super::assistant_reception::HeldWorkResult {
                        assistant_id: owner.clone(),
                        work_session_id: source.id().clone(),
                        reception_session_id: id,
                        summary,
                        files: Vec::new(),
                        input,
                        question: Some(question.request_id.clone()),
                    },
                    gates,
                )
                .await;
        }
        self.notify_work_controller(&id, &key, binding, chain, prompt)
            .await
    }

    async fn notify_work_controller(
        &self,
        id: &SessionId,
        key: &IdempotencyKey,
        binding: Binding,
        chain: Option<InputId>,
        prompt: Request,
    ) -> RuntimeResult<()> {
        let session = self.session_loader.prepare_scoped(id, true).await?;
        let _gate = session.mutation().await;
        session.ensure_active()?;
        session.ensure_healthy()?;
        if session.assistant_id.is_none()
            || session.role()? != crate::SessionRole::Controller
            || session.lock_state()?.assistant_deleting
        {
            return Err(RuntimeError::ControllerUnavailable);
        }
        let duplicate = self.find_message_acceptance(&session, key).await?;
        if duplicate.is_none() {
            let (message, _) = Boundary::hidden_message(prompt)?;
            let input = self
                .assistant_internal_input(
                    &session,
                    message,
                    key.clone(),
                    CrossSessionInputEnvelope {
                        binding,
                        chain_id: chain,
                        reply_route: Default::default(),
                    },
                )
                .await?;
            let accepted = self
                .store
                .accept_input(input)
                .await
                .map_err(|e| RuntimeError::from_store("accept assistant notification", e))?;
            if !accepted.is_duplicate() {
                let mut state = session.lock_state()?;
                super::super::input::projection::project_accepted_input(
                    &mut state, accepted, None,
                )?;
            }
        }
        session.lock_state()?.resume_required = false;
        self.wake_queue(session.clone())
    }

    pub(in crate::runtime) async fn assistant_internal_input(
        &self,
        session: &SessionController,
        mut message: agent_types::UserMessage,
        key: IdempotencyKey,
        envelope: CrossSessionInputEnvelope,
    ) -> RuntimeResult<NewStoredInput> {
        let input_id =
            super::super::allocate_new_input(self.store.as_ref(), session, &mut message.id).await?;
        Ok(NewStoredInput {
            input_id,
            session_id: session.id().clone(),
            idempotency_key: Some(key),
            agent_variant: session.lock_state()?.current_variant,
            origin: InputOrigin::Runtime,
            cross_session: Some(envelope),
            message,
            feedback_answer: None,
            agent_shell_target: None,
            goal_binding: None,
            channel_source: None,
            skill_activation: None,
            mcp_selection: None,
            new_goal: None,
            resumed_goal: None,
            generated_title: None,
            accepted_at_ms: super::super::now_ms()?,
        })
    }
}

impl WorkController {
    pub(super) async fn answer(
        &self,
        id: &SessionId,
        request_id: String,
        answers: Vec<FeedbackAnswer>,
        call: ToolCallId,
    ) -> RuntimeResult<&'static str> {
        let runtime = self.runtime()?;
        let _operation = runtime.operation_gate.read().await;
        runtime.ensure_running()?;
        self.assistant(&runtime).await?;
        let target = self.target(&runtime, id).await?;
        let _gate = target.mutation().await;
        target.ensure_healthy()?;
        let mut question = target
            .lock_state()?
            .feedback
            .get(&request_id)
            .cloned()
            .ok_or_else(|| invalid("问题不存在或已失效"))?;
        validate_answers(&question, &answers)?;
        if question.status == FeedbackStatus::Answered
            && question.answers.as_ref() == Some(&answers)
        {
            return Ok("already_answered");
        }
        if question.status != FeedbackStatus::Pending {
            return Err(invalid("问题已处理或失效"));
        }
        target.ensure_active()?;
        let active = target
            .lock_state()?
            .active_run
            .as_ref()
            .filter(|r| r.run_id == question.run_id)
            .map(|r| r.cancellation.clone());
        if let Some(token) = active {
            if token.is_cancelled() || question.mode == FeedbackMode::EndTurn {
                return Err(invalid("提问的执行正在结束，请稍后重试"));
            }
            runtime
                .commit_wait_answer(&target, question, answers)
                .await?;
            return Ok("continued");
        }
        let history = super::super::load_identity_history(runtime.store.as_ref(), &target).await?;
        let original_input = history
            .runs
            .iter()
            .find(|r| r.run_id == question.run_id)
            .and_then(|r| r.input_id.as_ref())
            .and_then(|id| history.inputs.iter().find(|i| &i.input_id == id))
            .ok_or(RuntimeError::InternalStateUnavailable {
                component: "work question source input",
            })?;
        let original = original_input.cross_session.as_ref();
        let envelope = CrossSessionInputEnvelope {
            binding: Binding::ControllerDelivery {
                controller_session_id: self.session.id().clone(),
                controller_run_id: self.run.clone(),
                controller_tool_call_id: call,
            },
            chain_id: original
                .and_then(|e| e.chain_id.clone())
                .or_else(|| Some(original_input.input_id.clone())),
            reply_route: original.map(|e| e.reply_route.clone()).unwrap_or_default(),
        };
        let variant = target.lock_state()?.current_variant;
        let mut message =
            crate::run::create_user_message(answer_message(&question, &answers), vec![], variant)?;
        message.origin = agent_types::UserMessageOrigin::Runtime;
        Boundary::append(
            &mut message,
            Request {
                source: Source::ControllerDelivery,
                text: format!(
                    "The assistant who assigned this work answered work question {request_id}. Continue in this session."
                ),
            },
        )?;
        let key = IdempotencyKey::new(format!("feedback:{request_id}"))
            .map_err(|_| invalid("问题身份无效"))?;
        let mut input = runtime
            .assistant_internal_input(&target, message, key, envelope)
            .await?;
        let resume = target.lock_state()?.goal.as_ref().is_some_and(|g| {
            matches!(g.state, crate::goal::GoalState::Paused(_))
                && original_input
                    .goal_binding
                    .as_ref()
                    .is_some_and(|b| b.goal_id == g.id)
        });
        let goal = if resume {
            runtime
                .goal_submission(&target, assistant_protocol::SubmitInputMode::ResumeGoal)
                .await?
                .prepare(&mut input.message, input.accepted_at_ms)?
        } else {
            None
        };
        if let Some(goal) = &goal {
            let mut binding = goal.binding.clone();
            binding.reply_route = input.cross_session.as_ref().map(|e| e.reply_route.clone());
            input.goal_binding = Some(binding);
            input.resumed_goal = Some(goal.control.to_stored(id.clone()));
        }
        question.status = FeedbackStatus::Answered;
        question.answers = Some(answers);
        input.feedback_answer = Some(question.clone());
        let accepted = runtime
            .store
            .accept_input(input)
            .await
            .map_err(|e| RuntimeError::from_store("accept work question answer", e))?;
        {
            let mut state = target.lock_state()?;
            state.feedback.insert(request_id, question);
            state.resume_required = false;
            if !accepted.is_duplicate() {
                let projection = super::super::input::projection::project_accepted_input(
                    &mut state, accepted, None,
                )?;
                if let Some(goal) = goal {
                    state.goal = Some(goal.control);
                } else {
                    state.queue_item_ids.retain(|id| id != &projection.input_id);
                    state.queue_item_ids.push_front(projection.input_id);
                }
            }
        }
        runtime.wake_queue(target.clone())?;
        Ok("queued")
    }
}
