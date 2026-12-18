use super::*;

impl VolatileRuntimeStore {
    /// 持有 Store 唯一锁核对并领取暂存输入；此处才创建 Run，不写会话历史。
    pub(super) fn claim_input(
        &self,
        run: StoredRun,
        goal_resume: Option<GoalHeldInputResume>,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let input = state
                .inputs
                .get(&run.input_id)
                .ok_or_else(|| conflict("claim Input missing"))?;
            if input.session_id != run.session_id
                || input.state != StoredInputState::Queued
                || input.agent_variant != run.agent_variant
                || run.status != RunStatus::Accepted
                || run.attempt != 1
                || run.started_at_ms.is_some()
                || run.finished_at_ms.is_some()
                || !run.message_ids.is_empty()
                || run.cancel_requested
                || !state
                    .sessions
                    .get(&run.session_id)
                    .is_some_and(|session| session.lifecycle == StoredSessionLifecycle::Active)
                || state.runs.values().any(|existing| {
                    existing.run_id == run.run_id
                        || existing.input_id == run.input_id
                        || (existing.session_id == run.session_id && !existing.status.is_terminal())
                })
                || state.histories.get(&run.session_id).is_some_and(|history| {
                    history.runs.iter().any(|fact| {
                        fact.run_id == run.run_id || fact.input_id.as_ref() == Some(&run.input_id)
                    })
                })
            {
                return Err(conflict("Input already claimed or invalid Run"));
            }
            if let Some(resume) = &goal_resume {
                if resume.session_id != run.session_id || resume.input_id != run.input_id {
                    return Err(conflict("Goal resume belongs to a different Run claim"));
                }
                state.bind_held_input_to_resumed_goal(resume)?;
            }
            if let Some(activation) = state
                .inputs
                .get_mut(&run.input_id)
                .and_then(|input| input.skill_activation.as_mut())
            {
                activation.run_id = Some(run.run_id.clone());
            }
            for activation in state
                .skill_activations
                .values_mut()
                .filter(|activation| activation.input_id.as_ref() == Some(&run.input_id))
            {
                activation.run_id = Some(run.run_id.clone());
            }
            state.runs.insert(run.run_id.clone(), run);
            Ok(())
        })
    }

    pub(super) fn accept_input(&self, input: NewStoredInput) -> StoreFuture<'_, AcceptedInput> {
        Box::pin(async move { Self::accept_input_locked(&mut *self.lock()?, input, false) })
    }

    /// 同一写锁下原子接纳多条跨会话 Input；任一条失败时撤销前面刚插入的控制项，保证放行与回执同成功同失败。
    pub(super) fn accept_input_batch(
        &self,
        inputs: Vec<NewStoredInput>,
    ) -> StoreFuture<'_, Vec<AcceptedInput>> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let mut inserted: Vec<(SessionId, InputId, Option<i64>)> = Vec::new();
            let mut results = Vec::with_capacity(inputs.len());
            for input in inputs {
                if input.feedback_answer.is_some()
                    || input.new_goal.is_some()
                    || input.resumed_goal.is_some()
                    || input.skill_activation.is_some()
                    || input.mcp_selection.is_some()
                {
                    return Err(conflict(
                        "batch input acceptance only supports plain cross-session inputs",
                    ));
                }
                let session_id = input.session_id.clone();
                let previous_updated = state.sessions.get(&session_id).map(|s| s.updated_at_ms);
                match Self::accept_input_locked(&mut state, input, false) {
                    Ok(accepted) => {
                        if !accepted.is_duplicate() {
                            inserted.push((
                                session_id,
                                accepted.input_id().clone(),
                                previous_updated,
                            ));
                        }
                        results.push(accepted);
                    }
                    Err(error) => {
                        for (session_id, input_id, previous_updated) in inserted.into_iter().rev() {
                            state.inputs.remove(&input_id);
                            state.input_identities.remove(&input_id);
                            if let (Some(prev), Some(session)) =
                                (previous_updated, state.sessions.get_mut(&session_id))
                            {
                                session.updated_at_ms = prev;
                            }
                        }
                        return Err(error);
                    }
                }
            }
            Ok(results)
        })
    }

    pub(super) fn accept_input_locked(
        state: &mut State,
        input: NewStoredInput,
        peer_admitted: bool,
    ) -> Result<AcceptedInput, StoreError> {
        if let Some(key) = &input.idempotency_key {
            if state.command_request(&input.session_id, key).is_some() {
                return Err(conflict("message request key belongs to a session command"));
            }
            if let Some(id) = state.message_request(&input.session_id, key) {
                let existing = state.input_projection(&input.session_id, id)?;
                return state.existing_input_acceptance(existing);
            }
        }
        state.ensure_new_input_identity(
            &input.session_id,
            &input.input_id,
            None,
            &input.message.id,
        )?;
        if let Some(request) = &input.feedback_answer {
            if request.session_id != input.session_id
                || (request.mode != assistant_protocol::FeedbackMode::EndTurn
                    && !matches!(
                        input.cross_session.as_ref().map(|e| &e.binding),
                        Some(CrossSessionInputBinding::ControllerDelivery { .. })
                    ))
                || request.status != assistant_protocol::FeedbackStatus::Answered
            {
                return Err(conflict("feedback input ownership mismatch"));
            }
            super::feedback::validate_feedback_mutation(
                &state.feedback_projection(&input.session_id),
                &crate::FeedbackMutation {
                    request: request.clone(),
                    expected_status: Some(assistant_protocol::FeedbackStatus::Pending),
                },
            )?;
        }
        validate_input_message_with_channel_source(
            input.origin,
            input.goal_binding.as_ref(),
            input.cross_session.as_ref(),
            input.channel_source.as_ref(),
            &input.message,
        )
        .map_err(|_| conflict("input message origin or Goal binding is invalid"))?;
        if let Some(crate::InputChannelSource::Device(source)) = input.channel_source.as_ref() {
            let paired = state
                .devices
                .get(&source.device_id)
                .is_some_and(|device| device.lifecycle == crate::DeviceLifecycle::Paired);
            let target_is_active = state
                .sessions
                .get(&input.session_id)
                .is_some_and(|session| session.lifecycle == StoredSessionLifecycle::Active);
            if !paired || !target_is_active {
                return Err(conflict("device input source is not authorized"));
            }
        }
        validate_volatile_input_activation(state, &input)?;
        validate_volatile_mcp_selection(state, &input)?;
        if input.new_goal.is_some() && input.resumed_goal.is_some() {
            return Err(conflict("input cannot start and resume a Goal together"));
        }
        if let Some(goal) = input.new_goal.as_ref() {
            let binding = input
                .goal_binding
                .as_ref()
                .ok_or_else(|| conflict("new Goal input has no Goal binding"))?;
            let valid_origin = input.origin == InputOrigin::User
                || (input.origin == InputOrigin::Runtime
                    && input.cross_session.as_ref().is_some_and(|envelope| {
                        matches!(
                            envelope.binding,
                            CrossSessionInputBinding::ControllerDelivery { .. }
                        )
                    }));
            if !valid_origin
                || goal.session_id != input.session_id
                || goal.goal_id != binding.goal_id
                || goal.generation != binding.generation
                || goal.turn != binding.turn
                || goal.objective.source_message_id != input.message.id
                || state.goals.contains_key(&goal.session_id)
            {
                return Err(conflict("new Goal does not match its first input"));
            }
        }
        if let Some(goal) = input.resumed_goal.as_ref() {
            let binding = input
                .goal_binding
                .as_ref()
                .ok_or_else(|| conflict("resumed Goal input has no Goal binding"))?;
            let current = state
                .goals
                .get(&input.session_id)
                .ok_or_else(|| conflict("resumed Goal does not exist"))?;
            if goal.session_id != input.session_id
                || goal.goal_id != binding.goal_id
                || goal.generation != binding.generation
                || goal.turn != binding.turn
                || current.state != StoredGoalState::Paused
                || goal.state != StoredGoalState::Running
                || goal.pause_reason.is_some()
                || goal.generation
                    != current
                        .generation
                        .checked_add(1)
                        .ok_or_else(|| conflict("Goal generation is exhausted"))?
                || goal.turn
                    != current
                        .turn
                        .checked_add(1)
                        .ok_or_else(|| conflict("Goal turn is exhausted"))?
                || goal.objective != current.objective
                || goal.budget != current.budget
                || goal.consecutive_failures != current.consecutive_failures
                || goal.created_at_ms != current.created_at_ms
                || goal.updated_at_ms < current.updated_at_ms
                || goal.completed_at_ms.is_some()
                || (input.origin == InputOrigin::Runtime
                    && ((input.idempotency_key.is_some() && input.feedback_answer.is_none())
                        || input.generated_title.is_some()
                        || input.new_goal.is_some()))
            {
                return Err(conflict("resumed Goal projection is invalid"));
            }
        }
        let mut schedule_delivery = None;
        match input
            .cross_session
            .as_ref()
            .map(|envelope| &envelope.binding)
        {
            Some(
                CrossSessionInputBinding::AssistantMessage { .. }
                | CrossSessionInputBinding::AssistantPeerDeleted { .. },
            ) => {
                if !peer_admitted {
                    return Err(conflict("peer message requires atomic admission"));
                }
            }
            Some(CrossSessionInputBinding::ControllerDelivery {
                controller_session_id,
                controller_run_id,
                ..
            }) => {
                let source = state.sessions.get(controller_session_id);
                let work_owner = source.and_then(|s| s.assistant_id.as_ref());
                let work_contact = source.and_then(|s| s.contact_id.as_ref());
                let source_valid = source.is_some_and(|s| {
                    s.role == SessionRole::Controller
                        && s.lifecycle == StoredSessionLifecycle::Active
                }) && (work_owner.is_some()
                    // 助理派工可在主人确认后送达，此时派工的那一轮已结束并移入历史（v0.36.0 F05）。
                    || state.runs.get(controller_run_id).is_some_and(|r| {
                        r.session_id == *controller_session_id
                            && matches!(r.status, RunStatus::Running | RunStatus::Cancelling)
                    }));
                let target_valid = state.sessions.get(&input.session_id).is_some_and(|s| {
                    s.role == SessionRole::Standard
                        && s.lifecycle == StoredSessionLifecycle::Active
                        && s.assistant_id.as_ref() == work_owner
                        && s.contact_id.as_ref() == work_contact
                        && match work_owner {
                            Some(id) => state.assistants.get(id).is_some_and(|(a, _)| !a.deleting),
                            None => s
                                .proxy
                                .as_ref()
                                .is_some_and(|p| p.controller_session_id == *controller_session_id),
                        }
                });
                let queue_exists = work_owner.is_none()
                    && state.inputs.values().any(|i| {
                        i.session_id == input.session_id && i.state == StoredInputState::Queued
                    });
                let starts_goal = input.new_goal.is_some();
                if input.origin != InputOrigin::Runtime
                    || input.goal_binding.is_some()
                        != (starts_goal
                            || input.feedback_answer.is_some() && input.resumed_goal.is_some())
                    || input.skill_activation.is_some()
                    || (input.resumed_goal.is_some() && input.feedback_answer.is_none())
                    || input.generated_title.is_some()
                    || input.idempotency_key.is_none()
                    || !source_valid
                    || !target_valid
                    || queue_exists
                {
                    return Err(conflict("controller delivery is not currently accepted"));
                }
            }
            Some(CrossSessionInputBinding::ContactDelegation {
                contact_id,
                source_session_id,
                ..
            }) => {
                let target_owner = state
                    .sessions
                    .get(&input.session_id)
                    .filter(|s| {
                        s.role == SessionRole::Controller
                            && s.lifecycle == StoredSessionLifecycle::Active
                            && s.contact_id.is_none()
                    })
                    .and_then(|s| s.assistant_id.as_ref())
                    .filter(|id| state.assistants.get(*id).is_some_and(|(a, _)| !a.deleting));
                let source_matches = target_owner.is_some()
                    && state.sessions.get(source_session_id).is_some_and(|s| {
                        s.role == SessionRole::Controller
                            && s.assistant_id.as_ref() == target_owner
                            && s.contact_id.as_ref() == Some(contact_id)
                    });
                if !source_matches {
                    return Err(conflict("contact delegation target or source is invalid"));
                }
            }
            Some(CrossSessionInputBinding::ContactDelivery {
                contact_id,
                source_session_id,
                ..
            }) => {
                let target_owner = state
                    .sessions
                    .get(&input.session_id)
                    .filter(|s| {
                        s.role == SessionRole::Controller
                            && s.lifecycle == StoredSessionLifecycle::Active
                            && s.contact_id.as_ref() == Some(contact_id)
                    })
                    .and_then(|s| s.assistant_id.as_ref())
                    .filter(|id| state.assistants.get(*id).is_some_and(|(a, _)| !a.deleting));
                let source_matches = target_owner.is_some()
                    && state.sessions.get(source_session_id).is_some_and(|s| {
                        s.role == SessionRole::Controller
                            && s.assistant_id.as_ref() == target_owner
                            && s.contact_id.as_ref().is_none_or(|source| {
                                let is_group = |id| {
                                    state.contacts.get(id).map(|c| c.group_reception.is_some())
                                };
                                is_group(source)
                                    .zip(is_group(contact_id))
                                    .is_some_and(|(from, to)| from != to)
                            })
                    });
                if !source_matches {
                    return Err(conflict("contact delivery target or source is invalid"));
                }
            }
            Some(CrossSessionInputBinding::ContactConfirmationReceipt { .. }) => {
                let valid = state
                    .sessions
                    .get(&input.session_id)
                    .filter(|s| {
                        s.role == SessionRole::Controller
                            && s.lifecycle == StoredSessionLifecycle::Active
                    })
                    .and_then(|s| s.assistant_id.as_ref())
                    .is_some_and(|id| state.assistants.get(id).is_some_and(|(a, _)| !a.deleting));
                if !valid {
                    return Err(conflict("confirmation receipt target is unavailable"));
                }
            }
            Some(
                CrossSessionInputBinding::AssistantHostRestart
                | CrossSessionInputBinding::AssistantMatterDigest
                | CrossSessionInputBinding::WorkResultConfirmed { .. }
                | CrossSessionInputBinding::WorkSessionQuestion { .. }
                | CrossSessionInputBinding::WorkDelivery { .. },
            ) => {
                let controller = state.sessions.get(&input.session_id).filter(|s| {
                    s.role == SessionRole::Controller
                        && s.lifecycle == StoredSessionLifecycle::Active
                });
                let owner = controller
                    .and_then(|s| s.assistant_id.as_ref())
                    .filter(|id| state.assistants.get(*id).is_some_and(|(a, _)| !a.deleting));
                if owner.is_none() {
                    return Err(conflict("work notification target is unavailable"));
                }
                let controller_contact = controller.and_then(|s| s.contact_id.as_ref());
                if let Some(CrossSessionInputBinding::WorkSessionQuestion {
                    source_session_id,
                    request_id,
                }) = input.cross_session.as_ref().map(|e| &e.binding)
                {
                    let valid = state.sessions.get(source_session_id).is_some_and(|s| {
                        s.role == SessionRole::Standard
                            && s.lifecycle == StoredSessionLifecycle::Active
                            && s.assistant_id.as_ref() == owner
                            && s.contact_id.as_ref() == controller_contact
                    }) && state.feedback_projection(source_session_id).values().any(
                        |q| {
                            q.request_id == *request_id
                                && q.status == assistant_protocol::FeedbackStatus::Pending
                        },
                    );
                    if !valid {
                        return Err(conflict("work question is no longer pending"));
                    }
                }
                // 立即交付只能来自同一助理、同一接待对象下仍有效的工作会话。
                if let Some(CrossSessionInputBinding::WorkDelivery {
                    source_session_id, ..
                }) = input.cross_session.as_ref().map(|e| &e.binding)
                    && !state.sessions.get(source_session_id).is_some_and(|s| {
                        s.role == SessionRole::Standard
                            && s.lifecycle == StoredSessionLifecycle::Active
                            && s.assistant_id.as_ref() == owner
                            && s.contact_id.as_ref() == controller_contact
                    })
                {
                    return Err(conflict("work delivery source is unavailable"));
                }
                if let Some(CrossSessionInputBinding::WorkResultConfirmed {
                    source_session_id, ..
                }) = input.cross_session.as_ref().map(|e| &e.binding)
                    && !state.sessions.get(source_session_id).is_some_and(|s| {
                        s.role == SessionRole::Standard
                            && s.assistant_id.as_ref() == owner
                            && s.contact_id.as_ref() == controller_contact
                            && controller_contact.is_some()
                    })
                {
                    return Err(conflict("work result source is unavailable"));
                }
            }
            Some(CrossSessionInputBinding::SubscriptionEvents { subscription_id }) => {
                let valid = state
                    .sessions
                    .get(&input.session_id)
                    .filter(|s| {
                        s.role == SessionRole::Controller
                            && s.lifecycle == StoredSessionLifecycle::Active
                    })
                    .zip(state.subscriptions.get(subscription_id))
                    .is_some_and(|(session, held)| {
                        let subscription = &held.subscription;
                        subscription.enabled
                            && session.assistant_id.as_ref() == Some(&subscription.assistant_id)
                            && session.contact_id == subscription.contact_id
                            && state
                                .assistants
                                .get(&subscription.assistant_id)
                                .is_some_and(|(a, _)| !a.deleting)
                    });
                if !valid {
                    return Err(conflict("subscription target is unavailable"));
                }
            }
            Some(CrossSessionInputBinding::ScheduleReport { execution_id }) => {
                let eligible =
                    state
                        .schedule_executions
                        .get(execution_id)
                        .is_some_and(|execution| {
                            execution.record.settings.report_target
                                != assistant_protocol::ScheduleReportTarget::None
                                && execution.record.delivery.is_none()
                                && !matches!(
                                    execution.record.summary.status,
                                    assistant_protocol::ScheduleExecutionStatus::Running
                                        | assistant_protocol::ScheduleExecutionStatus::Skipped
                                )
                                && state
                                    .schedules
                                    .get(&execution.record.summary.schedule_id)
                                    .is_some_and(|plan| !plan.deleting)
                        });
                // 联系人的计划只投递给该联系人的接待会话。
                let contact_target =
                    state
                        .schedule_executions
                        .get(execution_id)
                        .and_then(|execution| match &execution.record.settings.report_target {
                            assistant_protocol::ScheduleReportTarget::Contact {
                                assistant_id,
                                contact_id,
                            } => Some((assistant_id.clone(), contact_id.clone())),
                            _ => None,
                        });
                if !eligible
                    || !state
                        .sessions
                        .get(&input.session_id)
                        .is_some_and(|session| {
                            session.role == SessionRole::Controller
                                && session.lifecycle == StoredSessionLifecycle::Active
                                && match &contact_target {
                                    Some((assistant, contact)) => {
                                        session.assistant_id.as_ref() == Some(assistant)
                                            && session.contact_id.as_ref() == Some(contact)
                                    }
                                    None => session.assistant_id.is_none(),
                                }
                        })
                {
                    return Err(conflict("schedule report is not eligible"));
                }
                let message_id = assistant_protocol::MessageId::new(input.message.id.as_str())
                    .map_err(|_| conflict("schedule report message identity is invalid"))?;
                schedule_delivery = Some((
                    execution_id.clone(),
                    assistant_protocol::ScheduleDelivery {
                        session_id: input.session_id.clone(),
                        message_id,
                    },
                ));
            }
            Some(CrossSessionInputBinding::ProxyReport { .. }) => {
                return Err(conflict(
                    "proxy reports must be accepted through run settlement",
                ));
            }
            None if input.origin == InputOrigin::User => {
                let removed = state
                    .inputs
                    .values()
                    .filter(|candidate| {
                        candidate.session_id == input.session_id
                            && candidate.state == StoredInputState::Queued
                            && candidate.cross_session.as_ref().is_some_and(|envelope| {
                                matches!(
                                    envelope.binding,
                                    CrossSessionInputBinding::ControllerDelivery { .. }
                                )
                            })
                    })
                    .map(|candidate| candidate.input_id.clone())
                    .collect::<std::collections::BTreeSet<_>>();
                state
                    .inputs
                    .retain(|input_id, _| !removed.contains(input_id));
                state.input_identities.retain(|id, _| !removed.contains(id));
                state.runs.retain(|_, run| !removed.contains(&run.input_id));
                state.skill_activations.retain(|_, activation| {
                    !activation
                        .input_id
                        .as_ref()
                        .is_some_and(|input_id| removed.contains(input_id))
                });
                state.mcp_input_selections.retain(|_, selection| {
                    !selection
                        .input_id
                        .as_ref()
                        .is_some_and(|input_id| removed.contains(input_id))
                });
                if let Some(session) = state.sessions.get_mut(&input.session_id) {
                    session.proxy = None;
                }
            }
            None => {}
        }
        let queue_order = if input.feedback_answer.is_some()
            || (input.origin == InputOrigin::Runtime
                && input.goal_binding.is_none()
                && input.cross_session.is_none()
                && input.channel_source.is_none())
        {
            for queued in state.inputs.values_mut().filter(|candidate| {
                candidate.session_id == input.session_id
                    && candidate.state == StoredInputState::Queued
            }) {
                queued.queue_order = queued.queue_order.saturating_add(1);
            }
            0
        } else {
            state.next_queue_order += 1;
            state.next_queue_order
        };
        let stored = StoredInput {
            agent_shell_target: input.agent_shell_target,
            queue_order,
            input_id: input.input_id.clone(),
            session_id: input.session_id.clone(),
            idempotency_key: input.idempotency_key,
            agent_variant: input.agent_variant,
            origin: input.origin,
            goal_binding: input.goal_binding,
            cross_session: input.cross_session,
            channel_source: input.channel_source,
            skill_activation: input.skill_activation.clone(),
            user_message_id: input.message.id.clone(),
            state: StoredInputState::Queued,
            queued_message: Some(input.message),
            accepted_at_ms: input.accepted_at_ms,
        };
        let session = state
            .sessions
            .get_mut(&stored.session_id)
            .ok_or_else(|| conflict("input session does not exist"))?;
        if session.lifecycle != StoredSessionLifecycle::Active {
            return Err(conflict("input session is archived"));
        }
        session.current_variant = stored.agent_variant;
        if session.title_origin == SessionTitleOrigin::Generated
            && let Some(title) = input.generated_title
        {
            session.title = title;
        }
        if let Some(goal) = input.new_goal {
            state.goals.insert(goal.session_id.clone(), goal);
        }
        if let Some(goal) = input.resumed_goal {
            state.goals.insert(goal.session_id.clone(), goal);
        }
        if let Some(request) = &input.feedback_answer {
            state.record_feedback_request(request.clone());
        }
        state
            .input_identities
            .insert(stored.input_id.clone(), InputIdentity::from_input(&stored));
        state.bind_chat_input(&stored);
        state.inputs.insert(input.input_id, stored.clone());
        if let Some(activation) = input.skill_activation {
            let previous = state
                .skill_activations
                .insert(activation.activation_id.clone(), activation);
            debug_assert!(previous.is_none(), "activation was prevalidated");
        }
        if let Some(selection) = input.mcp_selection {
            state
                .mcp_input_selections
                .insert(selection.selection_id.clone(), selection);
        }
        if let Some((execution_id, delivery)) = schedule_delivery {
            state
                .schedule_executions
                .get_mut(&execution_id)
                .expect("eligible schedule execution")
                .record
                .delivery = Some(delivery);
        }
        Ok(AcceptedInput::Control {
            input: Box::new(stored),
            run: None,
            is_duplicate: false,
        })
    }

    pub(super) fn accept_session_command(
        &self,
        command: NewStoredSessionCommand,
    ) -> StoreFuture<'_, AcceptedStoredSessionCommand> {
        Box::pin(async move {
            let mut state = self.lock()?;
            if let Some(key) = command.idempotency_key.as_ref() {
                if state.message_request(&command.session_id, key).is_some() {
                    return Err(conflict(
                        "session command request key belongs to a message input",
                    ));
                }
                if let Some(id) = state.command_request(&command.session_id, key) {
                    let existing = state.command_projection(&command.session_id, id)?;
                    if existing.command != command.command {
                        return Err(conflict(
                            "session command idempotency key was reused with different content",
                        ));
                    }
                    return Ok(AcceptedStoredSessionCommand {
                        command: existing,
                        is_duplicate: true,
                    });
                }
            }
            state.ensure_new_input_identity(
                &command.session_id,
                &command.input_id,
                None,
                &command.user_message_id,
            )?;
            let session = state
                .sessions
                .get(&command.session_id)
                .ok_or_else(|| conflict("session command target does not exist"))?;
            if session.lifecycle != StoredSessionLifecycle::Active
                || state.inputs.contains_key(&command.input_id)
                || state.session_commands.contains_key(&command.input_id)
                || state
                    .inputs
                    .values()
                    .any(|input| input.user_message_id == command.user_message_id)
                || state
                    .session_commands
                    .values()
                    .any(|existing| existing.user_message_id == command.user_message_id)
                || state.conversations.values().any(|conversation| {
                    conversation
                        .messages
                        .iter()
                        .any(|message| message_id(message) == &command.user_message_id)
                })
            {
                return Err(conflict("session command cannot be accepted"));
            }
            state.next_queue_order = state.next_queue_order.saturating_add(1);
            let stored = StoredSessionCommand {
                queue_order: state.next_queue_order,
                input_id: command.input_id.clone(),
                session_id: command.session_id,
                idempotency_key: command.idempotency_key,
                user_message_id: command.user_message_id,
                agent_variant: command.agent_variant,
                command: command.command,
                result: None,
                state: StoredSessionCommandState::Queued,
                accepted_at_ms: command.accepted_at_ms,
            };
            state
                .session_commands
                .insert(stored.input_id.clone(), stored.clone());
            state
                .sessions
                .get_mut(&stored.session_id)
                .expect("checked session")
                .updated_at_ms = stored.accepted_at_ms;
            Ok(AcceptedStoredSessionCommand {
                command: stored,
                is_duplicate: false,
            })
        })
    }

    pub(super) fn cancel_queued_input(
        &self,
        session_id: &SessionId,
        input_id: &InputId,
    ) -> StoreFuture<'_, ()> {
        let session_id = session_id.clone();
        let input_id = input_id.clone();
        Box::pin(async move {
            let mut state = self.lock()?;
            let input = state
                .inputs
                .get(&input_id)
                .ok_or_else(|| conflict("input does not exist"))?;
            if input.session_id != session_id
                || input.state != StoredInputState::Queued
                || !(input.origin == InputOrigin::User
                    || input.origin == InputOrigin::Runtime
                        && input.cross_session.is_none()
                        && input.channel_source.is_none())
                || input.goal_binding.is_some()
                || state.runs.values().any(|run| run.input_id == input_id)
            {
                return Err(conflict("input is not queued"));
            }
            state.inputs.remove(&input_id);
            state.input_identities.remove(&input_id);
            state
                .skill_activations
                .retain(|_, activation| activation.input_id.as_ref() != Some(&input_id));
            state
                .mcp_input_selections
                .retain(|_, selection| selection.input_id.as_ref() != Some(&input_id));
            Ok(())
        })
    }

    pub(super) fn prioritize_queued_input(
        &self,
        change: QueuePriorityChange,
    ) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let mut ordered = state
                .inputs
                .values()
                .filter(|input| {
                    input.session_id == change.session_id
                        && input.state == StoredInputState::Queued
                        && (input.origin == InputOrigin::User
                            || input.origin == InputOrigin::Runtime
                                && (input.cross_session.is_none() || input.cross_session.as_ref().is_some_and(|e|
                                     matches!(&e.binding, CrossSessionInputBinding::ControllerDelivery {controller_session_id,..} if state.sessions.get(controller_session_id).is_some_and(|controller| controller.assistant_id.is_some() && state.sessions.get(&change.session_id).is_some_and(|target| target.assistant_id == controller.assistant_id && target.contact_id == controller.contact_id)))))
                                && input.channel_source.is_none())
                        && input.goal_binding.is_none()
                        && !state
                            .runs
                            .values()
                            .any(|run| run.input_id == input.input_id)
                })
                .map(|input| (input.queue_order, input.input_id.clone()))
                .collect::<Vec<_>>();
            ordered.extend(
                state
                    .session_commands
                    .values()
                    .filter(|command| {
                        command.session_id == change.session_id
                            && command.state == StoredSessionCommandState::Queued
                    })
                    .map(|command| (command.queue_order, command.input_id.clone())),
            );
            ordered.sort_by_key(|(queue_order, _)| *queue_order);
            let position = ordered
                .iter()
                .position(|(_, input_id)| input_id == &change.input_id)
                .ok_or_else(|| conflict("input is not queued"))?;
            let selected = ordered.remove(position);
            ordered.insert(0, selected);
            for (queue_order, (_, input_id)) in ordered.into_iter().enumerate() {
                let queue_order = u64::try_from(queue_order)
                    .map_err(|_| conflict("queue order exceeds storage range"))?;
                if let Some(input) = state.inputs.get_mut(&input_id) {
                    input.queue_order = queue_order;
                } else if let Some(command) = state.session_commands.get_mut(&input_id) {
                    command.queue_order = queue_order;
                } else {
                    return Err(conflict("queued item disappeared"));
                }
            }
            Ok(())
        })
    }

    pub(super) fn create_run_attempt(
        &self,
        attempt: NewStoredRunAttempt,
    ) -> StoreFuture<'_, StoredRun> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let source = state
                .histories
                .get(&attempt.session_id)
                .and_then(|history| {
                    history.runs.iter().find(|run| {
                        run.run_id == attempt.source_run_id && !run.inherited && !run.partial
                    })
                })
                .cloned()
                .ok_or_else(|| conflict("source run does not exist"))?;
            if !matches!(
                source.status,
                Some(RunStatus::Failed | RunStatus::Interrupted)
            ) {
                return Err(conflict("run is not retryable"));
            }
            let input_id = source
                .input_id
                .clone()
                .ok_or_else(|| conflict("source input identity is unknown"))?;
            if state
                .runs
                .values()
                .any(|run| run.session_id == attempt.session_id && run.input_id == input_id)
            {
                return Err(conflict("input already has an unfinished attempt"));
            }
            let next = state
                .histories
                .get(&attempt.session_id)
                .into_iter()
                .flat_map(|history| &history.runs)
                .filter(|run| run.input_id.as_ref() == Some(&input_id) && !run.inherited)
                .map(|run| run.attempt)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| conflict("Run attempt is exhausted"))?;
            if next != source.attempt + 1 {
                return Err(conflict("only the latest run can be retried"));
            }
            state.ensure_new_run_identity(&attempt.session_id, &attempt.run_id)?;
            let mut input = state.input_projection(&attempt.session_id, &input_id)?;
            input.idempotency_key = None;
            let run = StoredRun {
                shell: None,
                run_id: attempt.run_id,
                session_id: attempt.session_id,
                input_id,
                attempt: next,
                status: RunStatus::Accepted,
                agent_variant: source.agent_variant,
                approval_mode: attempt.approval_mode,
                reasoning_effort: None,
                cancel_requested: false,
                error: None,
                message_ids: Vec::new(),
                message_steps: std::collections::HashMap::new(),
                created_at_ms: attempt.created_at_ms,
                started_at_ms: None,
                finished_at_ms: None,
            };
            state.inputs.insert(input.input_id.clone(), input);
            state.runs.insert(run.run_id.clone(), run.clone());
            Ok(run)
        })
    }
}
