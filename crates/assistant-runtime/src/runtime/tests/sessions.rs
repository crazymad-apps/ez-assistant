use super::*;
use crate::{
    SkillActivationTrigger, SkillCandidate, SkillMetadata, SkillName, SkillNameStateChange,
    SkillPackageSource, SkillScanFuture, SkillScanRequest, SkillScanResult, SkillSource,
};

pub(super) struct StaticSkillPackageSource;

impl SkillPackageSource for StaticSkillPackageSource {
    fn scan(&self, _request: SkillScanRequest) -> SkillScanFuture<'_> {
        Box::pin(async {
            Ok(SkillScanResult {
                candidates: vec![SkillCandidate {
                    name: SkillName::parse("review").expect("name"),
                    description: "Review changes".to_owned(),
                    source: SkillSource::UserAgents,
                    plugin_name: None,
                    plugin_sha256: None,
                    workspace_root_order: None,
                    source_path: "/fixture/review".to_owned(),
                    definition_digest: format!("sha256-v1:{}", "1".repeat(64)),
                    body: "Review carefully.".to_owned(),
                    metadata: SkillMetadata::default(),
                    model_invocable: true,
                    user_invocable: true,
                }],
                diagnostics: Vec::new(),
                complete: true,
            })
        })
    }
}

#[tokio::test]
async fn plugin_skills_are_visible_in_conversation_scope_but_not_independent_management() {
    struct PluginSkills;
    impl SkillPackageSource for PluginSkills {
        fn scan(&self, request: SkillScanRequest) -> SkillScanFuture<'_> {
            Box::pin(async move {
                let mut result = StaticSkillPackageSource.scan(request).await?;
                let plugin = &mut result.candidates[0];
                plugin.source = SkillSource::Plugin;
                plugin.plugin_name = Some("review-tools".into());
                plugin.plugin_sha256 = Some("a".repeat(64));
                Ok(result)
            })
        }
    }
    let mut runtime = runtime(empty_model());
    runtime.skill_package_source = Arc::new(PluginSkills);
    // 独立技能曾被禁用，不应覆盖插件整体启用语义。
    runtime
        .store
        .set_skill_enabled(SkillNameStateChange {
            name: SkillName::parse("review").unwrap(),
            enabled: false,
            updated_at_ms: 1,
        })
        .await
        .unwrap();
    let management = runtime
        .list_skills(assistant_protocol::ListSkillsRequest::default())
        .await
        .unwrap();
    assert!(management.snapshot.skills.is_empty());
    let conversation = runtime
        .list_skills(assistant_protocol::ListSkillsRequest {
            page: None,
            session_id: None,
            include_plugins: Some(true),
            workspace_id: None,
        })
        .await
        .unwrap();
    assert_eq!(conversation.snapshot.skills.len(), 1);
    let skill = &conversation.snapshot.skills[0];
    assert_eq!(skill.plugin_name.as_deref(), Some("review-tools"));
    assert_eq!(skill.health, assistant_protocol::SkillHealthSnapshot::Ready);
    assert!(skill.enabled && skill.user_invocable);
    assert!(
        runtime
            .set_skill_enabled(assistant_protocol::SetSkillEnabledRequest {
                workspace_id: None,
                name: "review".into(),
                enabled: false,
            })
            .await
            .is_err()
    );
}

#[tokio::test]
async fn plugin_skill_wins_over_same_named_independent_skill_in_catalog_and_management() {
    struct ShadowedPluginSkills;
    impl SkillPackageSource for ShadowedPluginSkills {
        fn scan(&self, request: SkillScanRequest) -> SkillScanFuture<'_> {
            Box::pin(async move {
                let mut result = StaticSkillPackageSource.scan(request).await?;
                let independent = result.candidates[0].clone();
                let plugin = &mut result.candidates[0];
                plugin.source = SkillSource::Plugin;
                plugin.plugin_name = Some("review-tools".into());
                plugin.plugin_sha256 = Some("a".repeat(64));
                plugin.source_path = "/plugin/review".into();
                plugin.body = "Plugin review instructions.".into();
                result.candidates.push(independent);
                Ok(result)
            })
        }
    }
    let mut runtime = runtime(empty_model());
    runtime.skill_package_source = Arc::new(ShadowedPluginSkills);
    let management = runtime
        .list_skills(assistant_protocol::ListSkillsRequest::default())
        .await
        .unwrap();
    assert_eq!(management.snapshot.skills.len(), 1);
    assert_eq!(
        management.snapshot.skills[0].source,
        assistant_protocol::SkillSourceSnapshot::UserAgents
    );
    assert_eq!(
        management.snapshot.skills[0].health,
        assistant_protocol::SkillHealthSnapshot::Unavailable
    );
    let detail = runtime
        .get_skill_detail(assistant_protocol::GetSkillDetailRequest {
            workspace_id: None,
            name: "review".into(),
        })
        .await
        .unwrap();
    assert_eq!(detail.detail.unwrap().body, None);
    let conversation = runtime
        .list_skills(assistant_protocol::ListSkillsRequest {
            page: None,
            session_id: None,
            include_plugins: Some(true),
            workspace_id: None,
        })
        .await
        .unwrap();
    assert_eq!(conversation.snapshot.skills.len(), 1);
    assert_eq!(
        conversation.snapshot.skills[0].plugin_name.as_deref(),
        Some("review-tools")
    );
    assert_eq!(
        conversation.snapshot.skills[0].health,
        assistant_protocol::SkillHealthSnapshot::Ready
    );
}

/// F03：重载配置不再创建旧主控；启动时的删除步骤清除升级前遗留的旧主控。
/// 主控角色对归档、删除和分叉的限制保持不变。
#[tokio::test]
async fn config_reload_no_longer_creates_a_controller_and_retirement_removes_legacy_ones() {
    let source = Arc::new(MutableConfigSource::new(TEST_CONFIG.to_owned()));
    let runtime = AssistantRuntime::new(
        RuntimeConfig::new(NonZeroUsize::new(32).expect("capacity")),
        source,
        Arc::new(StaticModelFactory::new(empty_model())),
        Arc::new(StaticSystemPromptFactory),
        static_run_tool_factory(ToolSetSnapshot::default()),
        Arc::new(TestChildWorkspaceFactory::default()),
    );
    for _ in 0..2 {
        runtime
            .reload_config(assistant_protocol::ReloadConfigRequest::default())
            .await
            .expect("reload");
    }
    assert!(runtime.controller_summaries().await.unwrap().is_empty());
    let application = runtime
        .get_application_snapshot(Default::default())
        .await
        .expect("application snapshot")
        .snapshot
        .value;
    assert_eq!(
        application.controller_availability,
        assistant_protocol::ControllerAvailabilitySnapshot::default()
    );
    assert_eq!(application.additional_controller_count, 0);

    // 模拟升级前遗留的旧主控。
    let controller = runtime
        .create_session_inner(
            assistant_protocol::CreateSessionRequest::default(),
            crate::SessionRole::Controller,
            "主控会话",
        )
        .await
        .expect("legacy controller fixture")
        .session;
    let archive = runtime
        .archive_session(assistant_protocol::ArchiveSessionRequest {
            session_id: controller.session_id.clone(),
        })
        .await
        .expect_err("controller cannot be archived");
    assert_eq!(
        archive.to_protocol_info().code,
        assistant_protocol::RuntimeErrorCode::SessionRoleRestricted
    );
    let deletion = runtime
        .prepare_delete_session(assistant_protocol::PrepareDeleteSessionRequest {
            session_id: controller.session_id.clone(),
        })
        .await
        .expect_err("controller cannot be deleted");
    assert_eq!(
        deletion.to_protocol_info().code,
        assistant_protocol::RuntimeErrorCode::SessionRoleRestricted
    );
    let fork = runtime
        .fork_session(assistant_protocol::ForkSessionRequest {
            session_id: controller.session_id.clone(),
            fork_point: assistant_protocol::MessageId::new("missing").expect("message id"),
            expected_generation: 1,
        })
        .await
        .expect_err("controller cannot be forked");
    assert_eq!(
        fork.to_protocol_info().code,
        assistant_protocol::RuntimeErrorCode::SessionRoleRestricted
    );

    assert_eq!(runtime.retire_legacy_controllers().await.unwrap(), 1);
    assert!(runtime.controller_summaries().await.unwrap().is_empty());
    assert!(runtime.session(&controller.session_id).await.is_err());
    // 再次执行不产生变化。
    assert_eq!(runtime.retire_legacy_controllers().await.unwrap(), 0);
}

#[tokio::test]
async fn missing_configuration_does_not_create_a_controller() {
    let runtime = AssistantRuntime::new(
        RuntimeConfig::new(NonZeroUsize::new(32).expect("capacity")),
        Arc::new(MissingConfigSource),
        Arc::new(StaticModelFactory::new(empty_model())),
        Arc::new(StaticSystemPromptFactory),
        static_run_tool_factory(ToolSetSnapshot::default()),
        Arc::new(TestChildWorkspaceFactory::default()),
    );
    runtime
        .reload_config(assistant_protocol::ReloadConfigRequest::default())
        .await
        .expect("missing configuration is a diagnostic result");
    let application = runtime
        .get_application_snapshot(Default::default())
        .await
        .expect("application snapshot")
        .snapshot
        .value;
    assert!(
        application
            .session_groups
            .iter()
            .all(|group| group.sessions.is_empty())
    );
    assert!(application.providers.is_empty());
    assert!(application.model_settings.default_model.is_none());
    // F03：缺少配置时也不再创建旧主控。
    assert!(runtime.controller_summaries().await.unwrap().is_empty());
    assert_eq!(
        application.controller_availability,
        assistant_protocol::ControllerAvailabilitySnapshot::default()
    );
    assert_eq!(application.additional_controller_count, 0);
}

#[tokio::test]
async fn creates_one_frozen_system_prompt_and_empty_conversation_per_session() {
    let system_prompt_factory = Arc::new(CountingSystemPromptFactory::new());
    let runtime = runtime_with_factories(
        Arc::new(StaticModelFactory::new(empty_model())),
        system_prompt_factory.clone(),
        ToolSetSnapshot::default(),
        32,
    );
    let first = runtime
        .create_session(CreateSessionRequest {
            title: Some("First".to_owned()),
            model_selection: None,
            workspace_id: None,
        })
        .await
        .expect("first session");
    let second = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("second session");

    assert_eq!(system_prompt_factory.created(), 2);
    assert_ne!(first.session.session_id, second.session.session_id);
    assert!(first.session.session_id.as_str().starts_with("s_"));
    assert_eq!(first.session.session_id.as_str().len(), 14);
    assert_eq!(first.session.title, "First");
    assert_eq!(second.session.title, "New Session");
    assert_eq!(first.session.message_count, 0);
    assert_eq!(second.session.message_count, 0);
    assert!(first.session.active_run_id.is_none());
    assert!(second.session.active_run_id.is_none());
    assert!(
        runtime
            .conversation_snapshot(&first.session.session_id)
            .await
            .expect("first conversation")
            .messages
            .is_empty()
    );
    assert!(
        runtime
            .conversation_snapshot(&second.session.session_id)
            .await
            .expect("second conversation")
            .messages
            .is_empty()
    );

    let first_prompt = runtime
        .session_for_test(&first.session.session_id)
        .await
        .current_system_prompt()
        .expect("system prompt")
        .clone();
    let second_prompt = runtime
        .session_for_test(&second.session.session_id)
        .await
        .current_system_prompt()
        .expect("system prompt")
        .clone();
    assert_ne!(first_prompt, second_prompt);
    assert!(first.session.model_selection.is_none());
}

#[tokio::test]
async fn clear_session_rebuilds_context_and_replaces_the_in_memory_generation() {
    let system_prompt_factory = Arc::new(CountingSystemPromptFactory::new());
    let runtime = runtime_with_factories(
        Arc::new(StaticModelFactory::new(empty_model())),
        system_prompt_factory.clone(),
        ToolSetSnapshot::default(),
        32,
    );
    let created = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("create clear session");
    let original_prompt = runtime
        .session_for_test(&created.session.session_id)
        .await
        .current_system_prompt()
        .expect("system prompt")
        .clone();

    let request = assistant_protocol::ClearSessionRequest {
        session_id: created.session.session_id.clone(),
        operation_id: assistant_protocol::IdempotencyKey::new("runtime-clear-1")
            .expect("operation id"),
        expected_generation: 1,
    };
    let cleared = runtime
        .clear_session(request.clone())
        .await
        .expect("clear session");

    assert_eq!(system_prompt_factory.created(), 2);
    assert_eq!(cleared.source_generation, 1);
    assert_eq!(cleared.result_generation, 2);
    assert_eq!(
        cleared.cleanup_status,
        assistant_protocol::SessionHistoryCleanupStatus::Completed
    );
    assert_eq!(cleared.session.message_count, 0);
    assert_eq!(cleared.session.title, "New Session");
    let replacement = runtime.session_for_test(&created.session.session_id).await;
    assert_ne!(
        replacement.current_system_prompt().expect("system prompt"),
        original_prompt
    );
    assert_eq!(
        replacement
            .current_system_prompt()
            .expect("system prompt")
            .parts()
            .last()
            .map(String::as_str),
        Some("Session prompt 2")
    );
    assert!(
        runtime
            .conversation_snapshot(&created.session.session_id)
            .await
            .expect("cleared conversation")
            .messages
            .is_empty()
    );
    assert_eq!(
        runtime
            .get_session_view(assistant_protocol::GetSessionViewRequest {
                session_id: created.session.session_id.clone(),
            })
            .await
            .expect("cleared session view")
            .snapshot
            .value
            .conversation
            .generation,
        2
    );

    let replay = runtime
        .clear_session(request)
        .await
        .expect("replay clear session");
    assert_eq!(replay, cleared);
    let stale = runtime
        .clear_session(assistant_protocol::ClearSessionRequest {
            session_id: created.session.session_id,
            operation_id: assistant_protocol::IdempotencyKey::new("runtime-clear-2")
                .expect("operation id"),
            expected_generation: 1,
        })
        .await
        .expect_err("new operation cannot reuse an old generation");
    assert_eq!(
        stale.to_protocol_info().code,
        assistant_protocol::RuntimeErrorCode::SnapshotStale
    );
}

#[tokio::test]
async fn controller_session_can_be_cleared_without_changing_its_role() {
    let runtime = runtime(empty_model());
    let created = runtime
        .create_session_inner(
            CreateSessionRequest::default(),
            crate::SessionRole::Controller,
            "主控会话",
        )
        .await
        .expect("create controller");
    let cleared = runtime
        .clear_session(assistant_protocol::ClearSessionRequest {
            session_id: created.session.session_id.clone(),
            operation_id: assistant_protocol::IdempotencyKey::new("controller-clear")
                .expect("operation id"),
            expected_generation: 1,
        })
        .await
        .expect("clear controller");
    assert_eq!(cleared.result_generation, 2);
    assert_eq!(cleared.session.title, "主控会话");
    assert_eq!(
        cleared.session.role,
        assistant_protocol::SessionRoleSnapshot::Controller
    );
    assert_eq!(
        runtime
            .controller_summaries()
            .await
            .expect("controllers")
            .len(),
        1
    );
}

#[tokio::test]
async fn clear_context_preparation_failure_preserves_the_existing_generation() {
    let runtime = runtime_with_factories(
        Arc::new(StaticModelFactory::new(empty_model())),
        Arc::new(FailingClearSystemPromptFactory::new()),
        ToolSetSnapshot::default(),
        32,
    );
    let created = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("create clear preparation fixture");
    let original_prompt = runtime
        .session_for_test(&created.session.session_id)
        .await
        .current_system_prompt()
        .expect("system prompt")
        .clone();
    let error = runtime
        .clear_session(assistant_protocol::ClearSessionRequest {
            session_id: created.session.session_id.clone(),
            operation_id: assistant_protocol::IdempotencyKey::new("failing-clear")
                .expect("operation id"),
            expected_generation: 1,
        })
        .await
        .expect_err("clear preparation must fail");
    assert_eq!(
        error.to_protocol_info().code,
        assistant_protocol::RuntimeErrorCode::AgentBuildFailed
    );
    assert_eq!(
        runtime
            .get_session_view(assistant_protocol::GetSessionViewRequest {
                session_id: created.session.session_id.clone(),
            })
            .await
            .expect("unchanged session view")
            .snapshot
            .value
            .conversation
            .generation,
        1
    );
    assert_eq!(
        runtime
            .session_for_test(&created.session.session_id)
            .await
            .current_system_prompt()
            .expect("system prompt"),
        original_prompt
    );
}

#[tokio::test]
async fn skill_management_detail_reads_only_the_selected_current_body() {
    let mut runtime = runtime(empty_model());
    runtime.skill_package_source = Arc::new(StaticSkillPackageSource);

    let result = runtime
        .get_skill_detail(assistant_protocol::GetSkillDetailRequest {
            workspace_id: None,
            name: "review".to_owned(),
        })
        .await
        .expect("skill detail");
    let detail = result.detail.expect("current detail");

    assert_eq!(detail.skill.name, "review");
    assert_eq!(detail.skill.description, "Review changes");
    assert_eq!(detail.body.as_deref(), Some("Review carefully."));
    assert!(detail.diagnostics.is_empty());
}

#[tokio::test]
async fn current_skills_change_without_rewriting_frozen_system_prompt() {
    let mut runtime = runtime(empty_model());
    runtime.skill_package_source = Arc::new(StaticSkillPackageSource);
    let first = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("first session");
    let first_controller = runtime.session_for_test(&first.session.session_id).await;
    let prompt = first_controller
        .current_system_prompt()
        .expect("frozen prompt");
    assert_eq!(
        runtime
            .current_skill_catalog(&first_controller)
            .await
            .expect("current catalog")
            .definitions
            .len(),
        1
    );
    assert!(
        first_controller
            .current_system_prompt()
            .expect("system prompt")
            .parts()
            .iter()
            .any(|part| part.contains("SKILL_CATALOG_V1") && part.contains("name=\"review\""))
    );

    runtime
        .store
        .set_skill_enabled(SkillNameStateChange {
            name: SkillName::parse("review").expect("name"),
            enabled: false,
            updated_at_ms: 10,
        })
        .await
        .expect("disable skill");
    let second = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("second session");
    assert!(
        runtime
            .current_skill_catalog(
                runtime
                    .session_for_test(&second.session.session_id)
                    .await
                    .as_ref()
            )
            .await
            .expect("second catalog")
            .definitions
            .is_empty()
    );
    assert!(
        runtime
            .current_skill_catalog(&first_controller)
            .await
            .expect("current catalog")
            .definitions
            .is_empty()
    );
    assert_eq!(
        first_controller
            .current_system_prompt()
            .expect("unchanged prompt"),
        prompt
    );
}

#[tokio::test]
async fn user_skill_activation_is_frozen_with_queue_and_conversation_projections() {
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(false),
        8_192,
        [ModelScript::Events(message_events(&assistant_text(
            "skill-answer",
            "done",
        )))],
    ));
    let store = Arc::new(crate::storage::VolatileRuntimeStore::default());
    let mut runtime = runtime_with_store(
        model.clone(),
        store.clone(),
        RuntimeConfig::new(NonZeroUsize::new(32).unwrap()),
    )
    .await;
    runtime.skill_package_source = Arc::new(StaticSkillPackageSource);
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session")
        .session
        .session_id;
    let controller = runtime.session_for_test(&session_id).await;
    controller.lock_state().expect("state").resume_required = true;

    let submitted = runtime
        .submit_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            session_id: session_id.clone(),
            message: "review this change".to_owned(),
            variant: assistant_protocol::AgentVariant::Build,
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: Some("review".to_owned()),
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("submit skill input");
    let queue =
        crate::runtime::product::queue_snapshot(&controller, &Default::default()).expect("queue");
    assert_eq!(store.selection_control_counts(&session_id).unwrap(), (1, 0));
    assert_eq!(
        queue.items[0]
            .as_message()
            .expect("message")
            .skill
            .as_ref()
            .map(|tag| tag.name.as_str()),
        Some("review")
    );
    {
        let state = controller.lock_state().expect("state");
        let input = state.inputs.get(&submitted.input_id).expect("input");
        let message = input
            .stored
            .queued_message
            .as_ref()
            .expect("queued message");
        assert!(message.parts.iter().any(|part| {
            matches!(part, UserPart::InternalContext(part)
                if part.kind == "skill_activation"
                    && part.text.contains("Review carefully."))
        }));
        assert_eq!(state.skill_activations.len(), 1);
    }

    let disabled = runtime
        .set_skill_enabled(assistant_protocol::SetSkillEnabledRequest {
            workspace_id: None,
            name: "review".to_owned(),
            enabled: false,
        })
        .await
        .expect("disable current discovery");
    assert_eq!(
        disabled.snapshot.skills[0].health,
        assistant_protocol::SkillHealthSnapshot::Disabled
    );
    assert_eq!(
        crate::runtime::product::queue_snapshot(&controller, &Default::default())
            .expect("queue")
            .items[0]
            .as_message()
            .expect("message")
            .skill
            .as_ref()
            .map(|tag| tag.name.as_str()),
        Some("review")
    );

    let queued_before = store
        .load_session_state(&session_id)
        .await
        .unwrap()
        .state
        .inputs[0]
        .clone();
    runtime
        .shutdown(assistant_protocol::ShutdownRuntimeRequest::default())
        .await
        .unwrap();
    drop(controller);
    drop(runtime);
    let mut runtime = runtime_with_store(
        model.clone(),
        store.clone(),
        RuntimeConfig::new(NonZeroUsize::new(32).unwrap()),
    )
    .await;
    runtime.skill_package_source = Arc::new(StaticSkillPackageSource);
    let controller = runtime.session_for_test(&session_id).await;
    assert_eq!(
        store
            .load_session_state(&session_id)
            .await
            .unwrap()
            .state
            .inputs[0],
        queued_before
    );
    assert_eq!(store.selection_control_counts(&session_id).unwrap(), (1, 0));
    assert!(model.take_requests().is_empty());
    let revision = controller.lock_state().expect("state").queue_revision;
    runtime
        .resume_queued_input(assistant_protocol::ResumeQueuedInputRequest {
            session_id: session_id.clone(),
            input_id: None,
            expected_revision: revision,
        })
        .await
        .expect("resume queue");
    assert_eq!(
        wait_for_terminal(
            &runtime,
            &session_id,
            &runtime
                .wait_for_input_claim(&session_id, &submitted.input_id)
                .await
                .unwrap()
                .run_id
        )
        .await
        .status,
        assistant_protocol::RunStatus::Completed
    );
    let view = runtime
        .get_session_view(assistant_protocol::GetSessionViewRequest {
            session_id: session_id.clone(),
        })
        .await
        .expect("session view")
        .snapshot
        .value;
    assert_eq!(store.selection_control_counts(&session_id).unwrap(), (0, 0));
    assert!(matches!(
        &view.conversation.items[0],
        assistant_protocol::ConversationItem::User(user)
            if user.skill.as_ref().is_some_and(|tag| tag.name == "review")
    ));
    assert_eq!(view.active_skills.len(), 1);
    assert_eq!(view.active_skills[0].tag.name, "review");
    assert_eq!(
        runtime
            .list_skills(assistant_protocol::ListSkillsRequest::default())
            .await
            .expect("live list")
            .snapshot
            .skills[0]
            .name,
        "review"
    );
    let forked = runtime
        .fork_session(assistant_protocol::ForkSessionRequest {
            session_id: session_id.clone(),
            fork_point: assistant_protocol::MessageId::new("skill-answer").expect("message id"),
            expected_generation: view.conversation.generation,
        })
        .await
        .expect("fork activated prefix");
    let fork_view = runtime
        .get_session_view(assistant_protocol::GetSessionViewRequest {
            session_id: forked.session.session_id.clone(),
        })
        .await
        .expect("fork view")
        .snapshot
        .value;
    assert_eq!(fork_view.active_skills.len(), 1);
    assert_eq!(fork_view.active_skills[0].tag.name, "review");
    assert!(matches!(
        &fork_view.conversation.items[0],
        assistant_protocol::ConversationItem::User(user)
            if user.skill.as_ref().is_some_and(|tag| tag.name == "review")
    ));
    assert_eq!(
        store
            .selection_control_counts(&forked.session.session_id)
            .unwrap(),
        (0, 0)
    );
    let loaded = store.load_session_state(&session_id).await.unwrap();
    assert_eq!(loaded.state.skill_activations.len(), 1);
    assert!(loaded.state.inputs[0].skill_activation.is_some());
    let history = store
        .load_conversation_history(assistant_protocol::ConversationOwner::MainSession {
            session_id: session_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        history.facts.skill_activations,
        loaded.state.skill_activations
    );
    assert_eq!(model.take_requests().len(), 1);
    drop(runtime);
    let restarted = runtime_with_store(
        model.clone(),
        store.clone(),
        RuntimeConfig::new(NonZeroUsize::new(32).unwrap()),
    )
    .await;
    for id in [session_id, forked.session.session_id] {
        let view = restarted
            .get_session_view(assistant_protocol::GetSessionViewRequest {
                session_id: id.clone(),
            })
            .await
            .unwrap()
            .snapshot
            .value;
        assert_eq!(view.active_skills.len(), 1);
        assert_eq!(view.active_skills[0].tag.name, "review");
        assert_eq!(store.selection_control_counts(&id).unwrap(), (0, 0));
    }
    assert!(model.take_requests().is_empty());
}

#[tokio::test]
async fn model_load_skill_commits_hidden_activation_and_continues_at_the_next_run_step() {
    let tool_turn = AssistantMessage {
        purpose: agent_types::AssistantMessagePurpose::ModelResponse,
        id: MessageId::new("model-skill-tool-turn").expect("message id"),
        model: ModelIdentity::new(
            ProviderId::new("fixture").expect("provider id"),
            "fixture-model",
        ),
        parts: vec![AssistantPart::ToolCall(ToolCall {
            id: ToolCallId::new("model-skill-call").expect("call id"),
            name: ToolName::new("load_skill").expect("tool name"),
            arguments: json!({"name": "review"}),
        })],
        finish_reason: FinishReason::ToolCalls,
        usage: None,
    };
    let final_message = assistant_text("model-skill-final", "reviewed");
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        [
            ModelScript::Events(message_events(&tool_turn)),
            ModelScript::Events(message_events(&final_message)),
        ],
    ));
    let store = Arc::new(crate::storage::VolatileRuntimeStore::default());
    let mut runtime = runtime_with_store(
        model.clone(),
        store.clone(),
        RuntimeConfig::new(NonZeroUsize::new(32).unwrap()),
    )
    .await;
    runtime.skill_package_source = Arc::new(StaticSkillPackageSource);
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session")
        .session
        .session_id;
    let submitted = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            session_id: session_id.clone(),
            message: "review with a skill".to_owned(),
            variant: assistant_protocol::AgentVariant::Build,
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("submit");
    assert_eq!(
        wait_for_terminal(&runtime, &session_id, &submitted.run.run_id)
            .await
            .status,
        assistant_protocol::RunStatus::Completed
    );

    let conversation = runtime
        .conversation_snapshot(&session_id)
        .await
        .expect("conversation");
    let activation_message = conversation
        .messages
        .iter()
        .find_map(|message| match message {
            ConversationMessage::User(message)
                if message.origin == agent_types::UserMessageOrigin::Runtime =>
            {
                Some(message)
            }
            _ => None,
        })
        .expect("hidden activation message");
    assert_eq!(
        activation_message.transcript_visibility,
        agent_types::TranscriptVisibility::Hidden
    );
    assert!(activation_message.parts.iter().any(|part| {
        matches!(
            part,
            UserPart::InternalContext(part)
                if part.kind == "skill_activation"
                    && part.text.contains("trigger: model")
                    && part.text.contains("Review carefully.")
        )
    }));
    assert!(matches!(
        conversation.messages.last(),
        Some(ConversationMessage::Assistant(message)) if message.id == final_message.id
    ));
    let controller = runtime.session_for_test(&session_id).await;
    {
        let state = controller.lock_state().expect("state");
        assert_eq!(state.skill_activations.len(), 1);
        assert_eq!(
            state.skill_activations[0].trigger,
            SkillActivationTrigger::Model
        );
        let run = state.runs.get(&submitted.run.run_id).expect("run");
        assert_eq!(run.message_step(&activation_message.id), Some(1));
        assert_eq!(run.message_step(&final_message.id), Some(2));
    }
    assert_eq!(store.selection_control_counts(&session_id).unwrap(), (0, 0));
    let loaded = store.load_session_state(&session_id).await.unwrap();
    let history = store
        .load_conversation_history(assistant_protocol::ConversationOwner::MainSession {
            session_id,
        })
        .await
        .unwrap();
    assert_eq!(
        history.facts.skill_activations,
        loaded.state.skill_activations
    );
    assert_eq!(loaded.state.skill_activations.len(), 1);

    let requests = model.take_requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].conversation.messages.iter().any(|message| {
        matches!(message, ConversationMessage::User(message) if message.id == activation_message.id)
    }));
}

#[tokio::test]
async fn goal_and_skill_keep_objective_clean_and_internal_boundaries_ordered() {
    let mut runtime = runtime(Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        [],
    )));
    runtime.skill_package_source = Arc::new(StaticSkillPackageSource);
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session")
        .session
        .session_id;
    let controller = runtime.session_for_test(&session_id).await;
    controller.lock_state().expect("state").resume_required = true;
    let submitted = runtime
        .submit_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::StartGoal,
            session_id,
            message: "ship release".to_owned(),
            variant: assistant_protocol::AgentVariant::Build,
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: Some("review".to_owned()),
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("submit Goal with skill");
    let state = controller.lock_state().expect("state");
    let goal = state.goal.as_ref().expect("Goal");
    assert_eq!(goal.objective.payload.len(), 1);
    let message = state
        .inputs
        .get(&submitted.input_id)
        .and_then(|input| input.stored.queued_message.as_ref())
        .expect("queued message");
    let kinds = message
        .parts
        .iter()
        .filter_map(|part| match part {
            UserPart::InternalContext(part) => Some(part.kind.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec!["agent_variant", "goal_start", "skill_activation"]
    );
}

#[tokio::test]
async fn list_and_get_are_deterministic_and_unknown_session_is_structured() {
    let runtime = runtime(empty_model());
    let first = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("first session");
    let second = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("second session");

    let listed = runtime
        .list_sessions(ListSessionsRequest::default())
        .await
        .expect("list sessions");
    let listed_ids = listed
        .sessions
        .iter()
        .map(|session| session.session_id.clone())
        .collect::<Vec<_>>();
    let mut expected = vec![first.session.clone(), second.session.clone()];
    expected.sort_by(|left, right| {
        right
            .is_pinned
            .cmp(&left.is_pinned)
            .then_with(|| right.updated_at_ms.cmp(&left.updated_at_ms))
            .then_with(|| left.session_id.cmp(&right.session_id))
    });
    let expected_ids = expected
        .into_iter()
        .map(|session| session.session_id)
        .collect::<Vec<_>>();
    assert_eq!(listed_ids, expected_ids);
    assert_eq!(
        runtime
            .get_session(GetSessionRequest {
                session_id: second.session.session_id.clone(),
            })
            .await
            .expect("get session")
            .session,
        second.session
    );

    let missing = SessionId::new("missing").expect("session id");
    assert!(matches!(
        runtime.get_session(GetSessionRequest {
            session_id: missing.clone()
        }).await,
        Err(RuntimeError::SessionNotFound { session_id }) if session_id == missing
    ));
}

#[tokio::test]
async fn model_factory_failure_atomically_commits_the_user_message_and_input() {
    let runtime = runtime_with_factories(
        Arc::new(FailingModelFactory),
        Arc::new(StaticSystemPromptFactory),
        ToolSetSnapshot::default(),
        32,
    );
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session");
    let submitted = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session.session.session_id.clone(),
            message: "preserve this input".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("input is durably accepted before model compilation");
    assert_eq!(
        wait_for_terminal(&runtime, &session.session.session_id, &submitted.run.run_id)
            .await
            .status,
        assistant_protocol::RunStatus::Failed
    );
    let conversation = runtime
        .conversation_snapshot(&session.session.session_id)
        .await
        .expect("conversation");
    assert_eq!(conversation.messages.len(), 1);
    assert!(matches!(
        &conversation.messages[0],
        ConversationMessage::User(message)
            if message.parts.iter().any(
                |part| matches!(part, UserPart::Text(text) if text.text == "preserve this input")
            )
    ));
    assert_eq!(
        runtime
            .get_session(GetSessionRequest {
                session_id: session.session.session_id
            })
            .await
            .expect("session")
            .session
            .queued_input_count,
        0
    );
}

#[tokio::test]
async fn assistant_creation_is_atomic_idempotent_and_separate_from_legacy_controller() {
    use assistant_protocol::{
        CreateAssistantRequest, CustomAgentConfig, CustomAgentSelection, CustomAgentSource,
        SavePersonalAgentRequest, UpdateAssistantRequest,
    };
    let runtime = runtime(empty_model());
    runtime
        .save_personal_agent(SavePersonalAgentRequest {
            expected_revision: None,
            config: CustomAgentConfig {
                name: "review".into(),
                description: String::new(),
                prompt: "Review".into(),
                skills: vec![],
                mcp: vec![],
            },
        })
        .await
        .unwrap();
    let expert = CustomAgentSelection {
        name: "review".into(),
        source: CustomAgentSource::Personal,
    };
    let create = CreateAssistantRequest {
        work_model_selection: None,
        reasoning_effort: None,
        work_reasoning_effort: None,
        work_instructions: String::new(),
        digest_interval_minutes: None,
        name: "  助理  ".into(),
        model_selection: None,
        specialist_agents: vec![expert.clone()],
        capabilities: Default::default(),
        idempotency_key: assistant_protocol::IdempotencyKey::new("same").unwrap(),
    };
    let (first, retried) = tokio::join!(
        runtime.create_assistant(create.clone()),
        runtime.create_assistant(create)
    );
    let a = first.unwrap();
    assert_eq!(a, retried.unwrap());
    assert_eq!(a.specialist_agents, [expert]);
    // 协作侧列表只含不属于助理的会话；这里用一个普通会话代替已删除的旧主控做对照。
    let regular = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session;
    assert_eq!(runtime.list_assistants().await.unwrap().assistants.len(), 1);
    let rows = runtime
        .list_sessions(Default::default())
        .await
        .unwrap()
        .sessions;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].session_id, regular.session_id);
    let patch = |value| serde_json::from_value::<UpdateAssistantRequest>(value).unwrap();
    let update = runtime
        .update_assistant(patch(
            serde_json::json!({"assistant_id":a.assistant_id,"name":"独立","specialist_agents":[]}),
        ))
        .await
        .unwrap();
    assert_eq!(update.name, "独立");
    assert!(update.specialist_agents.is_empty());
    let bad = runtime
        .update_assistant(patch(serde_json::json!({
            "assistant_id": a.assistant_id, "name": "覆盖",
            "specialist_agents": [{"name": "missing", "source": {"type": "personal"}}],
        })))
        .await;
    assert!(matches!(bad, Err(RuntimeError::InvalidRequest { .. })));
    assert_eq!(
        runtime.list_assistants().await.unwrap().assistants[0].assistant,
        update
    );
}

#[tokio::test]
async fn assistant_inbox_retries_and_failed_runs_keep_one_durable_message() {
    use assistant_protocol::{
        AssistantOwnerStatus, CreateAssistantRequest, GetAssistantChatRequest,
        SendAssistantMessageRequest,
    };
    let runtime = Arc::new(runtime(empty_model()));
    runtime.start_assistant_chat().await.unwrap();
    let assistant = runtime
        .create_assistant(
            serde_json::from_value::<CreateAssistantRequest>(
                serde_json::json!({"name":"test","idempotency_key":"create"}),
            )
            .unwrap(),
        )
        .await
        .unwrap()
        .assistant_id;
    let request: SendAssistantMessageRequest = serde_json::from_value(serde_json::json!({
        "assistant_id": assistant, "idempotency_key": "retry", "parts": [{"type":"text","text":"保存原文"}]
    }))
    .unwrap();
    let mut events = runtime.subscribe_events();
    let (first, retry) = tokio::join!(
        runtime.send_assistant_message(request.clone()),
        runtime.send_assistant_message(request)
    );
    let original = first.unwrap();
    assert_eq!(original.message_id, retry.unwrap().message_id);
    let page = GetAssistantChatRequest {
        assistant_id: assistant.clone(),
        contact_id: None,
        before_sequence: None,
        limit: None,
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let event = events.recv().await.unwrap();
            if let assistant_protocol::RuntimeEvent::AssistantChatChanged { assistant_id, .. } =
                event
                && assistant_id == assistant
            {
                let messages = runtime
                    .get_assistant_chat(page.clone())
                    .await
                    .unwrap()
                    .messages;
                assert_eq!(messages.len(), 1);
                assert_eq!(messages[0].parts, original.parts);
                if messages[0].owner_status == Some(AssistantOwnerStatus::Failed) {
                    break;
                }
            }
        }
    })
    .await
    .expect("IM reflects processing failure");
    runtime.shutdown(ShutdownRuntimeRequest {}).await.unwrap();
}

#[tokio::test]
async fn assistant_confirmation_expires_and_marked_owner_is_recovered_without_replaying_input() {
    use assistant_protocol::{DeleteAssistantRequest, PrepareDeleteAssistantRequest};
    let store = Arc::new(crate::storage::VolatileRuntimeStore::default());
    let config = || RuntimeConfig::new(NonZeroUsize::new(32).unwrap());
    let runtime = Arc::new(runtime_with_store(empty_model(), store.clone(), config()).await);
    let create = |key: &str| {
        serde_json::from_value(serde_json::json!({"name":key,"idempotency_key":key})).unwrap()
    };
    let owner = runtime
        .create_assistant(create("owner"))
        .await
        .unwrap()
        .assistant_id;
    let other = runtime
        .create_assistant(create("other"))
        .await
        .unwrap()
        .assistant_id;
    let prepare = PrepareDeleteAssistantRequest {
        assistant_id: owner.clone(),
    };
    let token = runtime
        .prepare_delete_assistant(prepare.clone())
        .await
        .unwrap()
        .confirmation_token;
    runtime
        .delete_confirmations
        .lock()
        .unwrap()
        .get_mut(&token)
        .unwrap()
        .expires_at_ms = 0;
    assert!(
        runtime
            .delete_assistant(DeleteAssistantRequest {
                assistant_id: owner.clone(),
                confirmation_token: token
            })
            .await
            .is_err()
    );
    assert_eq!(runtime.list_assistants().await.unwrap().assistants.len(), 2);
    let mut events = runtime.subscribe_events();
    let token = runtime
        .prepare_delete_assistant(prepare)
        .await
        .unwrap()
        .confirmation_token;
    runtime
        .delete_assistant(DeleteAssistantRequest {
            assistant_id: owner.clone(),
            confirmation_token: token,
        })
        .await
        .unwrap();
    assert!(
        matches!(events.recv().await.unwrap(),RuntimeEvent::AssistantDeleted{assistant_id} if assistant_id==owner)
    );
    let session = store
        .assistant_deletion_scope(other.clone())
        .await
        .unwrap()
        .unwrap()
        .sessions
        .remove(0);
    store.mark_assistant_deleting(other, 1).await.unwrap();
    drop(runtime);
    let recovered = runtime_with_store(empty_model(), store, config()).await;
    assert!(
        recovered
            .list_assistants()
            .await
            .unwrap()
            .assistants
            .is_empty()
    );
    assert!(recovered.session(&session).await.is_err());
}

#[tokio::test]
async fn assistant_deletion_returns_while_a_session_stays_busy_and_finishes_later() {
    use assistant_protocol::{DeleteAssistantRequest, PrepareDeleteAssistantRequest};
    let store = Arc::new(crate::storage::VolatileRuntimeStore::default());
    let config = RuntimeConfig::new(NonZeroUsize::new(32).unwrap());
    let runtime = Arc::new(runtime_with_store(empty_model(), store.clone(), config).await);
    let assistant = runtime
        .create_assistant(
            serde_json::from_value(serde_json::json!({"name":"busy","idempotency_key":"busy"}))
                .unwrap(),
        )
        .await
        .unwrap()
        .assistant_id;
    let controller = store
        .assistant_deletion_scope(assistant.clone())
        .await
        .unwrap()
        .unwrap()
        .sessions
        .remove(0);
    let session = runtime.session(&controller).await.unwrap();
    // 模拟不响应取消的执行：删除请求不能无限等待它停下。
    session.lock_state().unwrap().is_queue_driver_running = true;
    let token = runtime
        .prepare_delete_assistant(PrepareDeleteAssistantRequest {
            assistant_id: assistant.clone(),
        })
        .await
        .unwrap()
        .confirmation_token;
    let removed = runtime
        .delete_assistant(DeleteAssistantRequest {
            assistant_id: assistant.clone(),
            confirmation_token: token,
        })
        .await
        .unwrap();
    assert_eq!(removed, vec![controller.clone()]);
    assert!(
        runtime
            .list_assistants()
            .await
            .unwrap()
            .assistants
            .is_empty()
    );
    assert!(runtime.session(&controller).await.is_ok());

    session.lock_state().unwrap().is_queue_driver_running = false;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while runtime.session(&controller).await.is_ok() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("background deletion finishes once the session is idle");
    assert!(
        store
            .assistant_deletion_scope(assistant)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn assistant_deletion_deadline_covers_admission_and_post_commit_locks() {
    use assistant_protocol::{DeleteAssistantRequest, PrepareDeleteAssistantRequest};
    let store = Arc::new(crate::storage::VolatileRuntimeStore::default());
    let runtime = Arc::new(
        runtime_with_store(
            empty_model(),
            store.clone(),
            RuntimeConfig::new(NonZeroUsize::new(32).unwrap()),
        )
        .await,
    );
    let assistant = runtime
        .create_assistant(
            serde_json::from_value(serde_json::json!({"name":"queued","idempotency_key":"queued"}))
                .unwrap(),
        )
        .await
        .unwrap()
        .assistant_id;
    let controller = store
        .assistant_deletion_scope(assistant.clone())
        .await
        .unwrap()
        .unwrap()
        .sessions
        .remove(0);
    let session = runtime.session(&controller).await.unwrap();
    let token = runtime
        .prepare_delete_assistant(PrepareDeleteAssistantRequest {
            assistant_id: assistant.clone(),
        })
        .await
        .unwrap()
        .confirmation_token;
    let request = DeleteAssistantRequest {
        assistant_id: assistant,
        confirmation_token: token,
    };
    let guard = runtime.operation_gate.read().await;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        runtime.delete_assistant_with_notification(
            request.clone(),
            tokio::time::Instant::now() + std::time::Duration::from_millis(80),
            move |_| {
                let _ = tx.send(());
            },
        ),
    )
    .await
    .unwrap();
    assert!(matches!(
        result,
        Err(RuntimeError::AssistantDeletionTimeout)
    ));
    drop(guard);
    assert!(rx.await.is_err());
    assert_eq!(runtime.list_assistants().await.unwrap().assistants.len(), 1);

    // 同一 token 可安全重试。持久标记已成功，即使 Session mutation 仍被占用也返回已受理。
    let mutation = session.mutation().await;
    let (marked_tx, marked_rx) = tokio::sync::oneshot::channel();
    let ids = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        runtime.delete_assistant_with_notification(
            request,
            tokio::time::Instant::now() + std::time::Duration::from_millis(100),
            move |sessions| {
                let _ = marked_tx.send(sessions);
            },
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(ids, vec![controller.clone()]);
    assert_eq!(marked_rx.await.unwrap(), ids);
    assert!(
        runtime
            .list_assistants()
            .await
            .unwrap()
            .assistants
            .is_empty()
    );
    drop(mutation);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while runtime.session(&controller).await.is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
