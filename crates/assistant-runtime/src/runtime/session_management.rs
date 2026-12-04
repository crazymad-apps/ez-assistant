//! Session 生命周期、模型切换、Run 列表与破坏性历史重新输入。

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use agent_types::{ConversationMessage, ConversationSnapshot, ToolResultPart, UserPart};
use assistant_protocol::{
    ArchiveSessionRequest, ArchiveSessionResult, ClearSessionRequest, ClearSessionResult,
    DeleteConfirmationToken, DeleteSessionRequest, DeleteSessionResult, ForkSessionRequest,
    ForkSessionResult, ListRunsRequest, ListRunsResult, PrepareDeleteSessionRequest,
    PrepareDeleteSessionResult, ReasoningEffortKey as ProtocolEffort, RenameSessionRequest,
    RenameSessionResult, RestoreSessionRequest, RestoreSessionResult, SessionLifecycle,
    SessionTitleOrigin, SetMessageFeedbackRequest, SetMessageFeedbackResult,
    SetSessionApprovalModeRequest, SetSessionApprovalModeResult, SetSessionModelRequest,
    SetSessionModelResult, SetSessionPinnedRequest, SetSessionPinnedResult,
    SetSessionReasoningEffortRequest, SetSessionReasoningEffortResult, SetSessionVariantRequest,
    SetSessionVariantResult,
};

use super::{AssistantRuntime, now_ms};
use crate::{
    ApprovalModeChange, ArchiveChange, ForkSessionEnvironmentFactoryRequest,
    ForkedAttachmentReference, MessageFeedbackChange, ModelChange, NewStoredSession,
    ReasoningEffortChange, RuntimeError, RuntimeResult, SessionDeletion,
    SessionEnvironmentFactoryRequest, SessionFork, SessionHistoryClear, SessionPinnedChange,
    SessionTitleChange, StoreErrorKind, VariantChange, WorkspaceEnvironmentSource,
};

impl AssistantRuntime {
    pub(crate) const MAX_SESSION_TITLE_CHARS: usize = 80;
    const DELETE_CONFIRMATION_TTL_MS: i64 = 60_000;

    /// 从可靠 Assistant Message 及其完整工具结果闭包创建独立 Session。
    pub async fn fork_session(
        &self,
        request: ForkSessionRequest,
    ) -> RuntimeResult<ForkSessionResult> {
        let _operation = self.operation_gate.write().await;
        self.ensure_running()?;
        let source = self.session(&request.session_id).await?;
        source.ensure_standard_role()?;
        source
            .ensure_conversation_loaded(self.store.as_ref())
            .await?;
        let _mutation = source.mutation().await;
        let (
            source_generation,
            title,
            model_selection,
            reasoning_effort,
            current_variant,
            approval_mode,
            work_plan,
            source_goal,
            source_skill_activations,
            source_mcp_selections,
            source_commands,
            agent_shell_kind,
            agent_shell_environment,
        ) = {
            let state = source.lock_state()?;
            (
                state.body_generation,
                state.title.clone(),
                state.model_selection.clone(),
                state.reasoning_effort,
                state.current_variant,
                state.approval_mode,
                state.work_plan.as_ref().map(|plan| crate::StoredWorkPlan {
                    session_id: request.session_id.clone(),
                    revision: plan.revision,
                    objective: plan.objective.clone(),
                    items: plan
                        .items
                        .iter()
                        .map(crate::StoredWorkPlanItem::from)
                        .collect(),
                    last_operation_id: "fork-source-snapshot".to_owned(),
                    updated_at_ms: plan.updated_at_ms,
                }),
                state.goal.clone(),
                state.skill_activations.clone(),
                state.mcp_selections.clone(),
                state.commands.values().cloned().collect::<Vec<_>>(),
                state.agent_shell_kind,
                state.agent_shell_environment.clone(),
            )
        };
        if source_generation != request.expected_generation {
            return Err(RuntimeError::SnapshotStale);
        }
        let current = self
            .store
            .load_conversation(&request.session_id)
            .await
            .map_err(|source| RuntimeError::from_store("load fork conversation", source))?;
        let target_index = current
            .messages
            .iter()
            .position(|message| {
                matches!(message, ConversationMessage::Assistant(assistant)
                    if assistant.id.as_str() == request.fork_point.as_str())
            })
            .ok_or(RuntimeError::InvalidRequest {
                reason: "fork point is not an assistant message in this session",
            })?;
        let mut end = target_index + 1;
        while matches!(
            current.messages.get(end),
            Some(ConversationMessage::Tool(_))
        ) {
            end += 1;
        }
        let mut conversation = ConversationSnapshot::new(current.messages[..end].to_vec());
        crate::normalize_context_usage_adjustments(&mut conversation);
        // Fork 不复制 Run；把切换结果保存为不可变展示上下文，仍由独立 Session 绑定控制执行。
        let projection = self.projection_context(&source, &[]).await?;
        let history = self
            .store
            .load_conversation_history(assistant_protocol::ConversationOwner::MainSession {
                session_id: request.session_id.clone(),
            })
            .await
            .map_err(|source| RuntimeError::from_store("load fork history", source))?;
        if history.generation != source_generation {
            return Err(RuntimeError::SnapshotStale);
        }
        let results = super::product::project_conversation_with_history(
            &conversation,
            Some(&history.facts),
            &projection,
        )?;
        for item in results {
            if let assistant_protocol::ConversationItem::ShellSwitchResult {
                message_id,
                shell,
                success,
                error,
                ..
            } = item
            {
                for message in &mut conversation.messages {
                    if let ConversationMessage::User(user) = message
                        && user.id.as_str() == message_id.as_str()
                    {
                        crate::shell::InheritedShellSwitchResult {
                            shell,
                            success,
                            error: error.clone(),
                        }
                        .append_to(user)?;
                    }
                }
            }
        }
        conversation
            .validate_tool_exchange_pairs()
            .map_err(|_| RuntimeError::InvalidRequest {
                reason: "fork point would split a tool exchange",
            })?;
        let fork_message_ids = conversation
            .messages
            .iter()
            .map(|message| conversation_message_id(message).as_str().to_owned())
            .collect::<BTreeSet<_>>();

        let session_id = {
            let sessions =
                self.sessions
                    .read()
                    .map_err(|_| RuntimeError::InternalStateUnavailable {
                        component: "session registry",
                    })?;
            crate::session::allocate_session_id(&sessions)?
        };
        let prepared = self
            .session_environment_factory
            .create_fork_environment(ForkSessionEnvironmentFactoryRequest {
                session_id: &session_id,
                source_system_prompt: &source.current_system_prompt()?,
                source_environment: source.environment(),
            })
            .map_err(|source| RuntimeError::SessionEnvironmentBuildFailed { source })?;

        let attachments_by_path = self
            .attachments
            .read()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "attachment registry",
            })?
            .values()
            .filter(|attachment| attachment.session_id == request.session_id)
            .flat_map(|attachment| {
                std::iter::once(attachment.agent_readable_path.clone())
                    .chain(self.store.historical_attachment_path(attachment))
                    .map(|path| (path, attachment.attachment_id.clone()))
                    .collect::<Vec<_>>()
            })
            .collect::<BTreeMap<_, _>>();
        let mut used_attachment_ids = BTreeSet::new();
        for message in &conversation.messages {
            let ConversationMessage::User(user) = message else {
                continue;
            };
            for part in &user.parts {
                let UserPart::FileReferences(references) = part else {
                    continue;
                };
                for file in &references.files {
                    let attachment_id = attachments_by_path.get(&file.readable_path).ok_or(
                        RuntimeError::InvalidRequest {
                            reason: "fork history references an unavailable attachment",
                        },
                    )?;
                    used_attachment_ids.insert(attachment_id.clone());
                }
            }
        }
        let mut attachments = Vec::with_capacity(used_attachment_ids.len());
        // child 正文只为确定受管附件的新身份读取；Store 仍在原 Fork 提交内
        // 独立核对正文和资源。缺失正文不阻断可靠父前缀，其不可用状态由 Store 冻结。
        for child in history.facts.fork_child_tasks(&conversation) {
            if child.body_unavailable {
                continue;
            }
            let Ok(body) = self
                .store
                .load_child_conversation(&request.session_id, &child.child_task_id)
                .await
            else {
                continue;
            };
            for message in &body.messages {
                let ConversationMessage::User(user) = message else {
                    continue;
                };
                for part in &user.parts {
                    let UserPart::FileReferences(references) = part else {
                        continue;
                    };
                    for file in &references.files {
                        if let Some(id) = attachments_by_path.get(&file.readable_path) {
                            used_attachment_ids.insert(id.clone());
                        }
                    }
                }
            }
        }
        let mut allocated_attachment_ids = BTreeSet::new();
        for source_attachment_id in used_attachment_ids {
            let attachment_id = self.allocate_attachment_id()?;
            if !allocated_attachment_ids.insert(attachment_id.clone()) {
                return Err(RuntimeError::InternalStateUnavailable {
                    component: "fork attachment id collision",
                });
            }
            attachments.push(ForkedAttachmentReference {
                source_attachment_id,
                attachment_id,
            });
        }
        let tool_images = conversation
            .messages
            .iter()
            .filter_map(|message| {
                let ConversationMessage::Tool(message) = message else {
                    return None;
                };
                Some(message.result.content.as_parts())
            })
            .flatten()
            .filter_map(|part| {
                let ToolResultPart::Image { image } = part else {
                    return None;
                };
                Some(image.clone())
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let created_at_ms = now_ms()?;
        let skill_activations = source_skill_activations
            .into_iter()
            .filter(|activation| fork_message_ids.contains(activation.message_id.as_str()))
            .map(|activation| {
                Ok(crate::StoredSkillActivation {
                    activation_id: crate::id::generate("skill-activation").map_err(|_| {
                        RuntimeError::InternalStateUnavailable {
                            component: "fork skill activation id random source",
                        }
                    })?,
                    session_id: session_id.clone(),
                    owner: crate::SkillActivationOwner::Session(session_id.clone()),
                    run_id: None,
                    input_id: None,
                    message_id: activation.message_id,
                    name: activation.name,
                    catalog_revision: activation.catalog_revision,
                    definition_digest: activation.definition_digest,
                    trigger: activation.trigger,
                    created_at_ms: activation.created_at_ms,
                })
            })
            .collect::<RuntimeResult<Vec<_>>>()?;
        let mcp_selections = source_mcp_selections
            .into_iter()
            .filter(|selection| fork_message_ids.contains(selection.message_id.as_str()))
            .map(|selection| {
                Ok(crate::StoredMcpSelection {
                    selection_id: crate::id::generate("mcp-selection").map_err(|_| {
                        RuntimeError::InternalStateUnavailable {
                            component: "fork MCP selection id random source",
                        }
                    })?,
                    session_id: session_id.clone(),
                    input_id: None,
                    message_id: selection.message_id,
                    server_key: selection.server_key,
                    display_name: selection.display_name,
                    created_at_ms: selection.created_at_ms,
                })
            })
            .collect::<RuntimeResult<Vec<_>>>()?;
        let mut session_commands = Vec::new();
        let mut command_message_ids = BTreeSet::new();
        let mut command_input_ids = BTreeSet::new();
        for source_command in source_commands.into_iter().filter(|command| {
            command.state == crate::StoredSessionCommandState::Committed
                && fork_message_ids.contains(command.user_message_id.as_str())
        }) {
            let message_id = agent_types::MessageId::new(crate::id::generate_unique("m", |id| {
                fork_message_ids.contains(id) || command_message_ids.contains(id)
            })?)
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "fork command message id",
            })?;
            command_message_ids.insert(message_id.as_str().to_owned());
            for message in &mut conversation.messages {
                if let ConversationMessage::User(user) = message
                    && user.id == source_command.user_message_id
                {
                    user.id = message_id.clone();
                }
            }
            let input_id =
                assistant_protocol::InputId::new(crate::id::generate_unique("i", |id| {
                    command_input_ids.contains(id)
                        || history
                            .facts
                            .inputs
                            .iter()
                            .any(|input| input.input_id.as_str() == id)
                        || history
                            .facts
                            .commands
                            .iter()
                            .any(|command| command.input_id.as_str() == id)
                })?)
                .map_err(|_| RuntimeError::InternalStateUnavailable {
                    component: "fork session command id",
                })?;
            command_input_ids.insert(input_id.as_str().to_owned());
            session_commands.push(crate::ForkedSessionCommand {
                source_input_id: source_command.input_id.clone(),
                command: crate::StoredSessionCommand {
                    input_id,
                    session_id: session_id.clone(),
                    idempotency_key: None,
                    user_message_id: message_id,
                    ..source_command
                },
            });
        }
        let forked_goal = source_goal
            .filter(|goal| {
                conversation.messages.iter().any(|message| {
                    matches!(message, ConversationMessage::User(user)
                        if user.id == goal.objective.source_message_id)
                })
            })
            .map(|goal| {
                Ok(goal
                    .forked(crate::goal::allocate_goal_id()?, created_at_ms)
                    .to_stored(session_id.clone()))
            })
            .transpose()?;
        let stored = self
            .store
            .fork_session(SessionFork {
                source_session_id: request.session_id,
                source_generation,
                session: NewStoredSession {
                    assistant: None,
                    work_owner: None,
                    contact_id: None,
                    custom_agent: source.custom_agent().cloned(),
                    agent_shell_kind,
                    agent_shell_environment,
                    session_id: session_id.clone(),
                    title: fork_title(&title),
                    title_origin: SessionTitleOrigin::Generated,
                    model_selection,
                    reasoning_effort,
                    system_prompt: prepared.system_prompt,

                    environment: prepared.environment,
                    current_variant,
                    approval_mode,
                    role: crate::SessionRole::Standard,
                    materialization_key: None,
                    automatic_title_pending: super::automatic_title_enabled_by_default(),
                    created_at_ms,
                },
                conversation,
                attachments,
                tool_images,
                skill_activations,
                mcp_selections,
                session_commands,
                work_plan,
                goal: forked_goal,
            })
            .await
            .map_err(|source| RuntimeError::from_store("fork session", source))?;
        self.permission_coordinator
            .register_scope(crate::PermissionFileScope::Session(session_id.clone()))
            .await?;
        let work_plan = stored
            .work_plan
            .map(crate::work_plan::WorkPlan::try_from)
            .transpose()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "forked work plan",
            })?;
        let goal = stored
            .goal
            .map(crate::goal::GoalControl::try_from)
            .transpose()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "forked Goal",
            })?;
        let controller = std::sync::Arc::new(crate::session::SessionController::recovered(
            stored.session,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            stored.session_commands,
            stored.mcp_selections,
            work_plan,
            goal,
            stored.skill_activations,
        ));
        self.sessions
            .write()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "session registry",
            })?
            .insert(session_id.clone(), controller.clone());
        let mut attachment_registry =
            self.attachments
                .write()
                .map_err(|_| RuntimeError::InternalStateUnavailable {
                    component: "attachment registry",
                })?;
        for attachment in stored.attachments {
            attachment_registry.insert(attachment.attachment_id.clone(), attachment);
        }
        drop(attachment_registry);
        let summary = controller.summary()?;
        self.publish(assistant_protocol::RuntimeEvent::SessionCreated {
            session: summary.clone(),
        });
        self.publish(assistant_protocol::RuntimeEvent::ConversationCommitted {
            owner: assistant_protocol::ConversationOwner::MainSession {
                session_id: session_id.clone(),
            },
            generation: 1,
        });
        Ok(ForkSessionResult { session: summary })
    }

    /// 返回当前精确影响并签发仅可使用一次的短期确认 token。
    pub async fn prepare_delete_session(
        &self,
        request: PrepareDeleteSessionRequest,
    ) -> RuntimeResult<PrepareDeleteSessionResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let session = self.prepared_session(&request.session_id).await?;
        let _mutation = session.mutation().await;
        session.ensure_standard_role()?;
        session.ensure_idle()?;
        if self.background_runs.has_session(&request.session_id)
            || self
                .child_tasks
                .active_count_for_session(&request.session_id)?
                != 0
        {
            return Err(RuntimeError::SessionNotIdle {
                session_id: request.session_id,
            });
        }
        let impact = self
            .store
            .inspect_session_deletion(&request.session_id)
            .await
            .map_err(|source| RuntimeError::from_store("inspect session deletion", source))?;
        let (token, expires_at_ms) = self.issue_delete_confirmation(
            super::DeleteTarget::Session(request.session_id, impact.clone()),
        )?;
        Ok(PrepareDeleteSessionResult {
            session: session.summary()?,
            impact,
            confirmation_token: token,
            expires_at_ms,
        })
    }

    /// 消费确认 token，并在 Store 成功后才从内存 Registry 移除 Session。
    pub async fn delete_session(
        &self,
        request: DeleteSessionRequest,
    ) -> RuntimeResult<DeleteSessionResult> {
        let _operation = self.operation_gate.write().await;
        self.ensure_running()?;
        let session = self.prepared_session(&request.session_id).await?;
        let _mutation = session.mutation().await;
        session.ensure_standard_role()?;
        session.ensure_idle()?;
        if self.background_runs.has_session(&request.session_id)
            || self
                .child_tasks
                .active_count_for_session(&request.session_id)?
                != 0
        {
            return Err(RuntimeError::SessionNotIdle {
                session_id: request.session_id,
            });
        }
        let target = self.consume_delete_confirmation(&request.confirmation_token)?;
        let super::DeleteTarget::Session(id, impact) = target else {
            return Err(RuntimeError::InvalidRequest {
                reason: "invalid delete target",
            });
        };
        if id != request.session_id {
            return Err(RuntimeError::InvalidRequest {
                reason: "invalid delete target",
            });
        }
        let operation_id =
            crate::id::generate("delete").map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "delete operation id random source",
            })?;
        session.cancel_title_generation()?;
        self.store
            .delete_session(SessionDeletion {
                session_id: request.session_id.clone(),
                operation_id,
                expected_impact: impact,
            })
            .await
            .map_err(|source| RuntimeError::from_store("delete session", source))?;
        self.retire_deleted_session(&request.session_id)?;
        drop(_mutation);
        self.invalidate_report_targets(assistant_protocol::ScheduleReportTarget::Session {
            session_id: request.session_id.clone(),
        })
        .await;
        Ok(DeleteSessionResult {
            session_id: request.session_id,
        })
    }

    pub(super) fn retire_deleted_session(
        &self,
        session_id: &assistant_protocol::SessionId,
    ) -> RuntimeResult<()> {
        self.ui_tools.retire_session(session_id);
        self.sessions
            .write()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "session registry",
            })?
            .remove(session_id);
        self.attachments
            .write()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "attachment registry",
            })?
            .retain(|_, attachment| &attachment.session_id != session_id);
        self.child_tasks.remove_session(session_id)?;
        self.publish(assistant_protocol::RuntimeEvent::SessionDeleted {
            session_id: session_id.clone(),
        });
        Ok(())
    }

    /// 清除产品历史，并以当前 Persona、Pinned Memory 与 Skill 重新冻结 System Context。
    ///
    /// clear 只允许完全空闲的活动 Session。Runtime 先准备完整替代上下文，Store 再原子切换
    /// generation；因此准备失败或存储冲突都不会让内存进入半清空状态。
    pub async fn clear_session(
        &self,
        request: ClearSessionRequest,
    ) -> RuntimeResult<ClearSessionResult> {
        let _operation = self.operation_gate.write().await;
        self.ensure_running()?;
        let session = self.prepared_session(&request.session_id).await?;
        session
            .ensure_conversation_loaded(self.store.as_ref())
            .await?;
        let _mutation = session.mutation().await;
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

        let current_environment = session.environment().clone();
        let expected_role = session.role()?;
        let mut workspace = current_environment
            .workspace_id
            .as_ref()
            .map(|workspace_id| self.workspace_for_session_context(workspace_id))
            .transpose()?;
        if let Some(workspace) = workspace.as_mut() {
            // Clear 会重建上下文，但不能把 Workspace 后续编辑的目录热更新进既有 Session。
            workspace.user_directory = if current_environment.workspace_private_directory.as_deref()
                == Some(current_environment.working_directory.as_str())
            {
                None
            } else {
                Some(current_environment.working_directory.clone())
            };
            workspace.additional_directories =
                current_environment.additional_workspace_directories.clone();
        }
        let memory_context =
            self.store.load_memory_context().await.map_err(|source| {
                RuntimeError::from_store("load memory context for clear", source)
            })?;
        let prepared = self
            .session_environment_factory
            .create_environment(SessionEnvironmentFactoryRequest {
                session_id: &request.session_id,
                workspace: workspace
                    .as_ref()
                    .map(|workspace| WorkspaceEnvironmentSource {
                        workspace_id: &workspace.workspace_id,
                        label: &workspace.label,
                        user_directory: workspace.user_directory.as_deref(),
                        additional_directories: &workspace.additional_directories,
                        agent_directory: &workspace.agent_directory,
                    }),
                memory_context: &memory_context,
            })
            .map_err(|source| RuntimeError::SessionEnvironmentBuildFailed { source })?;
        if prepared.environment != current_environment {
            return Err(RuntimeError::InternalStateUnavailable {
                component: "clear session stable environment",
            });
        }
        let skill_catalog = self
            .prepare_session_skill_catalog(workspace.as_ref().map(|workspace| {
                std::iter::once(workspace.effective_working_directory().to_owned())
                    .chain(workspace.additional_directories.iter().cloned())
                    .collect()
            }))
            .await?;
        let system_prompt = skill_catalog.augment_system_prompt(
            super::custom_agents::with_agent_prompt(prepared.system_prompt, session.custom_agent()),
        );
        session.cancel_title_generation()?;
        let cleared = self
            .store
            .clear_session_history(SessionHistoryClear {
                operation_id: request.operation_id,
                session_id: request.session_id.clone(),
                expected_generation: request.expected_generation,
                system_prompt,

                environment: prepared.environment,
                expected_role,
                changed_at_ms: now_ms()?,
            })
            .await
            .map_err(|source| {
                if source.kind() == StoreErrorKind::Conflict {
                    RuntimeError::SnapshotStale
                } else {
                    RuntimeError::from_store("clear session history", source)
                }
            })?;

        let controller =
            std::sync::Arc::new(crate::session::SessionController::new(cleared.session));
        self.child_tasks.remove_session(&request.session_id)?;
        self.sessions
            .write()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "session registry",
            })?
            .insert(request.session_id.clone(), controller.clone());
        let summary = controller.summary()?;
        self.publish(assistant_protocol::RuntimeEvent::SessionChanged {
            session_id: request.session_id.clone(),
        });
        self.publish(assistant_protocol::RuntimeEvent::ConversationCommitted {
            owner: assistant_protocol::ConversationOwner::MainSession {
                session_id: request.session_id,
            },
            generation: cleared.result_generation,
        });
        Ok(ClearSessionResult {
            session: summary,
            source_generation: cleared.source_generation,
            result_generation: cleared.result_generation,
            cleanup_status: cleared.cleanup_status,
        })
    }

    pub(super) fn issue_delete_confirmation(
        &self,
        target: super::DeleteTarget,
    ) -> RuntimeResult<(DeleteConfirmationToken, i64)> {
        let now = now_ms()?;
        let expires_at_ms = now.checked_add(Self::DELETE_CONFIRMATION_TTL_MS).ok_or(
            RuntimeError::InternalStateUnavailable {
                component: "delete confirmation expiry",
            },
        )?;
        let mut confirmations = self.delete_confirmations.lock().map_err(|_| {
            RuntimeError::InternalStateUnavailable {
                component: "delete confirmation registry",
            }
        })?;
        confirmations.retain(|_, confirmation| confirmation.expires_at_ms >= now);
        for _ in 0..crate::id::GENERATION_ATTEMPTS {
            let value = crate::id::generate("delete_confirm").map_err(|_| {
                RuntimeError::InternalStateUnavailable {
                    component: "delete confirmation random source",
                }
            })?;
            let token = DeleteConfirmationToken::new(value).map_err(|_| {
                RuntimeError::InternalStateUnavailable {
                    component: "delete confirmation generator",
                }
            })?;
            if let std::collections::btree_map::Entry::Vacant(entry) =
                confirmations.entry(token.clone())
            {
                entry.insert(super::PendingDeleteConfirmation {
                    target,
                    expires_at_ms,
                });
                return Ok((token, expires_at_ms));
            }
        }
        Err(RuntimeError::InternalStateUnavailable {
            component: "delete confirmation collision",
        })
    }

    pub(super) fn consume_delete_confirmation(
        &self,
        token: &DeleteConfirmationToken,
    ) -> RuntimeResult<super::DeleteTarget> {
        let now = now_ms()?;
        self.delete_confirmations
            .lock()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "delete confirmation registry",
            })?
            .remove(token)
            .filter(|entry| entry.expires_at_ms >= now)
            .map(|entry| entry.target)
            .ok_or(RuntimeError::InvalidRequest {
                reason: "delete confirmation is invalid or expired",
            })
    }

    /// 复用可靠 Run 顺序，从最新向前读；介入核实按 InputId 限定归属后再分页。
    pub async fn list_runs(&self, request: ListRunsRequest) -> RuntimeResult<ListRunsResult> {
        let window = super::context_page::PageWindow::new(request.page)?;
        let session = self.prepared_session(&request.session_id).await?;
        session
            .ensure_conversation_loaded(self.store.as_ref())
            .await?;
        let mut runs = if request.summary_only.unwrap_or(false) {
            self.product_run_summaries(&session).await?
        } else {
            self.product_run_snapshots(&session).await?
        };
        if let Some(input_id) = request.input_id {
            runs.retain(|run| run.input_id == input_id);
        }
        // Stable sort retains existing attempt order when timestamps are equal.
        runs.reverse();
        runs.sort_by_key(|run| std::cmp::Reverse(run.created_at_ms));
        let (runs, page) = window.take(runs.into_iter());
        Ok(ListRunsResult { runs, page })
    }

    /// 把完全空闲的活动 Session 转为只读归档状态。
    pub async fn archive_session(
        &self,
        request: ArchiveSessionRequest,
    ) -> RuntimeResult<ArchiveSessionResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let session = self.prepared_session(&request.session_id).await?;
        let _mutation = session.mutation().await;
        session.ensure_standard_role()?;
        session.ensure_healthy()?;
        session.ensure_active()?;
        session.ensure_idle()?;
        let changed_at_ms = now_ms()?;
        self.store
            .set_session_archive(ArchiveChange {
                work_owner: None,
                contact_id: None,
                session_id: request.session_id.clone(),
                archived: true,
                changed_at_ms,
            })
            .await
            .map_err(|source| RuntimeError::from_store("archive session", source))?;
        {
            let mut state = session.lock_state()?;
            state.lifecycle = SessionLifecycle::Archived;
            state.archived_at_ms = Some(changed_at_ms);
        }
        self.ui_tools.retire_session(&request.session_id);
        drop(_mutation);
        self.invalidate_report_targets(assistant_protocol::ScheduleReportTarget::Session {
            session_id: request.session_id.clone(),
        })
        .await;
        self.publish(assistant_protocol::RuntimeEvent::SessionChanged {
            session_id: request.session_id,
        });
        Ok(ArchiveSessionResult {
            session: session.summary()?,
        })
    }

    /// 恢复归档 Session；不会解除队列暂停或自动启动 Run。
    pub async fn restore_session(
        &self,
        request: RestoreSessionRequest,
    ) -> RuntimeResult<RestoreSessionResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let session = self.session(&request.session_id).await?;
        let _mutation = session.mutation().await;
        session.ensure_healthy()?;
        if session.lock_state()?.lifecycle != SessionLifecycle::Archived {
            return Err(RuntimeError::InvalidRequest {
                reason: "session is not archived",
            });
        }
        let changed_at_ms = now_ms()?;
        self.store
            .set_session_archive(ArchiveChange {
                work_owner: None,
                contact_id: None,
                session_id: request.session_id.clone(),
                archived: false,
                changed_at_ms,
            })
            .await
            .map_err(|source| RuntimeError::from_store("restore session", source))?;
        {
            let mut state = session.lock_state()?;
            state.lifecycle = SessionLifecycle::Active;
            state.archived_at_ms = None;
        }
        self.publish(assistant_protocol::RuntimeEvent::SessionChanged {
            session_id: request.session_id,
        });
        Ok(RestoreSessionResult {
            session: session.summary()?,
        })
    }

    /// 修改活动 Session 标题；用户标题不会再被自动标题覆盖。
    pub async fn rename_session(
        &self,
        request: RenameSessionRequest,
    ) -> RuntimeResult<RenameSessionResult> {
        let title = request.title.trim();
        if title.is_empty() || title.chars().count() > Self::MAX_SESSION_TITLE_CHARS {
            return Err(RuntimeError::InvalidRequest {
                reason: "session title must contain 1 to 80 characters",
            });
        }
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let session = self.session(&request.session_id).await?;
        let _mutation = session.mutation().await;
        session.ensure_active()?;
        session.cancel_title_generation()?;
        let changed_at_ms = now_ms()?;
        self.store
            .rename_session(SessionTitleChange {
                session_id: request.session_id.clone(),
                title: title.to_owned(),
                changed_at_ms,
            })
            .await
            .map_err(|source| RuntimeError::from_store("rename session", source))?;
        {
            let mut state = session.lock_state()?;
            state.title = title.to_owned();
            state.title_origin = SessionTitleOrigin::User;
            state.automatic_title_pending = false;
        }
        let summary = session.summary()?;
        self.publish(assistant_protocol::RuntimeEvent::SessionChanged {
            session_id: request.session_id,
        });
        Ok(RenameSessionResult { session: summary })
    }

    /// 幂等设置活动 Session 的固定状态。
    pub async fn set_session_pinned(
        &self,
        request: SetSessionPinnedRequest,
    ) -> RuntimeResult<SetSessionPinnedResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let session = self.session(&request.session_id).await?;
        let _mutation = session.mutation().await;
        session.ensure_active()?;
        if session.lock_state()?.is_pinned == request.is_pinned {
            return Ok(SetSessionPinnedResult {
                session: session.summary()?,
            });
        }
        let changed_at_ms = now_ms()?;
        self.store
            .set_session_pinned(SessionPinnedChange {
                session_id: request.session_id.clone(),
                is_pinned: request.is_pinned,
                changed_at_ms,
            })
            .await
            .map_err(|source| RuntimeError::from_store("set session pinned", source))?;
        {
            let mut state = session.lock_state()?;
            state.is_pinned = request.is_pinned;
        }
        let summary = session.summary()?;
        self.publish(assistant_protocol::RuntimeEvent::SessionChanged {
            session_id: request.session_id,
        });
        Ok(SetSessionPinnedResult { session: summary })
    }

    /// 保存一条可靠 Assistant Message 的本地反馈。
    pub async fn set_message_feedback(
        &self,
        request: SetMessageFeedbackRequest,
    ) -> RuntimeResult<SetMessageFeedbackResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let session = self.session(&request.session_id).await?;
        session
            .ensure_conversation_loaded(self.store.as_ref())
            .await?;
        let _mutation = session.mutation().await;
        session.ensure_healthy()?;
        session.ensure_active()?;
        let product_history = self
            .store
            .load_conversation(&request.session_id)
            .await
            .map_err(|source| {
                RuntimeError::from_store("load message feedback conversation", source)
            })?;
        let exists = product_history.messages.iter().any(|message| {
            matches!(message, ConversationMessage::Assistant(assistant)
                if assistant.id.as_str() == request.message_id.as_str())
        });
        if !exists {
            return Err(RuntimeError::InvalidRequest {
                reason: "assistant message does not exist in session",
            });
        }
        self.store
            .set_message_feedback(MessageFeedbackChange {
                session_id: request.session_id.clone(),
                message_id: request.message_id.clone(),
                feedback: request.feedback,
                changed_at_ms: now_ms()?,
            })
            .await
            .map_err(|source| RuntimeError::from_store("set message feedback", source))?;
        self.publish(assistant_protocol::RuntimeEvent::SessionChanged {
            session_id: request.session_id,
        });
        Ok(SetMessageFeedbackResult {
            message_id: request.message_id,
            feedback: request.feedback,
        })
    }

    /// 只切换后续 Run 的 model key；冻结 System Prompt 和历史正文保持不变。
    pub async fn set_session_model(
        &self,
        request: SetSessionModelRequest,
    ) -> RuntimeResult<SetSessionModelResult> {
        self.model_factory.ensure_available()?;
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let snapshot = self.config_registry.snapshot()?;
        let prepared = match request.model_selection.as_ref() {
            Some(selection) => Some(
                self.config_registry
                    .prepare_model(&snapshot, Some(selection), self.store.as_ref())
                    .await?,
            ),
            None => None,
        };
        let _binding = self.model_binding_gate.read().await;
        if let Some(model) = &prepared {
            model.ensure_current(&self.config_registry)?;
        }
        let session = self.prepared_session(&request.session_id).await?;
        let _mutation = session.mutation().await;
        session.ensure_healthy()?;
        session.ensure_active()?;
        session.ensure_idle()?;
        apply_model_binding(
            self.store.as_ref(),
            &session,
            request.model_selection,
            prepared,
            self.model_factory.configuration_source(),
        )
        .await?;
        self.publish(assistant_protocol::RuntimeEvent::SessionChanged {
            session_id: request.session_id,
        });
        Ok(SetSessionModelResult {
            session: session.summary()?,
        })
    }

    pub async fn set_session_reasoning_effort(
        &self,
        request: SetSessionReasoningEffortRequest,
    ) -> RuntimeResult<SetSessionReasoningEffortResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let session = self.session(&request.session_id).await?;
        let model_selection = session.model_selection()?;
        let prepared = if request.effort.is_some() {
            Some(
                super::model::resolve_session_model(
                    &self.config_registry,
                    &session,
                    model_selection.as_ref(),
                    self.store.as_ref(),
                )
                .await?,
            )
        } else {
            None
        };
        let _binding = self.model_binding_gate.read().await;
        let _mutation = session.mutation().await;
        session.ensure_healthy()?;
        session.ensure_active()?;
        if session.model_selection()? != model_selection {
            return Err(RuntimeError::ConfigurationConflict);
        }
        if let Some(prepared) = &prepared {
            prepared.ensure_current(&self.config_registry)?;
        }
        if request.effort.is_some_and(|effort| {
            prepared
                .as_ref()
                .is_none_or(|model| !supports_effort(model.model.capabilities(), effort))
        }) {
            return Err(RuntimeError::InvalidRequest {
                reason: "reasoning effort is not supported by the current model",
            });
        }
        let server_history_key = {
            let state = session.lock_state()?;
            if state.reasoning_effort == request.effort {
                state.server_history_key.clone()
            } else {
                Some(crate::id::generate("history").map_err(|_| {
                    RuntimeError::InternalStateUnavailable {
                        component: "history binding",
                    }
                })?)
            }
        };
        self.store
            .set_session_reasoning_effort(ReasoningEffortChange {
                server_history_key: server_history_key.clone(),
                session_id: request.session_id.clone(),
                reasoning_effort: request.effort,
                changed_at_ms: now_ms()?,
            })
            .await
            .map_err(|source| {
                RuntimeError::from_store("change session reasoning effort", source)
            })?;
        {
            let mut state = session.lock_state()?;
            state.reasoning_effort = request.effort;
            state.server_history_key = server_history_key;
        }
        self.publish(assistant_protocol::RuntimeEvent::SessionChanged {
            session_id: request.session_id,
        });
        Ok(SetSessionReasoningEffortResult {
            session: session.summary()?,
        })
    }

    /// 切换 Session 当前变体；活动 Run 已冻结自己的 Input 变体，不受影响。
    pub async fn set_session_variant(
        &self,
        request: SetSessionVariantRequest,
    ) -> RuntimeResult<SetSessionVariantResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let session = self.session(&request.session_id).await?;
        let _mutation = session.mutation().await;
        session.ensure_healthy()?;
        session.ensure_active()?;
        let changed_at_ms = now_ms()?;
        self.store
            .set_session_variant(VariantChange {
                session_id: request.session_id,
                variant: request.variant,
                changed_at_ms,
            })
            .await
            .map_err(|source| RuntimeError::from_store("change session variant", source))?;
        {
            let mut state = session.lock_state()?;
            state.current_variant = request.variant;
        }
        let summary = session.summary()?;
        self.publish(assistant_protocol::RuntimeEvent::SessionVariantChanged {
            session: summary.clone(),
        });
        Ok(SetSessionVariantResult { session: summary })
    }

    /// 切换 Session 当前审批模式；成功边界后的新授权读取立即使用该值。
    pub async fn set_session_approval_mode(
        &self,
        request: SetSessionApprovalModeRequest,
    ) -> RuntimeResult<SetSessionApprovalModeResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let session = self.session(&request.session_id).await?;
        let _mutation = session.mutation().await;
        session.ensure_healthy()?;
        session.ensure_active()?;
        let changed_at_ms = now_ms()?;
        if session.assistant_id.is_some()
            && request.approval_mode != assistant_protocol::ApprovalMode::Auto
        {
            return Err(RuntimeError::InvalidRequest {
                reason: "assistant sessions require automatic approval mode",
            });
        }
        self.store
            .set_session_approval_mode(ApprovalModeChange {
                session_id: request.session_id,
                approval_mode: request.approval_mode,
                changed_at_ms,
            })
            .await
            .map_err(|source| RuntimeError::from_store("change session approval mode", source))?;
        if let Err(error) = session.lock_state().map(|mut state| {
            state.approval_mode = request.approval_mode;
        }) {
            // Store 已提交而内存未能线性化时不能回复成功。尽力将本实例置为故障，后续由
            // prepare 从 Store 重新加载权威模式；锁本身若已中毒，mark_faulted 也会安全失败。
            let _ = session.mark_faulted();
            return Err(error);
        }
        let summary = session.summary()?;
        self.publish(
            assistant_protocol::RuntimeEvent::SessionApprovalModeChanged {
                session: summary.clone(),
            },
        );
        Ok(SetSessionApprovalModeResult { session: summary })
    }
}

pub(super) fn conversation_message_id(message: &ConversationMessage) -> &agent_types::MessageId {
    match message {
        ConversationMessage::System(message) => &message.id,
        ConversationMessage::ContextSummary(message) => &message.id,
        ConversationMessage::User(message) => &message.id,
        ConversationMessage::Assistant(message) => &message.id,
        ConversationMessage::Tool(message) => &message.id,
    }
}

fn fork_title(source: &str) -> String {
    const SUFFIX: &str = "（分支）";
    let available =
        AssistantRuntime::MAX_SESSION_TITLE_CHARS.saturating_sub(SUFFIX.chars().count());
    let mut title = source.chars().take(available).collect::<String>();
    title.push_str(SUFFIX);
    title
}

pub(super) fn supports_effort(
    capabilities: &crate::ResolvedModelCapabilities,
    effort: ProtocolEffort,
) -> bool {
    capabilities.reasoning.as_ref().is_some_and(|reasoning| {
        reasoning
            .efforts
            .iter()
            .any(|candidate| protocol_effort(candidate.key) == effort)
    })
}

/// 配置门禁先于 Session mutation。调用方已确认可切换；当前 Run 的冻结上下文不在此替换。
/// Store 同时提交模型、模式、续接身份；成功后丢弃旧内存窗口，下一次装载使用持久化历史。
pub(super) async fn apply_model_binding(
    store: &dyn crate::RuntimeStore,
    session: &crate::session::SessionController,
    model_selection: Option<assistant_protocol::ModelSelection>,
    prepared: Option<crate::config::PreparedModel>,
    model_source: crate::ModelSource,
) -> RuntimeResult<()> {
    let current_effort = session.lock_state()?.reasoning_effort;
    if session.lock_state()?.goal.is_some()
        && prepared
            .as_ref()
            .is_some_and(|model| !model.model.capabilities().tool_calls)
    {
        return Err(RuntimeError::GoalUnsupportedByModel {
            session_id: session.id().clone(),
        });
    }
    let reasoning_effort = prepared
        .as_ref()
        .and_then(|model| downgrade_effort(current_effort, model.model.capabilities()));
    let context_management_mode = prepared
        .as_ref()
        .map(|prepared| prepared.model.context_management_mode());
    if model_source == crate::ModelSource::External
        && let Some(mode @ agent_model::ContextManagementMode::LocalSummary) =
            context_management_mode
    {
        session.prepare_journal_for_mode(store, mode, true).await?;
    }
    let server_history_key = {
        let state = session.lock_state()?;
        if state.model_selection == model_selection
            && state.context_management_mode == context_management_mode
        {
            state.server_history_key.clone()
        } else {
            Some(crate::id::generate("history").map_err(|_| {
                RuntimeError::InternalStateUnavailable {
                    component: "session history binding",
                }
            })?)
        }
    };
    let changed_at_ms = now_ms()?;
    store
        .set_session_model(ModelChange {
            context_management_mode,
            server_history_key: server_history_key.clone(),
            session_id: session.id().clone(),
            model_selection: model_selection.clone(),
            reasoning_effort,
            changed_at_ms,
        })
        .await
        .map_err(|source| RuntimeError::from_store("change session model", source))?;
    {
        let mut state = session.lock_state()?;
        state.context_management_mode = context_management_mode;
        state.server_history_key = server_history_key;
        state.model_selection = model_selection;
        state.model_binding = prepared.map(Arc::new);
        state.reasoning_effort = reasoning_effort;
        // 显式应用后从完整产品历史重新装载，由当前机制切取有效窗口。
        state.journal = None;
        state.persisted_message_count = 0;
    }
    Ok(())
}

fn downgrade_effort(
    current: Option<ProtocolEffort>,
    capabilities: &crate::ResolvedModelCapabilities,
) -> Option<ProtocolEffort> {
    let current = current?;
    capabilities
        .reasoning
        .as_ref()?
        .efforts
        .iter()
        .map(|candidate| protocol_effort(candidate.key))
        .filter(|candidate| *candidate <= current)
        .max()
}

fn protocol_effort(value: crate::ReasoningEffortKey) -> ProtocolEffort {
    match value {
        crate::ReasoningEffortKey::Low => ProtocolEffort::Low,
        crate::ReasoningEffortKey::Medium => ProtocolEffort::Medium,
        crate::ReasoningEffortKey::High => ProtocolEffort::High,
        crate::ReasoningEffortKey::XHigh => ProtocolEffort::XHigh,
        crate::ReasoningEffortKey::Max => ProtocolEffort::Max,
    }
}

#[cfg(test)]
mod effort_tests {
    use super::*;
    use crate::{
        ReasoningEffortKey, ReasoningEffortWireValue, ResolvedReasoningCapability,
        ResolvedReasoningEffort,
    };

    fn capabilities(keys: &[ReasoningEffortKey]) -> crate::ResolvedModelCapabilities {
        crate::ResolvedModelCapabilities {
            image_input: false,
            reasoning: Some(ResolvedReasoningCapability {
                mode: assistant_protocol::ModelReasoningMode::Optional,
                efforts: keys
                    .iter()
                    .copied()
                    .map(|key| ResolvedReasoningEffort {
                        key,
                        label: key.as_str().to_owned(),
                        wire_value: ReasoningEffortWireValue::String(key.as_str().to_owned()),
                    })
                    .collect(),
                default_effort: None,
            }),
            tool_calls: true,
            tool_image_projection: agent_model::ToolImageProjection::Unsupported,
            tool_choice: agent_model::ToolChoiceCapabilities::all(),
            streaming: true,
        }
    }

    #[test]
    fn model_switch_keeps_or_only_downgrades_explicit_effort() {
        let target = capabilities(&[
            ReasoningEffortKey::Low,
            ReasoningEffortKey::High,
            ReasoningEffortKey::Max,
        ]);
        assert_eq!(
            downgrade_effort(Some(ProtocolEffort::Max), &target),
            Some(ProtocolEffort::Max)
        );
        assert_eq!(
            downgrade_effort(Some(ProtocolEffort::XHigh), &target),
            Some(ProtocolEffort::High)
        );
        assert_eq!(
            downgrade_effort(Some(ProtocolEffort::Medium), &target),
            Some(ProtocolEffort::Low)
        );
        assert_eq!(downgrade_effort(None, &target), None);
        assert_eq!(
            downgrade_effort(
                Some(ProtocolEffort::High),
                &crate::ResolvedModelCapabilities::conservative_openai_chat_completions(),
            ),
            None
        );
    }
}
