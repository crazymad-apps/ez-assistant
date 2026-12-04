//! 新会话首次发送的领域准备、可靠物化与进程内投影。

use std::{collections::BTreeSet, path::Path, sync::Arc};

use agent_types::FileReference;
use assistant_protocol::{
    GetRunRequest, GetSessionMaterializationRequest, GetSessionMaterializationResult,
    GetSessionRequest, SessionMaterializationManifest, SessionMaterializationResult,
    SessionTitleOrigin, SubmitInputMode,
};

use super::{
    AssistantRuntime, StagedSessionAttachment,
    attachment::summary as attachment_summary,
    custom_agents::dependency_blocks_session,
    goal::GoalSubmissionPersistence,
    input::{automatic_session_title, projection::project_accepted_input},
    quote::{deactivate_quote_sources, insert_quotes, validate_quotes},
    session_management::supports_effort,
};
use crate::{
    InputChannelSource, InputOrigin, NewAttachmentUpload, NewStoredInput, NewStoredSession,
    NewStoredSessionMaterialization, RuntimeError, RuntimeResult, SessionEnvironmentFactoryRequest,
    SkillActivationOwner, SkillActivationResolveError, SkillActivationTrigger, SkillName,
    StoredMcpSelection, StoredSkillActivation, WorkspaceEnvironmentSource,
    attachment_stable_view_path, id,
    internal_boundary::{
        InternalBoundaryCoordinator, InternalBoundaryRequest, InternalBoundarySource,
    },
    run::create_user_message,
    session::{SessionController, allocate_session_id},
    skill::render_user_activation,
};

const MAX_MATERIALIZATION_ATTACHMENTS: usize = 32;

fn materialization_lookup_error(source: crate::StoreError) -> RuntimeError {
    if source.kind() == crate::StoreErrorKind::Conflict {
        RuntimeError::SnapshotStale
    } else {
        RuntimeError::from_store("get session materialization", source)
    }
}

impl AssistantRuntime {
    /// 按原 key 只读查询已提交事实；未命中不取消可能仍在进行的首次上传。
    ///
    /// Store 查询先于按 Session ID 的惰性投影加载，绝不重新接纳 Input 或唤醒队列；
    /// 与物化共享 Workspace mutation gate，避免同进程的提交与查询交错。
    pub async fn get_session_materialization(
        &self,
        request: GetSessionMaterializationRequest,
    ) -> RuntimeResult<GetSessionMaterializationResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let _workspace_mutation = self.workspace_mutation_gate.lock().await;
        let Some(stored) = self
            .store
            .get_session_materialization(&request.idempotency_key)
            .await
            .map_err(materialization_lookup_error)?
        else {
            return Ok(GetSessionMaterializationResult {
                materialization: None,
            });
        };
        let session_id = stored.session.session_id;
        let run = if let Some(run_id) = stored.accepted.run_id() {
            Some(
                self.get_run(GetRunRequest {
                    session_id: session_id.clone(),
                    run_id: run_id.clone(),
                })
                .await?
                .run,
            )
        } else {
            None
        };
        let session = self
            .get_session(GetSessionRequest { session_id })
            .await?
            .session;
        Ok(GetSessionMaterializationResult {
            materialization: Some(SessionMaterializationResult {
                session,
                input_id: stored.accepted.input_id().clone(),
                run,
                attachments: stored.attachments.iter().map(attachment_summary).collect(),
            }),
        })
    }

    /// 将草稿首次发送一次性落实为正式 Session、附件和暂存 Input。
    pub async fn materialize_session(
        &self,
        manifest: SessionMaterializationManifest,
        staged_attachments: Vec<StagedSessionAttachment>,
    ) -> RuntimeResult<SessionMaterializationResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        if manifest
            .idempotency_key
            .as_str()
            .starts_with(super::schedule::MATERIALIZATION_KEY_PREFIX)
        {
            return Err(RuntimeError::InvalidRequest {
                reason: "reserved materialization key",
            });
        }
        self.materialize_session_inner(manifest, staged_attachments, None)
            .await
    }

    /// 在冻结前重读修订，确保依赖检查与保存的专业智能体来自同一版本。
    pub(super) async fn freeze_session_agent(
        &self,
        selection: &assistant_protocol::CustomAgentSelection,
        workspace_id: Option<&assistant_protocol::WorkspaceId>,
        blocks_creation: fn(assistant_protocol::AgentDependencyStatus) -> bool,
    ) -> RuntimeResult<assistant_protocol::CustomAgentSnapshot> {
        let mut current = self.resolve_custom_agent(selection).await?;
        for _ in 0..2 {
            let prepared = self
                .prepare_resolved_custom_agent(&current, workspace_id)
                .await?;
            if prepared
                .dependencies
                .iter()
                .any(|item| blocks_creation(item.status))
            {
                return Err(RuntimeError::ConfigurationUnavailable);
            }
            let latest = self.resolve_custom_agent(selection).await?;
            if latest.revision == current.revision {
                return Ok(current);
            }
            current = latest;
        }
        Err(RuntimeError::ConfigurationUnavailable)
    }

    pub(super) async fn materialize_session_inner(
        &self,
        manifest: SessionMaterializationManifest,
        staged_attachments: Vec<StagedSessionAttachment>,
        scheduled: Option<Arc<super::schedule::ScheduledSession>>,
    ) -> RuntimeResult<SessionMaterializationResult> {
        validate_manifest(&manifest, &staged_attachments)?;
        let existing = self
            .store
            .get_session_materialization(&manifest.idempotency_key)
            .await
            .map_err(materialization_lookup_error)?;
        let selected_agent = match (&manifest.custom_agent, existing.as_ref()) {
            (None, None) => None,
            (Some(selection), None) => Some(
                self.freeze_session_agent(
                    selection,
                    manifest.workspace_id.as_ref(),
                    dependency_blocks_session,
                )
                .await?,
            ),
            (selection, Some(existing)) => {
                let frozen = existing.session.custom_agent.clone();
                if selection.as_ref().map(|item| (&item.source, &item.name))
                    != frozen
                        .as_ref()
                        .map(|item| (&item.source, &item.config.name))
                {
                    return Err(RuntimeError::SnapshotStale);
                }
                frozen
            }
        };
        let _workspace_mutation = self.workspace_mutation_gate.lock().await;

        let configuration = self.config_registry.snapshot()?;
        let model_selection = manifest.model_selection.clone();
        let prepared_model = self
            .config_registry
            .prepare_model(
                &configuration,
                model_selection.as_ref(),
                self.store.as_ref(),
            )
            .await?;
        let _binding = self.model_binding_gate.read().await;
        prepared_model.ensure_current(&self.config_registry)?;
        let model = &prepared_model.model;
        if manifest
            .reasoning_effort
            .is_some_and(|effort| !supports_effort(model.capabilities(), effort))
        {
            return Err(RuntimeError::InvalidRequest {
                reason: "reasoning effort is not supported by the current model",
            });
        }

        let session_id = if let Some(scheduled) = &scheduled {
            scheduled.session_id()?
        } else {
            let sessions =
                self.sessions
                    .read()
                    .map_err(|_| RuntimeError::InternalStateUnavailable {
                        component: "session registry",
                    })?;
            allocate_session_id(&sessions)?
        };
        let workspace = manifest
            .workspace_id
            .as_ref()
            .map(|workspace_id| self.workspace_for_new_session(workspace_id))
            .transpose()?;
        let mut permission_scopes = vec![crate::PermissionFileScope::Global];
        if let Some(workspace_id) = workspace
            .as_ref()
            .map(|workspace| workspace.workspace_id.clone())
        {
            permission_scopes.push(crate::PermissionFileScope::Workspace(workspace_id));
        }
        let selected_mcp = manifest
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
                            &permission_scopes,
                            manifest.variant,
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
        let memory_context = self
            .store
            .load_memory_context()
            .await
            .map_err(|source| RuntimeError::from_store("load memory context", source))?;
        let prepared_environment = self
            .session_environment_factory
            .create_environment(SessionEnvironmentFactoryRequest {
                session_id: &session_id,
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
        let skill_catalog = self
            .prepare_session_skill_catalog(workspace.as_ref().map(super::workspace_directories))
            .await?;
        let system_prompt =
            skill_catalog.augment_system_prompt(super::custom_agents::with_agent_prompt(
                prepared_environment.system_prompt,
                selected_agent.as_ref(),
            ));
        let system_prompt = if scheduled.is_some() {
            let mut parts = system_prompt.parts().to_vec();
            parts.push("This is an unattended scheduled task. Complete the requested work using available inputs and permissions. If required inputs or permissions are missing, explain the failure in your final report. Write the report in the final assistant message. Use declare_artifact for files to include with the report.".to_owned());
            agent_model::SystemPromptSnapshot::new(parts)
        } else {
            system_prompt
        };
        let created_at_ms = super::now_ms()?;
        let (agent_shell_kind, agent_shell_environment) = self.initial_agent_shell().await?;
        let new_session = NewStoredSession {
            assistant: None,
            // 助理计划的定时执行会话归属该助理，从而继承能力设置、无人值守并对协作侧隐藏。
            work_owner: scheduled.as_ref().and_then(|plan| plan.owner.clone()),
            contact_id: None,
            custom_agent: selected_agent,
            agent_shell_kind,
            agent_shell_environment,
            session_id: session_id.clone(),
            title: automatic_session_title(&manifest.message),
            title_origin: SessionTitleOrigin::Generated,
            model_selection,
            reasoning_effort: manifest.reasoning_effort,
            system_prompt,

            environment: prepared_environment.environment,
            current_variant: manifest.variant,
            approval_mode: manifest.approval_mode,
            role: crate::SessionRole::Standard,
            materialization_key: Some(manifest.idempotency_key.clone()),
            automatic_title_pending: scheduled.is_none()
                && super::automatic_title_enabled_by_default(),
            created_at_ms,
        };
        let provisional = Arc::new(SessionController::new(stored_session_preview(&new_session)));
        let goal_submission = self.goal_submission(&provisional, manifest.mode).await?;

        let input_id = {
            let state = provisional.lock_state()?;
            // 原物化幂等返回已在上方处理；这个 owner 尚未创建，没有继承历史。
            let history = crate::StoredHistoryFacts::default();
            crate::run::allocate_input_id(&state, &history)?
        };
        let mut uploads = Vec::with_capacity(staged_attachments.len());
        let mut file_references = Vec::with_capacity(staged_attachments.len());
        let mut allocated_attachment_ids = BTreeSet::new();
        for staged in staged_attachments {
            let attachment_id = self.allocate_attachment_id()?;
            if !allocated_attachment_ids.insert(attachment_id.clone()) {
                return Err(RuntimeError::InternalStateUnavailable {
                    component: "materialization attachment id collision",
                });
            }
            let readable_path = attachment_stable_view_path(
                Path::new(&new_session.environment.session_attachment_directory),
                &attachment_id,
                &staged.original_name,
            )
            .to_str()
            .ok_or(RuntimeError::InvalidRequest {
                reason: "attachment path must be UTF-8",
            })?
            .to_owned();
            file_references.push(FileReference {
                original_name: staged.original_name.clone(),
                readable_path,
            });
            uploads.push(NewAttachmentUpload {
                attachment_id,
                session_id: session_id.clone(),
                original_name: staged.original_name,
                staging_path: staged.staging_path,
                blob_hash: staged.blob_hash,
                size_bytes: staged.size_bytes,
                media_type: staged.media_type,
                created_at_ms,
            });
        }
        let quotes = deactivate_quote_sources(&manifest.quotes)?;
        let mut message = create_user_message(manifest.message, file_references, manifest.variant)?;
        insert_quotes(&mut message, &quotes)?;
        let mut prepared_goal = goal_submission.prepare(&mut message, created_at_ms)?;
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
                    session_id: session_id.clone(),
                    input_id: Some(input_id.clone()),
                    message_id: message.id.clone(),
                    server_key,
                    display_name,
                    created_at_ms,
                })
            })
            .transpose()?;
        let selected_skill = manifest
            .skill_name
            .map(|name| SkillName::parse(name).map_err(|_| RuntimeError::SkillNameInvalid))
            .transpose()?;
        let skill_catalog = self.current_skill_catalog(&provisional).await?;
        let skill_activation = selected_skill
            .as_ref()
            .map(|name| {
                let definition =
                    skill_catalog
                        .user_definition(name)
                        .map_err(|error| match error {
                            SkillActivationResolveError::CatalogUnavailable => {
                                RuntimeError::SkillCatalogUnavailable {
                                    session_id: session_id.clone(),
                                }
                            }
                            SkillActivationResolveError::NotFound => RuntimeError::SkillNotFound {
                                session_id: session_id.clone(),
                            },
                            SkillActivationResolveError::NotUserInvocable => {
                                RuntimeError::SkillNotUserInvocable {
                                    session_id: session_id.clone(),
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
                    session_id: session_id.clone(),
                    owner: SkillActivationOwner::Session(session_id.clone()),
                    run_id: None,
                    input_id: Some(input_id.clone()),
                    message_id: message.id.clone(),
                    name: definition.name.clone(),
                    catalog_revision: skill_catalog.revision.clone(),
                    definition_digest: definition.definition_digest.clone(),
                    trigger: SkillActivationTrigger::User,
                    created_at_ms,
                })
            })
            .transpose()?;
        let goal_binding = prepared_goal.as_ref().map(|goal| goal.binding.clone());
        let new_goal = prepared_goal
            .as_ref()
            .filter(|goal| matches!(goal.persistence, GoalSubmissionPersistence::Start))
            .map(|goal| goal.control.to_stored(session_id.clone()));
        let input = NewStoredInput {
            feedback_answer: None,
            agent_shell_target: None,
            input_id,
            session_id: session_id.clone(),
            idempotency_key: None,
            agent_variant: manifest.variant,
            origin: InputOrigin::User,
            goal_binding,
            cross_session: None,
            channel_source: Some(InputChannelSource::desktop_text()),
            skill_activation,
            mcp_selection: mcp_selection.clone(),
            message,
            new_goal,
            resumed_goal: None,
            generated_title: None,
            accepted_at_ms: created_at_ms,
        };
        let stored = self
            .store
            .materialize_session(NewStoredSessionMaterialization {
                session: new_session,
                schedule_execution_id: scheduled.as_ref().map(|task| task.execution_id.clone()),
                attachments: uploads,
                input,
            })
            .await
            .map_err(|source| {
                if source.kind() == crate::StoreErrorKind::Conflict {
                    RuntimeError::MaterializationConflict
                } else {
                    RuntimeError::from_store("materialize session", source)
                }
            })?;

        if stored.accepted.is_duplicate() {
            let existing = self.session(&stored.session.session_id).await?;
            let run = if let Some(run_id) = stored.accepted.run_id() {
                Some(
                    self.product_run_snapshots(&existing)
                        .await?
                        .into_iter()
                        .find(|run| {
                            &run.run_id == run_id && &run.input_id == stored.accepted.input_id()
                        })
                        .ok_or(RuntimeError::InternalStateUnavailable {
                            component: "materialized Run history",
                        })?,
                )
            } else {
                None
            };
            return Ok(SessionMaterializationResult {
                session: existing.summary()?,
                input_id: stored.accepted.input_id().clone(),
                run,
                attachments: stored.attachments.iter().map(attachment_summary).collect(),
            });
        }

        self.permission_coordinator
            .register_scope(crate::PermissionFileScope::Session(
                stored.session.session_id.clone(),
            ))
            .await?;
        let mut controller = SessionController::new(stored.session);
        controller.scheduled = scheduled;
        let controller = Arc::new(controller);
        let goal_snapshot = stored
            .goal
            .map(crate::goal::GoalControl::try_from)
            .transpose()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "materialized Goal projection",
            })?;
        let accepted = stored.accepted;
        let projection = {
            let mut state = controller.lock_state()?;
            state.goal = goal_snapshot.clone();
            project_accepted_input(&mut state, accepted, mcp_selection)?
        };
        {
            let mut attachments =
                self.attachments
                    .write()
                    .map_err(|_| RuntimeError::InternalStateUnavailable {
                        component: "attachment registry",
                    })?;
            for attachment in &stored.attachments {
                attachments.insert(attachment.attachment_id.clone(), attachment.clone());
            }
        }
        self.sessions
            .write()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "session registry",
            })?
            .insert(session_id.clone(), controller.clone());
        let session = controller.summary()?;
        self.publish(assistant_protocol::RuntimeEvent::SessionCreated {
            session: session.clone(),
        });
        if let Some(goal) = goal_snapshot.as_ref() {
            let goal = super::product::project_goal(goal)?;
            self.publish(assistant_protocol::RuntimeEvent::GoalChanged {
                session_id: session_id.clone(),
                goal_id: goal.goal_id,
                generation: goal.generation,
            });
        }
        if let Some(revision) = projection.queue_revision {
            self.publish(assistant_protocol::RuntimeEvent::QueueChanged {
                session_id: session_id.clone(),
                revision,
            });
        }
        self.wake_queue(controller)?;
        Ok(SessionMaterializationResult {
            session,
            input_id: projection.input_id,
            run: None,
            attachments: stored.attachments.iter().map(attachment_summary).collect(),
        })
    }
}

fn validate_manifest(
    manifest: &SessionMaterializationManifest,
    staged: &[StagedSessionAttachment],
) -> RuntimeResult<()> {
    if manifest.mode == SubmitInputMode::ResumeGoal {
        return Err(RuntimeError::InvalidRequest {
            reason: "new session cannot resume a Goal",
        });
    }
    if manifest.attachments.len() > MAX_MATERIALIZATION_ATTACHMENTS
        || manifest.attachments.len() != staged.len()
    {
        return Err(RuntimeError::InvalidRequest {
            reason: "materialization attachment count is invalid",
        });
    }
    if manifest.message.trim().is_empty()
        && manifest.attachments.is_empty()
        && manifest.quotes.is_empty()
    {
        return Err(RuntimeError::InvalidRequest {
            reason: "materialization input must not be empty",
        });
    }
    let mut selection_keys = BTreeSet::new();
    let mut blob_hashes = BTreeSet::new();
    for (declared, actual) in manifest.attachments.iter().zip(staged) {
        if declared.selection_key.trim().is_empty()
            || !selection_keys.insert(declared.selection_key.as_str())
            || declared.selection_key != actual.selection_key
            || declared.original_name != actual.original_name
            || declared.size_bytes != actual.size_bytes
            || !blob_hashes.insert(actual.blob_hash.as_str())
        {
            return Err(RuntimeError::InvalidRequest {
                reason: "materialization attachment manifest does not match upload",
            });
        }
    }
    validate_quotes(&manifest.quotes)
}

fn stored_session_preview(session: &NewStoredSession) -> crate::StoredSession {
    crate::StoredSession {
        assistant_id: session.work_owner.clone(),
        contact_id: session.contact_id.clone(),
        context_management_mode: None,
        server_history_key: None,
        custom_agent: session.custom_agent.clone(),
        agent_shell_kind: session.agent_shell_kind,
        agent_shell_environment: session.agent_shell_environment.clone(),
        session_id: session.session_id.clone(),
        title: session.title.clone(),
        title_origin: session.title_origin,
        model_selection: session.model_selection.clone(),
        reasoning_effort: session.reasoning_effort,
        system_prompt: session.system_prompt.clone(),

        environment: session.environment.clone(),
        lifecycle: crate::StoredSessionLifecycle::Active,
        current_variant: session.current_variant,
        approval_mode: session.approval_mode,
        role: session.role,
        materialization_key: session.materialization_key.clone(),
        automatic_title_pending: session.automatic_title_pending,
        proxy: None,
        pc_output_hosting: None,
        body_generation: 1,
        message_count: 0,
        created_at_ms: session.created_at_ms,
        updated_at_ms: session.created_at_ms,
        archived_at_ms: None,
        is_pinned: false,
        conversation_state: crate::StoredConversationState::Available,
    }
}
