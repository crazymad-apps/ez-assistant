//! 按明确用户根复用正式 Store、Runtime、MCP、Gateway 与 Speech 装配。
use crate::{
    config_source::LocalConfigSource,
    device::{DeviceChannelOutputDispatcher, DeviceGatewayService},
    http::{ReadyServices, StartupStateHandle},
    mcp::{HostMcpConnectionFactory, HostMcpImageMaterializer, LocalMcpConfigSource},
    plugins::HostPluginFiles,
    recall_reference_key,
    resources::HostResources,
    speech::SpeechService,
    storage::LocalRuntimeStore,
};
use assistant_protocol::{
    ReloadConfigRequest, RuntimeHostStartupError, RuntimeHostStartupStage, ShutdownRuntimeRequest,
};
use assistant_runtime::{AssistantRuntime, RuntimeConfig, RuntimeStore};
use std::sync::Arc;

pub(super) type Initialized = (
    Arc<ReadyServices>,
    DeviceGatewayService,
    SpeechService,
    crate::channels::ChannelService,
);

/// 部分装配也有同一个具体 owner；失败关闭后才允许下一次开库。
pub(super) struct UserResources {
    host_boot: Option<(String, i64)>,
    subscription_endpoint: String,
    paths: Arc<crate::user_paths::UserPaths>,
    speech_slots: crate::speech::SpeechSlots,
    channel_apps: crate::channels::AppRegistry,
    plugin_bridge: crate::http::PluginBridgeRegistry,
    pub(super) cancellation: tokio_util::sync::CancellationToken,
    store: Option<Arc<LocalRuntimeStore>>,
    runtime: Option<Arc<AssistantRuntime>>,
    mcp: Option<Arc<HostMcpConnectionFactory>>,
    pub(super) models: Option<Arc<crate::resources::model::CenterModelLoader>>,
    pub(super) plugin_center: Option<(
        Arc<crate::access::Credentials>,
        crate::access::enterprise::UserKey,
    )>,
    model_task: Option<tokio::task::JoinHandle<()>>,
}
impl UserResources {
    pub(super) fn new(
        cancellation: tokio_util::sync::CancellationToken,
        paths: Arc<crate::user_paths::UserPaths>,
        speech_slots: crate::speech::SpeechSlots,
        channel_apps: crate::channels::AppRegistry,
        plugin_bridge: crate::http::PluginBridgeRegistry,
        host_boot: Option<(String, i64)>,
        subscription_endpoint: String,
    ) -> Self {
        Self {
            host_boot,
            subscription_endpoint,
            cancellation,
            paths,
            speech_slots,
            channel_apps,
            plugin_bridge,
            store: None,
            runtime: None,
            mcp: None,
            models: None,
            plugin_center: None,
            model_task: None,
        }
    }

    pub(super) async fn shutdown(&mut self) -> bool {
        self.shutdown_for_switch(false).await
    }

    pub(super) async fn shutdown_for_switch(&mut self, strict: bool) -> bool {
        self.cancellation.cancel();
        let models = if let Some(mut task) = self.model_task.take() {
            match tokio::time::timeout(std::time::Duration::from_secs(10), &mut task).await {
                Ok(result) => result.is_ok(),
                Err(_) => {
                    task.abort();
                    let _ = task.await;
                    false
                }
            }
        } else {
            true
        };
        let runtime = if let Some(runtime) = &self.runtime
            && strict
        {
            runtime.finish_confirmed_shutdown().await.is_ok()
        } else if let Some(runtime) = &self.runtime {
            runtime
                .shutdown(ShutdownRuntimeRequest::default())
                .await
                .is_ok()
        } else if let Some(store) = &self.store {
            store.shutdown().await.is_ok()
        } else {
            true
        };
        let mcp = if let Some(mcp) = &self.mcp {
            mcp.shutdown().await.is_ok()
        } else {
            true
        };
        runtime && mcp && models
    }
}

pub(super) async fn initialize(
    user_home: &std::path::Path,
    event_capacity: std::num::NonZeroUsize,
    personal: bool,
    source: Arc<LocalConfigSource>,
    startup: &StartupStateHandle,
    owner: &mut UserResources,
    #[cfg(test)] model: Option<Arc<dyn assistant_runtime::ModelServiceFactory>>,
) -> Result<Initialized, RuntimeHostStartupError> {
    use RuntimeHostStartupError::*;
    let paths = owner.paths.clone();
    crate::config_source::prepare_private_directory(user_home).map_err(|_| InitializationFailed)?;
    startup.stage(RuntimeHostStartupStage::DatabaseCheck);
    let (progress, mut stages) =
        tokio::sync::watch::channel(crate::storage::DatabaseStartupProgress {
            progress: None,
            stage: RuntimeHostStartupStage::DatabaseCheck,
            database_version: None,
            min_compatible_host_version: None,
        });
    let opening =
        LocalRuntimeStore::open_with_progress(user_home, 64, Some(progress), paths.clone());
    tokio::pin!(opening);
    let store = Arc::new(loop {
        tokio::select! {
            result = &mut opening => {
                // ready/error 通知可能先于 watch 分支被轮询；返回前读取最后一次可靠进度。
                startup.database_progress(stages.borrow_and_update().clone());
                break result.map_err(|error| crate::storage::migrations::startup_error(&error))?;
            },
            result = stages.changed() => {
                if result.is_ok() { startup.database_progress(stages.borrow_and_update().clone()); }
            }
        }
    });
    owner.store = Some(store.clone());
    if let Some((_, key)) = &owner.plugin_center {
        let legacy_name = format!("{}_{}", key.center_id, key.user_id);
        let legacy_home = user_home
            .file_name()
            .is_some_and(|name| name == legacy_name.as_str());
        store
            .bind_plugin_organization(key.clone(), legacy_home)
            .await
            .map_err(|_| InitializationFailed)?;
    }

    // 数据库准入完成后才准备业务资源与 Recall 密钥；后续失败显式关闭已拥有的存储 worker。
    let prepared = (|| {
        let model_factory: Arc<dyn assistant_runtime::ModelServiceFactory> = match &owner.models {
            Some(loader) => Arc::new(crate::resources::model::CenterModelServiceFactory::new(
                user_home,
                loader.clone(),
            )),
            None if personal => Arc::new(crate::resources::model::HostModelServiceFactory::new(
                user_home,
            )),
            None => return Err(InitializationFailed),
        };
        let resources = HostResources::for_user(
            user_home,
            personal,
            model_factory,
            paths.clone(),
            owner.plugin_center.as_ref().map(|(credentials, key)| {
                crate::access::enterprise::feedback::FeedbackAccess::new(
                    credentials.clone(),
                    Some(key.clone()),
                )
            }),
        )
        .map_err(|_| InitializationFailed)?;
        let key =
            recall_reference_key::load_or_create(user_home).map_err(|_| InitializationFailed)?;
        Ok::<_, RuntimeHostStartupError>((resources, key))
    })();
    let (resources, recall_key) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            return Err(error);
        }
    };
    #[cfg(test)]
    let resources = if let Some(model) = model {
        HostResources {
            model_factory: model,
            ..resources
        }
    } else {
        resources
    };
    startup.stage(RuntimeHostStartupStage::Configuration);
    if crate::storage::migrations::config_cleanup::cleanup(source.as_ref(), user_home)
        .await
        .is_err()
    {
        return Err(ConfigurationInvalid);
    }
    startup.stage(RuntimeHostStartupStage::Recovery);
    let dispatcher = Arc::new(DeviceChannelOutputDispatcher::new());
    let mcp_source = Arc::new(LocalMcpConfigSource::new(user_home.to_path_buf()));
    let mcp_factory = Arc::new(
        HostMcpConnectionFactory::new(user_home.to_path_buf())
            .with_plugin_bridge(owner.plugin_bridge.clone()),
    );
    owner.mcp = Some(mcp_factory.clone());
    let mut plugin_files = HostPluginFiles::new(user_home.to_path_buf());
    let agent_source = owner.plugin_center.as_ref().map(|(credentials, key)| {
        Arc::new(crate::access::enterprise::HostAgentDirectorySource::new(
            credentials.clone(),
            key.clone(),
        )) as Arc<dyn assistant_runtime::CustomAgentDirectorySource>
    });
    if let Some((credentials, key)) = &owner.plugin_center {
        plugin_files = plugin_files.with_center(credentials.clone(), key.clone());
    }
    let builtin_mcp = crate::builtin::mcp_definitions().map_err(|_| ConfigurationInvalid)?;
    let mut runtime_config = RuntimeConfig::new(event_capacity);
    if let Some(ttl_ms) = std::env::var("EZ_ASSISTANT_CONTACT_CONFIRMATION_TTL_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|&ms| ms > 0)
    {
        eprintln!("event=contact_confirmation_ttl_override ttl_ms={ttl_ms}");
        runtime_config =
            runtime_config.with_contact_confirmation_ttl(std::time::Duration::from_millis(ttl_ms));
    }
    let runtime = match AssistantRuntime::open_with_recall_key(
        runtime_config,
        source.clone(),
        resources.model_factory,
        resources.session_environment_factory,
        resources.skill_package_source,
        resources.run_tool_factory,
        resources.child_task_workspace_factory,
        store.clone(),
        store.clone(),
        recall_key,
    )
    .await
    {
        Ok(runtime) => {
            let runtime = if let Some(source) = agent_source {
                runtime.with_custom_agent_source(source)
            } else {
                runtime
            };
            Arc::new(
                runtime
                    .with_cancellation(owner.cancellation.clone())
                    .with_plugin_files(Arc::new(plugin_files))
                    .with_mcp_services(
                        mcp_source,
                        mcp_factory.clone(),
                        Arc::new(HostMcpImageMaterializer),
                    )
                    .with_builtin_mcp_definitions(builtin_mcp)
                    .with_channel_output_dispatcher(dispatcher.clone()),
            )
        }
        Err(_) => {
            return Err(ConfigurationInvalid);
        }
    };
    mcp_factory.bind_runtime(Arc::downgrade(&runtime));
    owner.runtime = Some(runtime.clone());
    runtime.set_subscription_endpoint(owner.subscription_endpoint.clone());
    startup.stage(RuntimeHostStartupStage::Configuration);
    if runtime.recover_plugin_operations().await.is_err() {
        return Err(ConfigurationInvalid);
    }
    if runtime
        .reload_config(ReloadConfigRequest::default())
        .await
        .is_err()
    {
        return Err(ConfigurationInvalid);
    }
    if let Some(loader) = &owner.models {
        loader.attach(&runtime);
        owner.model_task = Some(tokio::spawn(loader.clone().run()));
    }
    // F03：升级后删除旧主控，排在调度、私聊转交与设备网关之前。失败不阻断启动，下次启动续办。
    if let Err(error) = runtime.retire_legacy_controllers().await {
        eprintln!("event=legacy_controller_retirement_failed error={error}");
    }
    // v0.35.0：升级后补全助理能力白名单，排在调度与私聊转交之前，使首个 Run 即按补全后的范围装配。
    if let Err(error) = runtime.complete_capability_backfill().await {
        eprintln!("event=capability_backfill_failed error={error}");
    }
    runtime
        .start_schedules(resources.schedule_executor)
        .await
        .map_err(|_| InitializationFailed)?;
    if let Err(error) = runtime.start_assistant_chat().await {
        eprintln!("event=assistant_chat_initial_scan_failed error={error}");
    }
    if let Some((instance, started_at_ms)) = &owner.host_boot
        && let Err(error) = runtime
            .notify_assistants_of_restart(instance, *started_at_ms)
            .await
    {
        eprintln!("event=assistant_restart_notification_scan_failed error={error}");
    }
    // v0.36.0：定时把同事和群里有变化的事项交给各助理。
    runtime.start_matter_digests();
    // v0.37.2：归档闲置 7 天的工作会话，派工时自动恢复。
    runtime.start_work_session_archiving();
    // v0.37.2：送达上次停止前已接收的订阅事件，之后随推送唤醒。
    runtime
        .start_subscriptions()
        .await
        .map_err(|_| InitializationFailed)?;
    let (speech_service, speech) = SpeechService::with_slots(source, &owner.speech_slots);
    let (gateway, gateway_handle) = DeviceGatewayService::new(
        user_home.to_path_buf(),
        runtime.clone(),
        dispatcher.as_ref(),
        speech.clone(),
    );
    let (channels, channel_handle) = crate::channels::ChannelService::new(
        runtime.clone(),
        owner.channel_apps.clone(),
        owner.paths.user_root.join("data/staging/uploads"),
    );
    // 渠道服务就绪后接入投递端口；Runtime 随即恢复上次未完成的外部投递。
    runtime.attach_chat_channel_port(channel_handle.port(gateway_handle.clone()));
    startup.ready(ReadyServices {
        paths,
        cancellation: owner.cancellation.clone(),
        runtime: runtime.clone(),
        models: owner.models.clone(),
        device_gateway: gateway_handle,
        speech,
        channels: channel_handle,
    });
    // 已发布 Ready；正文回收与上传共用串行 worker，不加载会话或历史。
    if let Err(error) = store.enqueue_blob_collection().await {
        eprintln!("event=blob_gc_failed error={error}");
    }
    Ok((
        startup.services().map_err(|_| InitializationFailed)?,
        gateway,
        speech_service,
        channels,
    ))
}
