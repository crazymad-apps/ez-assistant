//! 普通与 Goal 用户输入共享的准备、原子接受和 Session 投影。
//!
//! 本模块把 Desktop 与受信任 Channel 输入归一到同一个 Session Input 用例。规范 UserMessage、
//! Input、可选 Goal/Skill 事实先由 Store 原子接受，成功后才更新 Session 内存投影、
//! 发布观察事件并唤醒执行队列；Channel 不会因此形成第二套会话或消息存储。

use assistant_protocol::{
    IdempotencyKey, InputDelivery, SessionTitleOrigin, SubmitInputMode, SubmitInputRequest,
    SubmitInputResult,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

use super::super::{
    AssistantRuntime,
    goal::{GoalSubmissionPersistence, PreparedGoalSubmission},
};
use crate::{
    InputChannelSource, InputOrigin, NewStoredInput, RuntimeError, RuntimeResult,
    SkillActivationOwner, SkillActivationResolveError, SkillActivationTrigger, SkillName,
    StoredMcpSelection, StoredSkillActivation, SubmitSessionInputRequest, id,
    internal_boundary::{
        InternalBoundaryCoordinator, InternalBoundaryRequest, InternalBoundarySource,
    },
    run::create_user_message,
    skill::render_user_activation,
};

use super::projection::project_accepted_input;
use crate::runtime::quote::insert_quotes;

impl AssistantRuntime {
    /// 提交一条由 Host 渠道适配器识别来源的 Session 输入。
    ///
    /// Host 负责选择产品路由目标；Runtime 不把 Controller 角色写入通用输入用例。设备来源仍在
    /// 可靠接受前复核 paired 身份，并把客户端输入身份映射到既有幂等键。
    ///
    /// # Errors
    ///
    /// 来源授权已失效，或统一输入接受链失败时返回错误。
    pub async fn submit_session_input(
        &self,
        request: SubmitSessionInputRequest,
    ) -> RuntimeResult<SubmitInputResult> {
        let mut input = request.input;
        if let InputChannelSource::Device(source) = &request.source {
            if self.paired_device(&source.device_id)?.is_none() {
                return Err(RuntimeError::InvalidRequest {
                    reason: "device source is not authorized",
                });
            }
            if input.delivery == InputDelivery::Intervention
                || input.mode != SubmitInputMode::Normal
                || !input.attachment_ids.is_empty()
                || !input.quotes.is_empty()
                || input.skill_name.is_some()
                || input.mcp_server_key.is_some()
            {
                return Err(RuntimeError::InvalidRequest {
                    reason: "device input contains unsupported product intent",
                });
            }
            input.idempotency_key = Some(device_input_idempotency_key(source)?);
        }
        if input.delivery == InputDelivery::Intervention {
            return self.submit_intervention(input, request.source).await;
        }
        self.accept_session_input(input, request.source, None, None)
            .await
            .map(|(result, _)| result)
    }

    /// 单元测试使用的 Desktop 输入便利入口；产品 Host 只调用统一 Session 输入用例。
    #[cfg(test)]
    pub(crate) async fn submit_input(
        &self,
        request: SubmitInputRequest,
    ) -> RuntimeResult<SubmitInputResult> {
        self.submit_session_input(SubmitSessionInputRequest {
            input: request,
            source: InputChannelSource::desktop_text(),
        })
        .await
    }

    async fn duplicate_input_result(
        &self,
        session: &crate::session::SessionController,
        accepted: &crate::AcceptedInput,
        agent_shell_target: Option<assistant_protocol::ShellKind>,
    ) -> RuntimeResult<(SubmitInputResult, bool)> {
        let original = match accepted {
            crate::AcceptedInput::Control { input, .. } => input.agent_shell_target,
            crate::AcceptedInput::Historical { input, .. } => input.agent_shell_target,
        };
        if original != agent_shell_target {
            return Err(RuntimeError::InvalidRequest {
                reason: "input idempotency key was reused with a different shell target",
            });
        }
        Ok((
            SubmitInputResult {
                user_message: None,
                generation: None,
                not_executed: None,
                input_id: accepted.input_id().clone(),
                run: self.project_accepted_run(session, accepted).await?,
            },
            true,
        ))
    }

    /// 完成一次 Session Input 的可靠接受与内存投影。
    ///
    /// 调用期间持有 Runtime 操作/模型绑定读 gate 和目标 Session mutation gate，保证配置绑定与
    /// 同 Session 写入顺序稳定；短期 Session 状态锁不会跨越 Store `await`。Store 成功前不修改
    /// Session 投影、不发布事件、不唤醒队列。可靠事实已经提交但后续投影失败时不回滚 Store，
    /// 调用返回错误，后续可从 Store 权威事实恢复。
    pub(in crate::runtime) async fn accept_session_input(
        &self,
        request: SubmitInputRequest,
        channel_source: InputChannelSource,
        agent_shell_target: Option<assistant_protocol::ShellKind>,
        feedback_reply: Option<assistant_protocol::AnswerFeedbackRequest>,
    ) -> RuntimeResult<(SubmitInputResult, bool)> {
        let _operation = self.operation_gate.read().await;
        let _binding = self.model_binding_gate.read().await;
        self.ensure_running()?;
        validate_input_body(&request)?;
        let session = self.session_loader.prepare(&request.session_id).await?;
        let _mutation = session.mutation().await;
        self.accept_input_locked(
            &session,
            request,
            channel_source,
            agent_shell_target,
            feedback_reply,
        )
        .await
    }

    /// 群来信排队进入接待会话，不打断正在回答的上一位。
    pub(in crate::runtime) async fn submit_chat_queued(
        &self,
        request: SubmitInputRequest,
        source: InputChannelSource,
    ) -> RuntimeResult<SubmitInputResult> {
        let _operation = self.operation_gate.read().await;
        let _binding = self.model_binding_gate.read().await;
        self.ensure_running()?;
        validate_input_body(&request)?;
        let session = self
            .session_loader
            .prepare_scoped(&request.session_id, true)
            .await?;
        let _mutation = session.mutation().await;
        // 接待会话没有可供用户恢复队列的界面，新来信到达即继续处理此前留下的队列。
        session.lock_state()?.resume_required = false;
        self.accept_input_locked(&session, request, source, None, None)
            .await
            .map(|(result, _)| result)
    }

    /// 接纳及投影共用路径。调用方持有操作、模型绑定与 Session mutation gate。
    /// 介入会在释放 mutation 前继续调整同一 Input 的持久顺序；重复接纳只读取原结果。
    pub(super) async fn accept_input_locked(
        &self,
        session: &std::sync::Arc<crate::session::SessionController>,
        mut request: SubmitInputRequest,
        channel_source: InputChannelSource,
        agent_shell_target: Option<assistant_protocol::ShellKind>,
        feedback_reply: Option<assistant_protocol::AnswerFeedbackRequest>,
    ) -> RuntimeResult<(SubmitInputResult, bool)> {
        session.ensure_active()?;
        let feedback_answer = if let Some(reply) = feedback_reply.as_ref() {
            let mut feedback = session
                .lock_state()?
                .feedback
                .get(&reply.request_id)
                .cloned()
                .ok_or_else(|| crate::feedback::invalid("问题已失效"))?;
            crate::feedback::validate_answers(&feedback, &reply.answers)?;
            if feedback.mode != assistant_protocol::FeedbackMode::EndTurn
                || session.lock_state()?.active_run.is_some()
            {
                return Err(crate::feedback::invalid("问题暂时不能回复，请稍后重试"));
            }
            if feedback.status != assistant_protocol::FeedbackStatus::Pending
                && !(feedback.status == assistant_protocol::FeedbackStatus::Answered
                    && feedback.answers.as_ref() == Some(&reply.answers))
            {
                return Err(crate::feedback::invalid("问题已处理或失效"));
            }
            request.message = crate::feedback::answer_message(&feedback, &reply.answers);
            feedback.status = assistant_protocol::FeedbackStatus::Answered;
            feedback.answers = Some(reply.answers.clone());
            Some(feedback)
        } else {
            if request.delivery != InputDelivery::Intervention
                && session
                    .lock_state()?
                    .feedback
                    .values()
                    .any(|r| r.status == assistant_protocol::FeedbackStatus::Pending)
            {
                return Err(crate::feedback::invalid(
                    "请回复当前问题，或取消等待后发送新指令",
                ));
            }
            None
        };

        if let Some(key) = &request.idempotency_key
            && let Some(accepted) = self.find_message_acceptance(session, key).await?
        {
            return self
                .duplicate_input_result(session, &accepted, agent_shell_target)
                .await;
        }
        session.ensure_not_compacting()?;
        session.ensure_healthy()?;
        if agent_shell_target.is_some() {
            request.variant = session.lock_state()?.current_variant;
        }
        let quotes = self
            .normalize_quotes(&request.session_id, &request.quotes)
            .await?;
        let selected_skill = request
            .skill_name
            .as_ref()
            .map(|name| SkillName::parse(name.clone()).map_err(|_| RuntimeError::SkillNameInvalid))
            .transpose()?;
        let selected_mcp = request
            .mcp_server_key
            .as_ref()
            .map(|server_key| {
                let server = self
                    .mcp_service
                    .registry
                    .catalog_server(server_key)?
                    .ok_or(RuntimeError::McpServerUnavailable)?;
                let visible = server.tools.iter().any(|tool| {
                    self.permission_coordinator
                        .mcp_tool_is_explicitly_denied(
                            &session.permission_scopes(),
                            request.variant,
                            server_key,
                            &tool.name,
                        )
                        .is_ok_and(|denied| !denied)
                });
                if !visible {
                    return Err(RuntimeError::McpServerUnavailable);
                }
                Ok((server_key.clone(), server.display_name))
            })
            .transpose()?;
        let goal_submission = self.goal_submission(session.as_ref(), request.mode).await?;
        let generated_title = automatic_session_title(&request.message);
        let files = self.resolve_file_references(&request.session_id, &request.attachment_ids)?;
        let mut message = create_user_message(request.message, files, request.variant)?;
        let input_id =
            crate::runtime::allocate_new_input(self.store.as_ref(), session, &mut message.id)
                .await?;
        insert_quotes(&mut message, &quotes)?;
        // 结构化 channel_source 才是授权和回复路由事实；此 InternalContext 只提示模型本轮交互形态。
        if let Some(text) = channel_input_context(&channel_source) {
            InternalBoundaryCoordinator::insert_before(
                &mut message,
                InternalBoundarySource::AgentVariant,
                InternalBoundaryRequest {
                    source: InternalBoundarySource::ChannelInput,
                    text,
                },
            )?;
        }
        let should_generate_title = {
            let state = session.lock_state()?;
            state.title_origin == SessionTitleOrigin::Generated
                && state.inputs.is_empty()
                && state.message_count == 0
        };
        let accepted_at_ms = super::super::now_ms()?;
        let mut prepared_goal = goal_submission.prepare(&mut message, accepted_at_ms)?;
        // 介入使用普通队列的优先操作。已绑定 Goal 的新输入由原 Goal 队列接纳。
        if request.delivery == InputDelivery::Intervention && prepared_goal.is_some() {
            return Err(RuntimeError::QueueConflict);
        }
        if let Some(goal) = prepared_goal.as_mut()
            && let Some((server_key, _)) = selected_mcp.as_ref()
        {
            goal.control.mcp_server_key = Some(server_key.clone());
        }
        let mcp_selection = selected_mcp
            .map(|(server_key, display_name)| {
                Ok(StoredMcpSelection {
                    selection_id: id::generate("mcp-selection").map_err(|_| {
                        RuntimeError::InternalStateUnavailable {
                            component: "MCP selection id random source",
                        }
                    })?,
                    session_id: session.id().clone(),
                    input_id: Some(input_id.clone()),
                    message_id: message.id.clone(),
                    server_key,
                    display_name,
                    created_at_ms: accepted_at_ms,
                })
            })
            .transpose()?;
        let skill_catalog = self.current_skill_catalog(session).await?;
        let skill_activation = selected_skill
            .as_ref()
            .map(|name| {
                let definition =
                    skill_catalog
                        .user_definition(name)
                        .map_err(|error| match error {
                            SkillActivationResolveError::CatalogUnavailable => {
                                RuntimeError::SkillCatalogUnavailable {
                                    session_id: session.id().clone(),
                                }
                            }
                            SkillActivationResolveError::NotFound => RuntimeError::SkillNotFound {
                                session_id: session.id().clone(),
                            },
                            SkillActivationResolveError::NotUserInvocable => {
                                RuntimeError::SkillNotUserInvocable {
                                    session_id: session.id().clone(),
                                }
                            }
                        })?;
                InternalBoundaryCoordinator::append(
                    &mut message,
                    InternalBoundaryRequest {
                        source: InternalBoundarySource::SkillActivation,
                        text: render_user_activation(&skill_catalog.revision, definition),
                    },
                )?;
                Ok(StoredSkillActivation {
                    activation_id: id::generate("skill-activation").map_err(|_| {
                        RuntimeError::InternalStateUnavailable {
                            component: "skill activation id random source",
                        }
                    })?,
                    session_id: session.id().clone(),
                    owner: SkillActivationOwner::Session(session.id().clone()),
                    run_id: None,
                    input_id: Some(input_id.clone()),
                    message_id: message.id.clone(),
                    name: definition.name.clone(),
                    catalog_revision: skill_catalog.revision.clone(),
                    definition_digest: definition.definition_digest.clone(),
                    trigger: SkillActivationTrigger::User,
                    created_at_ms: accepted_at_ms,
                })
            })
            .transpose()?;
        let goal_binding = prepared_goal.as_ref().map(|goal| goal.binding.clone());
        let new_goal = prepared_goal
            .as_ref()
            .filter(|goal| matches!(goal.persistence, GoalSubmissionPersistence::Start))
            .map(|goal| goal.control.to_stored(session.id().clone()));
        let resumed_goal = prepared_goal
            .as_ref()
            .filter(|goal| matches!(goal.persistence, GoalSubmissionPersistence::Resume))
            .map(|goal| goal.control.to_stored(session.id().clone()));
        let generated_title = should_generate_title.then_some(generated_title);
        let was_proxied = session.lock_state()?.proxy.is_some();
        // Store 在一个业务操作中提交正文、Input，以及可选 Goal/Skill/标题事实；
        // 对普通用户输入，它还会原子解除 proxy 并移除尚未领取的 ControllerDelivery。
        let accepted = self
            .store
            .accept_input(NewStoredInput {
                feedback_answer: feedback_answer.clone(),
                agent_shell_target,
                input_id: input_id.clone(),
                session_id: session.id().clone(),
                idempotency_key: request.idempotency_key,
                agent_variant: request.variant,
                origin: InputOrigin::User,
                goal_binding: goal_binding.clone(),
                cross_session: None,
                channel_source: Some(channel_source),
                skill_activation: skill_activation.clone(),
                mcp_selection: mcp_selection.clone(),
                message,
                new_goal,
                resumed_goal,
                generated_title: generated_title.clone(),
                accepted_at_ms,
            })
            .await
            .map_err(|source| RuntimeError::from_store("accept input", source))?;
        if accepted.session_id() != session.id() {
            return Err(RuntimeError::InternalStateUnavailable {
                component: "accepted input owner",
            });
        }
        if accepted.is_duplicate() {
            return self
                .duplicate_input_result(session, &accepted, agent_shell_target)
                .await;
        }
        if let Some(feedback) = feedback_answer {
            let mut state = session.lock_state()?;
            state
                .feedback
                .insert(feedback.request_id.clone(), feedback.clone());
            state.resume_required = false;
            drop(state);
            self.publish(assistant_protocol::RuntimeEvent::FeedbackChanged { request: feedback });
        }
        let goal_snapshot = prepared_goal
            .as_ref()
            .map(|prepared| super::super::product::project_goal(&prepared.control))
            .transpose()?;
        // 到这里可靠事实已经完成；以下只把 Store 返回结果及其伴随效果镜像到当前 Session 投影。
        let (projection, queue_revision) =
            {
                let mut state = session.lock_state()?;
                // accept_input 已在 Store 内完成相同删除，这里不能保留一份与持久事实不一致的旧队列。
                let removed_deliveries =
                    state
                        .inputs
                        .values()
                        .filter(|candidate| {
                            candidate.stored.state == crate::StoredInputState::Queued
                        && candidate.stored.cross_session.as_ref().is_some_and(|envelope| {
                            matches!(
                                envelope.binding,
                                crate::CrossSessionInputBinding::ControllerDelivery { .. }
                            )
                        })
                        })
                        .map(|candidate| candidate.stored.input_id.clone())
                        .collect::<std::collections::BTreeSet<_>>();
                if was_proxied {
                    state.proxy = None;
                }
                if !removed_deliveries.is_empty() {
                    state
                        .queue_item_ids
                        .retain(|input_id| !removed_deliveries.contains(input_id));
                    state
                        .inputs
                        .retain(|input_id, _| !removed_deliveries.contains(input_id));
                    state
                        .runs
                        .retain(|_, run| !removed_deliveries.contains(run.input_id()));
                }
                if let Some(title) = generated_title {
                    state.title = title;
                }
                let crate::AcceptedInput::Control { input, .. } = &accepted else {
                    return Err(RuntimeError::InternalStateUnavailable {
                        component: "new input execution control",
                    });
                };
                let changes_session_queue = input.goal_binding.is_none();
                if let Some(PreparedGoalSubmission { control, .. }) = prepared_goal {
                    state.goal = Some(control);
                }
                state.queue_paused_by_user = false;
                let projection = project_accepted_input(&mut state, accepted, mcp_selection)?;
                if feedback_reply.is_some() && changes_session_queue {
                    state.queue_item_ids.retain(|id| id != &projection.input_id);
                    state.queue_item_ids.push_front(projection.input_id.clone());
                }
                if !changes_session_queue && !removed_deliveries.is_empty() {
                    state.queue_revision = state.queue_revision.saturating_add(1);
                }
                let queue_revision = (changes_session_queue || !removed_deliveries.is_empty())
                    .then_some(state.queue_revision);
                (projection, queue_revision)
            };
        if let Some(goal) = goal_snapshot {
            self.publish(assistant_protocol::RuntimeEvent::GoalChanged {
                session_id: session.id().clone(),
                goal_id: goal.goal_id,
                generation: goal.generation,
            });
        }
        if was_proxied {
            self.publish(assistant_protocol::RuntimeEvent::SessionChanged {
                session_id: session.id().clone(),
            });
        }
        if let Some(revision) = queue_revision {
            self.publish(assistant_protocol::RuntimeEvent::QueueChanged {
                session_id: session.id().clone(),
                revision,
            });
        }
        self.wake_queue(session.clone())?;
        Ok((
            SubmitInputResult {
                user_message: None,
                generation: None,
                not_executed: None,
                input_id: projection.input_id,
                run: None,
            },
            false,
        ))
    }
}

pub(super) fn validate_input_body(request: &SubmitInputRequest) -> RuntimeResult<()> {
    if request.message.trim().is_empty()
        && request.attachment_ids.is_empty()
        && request.quotes.is_empty()
    {
        return Err(RuntimeError::InvalidRequest {
            reason: "input must contain text, attachments, or quotes",
        });
    }
    Ok(())
}

/// 将设备侧输入身份收敛到 Runtime 既有幂等键空间。
///
/// 命名空间版本、稳定 Device ID 与设备内 `client_input_id` 一起参与摘要，因此不同设备可以安全
/// 复用自己的编号；幂等索引不直接采用外部字符串，也不会把设备编号误当成 Runtime Message ID。
fn device_input_idempotency_key(
    source: &crate::DeviceInputSource,
) -> RuntimeResult<IdempotencyKey> {
    if source.client_input_id.trim().is_empty() || source.client_input_id.len() > 256 {
        return Err(RuntimeError::InvalidRequest {
            reason: "device client input id is invalid",
        });
    }
    let mut digest = Sha256::new();
    digest.update(b"device-input-v1\0");
    digest.update(source.device_id.as_str().as_bytes());
    digest.update(b"\0");
    digest.update(source.client_input_id.as_bytes());
    IdempotencyKey::new(format!(
        "channel:device:{}",
        URL_SAFE_NO_PAD.encode(digest.finalize())
    ))
    .map_err(|_| RuntimeError::InternalStateUnavailable {
        component: "device input idempotency key",
    })
}

/// 生成仅供模型理解本轮渠道语义的内部上下文。
///
/// 设备身份、模态和输出偏好的权威事实仍是 `InputChannelSource`；此文本不参与授权、幂等或投递
/// 解析。Desktop 输入返回 `None`，保持既有模型上下文完全不变。
fn channel_input_context(source: &InputChannelSource) -> Option<String> {
    let InputChannelSource::Device(source) = source else {
        return None;
    };
    let modality = match source.modality {
        crate::InputModality::Text => "text",
        crate::InputModality::SpeechTranscript => "speech_transcript",
    };
    let (reply_preference, reply_instruction) = match source.requested_output {
        crate::OutputPreference::Text => (
            "text",
            "Respond normally in text. Do not call the speak tool solely for channel delivery.",
        ),
        crate::OutputPreference::Audio => (
            "audio",
            "Call the speak tool with a concise, natural spoken reply for this turn before final completion.",
        ),
        crate::OutputPreference::TextAndAudio => (
            "text_and_audio",
            "Call the speak tool with a concise, natural spoken reply for this turn before final completion.",
        ),
    };
    Some(format!(
        "<channel_input>\nsource: intelligent_terminal\ninput_modality: {modality}\nreply_preference: {reply_preference}\nreply_instruction: {reply_instruction}\n</channel_input>"
    ))
}

pub(in crate::runtime) fn automatic_session_title(message: &str) -> String {
    let line = message
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("New Session");
    line.chars()
        .take(AssistantRuntime::MAX_SESSION_TITLE_CHARS)
        .collect()
}
