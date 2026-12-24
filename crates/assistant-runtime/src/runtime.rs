//! AssistantRuntime 生命周期门禁和 Session Registry。

mod approval;
pub(crate) mod agent_notification;
mod assistant;
mod assistant_capability;
mod assistant_channel;
pub(crate) mod assistant_chat;
mod assistant_debug;
mod assistant_deletion;
pub(crate) mod assistant_group;
mod assistant_matters;
mod assistant_memory_requests;
mod assistant_reception;
mod assistant_work;
mod legacy_controller;
pub(crate) use assistant_work::is_work_session;
mod attachment;
mod background;
mod cards;
mod channel;
mod compaction;
mod connection_validation;
mod context_page;
pub(crate) mod controller;
mod custom_agents;
mod delegation;
mod device;
mod feedback;
pub(crate) mod goal;
mod input;
mod materialization;
mod mcp;
mod memory;
pub(crate) mod model;
mod model_management;
mod ui;
pub(crate) mod ui_app_context;
mod ui_tools;
pub use model_management::ExternalModelPublication;
mod message_edit;
mod permission;
mod plugin_reception;
pub(crate) mod product;
mod quote;
mod recovery;
mod resource;
pub(crate) mod resource_reference;
mod run_history;
pub(crate) mod schedule;
mod session_loading;
mod session_management;
mod shell;
mod shutdown;
pub use shutdown::ShutdownWork;
mod sidebar;
mod skills;
mod subscriptions;
pub(crate) mod system_prompt;
pub(crate) mod tasks;
mod title;
mod tool_assembly;
pub(crate) mod tool_input_projection;
mod work_plan;
mod workspace;

pub use assistant_reception::OpenedConfirmationAttachment;
pub use plugin_reception::{
    PluginReceptionAgentOption, PluginReceptionAssistantOption, PluginReceptionHistoryItem,
    PluginReceptionReply, PluginReceptionRequest, PluginReceptionTarget, PluginReceptionTargets,
};
pub use schedule::{ScheduleScriptExecutor, ScheduleScriptFuture};
pub use subscriptions::{SubscriptionPush, SubscriptionPushOutcome};

pub use attachment::{StagedAttachmentUpload, StagedSessionAttachment};
pub(crate) use background::tools::BackgroundManagementFacts;
pub use background::{
    BackgroundRunExit, BackgroundRunOrigin, BackgroundShellStart, StartBackgroundShell,
};
pub(crate) use channel::{
    MAX_SPEAK_SEGMENTS_PER_OUTPUT_CYCLE, MAX_SPEAK_TEXT_CHARS, SpeakAuthorizationFacts,
    resolve_output_cycle_deliveries,
};
pub use product::ResolvedToolFileResource;
pub(crate) use schedule::management_tools::ScheduleManagementFacts;

use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::{Arc, Mutex, RwLock},
    time::{SystemTime, UNIX_EPOCH},
};

use agent_sdk::ContextWindowEvaluator;
use agent_types::ConversationSnapshot;
use assistant_protocol::{
    AgentVariant, ApprovalMode, AttachmentId, CancelRunRequest, CancelRunResult,
    ConfigurationStatus, CreateSessionRequest, CreateSessionResult, DeleteConfirmationToken,
    DeleteSessionImpact, DeviceId, GetConfigStatusRequest, GetConfigStatusResult, GetRunRequest,
    GetRunResult, GetSessionRequest, GetSessionResult, ListSessionsRequest, ListSessionsResult,
    ReloadConfigRequest, ReloadConfigResult, RuntimeEvent, RuntimeEventEnvelope, RuntimeLifecycle,
    SessionId, SessionSummary, WorkspaceId,
};
use tokio::sync::{Mutex as AsyncMutex, RwLock as AsyncRwLock, broadcast};
use tokio_util::sync::CancellationToken;

use self::recovery::recover_registries;
use self::tasks::RuntimeTasks;
use crate::{
    ChildTaskWorkspaceFactory, ModelServiceFactory, NewStoredSession, RecoveredRuntime,
    RunToolFactory, RuntimeConfig, RuntimeConfigSource, RuntimeError, RuntimeResult, RuntimeStore,
    SessionEnvironmentFactory, StoreErrorKind, StoredWorkspace,
    config::{ConfigRegistry, ConfigSnapshot, project_status},
    delegation::ChildTaskRegistry,
    observation::ObservationCoordinator,
    permission::{PermissionCoordinator, PermissionFileScope, VolatilePermissionFileStore},
    session::{SessionController, allocate_session_id},
};

const CONTEXT_WINDOW_THRESHOLD: f64 = 0.9;

/// 单元测试中的脚本模型默认只描述主 Agent 调用；标题链路由专门测试显式开启。
/// 正式库与 Runtime Host 构建始终启用自动标题资格。
const fn automatic_title_enabled_by_default() -> bool {
    !cfg!(test)
}

pub(crate) fn now_ms() -> RuntimeResult<i64> {
    let duration = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| {
        RuntimeError::InternalStateUnavailable {
            component: "system clock",
        }
    })?;
    i64::try_from(duration.as_millis()).map_err(|_| RuntimeError::InternalStateUnavailable {
        component: "system clock range",
    })
}

/// 应用业务 Runtime 的进程内权威入口。
///
/// Drop 只释放内存，不冒充异步关闭；宿主退出前必须显式调用 [`Self::shutdown`]。
pub struct AssistantRuntime {
    config: RuntimeConfig,
    lifecycle: RwLock<RuntimeLifecycle>,
    sessions: Arc<RwLock<BTreeMap<SessionId, Arc<SessionController>>>>,
    workspaces: Arc<RwLock<BTreeMap<WorkspaceId, StoredWorkspace>>>,
    attachments: Arc<RwLock<BTreeMap<AttachmentId, crate::StoredAttachment>>>,
    session_loader: Arc<session_loading::SessionLoader>,
    devices: RwLock<BTreeMap<DeviceId, crate::PairedDevice>>,
    delete_confirmations: Mutex<BTreeMap<DeleteConfirmationToken, PendingDeleteConfirmation>>,
    card_instances: AsyncMutex<BTreeMap<String, cards::MountedCard>>,
    ui_tools: Arc<ui_tools::UiTools>,
    ui_app_context: Arc<ui_app_context::UiAppContextRegistry>,
    store: Arc<dyn RuntimeStore>,
    operation_gate: Arc<AsyncRwLock<()>>,
    model_binding_gate: Arc<AsyncRwLock<()>>,
    assistant_mutation_gate: AsyncMutex<()>,
    chat_workers: Mutex<BTreeMap<assistant_protocol::AssistantId, bool>>,
    /// 串行化接待会话的建立，避免同一联系人的并发来信各建一个。
    reception_gate: tokio::sync::Mutex<()>,
    /// 联系人委托与交付的内存待确认登记表；Host 重启即清空，不持久化。
    contact_confirmations: Arc<assistant_reception::ContactConfirmationRegistry>,
    /// 事项汇总监督者是否已启动。
    matter_digest_started: std::sync::atomic::AtomicBool,
    /// 闲置工作会话检查是否已启动。
    work_archiving_started: std::sync::atomic::AtomicBool,
    subscriptions: subscriptions::Subscriptions,
    /// 每个助理一个外部投递者；值为运行中被再次唤醒的 dirty 位。
    /// 外部投递者，按（助理，收件人）各一个：联系人的慢投递不阻塞主人私聊，同一收件人保持顺序。
    outbound_workers: Mutex<
        BTreeMap<
            (
                assistant_protocol::AssistantId,
                Option<assistant_protocol::AssistantContactId>,
            ),
            bool,
        >,
    >,
    /// Host 装配后接入的外部渠道端口；未接入时外部发布退回内置 IM。
    chat_channel_port: std::sync::OnceLock<Arc<dyn crate::ChatChannelPort>>,
    workspace_mutation_gate: AsyncMutex<()>,
    schedule_mutation_gate: AsyncMutex<()>,
    assistant_runtime: std::sync::OnceLock<std::sync::Weak<Self>>,
    scheduler: schedule::Scheduler,
    device_mutation_gate: AsyncMutex<()>,
    config_registry: Arc<ConfigRegistry>,
    permission_coordinator: Arc<PermissionCoordinator>,
    permission_grants: Arc<crate::permission::PermissionGrantCoordinator>,
    approval_registry: Arc<crate::permission::ApprovalRegistry>,
    model_factory: Arc<dyn ModelServiceFactory>,
    session_environment_factory: Arc<dyn SessionEnvironmentFactory>,
    skill_package_source: Arc<dyn crate::SkillPackageSource>,
    run_tool_factory: Arc<dyn RunToolFactory>,
    child_task_workspace_factory: Arc<dyn ChildTaskWorkspaceFactory>,
    child_tasks: Arc<ChildTaskRegistry>,
    output_dispatcher: Arc<dyn crate::ChannelOutputDispatcher>,
    recall_reference_codec: Arc<crate::HmacRecallReferenceCodec>,
    context_window: Arc<ContextWindowEvaluator>,
    mcp_service: crate::mcp::McpService,
    event_sender: ObservationCoordinator,
    root_cancellation: CancellationToken,
    tasks: Arc<RuntimeTasks>,
    background_runs: Arc<background::BackgroundRuns>,
    plugin: Arc<crate::plugin::PluginManager>,
    custom_agent_source: Option<Arc<dyn crate::CustomAgentDirectorySource>>,
    custom_agent_directory: AsyncMutex<custom_agents::DirectoryState>,
}

#[derive(Clone)]
enum DeleteTarget {
    Session(SessionId, DeleteSessionImpact),
    Assistant(assistant_protocol::AssistantId),
}

#[derive(Clone)]
struct PendingDeleteConfirmation {
    target: DeleteTarget,
    expires_at_ms: i64,
}

impl AssistantRuntime {
    /// 宿主回收前读取既有任务 owner；不把任务清单或登录身份复制到宿主。
    pub fn has_background_work(&self) -> bool {
        self.tasks.has_work()
            || self.background_runs.needs_cleanup()
            || self.scheduler.has_deadline()
            || self.subscriptions.has_enabled()
    }

    /// 仅提示宿主重新读取工作事实，覆盖队列驱动、Run、child 及标题等受管任务。
    pub fn subscribe_work_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.tasks.subscribe_work()
    }

    /// 创建不跨进程保留数据的易失 Runtime，供无 Host 的嵌入式调用与单元测试使用。
    ///
    /// 正式 Runtime Host 必须使用 [`Self::open`] 注入产品 Store 并先完成启动恢复。
    pub fn new(
        config: RuntimeConfig,
        config_source: Arc<dyn RuntimeConfigSource>,
        model_factory: Arc<dyn ModelServiceFactory>,
        session_environment_factory: Arc<dyn SessionEnvironmentFactory>,
        run_tool_factory: Arc<dyn RunToolFactory>,
        child_task_workspace_factory: Arc<dyn ChildTaskWorkspaceFactory>,
    ) -> Self {
        let permission_store = Arc::new(VolatilePermissionFileStore::default());
        let permission_coordinator = Arc::new(PermissionCoordinator::empty(permission_store));
        permission_coordinator
            .register_empty_scope(PermissionFileScope::Global)
            .expect("empty global permission scope is valid");
        permission_coordinator
            .register_empty_scope(PermissionFileScope::Controller)
            .expect("empty controller permission scope is valid");
        Self::from_recovered(
            config,
            config_source,
            model_factory,
            session_environment_factory,
            Arc::new(crate::skill::EmptySkillPackageSource),
            run_tool_factory,
            child_task_workspace_factory,
            Arc::new(crate::storage::VolatileRuntimeStore::default()),
            permission_coordinator,
            RecoveredRuntime::default(),
            Arc::new(crate::HmacRecallReferenceCodec::new(random_recall_key())),
        )
        .expect("empty volatile runtime state is valid")
    }

    /// 恢复 Store 后创建 Running Runtime；返回前不会开放任何客户端业务入口。
    #[allow(clippy::too_many_arguments)]
    pub async fn open(
        config: RuntimeConfig,
        config_source: Arc<dyn RuntimeConfigSource>,
        model_factory: Arc<dyn ModelServiceFactory>,
        session_environment_factory: Arc<dyn SessionEnvironmentFactory>,
        run_tool_factory: Arc<dyn RunToolFactory>,
        child_task_workspace_factory: Arc<dyn ChildTaskWorkspaceFactory>,
        store: Arc<dyn RuntimeStore>,
        permission_store: Arc<dyn crate::PermissionFileStore>,
    ) -> RuntimeResult<Self> {
        Self::open_with_recall_key(
            config,
            config_source,
            model_factory,
            session_environment_factory,
            Arc::new(crate::skill::EmptySkillPackageSource),
            run_tool_factory,
            child_task_workspace_factory,
            store,
            permission_store,
            random_recall_key(),
        )
        .await
    }

    /// 使用 Host 持久密钥恢复 Runtime；签名 Recall 引用可跨客户端重连继续校验。
    #[allow(clippy::too_many_arguments)]
    pub async fn open_with_recall_key(
        config: RuntimeConfig,
        config_source: Arc<dyn RuntimeConfigSource>,
        model_factory: Arc<dyn ModelServiceFactory>,
        session_environment_factory: Arc<dyn SessionEnvironmentFactory>,
        skill_package_source: Arc<dyn crate::SkillPackageSource>,
        run_tool_factory: Arc<dyn RunToolFactory>,
        child_task_workspace_factory: Arc<dyn ChildTaskWorkspaceFactory>,
        store: Arc<dyn RuntimeStore>,
        permission_store: Arc<dyn crate::PermissionFileStore>,
        recall_reference_key: [u8; 32],
    ) -> RuntimeResult<Self> {
        let recovered = store
            .load_runtime_globals()
            .await
            .map_err(|source| RuntimeError::from_store("load runtime globals", source))?;
        let permission_scopes = permission_scopes(&recovered);
        let permission_coordinator =
            Arc::new(PermissionCoordinator::open(permission_store, permission_scopes).await);
        let runtime = Self::from_recovered(
            config,
            config_source,
            model_factory,
            session_environment_factory,
            skill_package_source,
            run_tool_factory,
            child_task_workspace_factory,
            store,
            permission_coordinator,
            recovered,
            Arc::new(crate::HmacRecallReferenceCodec::new(recall_reference_key)),
        )?;
        runtime.restore_model_settings().await?;
        // 重启仅恢复可查询状态；历史标题任务等待用户后续操作，不自动调用模型。
        Ok(runtime)
    }

    #[allow(clippy::too_many_arguments)]
    fn from_recovered(
        config: RuntimeConfig,
        config_source: Arc<dyn RuntimeConfigSource>,
        model_factory: Arc<dyn ModelServiceFactory>,
        session_environment_factory: Arc<dyn SessionEnvironmentFactory>,
        skill_package_source: Arc<dyn crate::SkillPackageSource>,
        run_tool_factory: Arc<dyn RunToolFactory>,
        child_task_workspace_factory: Arc<dyn ChildTaskWorkspaceFactory>,
        store: Arc<dyn RuntimeStore>,
        permission_coordinator: Arc<PermissionCoordinator>,
        recovered: RecoveredRuntime,
        recall_reference_codec: Arc<crate::HmacRecallReferenceCodec>,
    ) -> RuntimeResult<Self> {
        let event_sender = ObservationCoordinator::new(config.event_capacity.get());
        let recovered = recover_registries(recovered)?;
        let sessions = Arc::new(RwLock::new(recovered.sessions));
        let attachments = Arc::new(RwLock::new(recovered.attachments));
        let child_tasks = Arc::new(ChildTaskRegistry::recovered(recovered.child_tasks));
        let session_loader = Arc::new(session_loading::SessionLoader::new(
            sessions.clone(),
            attachments.clone(),
            child_tasks.clone(),
            store.clone(),
            permission_coordinator.clone(),
        ));
        let tasks = Arc::new(RuntimeTasks::new());
        let root_cancellation = CancellationToken::new();
        let plugin = Arc::new(crate::plugin::PluginManager::new(
            store.clone(),
            tasks.clone(),
            root_cancellation.clone(),
            event_sender.clone(),
        ));
        let permission_grants = Arc::new(crate::permission::PermissionGrantCoordinator::new(
            store.clone(),
            event_sender.clone(),
        ));
        Ok(Self {
            config,
            lifecycle: RwLock::new(RuntimeLifecycle::Running),
            sessions,
            workspaces: Arc::new(RwLock::new(recovered.workspaces)),
            attachments,
            session_loader,
            devices: RwLock::new(recovered.devices),
            delete_confirmations: Mutex::new(BTreeMap::new()),
            card_instances: AsyncMutex::new(BTreeMap::new()),
            ui_tools: Arc::new(ui_tools::UiTools::default()),
            ui_app_context: Arc::new(ui_app_context::UiAppContextRegistry::default()),
            store,
            operation_gate: Arc::new(AsyncRwLock::new(())),
            model_binding_gate: Arc::new(AsyncRwLock::new(())),
            assistant_mutation_gate: AsyncMutex::new(()),
            chat_workers: Mutex::new(BTreeMap::new()),
            reception_gate: tokio::sync::Mutex::new(()),
            contact_confirmations: Arc::default(),
            matter_digest_started: std::sync::atomic::AtomicBool::new(false),
            work_archiving_started: std::sync::atomic::AtomicBool::new(false),
            subscriptions: Default::default(),
            outbound_workers: Mutex::new(BTreeMap::new()),
            chat_channel_port: std::sync::OnceLock::new(),
            workspace_mutation_gate: AsyncMutex::new(()),
            schedule_mutation_gate: AsyncMutex::new(()),
            assistant_runtime: Default::default(),
            scheduler: schedule::Scheduler::new(),
            device_mutation_gate: AsyncMutex::new(()),
            config_registry: Arc::new(ConfigRegistry::new(
                config_source,
                model_factory.configuration_source(),
            )),
            permission_coordinator,
            permission_grants,
            approval_registry: Arc::new(crate::permission::ApprovalRegistry::new()),
            model_factory,
            session_environment_factory,
            skill_package_source,
            run_tool_factory,
            child_task_workspace_factory,
            child_tasks,
            output_dispatcher: Arc::new(crate::channel::NoopChannelOutputDispatcher),
            recall_reference_codec,
            context_window: Arc::new(
                ContextWindowEvaluator::new(CONTEXT_WINDOW_THRESHOLD)
                    .expect("static context window threshold is valid"),
            ),
            mcp_service: crate::mcp::McpService::unavailable(event_sender.clone()),
            event_sender: event_sender.clone(),
            root_cancellation,
            tasks,
            background_runs: Arc::new(background::BackgroundRuns::new(event_sender)),
            plugin,
            custom_agent_source: None,
            custom_agent_directory: AsyncMutex::new(custom_agents::DirectoryState::default()),
        })
    }

    /// 返回构造时已经校验的 Runtime 配置。
    pub fn config(&self) -> &RuntimeConfig {
        &self.config
    }

    /// 宿主开放入口前绑定整个 Runtime 的生命周期；与任何客户端连接/登录 Token 的期限无关。
    pub fn with_cancellation(mut self, cancellation: CancellationToken) -> Self {
        self.plugin = Arc::new(crate::plugin::PluginManager::new(
            self.store.clone(),
            self.tasks.clone(),
            cancellation.clone(),
            self.event_sender.clone(),
        ));
        self.root_cancellation = cancellation;
        self
    }

    /// Host 在开放入口前注入本用户的包文件端口；业务事实仍由 Runtime Store 决定。
    pub fn with_plugin_files(mut self, files: Arc<dyn crate::PluginFilePort>) -> Self {
        self.plugin = Arc::new(
            crate::plugin::PluginManager::new(
                self.store.clone(),
                self.tasks.clone(),
                self.root_cancellation.clone(),
                self.event_sender.clone(),
            )
            .with_files(files),
        );
        self
    }

    pub fn with_custom_agent_source(
        mut self,
        source: Arc<dyn crate::CustomAgentDirectorySource>,
    ) -> Self {
        self.custom_agent_source = Some(source);
        self
    }

    pub async fn recover_plugin_operations(&self) -> RuntimeResult<()> {
        self.plugin.recover().await
    }

    pub async fn list_plugins(&self) -> RuntimeResult<assistant_protocol::PluginListSnapshot> {
        self.plugin.list().await
    }

    pub async fn mutate_plugin_settings(
        &self,
        request: assistant_protocol::MutatePluginSettingsRequest,
    ) -> RuntimeResult<assistant_protocol::MutatePluginSettingsResult> {
        self.ensure_running()?;
        self.mcp_management().mutate_plugin_settings(request).await
    }

    pub async fn begin_plugin_install(
        &self,
        request: assistant_protocol::BeginPluginInstallRequest,
    ) -> RuntimeResult<assistant_protocol::PluginOperationSnapshot> {
        self.plugin.begin_install(request).await
    }

    pub async fn plugin_upload_received(
        &self,
        key: &assistant_protocol::IdempotencyKey,
    ) -> RuntimeResult<assistant_protocol::PluginOperationSnapshot> {
        self.plugin.uploaded(key).await
    }

    pub async fn plugin_upload_selection(
        &self,
        key: &assistant_protocol::IdempotencyKey,
    ) -> RuntimeResult<assistant_protocol::PluginPackageSelection> {
        self.plugin.upload_selection(key).await
    }

    pub async fn plugin_upload_failed(
        &self,
        key: &assistant_protocol::IdempotencyKey,
        cancelled: bool,
    ) -> RuntimeResult<()> {
        self.plugin.upload_failed(key, cancelled).await
    }

    pub async fn use_plugin_package(&self, name: &str) -> RuntimeResult<crate::PluginUseLease> {
        self.plugin.use_package(name).await
    }

    pub async fn plugin_config_lease(
        &self,
        name: &str,
        expected_sha256: &str,
    ) -> RuntimeResult<crate::PluginConfigLease> {
        self.plugin.config_lease(name, expected_sha256).await
    }

    pub fn notify_plugin_config_changed(&self) {
        let _ = self.event_sender.send(RuntimeEvent::PluginCatalogChanged);
    }

    pub fn report_plugin_upload_progress(
        &self,
        key: &assistant_protocol::IdempotencyKey,
        received: u64,
        total: u64,
    ) {
        self.plugin.report_progress(key, received, total);
    }

    pub async fn get_plugin_operation(
        &self,
        request: assistant_protocol::PluginOperationRequest,
    ) -> RuntimeResult<assistant_protocol::PluginOperationSnapshot> {
        self.plugin.get(&request.key).await
    }

    pub async fn cancel_plugin_operation(
        &self,
        request: assistant_protocol::PluginOperationRequest,
    ) -> RuntimeResult<assistant_protocol::PluginOperationSnapshot> {
        self.plugin.cancel(request).await
    }

    pub async fn retry_plugin_cleanup(
        &self,
        request: assistant_protocol::PluginOperationRequest,
    ) -> RuntimeResult<assistant_protocol::PluginOperationSnapshot> {
        self.plugin.retry_cleanup(request).await
    }

    pub async fn uninstall_plugin(
        &self,
        request: assistant_protocol::UninstallPluginRequest,
    ) -> RuntimeResult<assistant_protocol::PluginOperationSnapshot> {
        let plugin_mcp_keys: Vec<assistant_protocol::McpServerKey> = self
            .plugin
            .list()
            .await
            .ok()
            .and_then(|list| {
                list.plugins
                    .into_iter()
                    .find(|item| item.name == request.name)
            })
            .map(|item| {
                item.mcp
                    .into_iter()
                    .filter_map(|name| assistant_protocol::McpServerKey::new(name).ok())
                    .collect()
            })
            .unwrap_or_default();
        let snapshot = self.plugin.begin_uninstall(request).await?;
        for key in &plugin_mcp_keys {
            let _ = self.permission_coordinator.revoke_mcp_always(Some(key)).await;
        }
        Ok(snapshot)
    }

    /// 在 Host 开放入口前替换附加 Channel 输出端口。
    pub fn with_channel_output_dispatcher(
        mut self,
        dispatcher: Arc<dyn crate::ChannelOutputDispatcher>,
    ) -> Self {
        self.output_dispatcher = dispatcher;
        self
    }

    /// 在 Host 开放入口前安装用户级 MCP 配置来源和具体连接 Adapter。
    pub fn with_mcp_services(
        mut self,
        source: Arc<dyn crate::McpConfigSource>,
        connection_factory: Arc<dyn crate::McpConnectionFactory>,
        image_materializer: Arc<dyn crate::McpImageMaterializer>,
    ) -> Self {
        self.mcp_service = crate::mcp::McpService::available(
            source,
            connection_factory,
            image_materializer,
            self.plugin.clone(),
            self.event_sender.clone(),
        );
        self.plugin
            .bind_mcp_retirement(&self.mcp_service.registry, self.approval_registry.clone());
        self
    }

    /// 在 MCP Adapter 装配后注入 Host 自带的只读定义；用户覆盖仍由原配置源读取。
    pub fn with_builtin_mcp_definitions(
        mut self,
        definitions: Vec<crate::ManagedMcpServerDefinition>,
    ) -> Self {
        self.mcp_service.builtin_definitions = definitions.into();
        self
    }

    /// 查询当前 Runtime 生命周期。
    pub fn lifecycle(&self) -> RuntimeResult<RuntimeLifecycle> {
        self.lifecycle
            .read()
            .map(|lifecycle| *lifecycle)
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "runtime lifecycle",
            })
    }

    /// 订阅 Runtime 的有界实时事件流；落后的订阅者必须通过快照重新对齐。
    pub fn subscribe_events(&self) -> broadcast::Receiver<RuntimeEvent> {
        self.event_sender.subscribe_legacy()
    }

    /// 订阅正式产品事件流；每条事件都带有当前 Runtime 实例内严格递增的观察序号。
    pub fn subscribe_event_envelopes(&self) -> broadcast::Receiver<RuntimeEventEnvelope> {
        self.event_sender.subscribe()
    }

    /// 查询当前配置总体状态；结果只来自脱敏投影。
    pub fn get_config_status(
        &self,
        _request: GetConfigStatusRequest,
    ) -> RuntimeResult<GetConfigStatusResult> {
        let snapshot = self.config_registry.snapshot()?;
        Ok(GetConfigStatusResult {
            status: self.configuration_status(&snapshot),
        })
    }

    /// 从唯一配置源重新加载并原子替换快照；配置错误作为正常诊断结果返回。
    pub async fn reload_config(
        &self,
        _request: ReloadConfigRequest,
    ) -> RuntimeResult<ReloadConfigResult> {
        let _binding = self.model_binding_gate.write().await;
        self.ensure_running()?;
        let snapshot = self
            .config_registry
            .reload(&self.event_sender, |previous, next| {
                // 初次装载（包括普通 Host 重启）不换代；其余请求参数变化在发布前可靠失效。
                let changed = next.active().is_some_and(|next| {
                    previous
                        .accepted_generation()
                        .is_some_and(|previous| previous != next.generation())
                });
                async move {
                    if changed {
                        let key = crate::id::generate("history").map_err(|_| {
                            RuntimeError::InternalStateUnavailable {
                                component: "history binding",
                            }
                        })?;
                        self.store
                            .invalidate_server_history_bindings(key.clone())
                            .await
                            .map_err(|e| {
                                RuntimeError::from_store("invalidate global model history", e)
                            })?;
                        for session in self
                            .sessions
                            .read()
                            .map_err(|_| RuntimeError::InternalStateUnavailable {
                                component: "sessions",
                            })?
                            .values()
                        {
                            session.lock_state()?.server_history_key = Some(key.clone());
                        }
                    }
                    Ok(())
                }
            })
            .await?;
        drop(_binding);
        Ok(ReloadConfigResult {
            status: self.configuration_status(&snapshot),
        })
    }

    /// 创建可跟随默认或显式选择模型的 Session，冻结 System Prompt 并保存空 Conversation。
    pub async fn create_session(
        &self,
        request: CreateSessionRequest,
    ) -> RuntimeResult<CreateSessionResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let _workspace_mutation = self.workspace_mutation_gate.lock().await;

        self.create_session_inner(request, crate::SessionRole::Standard, "New Session")
            .await
    }

    async fn create_session_inner(
        &self,
        request: CreateSessionRequest,
        role: crate::SessionRole,
        generated_title: &str,
    ) -> RuntimeResult<CreateSessionResult> {
        self.create_owned_session(request, role, generated_title, None, None)
            .await
    }

    /// 助理调用方持有助理变更 gate，Store 原子创建资料与主控后才登记内存并通知客户端。
    async fn create_owned_session(
        &self,
        request: CreateSessionRequest,
        role: crate::SessionRole,
        generated_title: &str,
        assistant: Option<crate::NewAssistant>,
        work: Option<assistant_work::NewWorkSession>,
    ) -> RuntimeResult<CreateSessionResult> {
        let (title, title_origin) = match request.title {
            Some(title) => (title, assistant_protocol::SessionTitleOrigin::User),
            None => (
                generated_title.to_owned(),
                assistant_protocol::SessionTitleOrigin::Generated,
            ),
        };
        let config_snapshot = self.config_registry.snapshot()?;
        let model_selection = request.model_selection;
        if model_selection.is_some() {
            self.model_factory.ensure_editable()?;
        }
        let prepared_model = match model_selection.as_ref() {
            Some(selection) => Some(
                self.config_registry
                    .prepare_model(&config_snapshot, Some(selection), self.store.as_ref())
                    .await?,
            ),
            None => None,
        };

        let session_id = if let Some(work) = &work {
            work.session_id.clone()
        } else {
            let sessions =
                self.sessions
                    .read()
                    .map_err(|_| RuntimeError::InternalStateUnavailable {
                        component: "session registry",
                    })?;
            allocate_session_id(&sessions)?
        };
        let workspace = request
            .workspace_id
            .as_ref()
            .map(|workspace_id| self.workspace_for_new_session(workspace_id))
            .transpose()?;
        let mut skill_catalog = self
            .prepare_session_skill_catalog(workspace.as_ref().map(workspace_directories))
            .await?;
        // 助理的会话只包含名单内的 Skill。
        let work_settings = match &work {
            Some(work) => {
                assistant_capability::load(
                    self.store.as_ref(),
                    Some(&work.owner),
                    work.contact_id.as_ref(),
                    crate::SessionRole::Standard,
                )
                .await?
            }
            None => None,
        };
        if let Some(capabilities) = assistant
            .as_ref()
            .map(|assistant| &assistant.snapshot.capabilities)
            .or(work_settings
                .as_ref()
                .map(|settings| &settings.capabilities))
        {
            skill_catalog.retain_allowed(capabilities);
        }
        let prepared = self
            .prompt_sources()
            .generate(
                &session_id,
                workspace.as_ref(),
                system_prompt::PromptOwner {
                    new_assistant: assistant.as_ref().map(|assistant| &assistant.snapshot),
                    assistant_id: assistant
                        .as_ref()
                        .map(|assistant| &assistant.snapshot.assistant_id)
                        .or(work.as_ref().map(|work| &work.owner)),
                    contact_id: work.as_ref().and_then(|work| work.contact_id.as_ref()),
                    role,
                    scheduled: false,
                    custom_agent: work.as_ref().and_then(|work| work.specialist.as_ref()),
                    reception_mode: work_settings
                        .as_ref()
                        .and_then(|settings| settings.reception_mode),
                },
                &skill_catalog,
            )
            .await?;
        let _binding = self.model_binding_gate.read().await;
        if let Some(prepared) = &prepared_model {
            prepared.ensure_current(&self.config_registry)?;
        }
        let (agent_shell_kind, agent_shell_environment) = self.initial_agent_shell().await?;
        let approval_mode = if assistant.is_some() || work.is_some() {
            ApprovalMode::Auto
        } else {
            ApprovalMode::Ask
        };
        let stored = self
            .store
            .create_session(NewStoredSession {
                assistant,
                work_owner: work.as_ref().map(|work| work.owner.clone()),
                contact_id: work.as_ref().and_then(|work| work.contact_id.clone()),
                custom_agent: work.and_then(|work| work.specialist),
                agent_shell_kind,
                agent_shell_environment,
                session_id: session_id.clone(),
                title,
                title_origin,
                model_selection,
                reasoning_effort: None,
                system_prompt: prepared.system_prompt,
                environment: prepared.environment,
                current_variant: AgentVariant::Build,
                approval_mode,
                role,
                materialization_key: None,
                automatic_title_pending: role == crate::SessionRole::Standard
                    && title_origin == assistant_protocol::SessionTitleOrigin::Generated
                    && automatic_title_enabled_by_default(),
                created_at_ms: now_ms()?,
            })
            .await
            .map_err(|source| {
                if source.kind() == StoreErrorKind::ResourceUnavailable
                    && let Some(workspace_id) = request.workspace_id
                {
                    return RuntimeError::WorkspaceUnavailable { workspace_id };
                }
                RuntimeError::from_store("create session", source)
            })?;
        self.permission_coordinator
            .register_scope(PermissionFileScope::Session(session_id.clone()))
            .await?;
        let session = Arc::new(SessionController::new(stored));
        let mut sessions =
            self.sessions
                .write()
                .map_err(|_| RuntimeError::InternalStateUnavailable {
                    component: "session registry",
                })?;
        match sessions.entry(session_id.clone()) {
            Entry::Vacant(entry) => {
                entry.insert(session.clone());
            }
            Entry::Occupied(_) => {
                return Err(RuntimeError::InternalStateUnavailable {
                    component: "session id collision",
                });
            }
        }
        drop(sessions);

        let summary = session.summary()?;
        if session.assistant_id.is_none() {
            self.publish(RuntimeEvent::SessionCreated {
                session: summary.clone(),
            });
        }
        Ok(CreateSessionResult { session: summary })
    }

    async fn controller_summaries(&self) -> RuntimeResult<Vec<SessionSummary>> {
        let mut rows = self
            .query_session_summaries(crate::SessionSummaryQuery {
                assistant_id: None,
                contact_id: None,
                group: None,
                pinned_only: false,
                filter: assistant_protocol::SessionListFilter::Active,
                session_id: None,
                role: Some(assistant_protocol::SessionRoleSnapshot::Controller),
                query: None,
                offset: 0,
                limit: 200,
            })
            .await?;
        rows.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        Ok(rows)
    }

    fn prompt_sources(&self) -> system_prompt::PromptSources {
        system_prompt::PromptSources {
            store: self.store.clone(),
            environment_factory: self.session_environment_factory.clone(),
            workspaces: self.workspaces.clone(),
            skill_package_source: self.skill_package_source.clone(),
            plugin: self.plugin.clone(),
            terminals: Arc::new(self.assistant_terminals()),
        }
    }

    async fn prepare_session_skill_catalog(
        &self,
        workspace_directories: Option<Vec<String>>,
    ) -> RuntimeResult<crate::SkillCatalog> {
        skills::prepare_catalog(
            self.store.as_ref(),
            self.skill_package_source.as_ref(),
            self.plugin.as_ref(),
            workspace_directories.unwrap_or_default(),
        )
        .await
    }

    /// 全局按创建时间查询；指定分组时由存储按侧栏顺序分页。
    pub async fn list_sessions(
        &self,
        request: ListSessionsRequest,
    ) -> RuntimeResult<ListSessionsResult> {
        // 不按原来的单页大小截断整段刷新；为 has_more 的一条前瞻保留数值空间。
        let limit = request.limit.unwrap_or(100).clamp(1, u32::MAX - 1);
        let mut summaries = self
            .query_session_summaries(crate::SessionSummaryQuery {
                assistant_id: None,
                contact_id: None,
                group: request.group,
                pinned_only: false,
                filter: request.filter,
                session_id: None,
                role: None,
                query: request.query,
                offset: request.offset,
                limit: limit + 1,
            })
            .await?;
        let has_more = summaries.len() > limit as usize;
        summaries.truncate(limit as usize);
        Ok(ListSessionsResult {
            sessions: summaries,
            has_more,
        })
    }

    async fn query_session_summaries(
        &self,
        query: crate::SessionSummaryQuery,
    ) -> RuntimeResult<Vec<SessionSummary>> {
        let mut rows = self
            .store
            .query_session_summaries(query)
            .await
            .map_err(|source| RuntimeError::from_store("query session summaries", source))?;
        for row in &mut rows {
            if let Some(session) = self.session_loader.cached(&row.session_id)? {
                *row = session.summary()?;
            }
        }
        Ok(rows)
    }

    pub async fn get_session(&self, request: GetSessionRequest) -> RuntimeResult<GetSessionResult> {
        let session = self
            .query_session_summaries(crate::SessionSummaryQuery {
                assistant_id: None,
                contact_id: None,
                group: None,
                pinned_only: false,
                filter: assistant_protocol::SessionListFilter::All,
                session_id: Some(request.session_id.clone()),
                role: None,
                query: None,
                offset: 0,
                limit: 1,
            })
            .await?
            .into_iter()
            .next()
            .ok_or(RuntimeError::SessionNotFound {
                session_id: request.session_id,
            })?;
        Ok(GetSessionResult { session })
    }

    /// 查询一个 Session 当前已经完整提交的 Agent 有效 Conversation。
    ///
    /// 该返回值属于 Runtime library 内部装配与单元测试能力，不进入 `assistant-protocol`
    /// 公共 DTO，也不再通过正式 Host 暴露主会话整量查询。产品完整历史必须通过 Store 分页读取。
    pub async fn conversation_snapshot(
        &self,
        session_id: &SessionId,
    ) -> RuntimeResult<ConversationSnapshot> {
        let session = self.session(session_id).await?;
        session
            .ensure_conversation_loaded(self.store.as_ref())
            .await?;
        session.conversation_snapshot()
    }

    /// 查询指定 Session 中的 Runtime Run 快照。
    pub async fn get_run(&self, request: GetRunRequest) -> RuntimeResult<GetRunResult> {
        let session = self.session(&request.session_id).await?;
        if session.lock_state()?.is_conversation_available {
            session
                .ensure_conversation_loaded(self.store.as_ref())
                .await?;
        }
        Ok(GetRunResult {
            run: self
                .product_run_snapshots(&session)
                .await?
                .into_iter()
                .find(|run| run.run_id == request.run_id)
                .ok_or_else(|| RuntimeError::RunNotFound {
                    session_id: request.session_id,
                    run_id: request.run_id,
                })?,
        })
    }

    /// 请求取消一个活动 Run；终态 Run 重复取消会原样返回当前快照。
    pub async fn cancel_run(&self, request: CancelRunRequest) -> RuntimeResult<CancelRunResult> {
        let session = self.prepared_session(&request.session_id).await?;
        let _mutation = session.mutation().await;
        session.ensure_active()?;
        session.ensure_healthy()?;
        // 终态只读返回在取消审批等副作用之前完成；重启后不要求保留执行 Registry。
        if let Some(run) = self
            .product_run_snapshots(&session)
            .await?
            .into_iter()
            .find(|run| run.run_id == request.run_id && run.status.is_terminal())
        {
            return Ok(CancelRunResult { run });
        }
        {
            let state = session.lock_state()?;
            if state
                .runs
                .get(&request.run_id)
                .and_then(|run| state.inputs.get(run.input_id()))
                .and_then(|input| input.stored.goal_binding.as_ref())
                .is_some_and(|binding| {
                    state.goal.as_ref().is_some_and(|goal| {
                        matches!(goal.state, crate::goal::GoalState::Running)
                            && goal.id == binding.goal_id
                            && goal.generation == binding.generation
                    })
                })
            {
                return Err(RuntimeError::GoalRunRequiresResume {
                    session_id: request.session_id.clone(),
                    run_id: request.run_id.clone(),
                });
            }
        }
        self.cancel_active_run_locked(&session, &request.run_id)
            .await
    }

    /// 调用方持有 Session mutation gate，并已核对活动 Run 的资格。
    /// 复用审批取消和活动句柄，重复请求不会重复发布取消事件。可靠终态由队列结算。
    async fn cancel_active_run_locked(
        &self,
        session: &crate::session::SessionController,
        run_id: &assistant_protocol::RunId,
    ) -> RuntimeResult<CancelRunResult> {
        self.cancel_run_approvals(session.id(), run_id).await?;
        // 与模型事件投影同序：先进入发布边界，再取会话锁。
        let (snapshot, cancellation) = self.event_sender.publish_transition(|| {
            let mut state = session.lock_state()?;
            let existing = state
                .runs
                .get(run_id)
                .ok_or_else(|| RuntimeError::RunNotFound {
                    session_id: session.id().clone(),
                    run_id: run_id.clone(),
                })?;
            // 文件没有可靠终态时不把已结束的内存观察伪装成结算成功。
            if existing.status().is_terminal() {
                return Err(RuntimeError::SnapshotStale);
            }
            if state
                .active_run
                .as_ref()
                .is_none_or(|active| &active.run_id != run_id)
            {
                return Err(RuntimeError::InvalidRequest {
                    reason: "queued input must be cancelled with cancel_queued_input",
                });
            }
            let record =
                state
                    .runs
                    .get_mut(run_id)
                    .ok_or(RuntimeError::InternalStateUnavailable {
                        component: "active run record",
                    })?;
            let first_request = record.mark_cancelling();
            let snapshot = record.snapshot();
            let cancellation = state
                .active_run
                .as_ref()
                .filter(|active| &active.run_id == run_id)
                .map(|active| active.cancellation.clone())
                .ok_or(RuntimeError::InternalStateUnavailable {
                    component: "active run cancellation",
                })?;
            let event = first_request.then(|| RuntimeEvent::RunCancelling {
                session_id: session.id().clone(),
                run_id: run_id.clone(),
            });
            Ok(((snapshot, cancellation), event))
        })?;

        cancellation.cancel();
        Ok(CancelRunResult { run: snapshot })
    }

    /// 用户显式中断当前轮次；Run 走既有受控取消，剩余输入保持暂停。
    pub async fn interrupt_run(
        &self,
        request: assistant_protocol::InterruptRunRequest,
    ) -> RuntimeResult<assistant_protocol::InterruptRunResult> {
        let session = self.prepared_session(&request.session_id).await?;
        let revision = {
            let _mutation = session.mutation().await;
            let mut state = session.lock_state()?;
            if state
                .active_run
                .as_ref()
                .is_none_or(|active| active.run_id != request.run_id)
            {
                return Err(RuntimeError::InvalidRequest {
                    reason: "only the active run can be interrupted",
                });
            }
            state.queue_paused_by_user = true;
            state.queue_revision = state.queue_revision.saturating_add(1);
            state.queue_revision
        };
        let result = self
            .cancel_run(CancelRunRequest {
                session_id: request.session_id.clone(),
                run_id: request.run_id,
            })
            .await?;
        self.publish(RuntimeEvent::QueueChanged {
            session_id: request.session_id,
            revision,
        });
        Ok(assistant_protocol::InterruptRunResult {
            run: result.run,
            queue: self::product::queue_snapshot(&session, &self.device_names()?)?,
        })
    }

    fn ensure_running(&self) -> RuntimeResult<()> {
        if self.root_cancellation.is_cancelled() {
            return Err(RuntimeError::RuntimeNotRunning {
                lifecycle: match self.lifecycle()? {
                    RuntimeLifecycle::Stopped => RuntimeLifecycle::Stopped,
                    _ => RuntimeLifecycle::ShuttingDown,
                },
            });
        }
        let lifecycle = self.lifecycle()?;
        if lifecycle == RuntimeLifecycle::Running {
            Ok(())
        } else {
            Err(RuntimeError::RuntimeNotRunning { lifecycle })
        }
    }

    async fn session(&self, session_id: &SessionId) -> RuntimeResult<Arc<SessionController>> {
        self.session_loader.load(session_id).await
    }

    async fn prepared_session(
        &self,
        session_id: &SessionId,
    ) -> RuntimeResult<Arc<SessionController>> {
        self.session_loader.prepare(session_id).await
    }

    /// 按读取口径加载会话。调试口径经助理内部入口加载，因此能读到工作会话与分身会话，
    /// 但只接受助理名下的会话；定时执行会话两种口径都不可见。只加载，不改变会话状态。
    async fn session_for(
        &self,
        session_id: &SessionId,
        access: SessionAccess,
    ) -> RuntimeResult<Arc<SessionController>> {
        let session = match access {
            SessionAccess::Product => self.session_loader.load(session_id).await?,
            SessionAccess::AssistantDebug => {
                self.session_loader.load_scoped(session_id, true).await?
            }
        };
        access.check(&session)?;
        Ok(session)
    }

    /// 与 [`Self::session_for`] 相同的口径，并准备执行状态（会话视图需要队列与实时 Run）。
    async fn prepared_session_for(
        &self,
        session_id: &SessionId,
        access: SessionAccess,
    ) -> RuntimeResult<Arc<SessionController>> {
        let session = match access {
            SessionAccess::Product => self.session_loader.prepare(session_id).await?,
            SessionAccess::AssistantDebug => {
                self.session_loader.prepare_scoped(session_id, true).await?
            }
        };
        access.check(&session)?;
        Ok(session)
    }

    fn publish(&self, event: RuntimeEvent) {
        let _ = self.event_sender.send(event);
    }

    fn configuration_status(&self, snapshot: &ConfigSnapshot) -> ConfigurationStatus {
        project_status(
            snapshot.projection(),
            self.config_registry.display_path(),
            snapshot.revision().map(str::to_owned),
        )
    }

    #[cfg(test)]
    fn set_lifecycle(&self, lifecycle: RuntimeLifecycle) {
        *self.lifecycle.write().expect("lifecycle lock") = lifecycle;
    }

    #[cfg(test)]
    async fn session_for_test(&self, session_id: &SessionId) -> Arc<SessionController> {
        self.session(session_id).await.expect("session exists")
    }
}

fn workspace_directories(workspace: &StoredWorkspace) -> Vec<String> {
    std::iter::once(workspace.effective_working_directory().to_owned())
        .chain(workspace.additional_directories.iter().cloned())
        .collect()
}

fn random_recall_key() -> [u8; 32] {
    let mut key = [0_u8; 32];
    getrandom::fill(&mut key).expect("operating system randomness must be available");
    key
}

fn permission_scopes(recovered: &RecoveredRuntime) -> Vec<PermissionFileScope> {
    let mut scopes = vec![PermissionFileScope::Global, PermissionFileScope::Controller];
    scopes.extend(
        recovered
            .workspaces
            .iter()
            .map(|workspace| PermissionFileScope::Workspace(workspace.workspace_id.clone())),
    );
    scopes.extend(
        recovered
            .sessions
            .iter()
            .map(|session| PermissionFileScope::Session(session.session_id.clone())),
    );
    scopes.sort();
    scopes.dedup();
    scopes
}

/// 为可靠接纳前的身份避让读取当前 owner 历史；不缓存、不恢复执行对象或写 Store。
/// 输入准入调用方已持本 Session mutation；委派与跨会话报告准备仅做同代只读核对，
/// 最终创建／接纳仍由 Store 再验身份，不能为了分配 ID 同时持源／目标两个 mutation。
/// 短 state 锁不跨 I/O。
///
/// # Errors
/// 当前文件不可读、Store 失败、state 不可用或读取代次已经变化时失败。
pub(crate) async fn load_identity_history(
    store: &dyn crate::RuntimeStore,
    session: &crate::session::SessionController,
) -> crate::RuntimeResult<crate::StoredHistoryFacts> {
    let history = store
        .load_conversation_history(assistant_protocol::ConversationOwner::MainSession {
            session_id: session.id().clone(),
        })
        .await
        .map_err(|source| crate::RuntimeError::from_store("load identity history", source))?;
    if history.generation != session.lock_state()?.body_generation {
        return Err(crate::RuntimeError::SnapshotStale);
    }
    Ok(history.facts)
}

/// 常规提交只向 Store 核对本次生成的两个身份；冲突时重新取样。
async fn allocate_new_input(
    store: &dyn crate::RuntimeStore,
    session: &crate::session::SessionController,
    message_id: &mut agent_types::MessageId,
) -> crate::RuntimeResult<assistant_protocol::InputId> {
    let empty = crate::StoredHistoryFacts::default();
    for _ in 0..crate::id::GENERATION_ATTEMPTS {
        let input_id = {
            let state = session.lock_state()?;
            crate::run::ensure_message_id_available(message_id, &state, &empty)?;
            crate::run::allocate_input_id(&state, &empty)?
        };
        if store
            .new_conversation_identity_available(
                session.id(),
                crate::NewConversationIdentity::Input {
                    input_id: input_id.clone(),
                    message_id: message_id.clone(),
                },
            )
            .await
            .map_err(|source| crate::RuntimeError::from_store("check Input identity", source))?
        {
            return Ok(input_id);
        }
        *message_id = crate::run::allocate_message_id()?;
    }
    Err(crate::RuntimeError::InternalStateUnavailable {
        component: "identifier collision",
    })
}

async fn allocate_new_run(
    store: &dyn crate::RuntimeStore,
    session: &crate::session::SessionController,
) -> crate::RuntimeResult<assistant_protocol::RunId> {
    let empty = crate::StoredHistoryFacts::default();
    for _ in 0..crate::id::GENERATION_ATTEMPTS {
        let id = {
            let state = session.lock_state()?;
            crate::run::allocate_run_id(&state, &empty)?
        };
        if store
            .new_conversation_identity_available(
                session.id(),
                crate::NewConversationIdentity::Run(id.clone()),
            )
            .await
            .map_err(|source| crate::RuntimeError::from_store("check Run identity", source))?
        {
            return Ok(id);
        }
    }
    Err(crate::RuntimeError::InternalStateUnavailable {
        component: "identifier collision",
    })
}

#[cfg(test)]
mod tests;

pub(crate) use mcp::management_tools::McpManagementAuthorizationFacts;

/// 会话读取的访问口径。
///
/// 通用读取对助理的工作会话与分身会话按不存在处理；v0.37.1 的助理调试读取可以读取
/// 助理名下的全部会话（定时执行会话除外），且会话投影包含以隐藏消息注入的内部内容。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SessionAccess {
    Product,
    AssistantDebug,
}

impl SessionAccess {
    fn check(self, session: &SessionController) -> RuntimeResult<()> {
        if self == Self::AssistantDebug && session.assistant_id.is_none() {
            return Err(RuntimeError::SessionNotFound {
                session_id: session.id().clone(),
            });
        }
        Ok(())
    }

    fn includes_internal(self) -> bool {
        self == Self::AssistantDebug
    }
}
