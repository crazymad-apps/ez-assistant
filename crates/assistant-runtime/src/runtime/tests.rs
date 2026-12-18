use std::{
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
    num::NonZeroUsize,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use agent_model::{
    GenerationConfig, ModelCallContext, ModelCapabilities, ModelError, ModelRequest, ModelService,
    ModelServiceBundle, ModelStreamFuture, ModelTransportErrorKind, ReasoningConfig,
    SystemPromptSnapshot,
};
use agent_testkit::{ModelScript, OrderLog, ScriptedModelService, ScriptedTool, message_events};
use agent_tools::{
    ToolOutputChannel as AgentToolOutputChannel, ToolOutputChunk, ToolRegistry, ToolSetSnapshot,
};
use agent_types::{
    AssistantMessage, AssistantPart, ConversationMessage, ConversationSnapshot, FinishReason,
    MessageId, ModelIdentity, PartId, ProviderId, TextPart, ToolCall, ToolCallId, ToolChoice,
    ToolName, UserPart,
};
use assistant_protocol::{
    ApprovalSnapshot, ConnectionValidationFailure, ConnectionValidationFailureKind,
    ConnectionValidationOutcome, GetSessionViewRequest, InterruptRunRequest,
    ListPendingApprovalsRequest, RunId, SessionId, SetSessionApprovalModeRequest,
    SetSessionModelRequest, ShutdownRuntimeRequest, SubmitInputRequest,
    ValidateModelConnectionRequest,
};
use serde_json::json;
use tokio::sync::{Barrier, Notify, broadcast::error::RecvError};

use super::connection_validation::{
    CONNECTION_VALIDATION_MAX_OUTPUT_TOKENS, CONNECTION_VALIDATION_PROMPT,
};
use super::*;
use crate::{
    ChildTaskWorkspaceError, ChildTaskWorkspaceFactory, ChildTaskWorkspaceFuture,
    ChildTaskWorkspaceLease, ConfigDocument, ConfigSourceFailure, ConfigSourceFailureKind,
    ConfigSourceFuture, ConfigSourceLoad, ConfigSourceReplace, ConfigSourceReplaceFuture,
    ForkSessionEnvironmentFactoryRequest, ModelServiceFactoryError, ModelServiceFactoryRequest,
    PreparedSessionEnvironment, RunToolBundle, RunToolFactory, RunToolFactoryError,
    RunToolFactoryErrorKind, RuntimeConfigSource, SessionEnvironmentFactoryError,
    SessionExecutionEnvironment,
};

const TEST_CONFIG: &str = "schema_version = 1\n";

mod background;
mod cards;
mod contact_confirmations;
mod contact_self_service;
mod external_model;
mod feedback;
mod mcp_management;
mod model_fixture;
mod schedules;

struct MissingConfigSource;

struct StaticRunToolFactory {
    tools: ToolSetSnapshot,
}

#[derive(Default)]
struct TestChildWorkspaceFactory {
    released_paths: Arc<Mutex<Vec<String>>>,
}

struct TestChildWorkspaceLease {
    path: String,
    directory: Option<tempfile::TempDir>,
    released_paths: Arc<Mutex<Vec<String>>>,
}

impl ChildTaskWorkspaceLease for TestChildWorkspaceLease {
    fn path(&self) -> &str {
        &self.path
    }
}

impl Drop for TestChildWorkspaceLease {
    fn drop(&mut self) {
        // 先释放 TempDir，再记录已清理路径，使测试观察到的状态与产品 lease 一致。
        drop(self.directory.take());
        self.released_paths
            .lock()
            .expect("released path log")
            .push(self.path.clone());
    }
}

impl ChildTaskWorkspaceFactory for TestChildWorkspaceFactory {
    fn create<'a>(
        &'a self,
        _child_task_id: &'a assistant_protocol::ChildTaskId,
    ) -> ChildTaskWorkspaceFuture<'a> {
        let released_paths = self.released_paths.clone();
        Box::pin(async move {
            let directory = tempfile::tempdir().map_err(ChildTaskWorkspaceError::with_source)?;
            let path = directory.path().to_string_lossy().into_owned();
            Ok(Box::new(TestChildWorkspaceLease {
                path,
                directory: Some(directory),
                released_paths,
            }) as Box<dyn ChildTaskWorkspaceLease>)
        })
    }
}

impl RunToolFactory for StaticRunToolFactory {
    fn compile(
        &self,
        _request: crate::RunToolFactoryRequest<'_>,
    ) -> Result<RunToolBundle, RunToolFactoryError> {
        Ok(RunToolBundle::new(self.tools.clone(), Vec::new()))
    }
}

fn static_run_tool_factory(tools: ToolSetSnapshot) -> Arc<dyn RunToolFactory> {
    Arc::new(StaticRunToolFactory { tools })
}

impl RuntimeConfigSource for MissingConfigSource {
    fn load(&self) -> ConfigSourceFuture<'_> {
        Box::pin(std::future::ready(ConfigSourceLoad::Missing))
    }
}

struct UnavailableConfigSource;

impl RuntimeConfigSource for UnavailableConfigSource {
    fn display_path(&self) -> Option<String> {
        Some("/private/runtime/config.toml".to_owned())
    }

    fn load(&self) -> ConfigSourceFuture<'_> {
        Box::pin(std::future::ready(ConfigSourceLoad::Unavailable(
            ConfigSourceFailure::new(
                ConfigSourceFailureKind::Unsafe,
                "configuration source is unsafe",
            ),
        )))
    }
}

struct MutableConfigSource {
    document: Mutex<Option<String>>,
}

struct GatedConfigSource {
    document: String,
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

impl RuntimeConfigSource for GatedConfigSource {
    fn load(&self) -> ConfigSourceFuture<'_> {
        let document = self.document.clone();
        let entered = self.entered.clone();
        let release = self.release.clone();
        Box::pin(async move {
            entered.notify_one();
            release.notified().await;
            ConfigSourceLoad::Document(test_config_document(document))
        })
    }
}

impl MutableConfigSource {
    fn new(document: String) -> Self {
        Self {
            document: Mutex::new(Some(document)),
        }
    }

    fn replace(&self, document: Option<String>) {
        *self.document.lock().expect("source lock") = document;
    }
}

impl RuntimeConfigSource for MutableConfigSource {
    fn display_path(&self) -> Option<String> {
        Some("/private/runtime/config.toml".to_owned())
    }

    fn load(&self) -> ConfigSourceFuture<'_> {
        let document = self.document.lock().expect("source lock").clone();
        Box::pin(std::future::ready(match document {
            Some(document) => ConfigSourceLoad::Document(test_config_document(document)),
            None => ConfigSourceLoad::Missing,
        }))
    }

    fn replace(
        &self,
        expected_revision: Option<String>,
        document: String,
    ) -> ConfigSourceReplaceFuture<'_> {
        let mut current = self.document.lock().expect("source lock");
        let observed = current.as_ref().map(|value| test_config_revision(value));
        if observed != expected_revision {
            let load = current
                .clone()
                .map(test_config_document)
                .map(ConfigSourceLoad::Document)
                .unwrap_or(ConfigSourceLoad::Missing);
            return Box::pin(std::future::ready(ConfigSourceReplace::Conflict(load)));
        }
        *current = Some(document.clone());
        Box::pin(std::future::ready(ConfigSourceReplace::Applied(
            test_config_document(document),
        )))
    }
}

fn test_config_document(document: String) -> ConfigDocument {
    let revision = test_config_revision(&document);
    ConfigDocument::new(document, revision)
}

fn test_config_revision(document: &str) -> String {
    let mut hasher = DefaultHasher::new();
    document.hash(&mut hasher);
    format!("test-{:x}", hasher.finish())
}

fn configured_validation_request() -> ValidateModelConnectionRequest {
    ValidateModelConnectionRequest {
        selection: test_model_selection("fixture"),
    }
}

struct CountingSystemPromptFactory {
    created: AtomicUsize,
}

impl CountingSystemPromptFactory {
    fn new() -> Self {
        Self {
            created: AtomicUsize::new(0),
        }
    }

    fn created(&self) -> usize {
        self.created.load(Ordering::Relaxed)
    }
}

impl SessionEnvironmentFactory for CountingSystemPromptFactory {
    fn create_environment(
        &self,
        request: crate::SessionEnvironmentFactoryRequest<'_>,
    ) -> Result<PreparedSessionEnvironment, SessionEnvironmentFactoryError> {
        let sequence = self.created.fetch_add(1, Ordering::Relaxed) + 1;
        Ok(test_environment(
            request,
            SystemPromptSnapshot::new(vec![format!("Session prompt {sequence}")]),
        ))
    }

    fn create_fork_environment(
        &self,
        request: ForkSessionEnvironmentFactoryRequest<'_>,
    ) -> Result<PreparedSessionEnvironment, SessionEnvironmentFactoryError> {
        self.created.fetch_add(1, Ordering::Relaxed);
        Ok(test_fork_environment(request))
    }
}

struct StaticSystemPromptFactory;

struct FailingClearSystemPromptFactory {
    created: AtomicUsize,
}

impl FailingClearSystemPromptFactory {
    fn new() -> Self {
        Self {
            created: AtomicUsize::new(0),
        }
    }
}

impl SessionEnvironmentFactory for FailingClearSystemPromptFactory {
    fn create_environment(
        &self,
        request: crate::SessionEnvironmentFactoryRequest<'_>,
    ) -> Result<PreparedSessionEnvironment, SessionEnvironmentFactoryError> {
        if self.created.fetch_add(1, Ordering::Relaxed) == 0 {
            Ok(test_environment(
                request,
                SystemPromptSnapshot::new(vec!["Initial prompt".to_owned()]),
            ))
        } else {
            Err(SessionEnvironmentFactoryError::new())
        }
    }

    fn create_fork_environment(
        &self,
        request: ForkSessionEnvironmentFactoryRequest<'_>,
    ) -> Result<PreparedSessionEnvironment, SessionEnvironmentFactoryError> {
        Ok(test_fork_environment(request))
    }
}

impl SessionEnvironmentFactory for StaticSystemPromptFactory {
    fn create_environment(
        &self,
        request: crate::SessionEnvironmentFactoryRequest<'_>,
    ) -> Result<PreparedSessionEnvironment, SessionEnvironmentFactoryError> {
        Ok(test_environment(
            request,
            SystemPromptSnapshot::new(vec!["Runtime test agent".to_owned()]),
        ))
    }

    fn create_fork_environment(
        &self,
        request: ForkSessionEnvironmentFactoryRequest<'_>,
    ) -> Result<PreparedSessionEnvironment, SessionEnvironmentFactoryError> {
        Ok(test_fork_environment(request))
    }
}

fn test_runtime_root() -> &'static str {
    if cfg!(windows) {
        "C:/runtime"
    } else {
        "/runtime"
    }
}

// 仅用于内存夹具：保留同一逻辑路径，在 Windows 补齐绝对路径要求的盘符。
fn test_absolute_path(path: &str) -> String {
    assert!(path.starts_with('/'));
    if cfg!(windows) {
        format!("C:{path}")
    } else {
        path.to_owned()
    }
}

fn test_fork_environment(
    request: ForkSessionEnvironmentFactoryRequest<'_>,
) -> PreparedSessionEnvironment {
    let private = format!(
        "{}/sessions/{}/private",
        test_runtime_root(),
        request.session_id
    );
    let attachment = format!(
        "{}/sessions/{}/attachments",
        test_runtime_root(),
        request.session_id
    );
    let tool_images = format!(
        "{}/sessions/{}/tool-images",
        test_runtime_root(),
        request.session_id
    );
    let mut parts = request.source_system_prompt.parts().to_vec();
    if let Some(directory_prompt) = parts.last_mut() {
        *directory_prompt = format!("Session directories for {}", request.session_id);
    }
    PreparedSessionEnvironment {
        system_prompt: SystemPromptSnapshot::new(parts),
        environment: SessionExecutionEnvironment {
            workspace_id: request.source_environment.workspace_id.clone(),
            // 与正式 Host 一致：无工作区分支使用新 owner 的 private，清空时仍能重建同一环境。
            working_directory: if request.source_environment.workspace_id.is_some() {
                request.source_environment.working_directory.clone()
            } else {
                private.clone()
            },
            additional_workspace_directories: request
                .source_environment
                .additional_workspace_directories
                .clone(),
            workspace_private_directory: request
                .source_environment
                .workspace_private_directory
                .clone(),
            session_attachment_directory: attachment,
            session_tool_image_directory: tool_images,
            session_private_directory: private,
        },
    }
}

fn test_environment(
    request: crate::SessionEnvironmentFactoryRequest<'_>,
    system_prompt: SystemPromptSnapshot,
) -> PreparedSessionEnvironment {
    let private = format!(
        "{}/sessions/{}/private",
        test_runtime_root(),
        request.session_id
    );
    let attachment = format!(
        "{}/sessions/{}/attachments",
        test_runtime_root(),
        request.session_id
    );
    let tool_images = format!(
        "{}/sessions/{}/tool-images",
        test_runtime_root(),
        request.session_id
    );
    let (
        workspace_id,
        working_directory,
        additional_workspace_directories,
        workspace_private_directory,
    ) = match request.workspace {
        Some(workspace) => (
            Some(workspace.workspace_id.clone()),
            workspace
                .user_directory
                .unwrap_or(workspace.agent_directory)
                .to_owned(),
            workspace.additional_directories.to_vec(),
            Some(workspace.agent_directory.to_owned()),
        ),
        None => (None, private.clone(), Vec::new(), None),
    };
    PreparedSessionEnvironment {
        system_prompt,
        environment: SessionExecutionEnvironment {
            workspace_id,
            working_directory,
            additional_workspace_directories,
            workspace_private_directory,
            session_attachment_directory: attachment,
            session_tool_image_directory: tool_images,
            session_private_directory: private,
        },
    }
}

struct StaticModelFactory {
    model: Arc<dyn ModelService>,
}

impl StaticModelFactory {
    fn new(model: Arc<dyn ModelService>) -> Self {
        Self { model }
    }
}

impl ModelServiceFactory for StaticModelFactory {
    fn discover_models<'a>(
        &'a self,
        _request: crate::ModelDiscoveryRequest<'a>,
    ) -> crate::ModelDiscoveryFuture<'a> {
        model_fixture::discovery()
    }

    fn create_model(
        &self,
        _request: ModelServiceFactoryRequest<'_>,
    ) -> Result<ModelServiceBundle, ModelServiceFactoryError> {
        Ok(ModelServiceBundle::text_only(self.model.clone()))
    }
}

struct RecordingModelFactory {
    models: Mutex<VecDeque<Arc<dyn ModelService>>>,
    api_keys: Mutex<Vec<String>>,
}

impl RecordingModelFactory {
    fn new(models: impl IntoIterator<Item = Arc<dyn ModelService>>) -> Self {
        Self {
            models: Mutex::new(models.into_iter().collect()),
            api_keys: Mutex::new(Vec::new()),
        }
    }

    fn api_keys(&self) -> Vec<String> {
        self.api_keys.lock().expect("api key log").clone()
    }
}

impl ModelServiceFactory for RecordingModelFactory {
    fn discover_models<'a>(
        &'a self,
        _request: crate::ModelDiscoveryRequest<'a>,
    ) -> crate::ModelDiscoveryFuture<'a> {
        model_fixture::discovery()
    }

    fn create_model(
        &self,
        request: ModelServiceFactoryRequest<'_>,
    ) -> Result<ModelServiceBundle, ModelServiceFactoryError> {
        self.api_keys
            .lock()
            .expect("api key log")
            .push(request.api_key.to_owned());
        self.models
            .lock()
            .expect("model queue")
            .pop_front()
            .map(ModelServiceBundle::text_only)
            .ok_or_else(|| ModelServiceFactoryError::new("fixture model queue is empty"))
    }
}

struct FailingModelFactory;

impl ModelServiceFactory for FailingModelFactory {
    fn create_model(
        &self,
        _request: ModelServiceFactoryRequest<'_>,
    ) -> Result<ModelServiceBundle, ModelServiceFactoryError> {
        Err(ModelServiceFactoryError::new("fixture model build failed"))
    }
}

struct FailOnceModelFactory {
    model: Arc<dyn ModelService>,
    should_fail: AtomicBool,
}

impl FailOnceModelFactory {
    fn new(model: Arc<dyn ModelService>) -> Self {
        Self {
            model,
            should_fail: AtomicBool::new(true),
        }
    }
}

impl ModelServiceFactory for FailOnceModelFactory {
    fn discover_models<'a>(
        &'a self,
        _request: crate::ModelDiscoveryRequest<'a>,
    ) -> crate::ModelDiscoveryFuture<'a> {
        model_fixture::discovery()
    }

    fn create_model(
        &self,
        _request: ModelServiceFactoryRequest<'_>,
    ) -> Result<ModelServiceBundle, ModelServiceFactoryError> {
        if self.should_fail.swap(false, Ordering::SeqCst) {
            return Err(ModelServiceFactoryError::new(
                "fixture first model build failed",
            ));
        }
        Ok(ModelServiceBundle::text_only(self.model.clone()))
    }
}

struct PanicModel {
    capabilities: ModelCapabilities,
}

impl ModelService for PanicModel {
    fn capabilities(&self) -> &ModelCapabilities {
        &self.capabilities
    }

    fn context_window_tokens(&self) -> u64 {
        8_192
    }

    fn stream(&self, _request: ModelRequest, _context: ModelCallContext) -> ModelStreamFuture<'_> {
        panic!("private model panic payload")
    }
}

/// 在建流阶段等待 Runtime 取消，用于验证受控关闭传播。
struct CancellationAwareModel {
    capabilities: ModelCapabilities,
    entered: Arc<Notify>,
}

impl ModelService for CancellationAwareModel {
    fn capabilities(&self) -> &ModelCapabilities {
        &self.capabilities
    }

    fn context_window_tokens(&self) -> u64 {
        8_192
    }

    fn stream(&self, _request: ModelRequest, context: ModelCallContext) -> ModelStreamFuture<'_> {
        let entered = self.entered.clone();
        Box::pin(async move {
            entered.notify_one();
            context.cancellation.cancelled().await;
            Err(ModelError::Cancelled)
        })
    }
}

/// 故意忽略取消且永不完成，用于证明 Runtime 的整体验证超时不依赖 Adapter。
struct NeverModel {
    capabilities: ModelCapabilities,
}

/// 建流时发出信号后永不完成，故意违反取消契约以验证 Runtime 关闭兜底。
struct EnteredNeverModel {
    capabilities: ModelCapabilities,
    entered: Arc<Notify>,
}

impl ModelService for EnteredNeverModel {
    fn capabilities(&self) -> &ModelCapabilities {
        &self.capabilities
    }

    fn context_window_tokens(&self) -> u64 {
        8_192
    }

    fn stream(&self, _request: ModelRequest, _context: ModelCallContext) -> ModelStreamFuture<'_> {
        self.entered.notify_one();
        Box::pin(std::future::pending())
    }
}

impl ModelService for NeverModel {
    fn capabilities(&self) -> &ModelCapabilities {
        &self.capabilities
    }

    fn context_window_tokens(&self) -> u64 {
        8_192
    }

    fn stream(&self, _request: ModelRequest, _context: ModelCallContext) -> ModelStreamFuture<'_> {
        Box::pin(std::future::pending())
    }
}

fn runtime(model: Arc<dyn ModelService>) -> AssistantRuntime {
    runtime_with_tools_and_capacity(model, ToolSetSnapshot::default(), 32)
}

fn runtime_with_tools(model: Arc<dyn ModelService>, tools: ToolSetSnapshot) -> AssistantRuntime {
    runtime_with_tools_and_capacity(model, tools, 32)
}

fn runtime_with_run_tool_factory(
    model: Arc<dyn ModelService>,
    run_tool_factory: Arc<dyn RunToolFactory>,
) -> AssistantRuntime {
    let runtime = AssistantRuntime::new(
        RuntimeConfig::new(NonZeroUsize::new(32).expect("non-zero")),
        Arc::new(MissingConfigSource),
        Arc::new(StaticModelFactory::new(model)),
        Arc::new(StaticSystemPromptFactory),
        run_tool_factory,
        Arc::new(TestChildWorkspaceFactory::default()),
    );
    runtime
        .config_registry
        .replace_document_for_test(TEST_CONFIG);
    model_fixture::seed_immediate(&runtime);
    runtime
}

fn runtime_with_tools_and_capacity(
    model: Arc<dyn ModelService>,
    tools: ToolSetSnapshot,
    event_capacity: usize,
) -> AssistantRuntime {
    runtime_with_factories(
        Arc::new(StaticModelFactory::new(model)),
        Arc::new(StaticSystemPromptFactory),
        tools,
        event_capacity,
    )
}

fn runtime_with_factories(
    model_factory: Arc<dyn ModelServiceFactory>,
    system_prompt_factory: Arc<dyn SessionEnvironmentFactory>,
    tools: ToolSetSnapshot,
    event_capacity: usize,
) -> AssistantRuntime {
    runtime_with_factories_and_config(
        model_factory,
        system_prompt_factory,
        tools,
        RuntimeConfig::new(NonZeroUsize::new(event_capacity).expect("non-zero")),
    )
}

fn runtime_with_factories_and_config(
    model_factory: Arc<dyn ModelServiceFactory>,
    system_prompt_factory: Arc<dyn SessionEnvironmentFactory>,
    tools: ToolSetSnapshot,
    config: RuntimeConfig,
) -> AssistantRuntime {
    let runtime = AssistantRuntime::new(
        config,
        Arc::new(MissingConfigSource),
        model_factory,
        system_prompt_factory,
        static_run_tool_factory(tools),
        Arc::new(TestChildWorkspaceFactory::default()),
    );
    runtime
        .config_registry
        .replace_document_for_test(TEST_CONFIG);
    model_fixture::seed_immediate(&runtime);
    runtime
}

async fn runtime_with_store(
    model: Arc<dyn ModelService>,
    store: Arc<dyn RuntimeStore>,
    config: RuntimeConfig,
) -> AssistantRuntime {
    let runtime = AssistantRuntime::open(
        config,
        Arc::new(MissingConfigSource),
        Arc::new(StaticModelFactory::new(model)),
        Arc::new(StaticSystemPromptFactory),
        static_run_tool_factory(ToolSetSnapshot::default()),
        Arc::new(TestChildWorkspaceFactory::default()),
        store,
        Arc::new(crate::permission::VolatilePermissionFileStore::default()),
    )
    .await
    .expect("open test runtime");
    runtime
        .config_registry
        .replace_document_for_test(TEST_CONFIG);
    if runtime.store.load_providers().await.unwrap().is_empty() {
        model_fixture::seed(&runtime, "unique-test-secret-9f1ca2").await;
    }
    runtime
}

async fn runtime_with_store_and_child_workspaces(
    model: Arc<dyn ModelService>,
    store: Arc<dyn RuntimeStore>,
    workspace_factory: Arc<dyn ChildTaskWorkspaceFactory>,
) -> AssistantRuntime {
    let runtime = AssistantRuntime::open(
        RuntimeConfig::new(NonZeroUsize::new(32).expect("non-zero")),
        Arc::new(MissingConfigSource),
        Arc::new(StaticModelFactory::new(model)),
        Arc::new(StaticSystemPromptFactory),
        static_run_tool_factory(ToolSetSnapshot::default()),
        workspace_factory,
        store,
        Arc::new(crate::permission::VolatilePermissionFileStore::default()),
    )
    .await
    .expect("open child-capable test runtime");
    runtime
        .config_registry
        .replace_document_for_test(TEST_CONFIG);
    if runtime.store.load_providers().await.unwrap().is_empty() {
        model_fixture::seed(&runtime, "unique-test-secret-9f1ca2").await;
    }
    runtime
}

fn empty_model() -> Arc<dyn ModelService> {
    Arc::new(ScriptedModelService::new(
        model_capabilities(false),
        8_192,
        [],
    ))
}

fn model_capabilities(has_tools: bool) -> ModelCapabilities {
    ModelCapabilities {
        reasoning: false,
        image_input: false,
        tool_calls: has_tools,
        multimodal_tool_result: false,
        tool_choice: if has_tools {
            agent_model::ToolChoiceCapabilities::all()
        } else {
            agent_model::ToolChoiceCapabilities::default()
        },
        streaming: true,
    }
}

fn assistant_text(message_id: &str, text: &str) -> AssistantMessage {
    AssistantMessage {
        purpose: agent_types::AssistantMessagePurpose::ModelResponse,
        id: MessageId::new(message_id).expect("message id"),
        model: ModelIdentity::new(
            ProviderId::new("fixture").expect("provider id"),
            "fixture-model",
        ),
        parts: vec![AssistantPart::Text(TextPart {
            id: PartId::new(format!("{message_id}-text")).expect("part id"),
            text: text.to_owned(),
        })],
        finish_reason: FinishReason::Stop,
        usage: None,
    }
}

fn assistant_text_with_usage(message_id: &str, text: &str, total_tokens: u64) -> AssistantMessage {
    let mut message = assistant_text(message_id, text);
    message.usage = Some(agent_types::TokenUsage {
        input_tokens: total_tokens.saturating_sub(10),
        output_tokens: 10,
        total_tokens,
        cached_input_tokens: None,
        reasoning_tokens: None,
    });
    message
}

async fn submit_completed_turn(
    runtime: &AssistantRuntime,
    session_id: &SessionId,
    text: &str,
) -> RunId {
    let accepted = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session_id.clone(),
            message: text.to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("turn accepted");
    let run_id = accepted.run.run_id.clone();
    let terminal = wait_for_terminal(runtime, session_id, &run_id).await;
    assert_eq!(
        terminal.status,
        assistant_protocol::RunStatus::Completed,
        "terminal error: {:?}",
        terminal.error
    );
    run_id
}

fn assistant_title_tool_call(message_id: &str, call_id: &str, title: &str) -> AssistantMessage {
    AssistantMessage {
        purpose: agent_types::AssistantMessagePurpose::ModelResponse,
        id: MessageId::new(message_id).expect("message id"),
        model: ModelIdentity::new(
            ProviderId::new("fixture").expect("provider id"),
            "fixture-model",
        ),
        parts: vec![AssistantPart::ToolCall(ToolCall {
            id: ToolCallId::new(call_id).expect("call id"),
            name: ToolName::new("submit_session_title").expect("tool name"),
            arguments: json!({"title": title}),
        })],
        finish_reason: FinishReason::ToolCalls,
        usage: None,
    }
}

fn assistant_tool_call(message_id: &str, tool_name: &str) -> AssistantMessage {
    AssistantMessage {
        purpose: agent_types::AssistantMessagePurpose::ModelResponse,
        id: MessageId::new(message_id).expect("message id"),
        model: ModelIdentity::new(
            ProviderId::new("fixture").expect("provider id"),
            "fixture-model",
        ),
        parts: vec![AssistantPart::ToolCall(ToolCall {
            id: ToolCallId::new("call-1").expect("tool call id"),
            name: ToolName::new(tool_name).expect("tool name"),
            arguments: json!({"value": "hello"}),
        })],
        finish_reason: FinishReason::ToolCalls,
        usage: None,
    }
}

fn hanging_runtime(
    hanging_count: usize,
    final_text: Option<&str>,
    entered: Arc<Notify>,
    cleanup: Arc<Notify>,
) -> AssistantRuntime {
    let mut registry = ToolRegistry::new();
    registry
        .register(
            ScriptedTool::hanging("slow_tool", OrderLog::new())
                .with_entered_signal(entered)
                .with_cleanup_signal(cleanup),
        )
        .expect("register hanging tool");
    let tool_message = assistant_tool_call("assistant-tools", "slow_tool");
    let mut scripts = (0..hanging_count)
        .map(|_| ModelScript::Events(message_events(&tool_message)))
        .collect::<Vec<_>>();
    if let Some(text) = final_text {
        scripts.push(ModelScript::Events(message_events(&assistant_text(
            "assistant-final",
            text,
        ))));
    }
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        scripts,
    ));
    runtime_with_tools(model, registry.snapshot())
}

async fn wait_for_terminal(
    runtime: &AssistantRuntime,
    session_id: &SessionId,
    run_id: &RunId,
) -> assistant_protocol::RunSnapshot {
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let snapshot = runtime
                .get_run(GetRunRequest {
                    session_id: session_id.clone(),
                    run_id: run_id.clone(),
                })
                .await
                .expect("run query")
                .run;
            if snapshot.status.is_terminal() {
                return snapshot;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("run reaches terminal state")
}

async fn set_auto_approval(runtime: &AssistantRuntime, session_id: &SessionId) {
    runtime
        .set_session_approval_mode(SetSessionApprovalModeRequest {
            session_id: session_id.clone(),
            approval_mode: assistant_protocol::ApprovalMode::Auto,
        })
        .await
        .expect("set automatic approval mode");
}

async fn wait_for_pending_approval(
    runtime: &AssistantRuntime,
    session_id: &SessionId,
) -> ApprovalSnapshot {
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let mut approvals = runtime
                .list_pending_approvals(ListPendingApprovalsRequest {
                    session_id: session_id.clone(),
                })
                .await
                .expect("list pending approvals")
                .approvals;
            if let Some(approval) = approvals.pop() {
                return approval;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("approval becomes pending")
}

mod approval;
mod assistant_debug;
mod assistant_groups;
mod assistant_matters;
mod assistant_memory;
mod assistant_workspaces;
mod attachment;
mod compaction;
mod concurrency;
mod config;
mod connection_validation;
mod contact_schedules;
mod controller;
mod delegate_work;
mod delegation;
mod device;
mod failures;
mod fork_history;
mod goal_input;
mod input;
mod materialization;
mod memory;
mod model_retry;
mod native_compaction;
mod permission;
mod product;
mod routing;
mod runs;
mod subscriptions;
mod work_goal;
mod work_session_retention;
use routing::RoutingModelFactory;
mod session_commands;
mod session_management;
mod sessions;
mod shell;
mod store;
mod system_prompt;
mod work_plan;
mod workspace;

mod interrupted_storage;
mod startup;

mod model_management;

// 显式的新模型引用夹具；不解析或转换旧 TOML 模型 key。
fn test_model_selection(model_id: &str) -> assistant_protocol::ModelSelection {
    assistant_protocol::ModelSelection {
        source: assistant_protocol::ModelSelectionSource::Local,
        provider_instance_id: assistant_protocol::ProviderInstanceId::new("provider-fixture")
            .unwrap(),
        model_id: model_id.to_owned(),
    }
}

/// 执行测试的便利结果，只能由实际已领取的 Run 构造；队列测试使用 submit_input 原返回。
#[derive(Debug)]
pub(crate) struct StartedInputResult {
    pub(crate) input_id: assistant_protocol::InputId,
    pub(crate) run: assistant_protocol::RunSnapshot,
}

impl AssistantRuntime {
    /// 执行测试显式等待领取；不能用它测试暂停或排队接纳。
    pub(crate) async fn submit_started_input(
        &self,
        request: SubmitInputRequest,
    ) -> RuntimeResult<StartedInputResult> {
        let session_id = request.session_id.clone();
        let submitted = self.submit_input(request).await?;
        let input_id = submitted.input_id;
        let run = self.wait_for_input_claim(&session_id, &input_id).await?;
        Ok(StartedInputResult { input_id, run })
    }

    pub(crate) async fn wait_for_input_claim(
        &self,
        session_id: &assistant_protocol::SessionId,
        input_id: &assistant_protocol::InputId,
    ) -> RuntimeResult<assistant_protocol::RunSnapshot> {
        let session = self.session(session_id).await?;
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if let Some(run) = self
                    .product_run_snapshots(&session)
                    .await?
                    .into_iter()
                    .find(|run| &run.input_id == input_id)
                {
                    return Ok(run);
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(|_| RuntimeError::InternalStateUnavailable {
            component: "test input was not claimed",
        })?
    }

    pub(crate) async fn submit_started_session_input(
        &self,
        request: crate::SubmitSessionInputRequest,
    ) -> RuntimeResult<StartedInputResult> {
        let session_id = request.input.session_id.clone();
        let submitted = self.submit_session_input(request).await?;
        let run = self
            .wait_for_input_claim(&session_id, &submitted.input_id)
            .await?;
        Ok(StartedInputResult {
            input_id: submitted.input_id,
            run,
        })
    }

    /// 恢复/故障夹具显式领取，但暂不提交正文；调用方必须事先暂停队列，随后自行构造中断现场。
    pub(crate) async fn submit_claimed_input(
        &self,
        request: SubmitInputRequest,
    ) -> RuntimeResult<StartedInputResult> {
        let session_id = request.session_id.clone();
        let submitted = self.submit_input(request).await?;
        let session = self.session(&session_id).await?;
        let _mutation = session.mutation().await;
        let history = crate::runtime::load_identity_history(self.store.as_ref(), &session).await?;
        let stored = {
            let state = session.lock_state()?;
            let input = &state.inputs[&submitted.input_id].stored;
            crate::StoredRun {
                shell: None,
                run_id: crate::run::allocate_run_id(&state, &history)?,
                session_id,
                input_id: submitted.input_id.clone(),
                attempt: 1,
                status: assistant_protocol::RunStatus::Accepted,
                agent_variant: input.agent_variant,
                approval_mode: state.approval_mode,
                reasoning_effort: None,
                cancel_requested: false,
                error: None,
                message_ids: Vec::new(),
                message_steps: Default::default(),
                created_at_ms: crate::runtime::now_ms()?,
                started_at_ms: None,
                finished_at_ms: None,
            }
        };
        self.store
            .claim_input(stored.clone(), None)
            .await
            .map_err(|source| RuntimeError::from_store("test claim", source))?;
        let record = crate::run::RunRecord::accepted(&stored, Vec::new());
        let run = record.snapshot();
        let mut state = session.lock_state()?;
        state.runs.insert(stored.run_id.clone(), record);
        let input = state
            .inputs
            .get_mut(&submitted.input_id)
            .expect("queued input");
        input.first_run_id = Some(stored.run_id.clone());
        input.latest_run_id = Some(stored.run_id);
        Ok(StartedInputResult {
            input_id: submitted.input_id,
            run,
        })
    }

    pub(crate) async fn materialize_started_session(
        &self,
        manifest: assistant_protocol::SessionMaterializationManifest,
        staged: Vec<crate::StagedSessionAttachment>,
    ) -> RuntimeResult<assistant_protocol::SessionMaterializationResult> {
        let mut result = self.materialize_session(manifest, staged).await?;
        result.run = Some(
            self.wait_for_input_claim(&result.session.session_id, &result.input_id)
                .await?,
        );
        Ok(result)
    }
}

async fn edit_basis(
    runtime: &AssistantRuntime,
    session_id: &assistant_protocol::SessionId,
) -> (u64, u64) {
    let controller = runtime.session(session_id).await.expect("session");
    let state = controller.lock_state().expect("state");
    (state.body_generation, state.message_count)
}
