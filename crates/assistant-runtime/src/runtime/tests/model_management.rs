//! 易失 Store 与可控发现验证真实 Runtime 接纳边界，无数据库和外网。
use super::*;
use crate::{
    DiscoveredModel, ModelDiscoveryError, ModelDiscoveryErrorKind, ModelDiscoveryFuture,
    ModelDiscoveryRequest,
};
use assistant_protocol::{
    CreateProviderRequest, ModelConfigurationSource, ModelDiscoveryFormat, ModelFeatureSupport,
    ModelParameters, ModelSelection, ModelTokenLimit, ProviderConnection, ProviderCredentialChange,
    ProviderProtocolPreference, ProviderType, SaveModelFixedConfigRequest, UpdateProviderRequest,
};

#[derive(Default)]
struct DiscoveryFactory {
    model: Option<Arc<ScriptedModelService>>,
    fetches: AtomicUsize,
    discovery_timeouts: Mutex<Vec<(Duration, Duration)>>,
    history_bindings: Mutex<Vec<Option<String>>>,
    compiled_limits: Mutex<Vec<(u64, Option<u64>)>>,
    offline: AtomicBool,
    complete_metadata: AtomicBool,
    block: AtomicBool,
    entered: Notify,
    release: Notify,
}
impl ModelServiceFactory for DiscoveryFactory {
    fn create_model(
        &self,
        request: ModelServiceFactoryRequest<'_>,
    ) -> Result<ModelServiceBundle, ModelServiceFactoryError> {
        self.history_bindings
            .lock()
            .unwrap()
            .push(request.server_history_binding.map(str::to_owned));
        self.compiled_limits
            .lock()
            .unwrap()
            .push((request.context_window_tokens, request.max_input_tokens));
        Ok(ModelServiceBundle::text_only(
            self.model
                .as_ref()
                .map_or_else(empty_model, |model| model.clone() as Arc<dyn ModelService>),
        ))
    }
    fn discover_models<'a>(
        &'a self,
        request: ModelDiscoveryRequest<'a>,
    ) -> ModelDiscoveryFuture<'a> {
        Box::pin(async move {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            self.discovery_timeouts
                .lock()
                .unwrap()
                .push((request.connect_timeout, request.request_timeout));
            if self.block.swap(false, Ordering::SeqCst) {
                self.entered.notify_one();
                self.release.notified().await;
            }
            if self.offline.load(Ordering::SeqCst) {
                return Err(ModelDiscoveryError::new(
                    ModelDiscoveryErrorKind::Unavailable,
                ));
            }
            Ok(vec![DiscoveredModel {
                configuration: None,
                model_id: "org/model".into(),
                display_name: None,
                metadata: if self.complete_metadata.load(Ordering::SeqCst) {
                    if self.model.is_some() {
                        model_fixture::parameters()
                    } else {
                        parameters()
                    }
                } else {
                    ModelParameters::default()
                },
            }])
        })
    }
}
fn connection() -> ProviderConnection {
    ProviderConnection {
        display_name: "Test provider".into(),
        provider_type: ProviderType::Openai,
        endpoint: "https://example.test/v1".into(),
        protocol_preference: ProviderProtocolPreference::ChatCompletions,
        models_path: "/v1/models".into(),
        discovery_format: ModelDiscoveryFormat::OpenAi,
        server_history_enabled: false,
        server_history_support_override: None,
    }
}
fn parameters() -> ModelParameters {
    ModelParameters {
        context_window_tokens: ModelTokenLimit::Known(8192.try_into().unwrap()),
        max_output_tokens: ModelTokenLimit::Known(1024.try_into().unwrap()),
        streaming: ModelFeatureSupport::Supported,
        image_input: ModelFeatureSupport::Unsupported,
        tool_calls: ModelFeatureSupport::Unsupported,
        reasoning: ModelFeatureSupport::Unsupported,
        ..Default::default()
    }
}
fn fixture(factory: Arc<DiscoveryFactory>) -> Arc<AssistantRuntime> {
    Arc::new(AssistantRuntime::new(
        RuntimeConfig::new(NonZeroUsize::new(64).unwrap()),
        Arc::new(MissingConfigSource),
        factory,
        Arc::new(StaticSystemPromptFactory),
        static_run_tool_factory(ToolRegistry::new().snapshot()),
        Arc::new(TestChildWorkspaceFactory::default()),
    ))
}
async fn create(runtime: &AssistantRuntime) -> ModelSelection {
    let provider = runtime
        .create_provider(CreateProviderRequest {
            connection: connection(),
            credential: ProviderCredentialChange::Replace(assistant_protocol::SecretValue::new(
                "private-provider-key".into(),
            )),
        })
        .await
        .unwrap();
    assert!(provider.has_api_key);
    assert!(
        !serde_json::to_string(&provider)
            .unwrap()
            .contains("private-provider-key")
    );
    ModelSelection {
        source: assistant_protocol::ModelSelectionSource::Local,
        provider_instance_id: provider.provider_instance_id,
        model_id: "org/model".into(),
    }
}
#[tokio::test]
async fn first_fixed_save_requires_local_catalog_identity_and_all_reads_stay_offline() {
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory.clone());
    let selection = create(&runtime).await;
    let forged = ModelSelection {
        model_id: "absent".into(),
        ..selection.clone()
    };
    assert!(
        runtime
            .save_model_fixed_config(SaveModelFixedConfigRequest {
                origin: assistant_protocol::ModelConfigOrigin::Online,
                selection: forged,
                parameters: parameters()
            })
            .await
            .is_err()
    );
    assert_eq!(factory.fetches.load(Ordering::SeqCst), 0);
    runtime
        .refresh_provider_models(selection.provider_instance_id.clone())
        .await
        .unwrap();
    let saved = runtime
        .save_model_fixed_config(SaveModelFixedConfigRequest {
            origin: assistant_protocol::ModelConfigOrigin::Online,
            selection: selection.clone(),
            parameters: parameters(),
        })
        .await
        .unwrap();
    factory.offline.store(true, Ordering::SeqCst);
    let before = factory.fetches.load(Ordering::SeqCst);
    let current = runtime
        .get_model_configuration(selection.clone().into())
        .await
        .unwrap();
    assert_eq!(current.source, ModelConfigurationSource::Fixed);
    assert_eq!(current.parameters, saved.parameters);
    let mut next = parameters();
    next.max_output_tokens = ModelTokenLimit::Known(512.try_into().unwrap());
    runtime
        .save_model_fixed_config(SaveModelFixedConfigRequest {
            origin: assistant_protocol::ModelConfigOrigin::Online,
            selection: selection.clone(),
            parameters: next.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        runtime
            .get_model_configuration(selection.clone().into())
            .await
            .unwrap()
            .parameters,
        next
    );
    runtime
        .reset_model_fixed_config(selection.clone())
        .await
        .unwrap();
    runtime
        .reset_model_fixed_config(selection.clone())
        .await
        .unwrap();
    assert_eq!(factory.fetches.load(Ordering::SeqCst), before);
    assert!(
        runtime
            .get_model_configuration(selection.into())
            .await
            .is_ok()
    );
    assert_eq!(factory.fetches.load(Ordering::SeqCst), before);
}
#[tokio::test]
async fn provider_edit_is_not_blocked_by_discovery_and_late_result_is_rejected() {
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory.clone());
    let selection = create(&runtime).await;
    factory.block.store(true, Ordering::SeqCst);
    let request_runtime = runtime.clone();
    let id = selection.provider_instance_id.clone();
    let pending = tokio::spawn(async move { request_runtime.refresh_provider_models(id).await });
    factory.entered.notified().await;
    tokio::time::timeout(
        Duration::from_secs(1),
        runtime.update_provider(UpdateProviderRequest {
            source: assistant_protocol::ModelSelectionSource::Local,
            provider_instance_id: selection.provider_instance_id,
            connection: connection(),
            credential: ProviderCredentialChange::Unchanged,
        }),
    )
    .await
    .unwrap()
    .unwrap();
    factory.release.notify_one();
    assert!(matches!(
        pending.await.unwrap(),
        Err(RuntimeError::ConfigurationConflict)
    ));
}

#[tokio::test]
async fn catalog_list_is_local_and_explicit_refresh_uses_fixed_budgets() {
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory.clone());
    let selection = create(&runtime).await;
    let empty = runtime
        .list_provider_models(selection.provider_instance_id.clone())
        .await
        .unwrap();
    assert!(empty.models.is_empty());
    assert_eq!(empty.refreshed_at_ms, None);
    assert!(!empty.connection_changed);
    assert_eq!(factory.fetches.load(Ordering::SeqCst), 0);

    let refreshed = runtime
        .refresh_provider_models(selection.provider_instance_id.clone())
        .await
        .unwrap();
    assert_eq!(refreshed.models.len(), 1);
    assert!(refreshed.refreshed_at_ms.is_some());
    assert!(!refreshed.connection_changed);
    assert_eq!(factory.fetches.load(Ordering::SeqCst), 1);
    assert_eq!(
        factory.discovery_timeouts.lock().unwrap().as_slice(),
        [(Duration::from_secs(5), Duration::from_secs(20))]
    );
    assert_eq!(
        runtime
            .list_provider_models(selection.provider_instance_id)
            .await
            .unwrap(),
        refreshed
    );
    assert_eq!(factory.fetches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn failed_refresh_preserves_last_successful_catalog() {
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory.clone());
    let selection = create(&runtime).await;
    let previous = runtime
        .refresh_provider_models(selection.provider_instance_id.clone())
        .await
        .unwrap();
    factory.offline.store(true, Ordering::SeqCst);
    assert!(matches!(
        runtime
            .refresh_provider_models(selection.provider_instance_id.clone())
            .await,
        Err(RuntimeError::ModelDiscoveryFailed { .. })
    ));
    assert_eq!(
        runtime
            .list_provider_models(selection.provider_instance_id)
            .await
            .unwrap(),
        previous
    );
}

#[tokio::test]
async fn only_discovery_input_changes_mark_an_existing_catalog_stale() {
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory);
    let selection = create(&runtime).await;
    runtime
        .refresh_provider_models(selection.provider_instance_id.clone())
        .await
        .unwrap();

    let mut display_only = connection();
    display_only.display_name = "Renamed provider".into();
    display_only.protocol_preference = ProviderProtocolPreference::Responses;
    runtime
        .update_provider(UpdateProviderRequest {
            source: assistant_protocol::ModelSelectionSource::Local,
            provider_instance_id: selection.provider_instance_id.clone(),
            connection: display_only.clone(),
            credential: ProviderCredentialChange::Unchanged,
        })
        .await
        .unwrap();
    assert!(
        !runtime
            .list_provider_models(selection.provider_instance_id.clone())
            .await
            .unwrap()
            .connection_changed
    );

    display_only.models_path = "/v1/other-models".into();
    runtime
        .update_provider(UpdateProviderRequest {
            source: assistant_protocol::ModelSelectionSource::Local,
            provider_instance_id: selection.provider_instance_id.clone(),
            connection: display_only,
            credential: ProviderCredentialChange::Unchanged,
        })
        .await
        .unwrap();
    assert!(
        runtime
            .list_provider_models(selection.provider_instance_id)
            .await
            .unwrap()
            .connection_changed
    );
}
#[tokio::test]
async fn deletion_during_first_fixed_save_cannot_resurrect_provider_or_fixed_record() {
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory.clone());
    let selection = create(&runtime).await;
    runtime
        .refresh_provider_models(selection.provider_instance_id.clone())
        .await
        .unwrap();
    runtime
        .delete_provider(selection.provider_instance_id.clone())
        .await
        .unwrap();
    assert!(matches!(
        runtime
            .save_model_fixed_config(SaveModelFixedConfigRequest {
                origin: assistant_protocol::ModelConfigOrigin::Online,
                selection: selection.clone(),
                parameters: parameters(),
            })
            .await,
        Err(RuntimeError::InvalidRequest { .. })
    ));
    assert!(runtime.list_providers().unwrap().is_empty());
    assert!(
        runtime
            .store
            .get_model_fixed_config(selection)
            .await
            .unwrap()
            .is_none()
    );
}
#[tokio::test]
async fn invalid_connection_and_parameters_are_rejected_before_network_or_storage() {
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory.clone());
    let mut invalid = connection();
    invalid.models_path = "https://other-host.test/models".into();
    assert!(
        runtime
            .create_provider(CreateProviderRequest {
                connection: invalid,
                credential: ProviderCredentialChange::Clear
            })
            .await
            .is_err()
    );
    assert!(runtime.list_providers().unwrap().is_empty());
    let selection = create(&runtime).await;
    assert!(
        runtime
            .save_model_fixed_config(SaveModelFixedConfigRequest {
                origin: assistant_protocol::ModelConfigOrigin::Online,
                selection,
                parameters: ModelParameters::default()
            })
            .await
            .is_err()
    );
    assert_eq!(factory.fetches.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn fixed_save_invalidates_an_online_read_that_started_without_a_fixed_record() {
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory.clone());
    let selection = create(&runtime).await;
    runtime
        .refresh_provider_models(selection.provider_instance_id.clone())
        .await
        .unwrap();
    let before = factory.fetches.load(Ordering::SeqCst);
    let online = runtime
        .get_model_configuration(selection.clone().into())
        .await
        .unwrap();
    assert_eq!(online.source, ModelConfigurationSource::Online);
    runtime
        .save_model_fixed_config(SaveModelFixedConfigRequest {
            origin: assistant_protocol::ModelConfigOrigin::Online,
            selection: selection.clone(),
            parameters: parameters(),
        })
        .await
        .unwrap();
    let detail = runtime
        .get_model_configuration(selection.into())
        .await
        .unwrap();
    assert_eq!(detail.source, ModelConfigurationSource::Fixed);
    assert_eq!(detail.parameters, parameters());
    assert_eq!(factory.fetches.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn provider_change_rejects_fixed_capabilities_that_the_target_protocol_cannot_encode() {
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory.clone());
    let selection = create(&runtime).await;
    let mut responses = connection();
    responses.protocol_preference = ProviderProtocolPreference::Responses;
    runtime
        .update_provider(UpdateProviderRequest {
            source: assistant_protocol::ModelSelectionSource::Local,
            provider_instance_id: selection.provider_instance_id.clone(),
            connection: responses.clone(),
            credential: ProviderCredentialChange::Unchanged,
        })
        .await
        .unwrap();
    runtime
        .refresh_provider_models(selection.provider_instance_id.clone())
        .await
        .unwrap();
    let mut fixed = parameters();
    fixed.image_input = ModelFeatureSupport::Supported;
    fixed.tool_calls = ModelFeatureSupport::Supported;
    fixed.tool_image_projection = assistant_protocol::ModelToolImageProjection::NativeToolResult;
    runtime
        .save_model_fixed_config(SaveModelFixedConfigRequest {
            origin: assistant_protocol::ModelConfigOrigin::Online,
            selection: selection.clone(),
            parameters: fixed.clone(),
        })
        .await
        .unwrap();
    let before = factory.fetches.load(Ordering::SeqCst);
    let mut vllm = connection();
    vllm.provider_type = ProviderType::Vllm;
    vllm.protocol_preference = ProviderProtocolPreference::Auto;
    assert!(
        runtime
            .update_provider(UpdateProviderRequest {
                source: assistant_protocol::ModelSelectionSource::Local,
                provider_instance_id: selection.provider_instance_id.clone(),
                connection: vllm,
                credential: ProviderCredentialChange::Clear,
            })
            .await
            .is_err()
    );
    assert_eq!(runtime.list_providers().unwrap()[0].connection, responses);
    assert!(runtime.list_providers().unwrap()[0].has_api_key);
    assert_eq!(
        runtime
            .get_model_configuration(selection.into())
            .await
            .unwrap()
            .parameters,
        fixed
    );
    assert_eq!(factory.fetches.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn selections_use_database_references_and_clear_offline_without_changing_other_purposes() {
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory.clone());
    let selection = create(&runtime).await;
    let missing = runtime
        .set_default_model(assistant_protocol::SetDefaultModelRequest {
            selection: Some(selection.clone()),
        })
        .await;
    assert!(missing.is_err(), "online identity alone is not sufficient");
    assert!(
        runtime
            .get_model_settings()
            .unwrap()
            .default_model
            .is_none()
    );
    runtime
        .refresh_provider_models(selection.provider_instance_id.clone())
        .await
        .unwrap();
    runtime
        .save_model_fixed_config(SaveModelFixedConfigRequest {
            origin: assistant_protocol::ModelConfigOrigin::Online,
            selection: selection.clone(),
            parameters: parameters(),
        })
        .await
        .unwrap();
    let selected = runtime
        .set_default_model(assistant_protocol::SetDefaultModelRequest {
            selection: Some(selection.clone()),
        })
        .await
        .unwrap();
    assert_eq!(selected.default_model, Some(selection.clone()));
    assert!(
        runtime
            .set_auxiliary_vision_model(assistant_protocol::SetAuxiliaryVisionModelRequest {
                selection: Some(selection.clone()),
            })
            .await
            .is_err(),
        "unknown image capability cannot be chosen for vision"
    );
    let mut vision = parameters();
    vision.image_input = ModelFeatureSupport::Supported;
    runtime
        .save_model_fixed_config(SaveModelFixedConfigRequest {
            origin: assistant_protocol::ModelConfigOrigin::Online,
            selection: selection.clone(),
            parameters: vision,
        })
        .await
        .unwrap();
    runtime
        .set_auxiliary_vision_model(assistant_protocol::SetAuxiliaryVisionModelRequest {
            selection: Some(selection.clone()),
        })
        .await
        .unwrap();
    factory.offline.store(true, Ordering::SeqCst);
    assert!(
        runtime
            .set_default_model(assistant_protocol::SetDefaultModelRequest {
                selection: Some(selection.clone()),
            })
            .await
            .is_ok(),
        "saved fixed models remain selectable without online identity"
    );
    let before = factory.fetches.load(Ordering::SeqCst);
    let cleared = runtime
        .set_auxiliary_vision_model(assistant_protocol::SetAuxiliaryVisionModelRequest {
            selection: None,
        })
        .await
        .unwrap();
    assert_eq!(cleared.default_model, Some(selection.clone()));
    assert!(cleared.vision_model.is_none());
    assert_eq!(runtime.store.load_model_settings().await.unwrap(), cleared);
    runtime
        .delete_provider(selection.provider_instance_id)
        .await
        .unwrap();
    runtime.restore_model_settings().await.unwrap();
    assert_eq!(
        runtime.get_model_settings().unwrap(),
        cleared,
        "deleted provider references stay visible"
    );
    runtime
        .set_default_model(assistant_protocol::SetDefaultModelRequest { selection: None })
        .await
        .unwrap();
    assert_eq!(factory.fetches.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn late_selection_after_provider_change_never_commits_stale_reference() {
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory.clone());
    let selection = create(&runtime).await;
    factory.complete_metadata.store(true, Ordering::SeqCst);
    runtime
        .refresh_provider_models(selection.provider_instance_id.clone())
        .await
        .unwrap();
    let before = factory.fetches.load(Ordering::SeqCst);
    let mut changed = connection();
    changed.endpoint = "https://changed.example.test/v1".into();
    runtime
        .update_provider(UpdateProviderRequest {
            source: assistant_protocol::ModelSelectionSource::Local,
            provider_instance_id: selection.provider_instance_id.clone(),
            connection: changed,
            credential: ProviderCredentialChange::Unchanged,
        })
        .await
        .unwrap();
    runtime
        .set_default_model(assistant_protocol::SetDefaultModelRequest {
            selection: Some(selection),
        })
        .await
        .unwrap();
    assert!(
        runtime
            .store
            .load_model_settings()
            .await
            .unwrap()
            .default_model
            .is_some()
    );
    assert_eq!(factory.fetches.load(Ordering::SeqCst), before);
}

async fn online_execution_fixture() -> (
    Arc<AssistantRuntime>,
    Arc<DiscoveryFactory>,
    ModelSelection,
    assistant_protocol::SessionId,
) {
    let factory = Arc::new(DiscoveryFactory::default());
    factory.complete_metadata.store(true, Ordering::SeqCst);
    let runtime = fixture(factory.clone());
    let selection = create(&runtime).await;
    runtime
        .refresh_provider_models(selection.provider_instance_id.clone())
        .await
        .unwrap();
    runtime
        .set_default_model(assistant_protocol::SetDefaultModelRequest {
            selection: Some(selection.clone()),
        })
        .await
        .unwrap();
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session;
    assert!(
        session.model_selection.is_none(),
        "following default remains a nullable reference"
    );
    (runtime, factory, selection, session.session_id)
}

fn input_request(session_id: &assistant_protocol::SessionId, message: &str) -> SubmitInputRequest {
    SubmitInputRequest {
        delivery: Default::default(),
        mode: assistant_protocol::SubmitInputMode::Normal,
        variant: assistant_protocol::AgentVariant::Build,
        session_id: session_id.clone(),
        message: message.into(),
        attachment_ids: vec![],
        quotes: vec![],
        skill_name: None,
        mcp_server_key: None,
        idempotency_key: None,
    }
}

#[tokio::test]
async fn submitting_input_uses_the_local_catalog_without_discovery() {
    let (runtime, factory, _, session_id) = online_execution_fixture().await;
    let before = factory.fetches.load(Ordering::SeqCst);
    let submitted = runtime
        .submit_started_input(input_request(&session_id, "local catalog execution"))
        .await
        .unwrap();
    wait_for_terminal(&runtime, &session_id, &submitted.run.run_id).await;
    assert_eq!(factory.fetches.load(Ordering::SeqCst), before);
}

/// v0.35.0 F01 M4 修复：介入式提交与普通提交使用同一模型来源。会话尚未执行过、模型只有
/// 目录快照与内置模板（没有固定配置）时，介入也必须可以接纳，且不访问模型目录网络。
#[tokio::test]
async fn intervention_into_a_fresh_session_uses_the_template_without_discovery() {
    let (runtime, factory, selection, session_id) = online_execution_fixture().await;
    assert!(
        runtime
            .store
            .get_model_fixed_config(selection)
            .await
            .unwrap()
            .is_none()
    );
    let before = factory.fetches.load(Ordering::SeqCst);
    let mut request = input_request(&session_id, "intervene before any run");
    request.delivery = assistant_protocol::InputDelivery::Intervention;
    request.idempotency_key = Some(
        assistant_protocol::IdempotencyKey::new("fresh-intervention").expect("idempotency key"),
    );
    let submitted = runtime.submit_started_input(request).await.unwrap();
    wait_for_terminal(&runtime, &session_id, &submitted.run.run_id).await;
    assert_eq!(factory.fetches.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn changing_default_after_local_preparation_does_not_refresh_the_catalog() {
    let (runtime, factory, selection, session_id) = online_execution_fixture().await;
    let before = factory.fetches.load(Ordering::SeqCst);
    runtime
        .set_default_model(assistant_protocol::SetDefaultModelRequest { selection: None })
        .await
        .unwrap();
    runtime
        .set_session_model(assistant_protocol::SetSessionModelRequest {
            session_id,
            model_selection: Some(selection),
        })
        .await
        .unwrap();
    assert_eq!(factory.fetches.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn runtime_shutdown_after_local_preparation_does_not_discover() {
    let (runtime, factory, _, session_id) = online_execution_fixture().await;
    let before = factory.fetches.load(Ordering::SeqCst);
    let submitted = runtime
        .submit_started_input(input_request(&session_id, "pending"))
        .await
        .unwrap();
    wait_for_terminal(&runtime, &session_id, &submitted.run.run_id).await;
    tokio::time::timeout(
        Duration::from_secs(2),
        runtime.shutdown(ShutdownRuntimeRequest::default()),
    )
    .await
    .expect("shutdown must complete")
    .unwrap();
    assert_eq!(factory.fetches.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn clearing_effort_without_a_model_does_not_discover_or_block_recovery() {
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory.clone());
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session;
    runtime
        .set_session_reasoning_effort(assistant_protocol::SetSessionReasoningEffortRequest {
            session_id: session.session_id,
            effort: None,
        })
        .await
        .unwrap();
    assert_eq!(factory.fetches.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn fixed_execution_does_not_fetch_an_offline_catalog() {
    let (runtime, factory, selection, session_id) = online_execution_fixture().await;
    let mut fixed = parameters();
    fixed.max_input_tokens = ModelTokenLimit::Known(2048.try_into().unwrap());
    runtime
        .save_model_fixed_config(SaveModelFixedConfigRequest {
            origin: assistant_protocol::ModelConfigOrigin::Online,
            selection,
            parameters: fixed,
        })
        .await
        .unwrap();
    factory.offline.store(true, Ordering::SeqCst);
    let before = factory.fetches.load(Ordering::SeqCst);
    let submitted = runtime
        .submit_started_input(input_request(&session_id, "fixed offline execution"))
        .await
        .unwrap();
    wait_for_terminal(&runtime, &session_id, &submitted.run.run_id).await;
    let body =
        serde_json::to_string(&runtime.conversation_snapshot(&session_id).await.unwrap()).unwrap();
    assert!(body.contains("fixed offline execution"));
    assert_eq!(factory.fetches.load(Ordering::SeqCst), before);
    assert!(
        factory
            .compiled_limits
            .lock()
            .unwrap()
            .contains(&(8192, Some(2048)))
    );
}

#[tokio::test]
async fn title_compaction_and_goal_reuse_session_parameters_without_discovery() {
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8192,
        [
            ModelScript::Events(message_events(&assistant_text("answer", "answer"))),
            ModelScript::Events(message_events(&assistant_title_tool_call(
                "title",
                "title-call",
                "复用模型",
            ))),
        ],
    ));
    let factory = Arc::new(DiscoveryFactory {
        model: Some(model.clone()),
        ..Default::default()
    });
    factory.complete_metadata.store(true, Ordering::SeqCst);
    let runtime = fixture(factory.clone());
    let selection = create(&runtime).await;
    runtime
        .refresh_provider_models(selection.provider_instance_id.clone())
        .await
        .unwrap();
    runtime
        .set_default_model(assistant_protocol::SetDefaultModelRequest {
            selection: Some(selection.clone()),
        })
        .await
        .unwrap();
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let input = runtime
        .submit_started_input(input_request(&session_id, "question"))
        .await
        .unwrap();
    wait_for_terminal(&runtime, &session_id, &input.run.run_id).await;
    assert!(
        runtime
            .store
            .get_model_fixed_config(selection)
            .await
            .unwrap()
            .is_none()
    );
    factory.offline.store(true, Ordering::SeqCst);
    let fetches = factory.fetches.load(Ordering::SeqCst);
    runtime
        .generate_session_title(assistant_protocol::GenerateSessionTitleRequest {
            session_id: session_id.clone(),
        })
        .await
        .unwrap();
    let session = runtime.session_for_test(&session_id).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while session
            .lock_state()
            .unwrap()
            .active_title_generation
            .is_some()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(session.lock_state().unwrap().title, "复用模型");
    assert!(
        runtime
            .goal_submission(&session, assistant_protocol::SubmitInputMode::StartGoal)
            .await
            .is_ok()
    );
    assert!(
        runtime
            .compile_session_compactor(&session, None)
            .await
            .is_ok()
    );
    assert_eq!(factory.fetches.load(Ordering::SeqCst), fetches);
    let requests = model.take_requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].tools[0].name.as_str(), "submit_session_title");

    // 模拟进程恢复后仅有二元引用、没有固定参数，不用目录查询补救。
    session.lock_state().unwrap().model_binding = None;
    assert!(
        runtime
            .generate_session_title(assistant_protocol::GenerateSessionTitleRequest {
                session_id: session_id.clone()
            })
            .await
            .is_err()
    );
    assert!(
        runtime
            .compile_session_compactor(&session, None)
            .await
            .is_err()
    );
    assert!(
        runtime
            .goal_submission(&session, assistant_protocol::SubmitInputMode::StartGoal)
            .await
            .is_err()
    );
    assert_eq!(factory.fetches.load(Ordering::SeqCst), fetches);
    assert_eq!(session.lock_state().unwrap().title, "复用模型");
}

#[tokio::test]
async fn manual_model_is_offline_selectable_and_origin_is_immutable() {
    use assistant_protocol::ModelConfigOrigin;
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory.clone());
    let mut selection = create(&runtime).await;
    selection.model_id = "manual-only".into();
    factory.offline.store(true, Ordering::SeqCst);
    let before = factory.fetches.load(Ordering::SeqCst);
    let draft = runtime
        .get_model_configuration(assistant_protocol::GetModelConfigurationRequest {
            selection: selection.clone(),
            origin: ModelConfigOrigin::Manual,
        })
        .await
        .unwrap();
    assert_eq!(draft.origin, ModelConfigOrigin::Manual);
    runtime
        .save_model_fixed_config(SaveModelFixedConfigRequest {
            selection: selection.clone(),
            parameters: parameters(),
            origin: ModelConfigOrigin::Manual,
        })
        .await
        .unwrap();
    runtime
        .set_default_model(assistant_protocol::SetDefaultModelRequest {
            selection: Some(selection.clone()),
        })
        .await
        .unwrap();
    assert!(
        runtime
            .save_model_fixed_config(SaveModelFixedConfigRequest {
                selection: selection.clone(),
                parameters: parameters(),
                origin: ModelConfigOrigin::Online,
            })
            .await
            .is_err()
    );
    let fixed = runtime
        .get_model_configuration(selection.clone().into())
        .await
        .unwrap();
    assert_eq!(fixed.origin, ModelConfigOrigin::Manual);
    assert_eq!(fixed.source, ModelConfigurationSource::Fixed);
    assert_eq!(factory.fetches.load(Ordering::SeqCst), before);
    runtime
        .reset_model_fixed_config(selection.clone())
        .await
        .unwrap();
    assert!(
        runtime
            .get_model_configuration(selection.into())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn personal_history_policy_is_validated_and_binding_survives_only_unchanged_configuration() {
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory.clone());
    let mut config = connection();
    config.server_history_enabled = true;
    config.server_history_support_override = Some(ModelFeatureSupport::Supported);
    assert!(
        runtime
            .create_provider(CreateProviderRequest {
                connection: config.clone(),
                credential: ProviderCredentialChange::Unchanged
            })
            .await
            .is_err(),
        "Chat cannot be overridden"
    );
    config.protocol_preference = ProviderProtocolPreference::Responses;
    config.server_history_support_override = None;
    assert!(
        runtime
            .create_provider(CreateProviderRequest {
                connection: config.clone(),
                credential: ProviderCredentialChange::Unchanged
            })
            .await
            .is_err(),
        "Unknown custom endpoint cannot enable history"
    );
    config.server_history_support_override = Some(ModelFeatureSupport::Supported);
    let provider = runtime
        .create_provider(CreateProviderRequest {
            connection: config.clone(),
            credential: ProviderCredentialChange::Replace(assistant_protocol::SecretValue::new(
                "fixture-key".into(),
            )),
        })
        .await
        .unwrap();
    let id = provider.provider_instance_id;
    let original = runtime
        .provider(&id)
        .unwrap()
        .server_history_key
        .clone()
        .unwrap();
    runtime
        .update_provider(UpdateProviderRequest {
            source: assistant_protocol::ModelSelectionSource::Local,
            provider_instance_id: id.clone(),
            connection: config.clone(),
            credential: ProviderCredentialChange::Unchanged,
        })
        .await
        .unwrap();
    assert_eq!(
        runtime.provider(&id).unwrap().server_history_key.as_deref(),
        Some(original.as_str())
    );
    let selection = ModelSelection {
        source: assistant_protocol::ModelSelectionSource::Local,
        provider_instance_id: id.clone(),
        model_id: "org/model".into(),
    };
    runtime
        .save_model_fixed_config(SaveModelFixedConfigRequest {
            origin: assistant_protocol::ModelConfigOrigin::Manual,
            selection: selection.clone(),
            parameters: parameters(),
        })
        .await
        .unwrap();
    runtime
        .set_default_model(assistant_protocol::SetDefaultModelRequest {
            selection: Some(selection),
        })
        .await
        .unwrap();
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session;
    let input = runtime
        .submit_started_input(input_request(&session.session_id, "history scope"))
        .await
        .unwrap();
    wait_for_terminal(&runtime, &session.session_id, &input.run.run_id).await;
    let bindings = factory.history_bindings.lock().unwrap().clone();
    assert!(bindings.contains(&Some(format!(
        "{}:initial:1:{original}",
        session.session_id.as_str()
    ))));
    assert!(
        bindings.contains(&None),
        "background services stay stateless"
    );
    config.server_history_enabled = false;
    runtime
        .update_provider(UpdateProviderRequest {
            source: assistant_protocol::ModelSelectionSource::Local,
            provider_instance_id: id.clone(),
            connection: config.clone(),
            credential: ProviderCredentialChange::Unchanged,
        })
        .await
        .unwrap();
    assert_ne!(
        runtime.provider(&id).unwrap().server_history_key.as_deref(),
        Some(original.as_str())
    );
    config.server_history_enabled = true;
    runtime
        .update_provider(UpdateProviderRequest {
            source: assistant_protocol::ModelSelectionSource::Local,
            provider_instance_id: id.clone(),
            connection: config.clone(),
            credential: ProviderCredentialChange::Unchanged,
        })
        .await
        .unwrap();
    let enabled = runtime
        .provider(&id)
        .unwrap()
        .server_history_key
        .clone()
        .unwrap();
    assert_ne!(enabled, original);
    runtime
        .update_provider(UpdateProviderRequest {
            source: assistant_protocol::ModelSelectionSource::Local,
            provider_instance_id: id.clone(),
            connection: config,
            credential: ProviderCredentialChange::Replace(assistant_protocol::SecretValue::new(
                "replacement-fixture-key".into(),
            )),
        })
        .await
        .unwrap();
    assert_ne!(
        runtime.provider(&id).unwrap().server_history_key.as_deref(),
        Some(enabled.as_str())
    );
}

#[tokio::test]
async fn history_model_switch_epochs_survive_aba_and_default_switches_only_affect_followers() {
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory);
    let mut config = connection();
    config.protocol_preference = ProviderProtocolPreference::Responses;
    config.server_history_enabled = true;
    config.server_history_support_override = Some(ModelFeatureSupport::Supported);
    let provider = runtime
        .create_provider(CreateProviderRequest {
            connection: config,
            credential: ProviderCredentialChange::Unchanged,
        })
        .await
        .unwrap();
    let a = ModelSelection {
        source: assistant_protocol::ModelSelectionSource::Local,
        provider_instance_id: provider.provider_instance_id,
        model_id: "A".into(),
    };
    let b = ModelSelection {
        model_id: "B".into(),
        ..a.clone()
    };
    for selection in [&a, &b] {
        runtime
            .save_model_fixed_config(SaveModelFixedConfigRequest {
                origin: assistant_protocol::ModelConfigOrigin::Manual,
                selection: selection.clone(),
                parameters: parameters(),
            })
            .await
            .unwrap();
    }
    runtime
        .set_default_model(assistant_protocol::SetDefaultModelRequest {
            selection: Some(a.clone()),
        })
        .await
        .unwrap();
    let follower = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let pinned = runtime
        .create_session(CreateSessionRequest {
            model_selection: Some(a.clone()),
            ..Default::default()
        })
        .await
        .unwrap()
        .session
        .session_id;
    let key = |id: &assistant_protocol::SessionId| {
        runtime
            .sessions
            .read()
            .unwrap()
            .get(id)
            .unwrap()
            .lock_state()
            .unwrap()
            .server_history_key
            .clone()
    };
    let initial = key(&pinned);
    for selection in [b.clone(), a.clone()] {
        runtime
            .set_session_model(assistant_protocol::SetSessionModelRequest {
                session_id: pinned.clone(),
                model_selection: Some(selection),
            })
            .await
            .unwrap();
    }
    let changed = key(&pinned);
    assert_ne!(
        changed, initial,
        "ABA without model calls still invalidates the old chain"
    );
    runtime
        .set_session_model(assistant_protocol::SetSessionModelRequest {
            session_id: pinned.clone(),
            model_selection: Some(a.clone()),
        })
        .await
        .unwrap();
    assert_eq!(key(&pinned), changed, "same selection preserves the chain");
    let follower_before = key(&follower);
    for selection in [b.clone(), a.clone()] {
        runtime
            .set_default_model(assistant_protocol::SetDefaultModelRequest {
                selection: Some(selection),
            })
            .await
            .unwrap();
    }
    assert_ne!(key(&follower), follower_before);
    assert_eq!(
        key(&pinned),
        changed,
        "default changes leave explicitly pinned sessions alone"
    );
    let follower_before_fixed = key(&follower);
    let pinned_before_fixed = key(&pinned);
    // Another model's settings leave this binding untouched.
    runtime
        .save_model_fixed_config(SaveModelFixedConfigRequest {
            origin: assistant_protocol::ModelConfigOrigin::Manual,
            selection: b,
            parameters: parameters(),
        })
        .await
        .unwrap();
    assert_eq!(key(&follower), follower_before_fixed);
    let mut changed_parameters = parameters();
    changed_parameters.max_output_tokens =
        assistant_protocol::ModelTokenLimit::Known(std::num::NonZeroU64::new(2048).unwrap());
    for model_parameters in [changed_parameters, parameters()] {
        runtime
            .save_model_fixed_config(SaveModelFixedConfigRequest {
                origin: assistant_protocol::ModelConfigOrigin::Manual,
                selection: a.clone(),
                parameters: model_parameters,
            })
            .await
            .unwrap();
    }
    assert_ne!(key(&follower), follower_before_fixed);
    assert_ne!(key(&pinned), pinned_before_fixed);
    let stable = key(&pinned);
    runtime
        .save_model_fixed_config(SaveModelFixedConfigRequest {
            origin: assistant_protocol::ModelConfigOrigin::Manual,
            selection: a,
            parameters: parameters(),
        })
        .await
        .unwrap();
    assert_eq!(
        key(&pinned),
        stable,
        "unchanged parameters preserve the chain"
    );
    for id in [&follower, &pinned] {
        assert_eq!(
            runtime
                .store
                .load_session_state(id)
                .await
                .unwrap()
                .state
                .sessions
                .into_iter()
                .find(|session| &session.session_id == id)
                .unwrap()
                .server_history_key,
            key(id),
            "durable fact equals the live projection"
        );
    }
}

#[tokio::test]
async fn first_run_records_mode_and_recovery_reads_current_parameters() {
    let (runtime, _, _, session_id) = online_execution_fixture().await;
    let submitted = runtime
        .submit_started_input(input_request(&session_id, "freeze context mechanism"))
        .await
        .unwrap();
    wait_for_terminal(&runtime, &session_id, &submitted.run.run_id).await;
    let loaded = runtime.store.load_session_state(&session_id).await.unwrap();
    assert_eq!(
        loaded.state.sessions[0].context_management_mode,
        Some(agent_model::ContextManagementMode::LocalSummary)
    );
    let recovered = super::super::recovery::recover_session_registries(loaded).unwrap();
    let session = recovered.sessions.get(&session_id).unwrap();
    assert_eq!(
        session.lock_state().unwrap().context_management_mode,
        Some(agent_model::ContextManagementMode::LocalSummary)
    );
    // 恢复后读取已保存的当前参数，不要求重新选择模型，也不受旧机制阻挡。
    runtime
        .store
        .put_model_fixed_config(
            assistant_protocol::ModelFixedConfig {
                origin: assistant_protocol::ModelConfigOrigin::Online,
                selection: runtime
                    .config_registry
                    .effective_model_selection(None)
                    .unwrap()
                    .unwrap(),
                parameters: model_fixture::parameters(),
                updated_at_ms: 1,
            },
            None,
        )
        .await
        .unwrap();
    session.lock_state().unwrap().context_management_mode =
        Some(agent_model::ContextManagementMode::ServerCompaction);
    assert!(
        super::super::model::resolve_session_model(
            &runtime.config_registry,
            session,
            None,
            runtime.store.as_ref()
        )
        .await
        .is_ok()
    );
}

#[tokio::test]
async fn same_model_reapplication_changes_frozen_mode_and_invalidates_history() {
    let runtime = fixture(Arc::new(DiscoveryFactory::default()));
    let mut config = connection();
    config.protocol_preference = ProviderProtocolPreference::Responses;
    let provider = runtime
        .create_provider(CreateProviderRequest {
            connection: config,
            credential: ProviderCredentialChange::Unchanged,
        })
        .await
        .unwrap();
    let selection = ModelSelection {
        source: assistant_protocol::ModelSelectionSource::Local,
        provider_instance_id: provider.provider_instance_id,
        model_id: "native-model".into(),
    };
    runtime
        .save_model_fixed_config(SaveModelFixedConfigRequest {
            origin: assistant_protocol::ModelConfigOrigin::Manual,
            selection: selection.clone(),
            parameters: parameters(),
        })
        .await
        .unwrap();
    let session_id = runtime
        .create_session(CreateSessionRequest {
            model_selection: Some(selection.clone()),
            ..Default::default()
        })
        .await
        .unwrap()
        .session
        .session_id;
    let request = assistant_protocol::SetSessionModelRequest {
        session_id: session_id.clone(),
        model_selection: Some(selection.clone()),
    };
    runtime.set_session_model(request.clone()).await.unwrap();
    let mut native = parameters();
    native.server_compaction_enabled = true;
    native.server_compaction_support = ModelFeatureSupport::Supported;
    runtime
        .save_model_fixed_config(SaveModelFixedConfigRequest {
            origin: assistant_protocol::ModelConfigOrigin::Manual,
            selection: selection.clone(),
            parameters: native,
        })
        .await
        .unwrap();
    let controller = runtime.session(&session_id).await.unwrap();
    let before = controller.lock_state().unwrap().server_history_key.clone();
    assert!(
        super::super::model::resolve_session_model(
            &runtime.config_registry,
            &controller,
            Some(&selection),
            runtime.store.as_ref()
        )
        .await
        .is_ok()
    );
    runtime.set_session_model(request).await.unwrap();
    {
        let state = controller.lock_state().unwrap();
        assert_eq!(
            state.context_management_mode,
            Some(agent_model::ContextManagementMode::ServerCompaction)
        );
        assert_ne!(state.server_history_key, before);
    }
    let stored = runtime.store.load_session_state(&session_id).await.unwrap();
    assert_eq!(
        stored
            .state
            .sessions
            .iter()
            .find(|session| session.session_id == session_id)
            .unwrap()
            .context_management_mode,
        Some(agent_model::ContextManagementMode::ServerCompaction)
    );
    // M1 仅建立准入与契约，尚未接入原生 Adapter 时不能落回本地摘要。
    assert!(
        runtime
            .compile_session_compactor(&controller, Some(&selection))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn optional_output_limit_and_default_streaming_reach_the_real_run_request() {
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8192,
        [ModelScript::Events(message_events(&assistant_text(
            "answer",
            "upstream default output",
        )))],
    ));
    let factory = Arc::new(DiscoveryFactory {
        model: Some(model.clone()),
        ..Default::default()
    });
    let runtime = fixture(factory);
    let selection = create(&runtime).await;
    runtime
        .refresh_provider_models(selection.provider_instance_id.clone())
        .await
        .unwrap();
    let mut fixed = model_fixture::parameters();
    fixed.max_output_tokens = ModelTokenLimit::Unknown;
    fixed.streaming = ModelFeatureSupport::Unknown;
    runtime
        .save_model_fixed_config(SaveModelFixedConfigRequest {
            origin: assistant_protocol::ModelConfigOrigin::Online,
            selection: selection.clone(),
            parameters: fixed,
        })
        .await
        .unwrap();
    runtime
        .set_default_model(assistant_protocol::SetDefaultModelRequest {
            selection: Some(selection),
        })
        .await
        .unwrap();
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let input = runtime
        .submit_started_input(input_request(&session_id, "question"))
        .await
        .unwrap();
    wait_for_terminal(&runtime, &session_id, &input.run.run_id).await;
    let requests = model.take_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].generation.max_output_tokens, None);
    let transcript =
        serde_json::to_string(&runtime.conversation_snapshot(&session_id).await.unwrap()).unwrap();
    assert!(transcript.contains("upstream default output"));
}

#[tokio::test]
async fn test_provider_connection_validates_draft_and_existing_credentials() {
    let factory = Arc::new(DiscoveryFactory::default());
    let runtime = fixture(factory.clone());

    let draft = runtime
        .test_provider_connection(assistant_protocol::TestProviderConnectionRequest {
            provider_instance_id: None,
            connection: connection(),
            credential: ProviderCredentialChange::Replace(assistant_protocol::SecretValue::new(
                "sk-draft-test".into(),
            )),
        })
        .await
        .expect("draft test ok");
    assert_eq!(draft.model_count, 1);
    assert_eq!(draft.sample_model_ids, vec!["org/model"]);
    // 草稿测试不得持久化服务商记录。
    assert!(runtime.list_providers().unwrap().is_empty());

    // 验证已保存服务商支持以 Unchanged 复用已存凭据。
    let saved = create(&runtime).await;
    let reused = runtime
        .test_provider_connection(assistant_protocol::TestProviderConnectionRequest {
            provider_instance_id: Some(saved.provider_instance_id),
            connection: connection(),
            credential: ProviderCredentialChange::Unchanged,
        })
        .await
        .expect("existing secret test ok");
    assert_eq!(reused.model_count, 1);

    // 百炼 API 与 sk-sp- 套餐密钥必须被前置拦截，不触发联网。
    let mut dashscope_conn = connection();
    dashscope_conn.provider_type = ProviderType::DashscopeApi;
    dashscope_conn.discovery_format = ModelDiscoveryFormat::DashScope;
    let fetches_before = factory.fetches.load(Ordering::SeqCst);
    let plan_err = runtime
        .test_provider_connection(assistant_protocol::TestProviderConnectionRequest {
            provider_instance_id: None,
            connection: dashscope_conn,
            credential: ProviderCredentialChange::Replace(assistant_protocol::SecretValue::new(
                "sk-sp-wrong".into(),
            )),
        })
        .await;
    assert!(plan_err.is_err());
    assert_eq!(factory.fetches.load(Ordering::SeqCst), fetches_before);

    // 服务离线时应映射为 ModelDiscoveryFailed。
    factory.offline.store(true, Ordering::SeqCst);
    let offline_err = runtime
        .test_provider_connection(assistant_protocol::TestProviderConnectionRequest {
            provider_instance_id: None,
            connection: connection(),
            credential: ProviderCredentialChange::Replace(assistant_protocol::SecretValue::new(
                "sk-offline".into(),
            )),
        })
        .await;
    assert!(matches!(
        offline_err,
        Err(RuntimeError::ModelDiscoveryFailed { .. })
    ));
}
