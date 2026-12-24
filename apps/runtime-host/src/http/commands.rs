//! 有界 JSON Command ingress 与 Runtime 薄 dispatch。

use assistant_protocol::{
    AssistantChannelCommand, AssistantChannelCommandResult, DeviceGatewayCommand,
    DeviceGatewayCommandResult, DeviceGatewayMutationResult, HostAccessCommand, HostAccessStatus,
    RuntimeCommand, RuntimeCommandResult, RuntimeErrorInfo, UpdateSpeechConfigurationResult,
};
use assistant_runtime::RuntimeError;
use axum::{
    Extension, Json,
    extract::{State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};

use super::{HttpState, error::runtime_status};
use crate::access::AccessPermit;

const MAX_REQUEST_ID_BYTES: usize = 128;

/// Desktop HTTP Command 的关联 ID 与 Host 级命令外壳。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct CommandRequest {
    pub(crate) request_id: String,
    pub(crate) command: HostCommand,
}

/// Host 接受的顶层命令域。
///
/// Device Gateway 管理动作在 Host 处理；只有 Runtime 分支进入业务 Runtime。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "scope", content = "payload", rename_all = "snake_case")]
pub(crate) enum HostCommand {
    Runtime(RuntimeCommand),
    DeviceGateway(DeviceGatewayCommand),
    HostAccess(HostAccessCommand),
    /// 助理外部渠道连接：平台连通与连接状态在 Host，持久事实经 Runtime 落账。
    AssistantChannel(AssistantChannelCommand),
}

/// Host Command 成功后的关联响应。
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct CommandResponse {
    pub(crate) request_id: String,
    pub(crate) result: HostCommandResult,
}

/// 与 [`HostCommand`] 分域对应的成功结果。
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "scope", content = "payload", rename_all = "snake_case")]
pub(crate) enum HostCommandResult {
    Runtime(Box<RuntimeCommandResult>),
    DeviceGateway(Box<DeviceGatewayCommandResult>),
    HostAccess(HostAccessStatus),
    AssistantChannel(AssistantChannelCommandResult),
}

/// Command 失败时返回的脱敏响应体。
#[derive(Serialize)]
struct CommandErrorBody {
    request_id: Option<String>,
    error: RuntimeErrorInfo,
}

pub(super) async fn handle_command(
    State(state): State<HttpState>,
    Extension(permit): Extension<AccessPermit>,
    payload: Result<Json<CommandRequest>, JsonRejection>,
) -> Response {
    let received_at = tokio::time::Instant::now();
    let Json(request) = match payload {
        Ok(payload) => payload,
        Err(_) => {
            return command_error(
                None,
                RuntimeErrorInfo::new(
                    assistant_protocol::RuntimeErrorCode::InvalidRequest,
                    "command body must be valid bounded JSON",
                ),
            );
        }
    };
    if request.request_id.trim().is_empty() || request.request_id.len() > MAX_REQUEST_ID_BYTES {
        return command_error(
            Some(request.request_id),
            RuntimeErrorInfo::new(
                assistant_protocol::RuntimeErrorCode::InvalidRequest,
                "request_id must be non-empty and at most 128 bytes",
            ),
        );
    }
    assistant_runtime::request_diagnostics::correlate_request_id(&request.request_id);

    if let Err(error) = permit.check() {
        return command_error(Some(request.request_id), error.protocol_info());
    }
    if state.access.center().is_some() {
        let management = matches!(
            request.command,
            HostCommand::HostAccess(_) | HostCommand::Runtime(RuntimeCommand::ShutdownRuntime(_))
        );
        if management != permit.native {
            return super::error::HttpError::forbidden("企业用户与本机管理凭据不能相互替代。")
                .into_response();
        }
    }
    // Host 配置独立于任一用户 Runtime 的就绪状态。
    if let HostCommand::HostAccess(command) = request.command {
        return match state.access.command(Some(command), permit).await {
            Ok(status) => Json(CommandResponse {
                request_id: request.request_id,
                result: HostCommandResult::HostAccess(status),
            })
            .into_response(),
            Err(error) => command_error(Some(request.request_id), error.protocol_info()),
        };
    }
    if matches!(
        request.command,
        HostCommand::Runtime(RuntimeCommand::ShutdownRuntime(_))
    ) && !permit.native
    {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error": {"message": "只能通过本机原生入口停止 Runtime。"}})),
        )
            .into_response();
    }
    // 停止 Host 是进程操作，不为此打开任何用户数据库。
    if matches!(
        request.command,
        HostCommand::Runtime(RuntimeCommand::ShutdownRuntime(_))
    ) {
        state.shutdown.cancel();
        let lifecycle = if let Some(domains) = &state.domains {
            if let Err(error) = domains.wait_shutdown().await {
                return super::error::HttpError::from_domain(error).into_response();
            }
            assistant_protocol::RuntimeLifecycle::Stopped
        } else {
            assistant_protocol::RuntimeLifecycle::ShuttingDown
        };
        return Json(CommandResponse {
            request_id: request.request_id,
            result: HostCommandResult::Runtime(Box::new(RuntimeCommandResult::ShutdownRuntime(
                assistant_protocol::ShutdownRuntimeResult { lifecycle },
            ))),
        })
        .into_response();
    }
    let delete_deadline =
        received_at + assistant_runtime::AssistantRuntime::ASSISTANT_DELETE_REQUEST_TIMEOUT;
    let services = state.user_services(&permit);
    let ready = if matches!(
        request.command,
        HostCommand::Runtime(RuntimeCommand::DeleteAssistant(_))
    ) {
        match tokio::time::timeout_at(delete_deadline, services).await {
            Ok(result) => result,
            Err(_) => {
                return command_error(
                    Some(request.request_id),
                    RuntimeError::AssistantDeletionTimeout.to_protocol_info(),
                );
            }
        }
    } else {
        services.await
    };
    let services = match ready {
        Ok(services) => services,
        Err(error) => return error.into_response(),
    };
    if matches!(
        request.command,
        HostCommand::Runtime(RuntimeCommand::ReloadConfig(_))
    ) && permit.native
        && let Err(error) = state.access.command(None, permit.clone()).await
    {
        return command_error(Some(request.request_id), error.protocol_info());
    }
    let dispatched = dispatch(&state, &services, request.command, permit, delete_deadline).await;
    let _response = assistant_runtime::request_diagnostics::request_phase(
        assistant_runtime::request_diagnostics::RequestPhase::Response,
    );
    match dispatched {
        Ok((result, shutdown_requested)) => {
            let response = (
                StatusCode::OK,
                Json(CommandResponse {
                    request_id: request.request_id,
                    result,
                }),
            )
                .into_response();
            if shutdown_requested {
                state.shutdown.cancel();
            }
            response
        }
        Err(error) => command_error(Some(request.request_id), error),
    }
}

fn command_error(request_id: Option<String>, error: RuntimeErrorInfo) -> Response {
    let status = runtime_status(error.code);
    (status, Json(CommandErrorBody { request_id, error })).into_response()
}

async fn dispatch(
    state: &HttpState,
    services: &super::ReadyServices,
    command: HostCommand,
    permit: AccessPermit,
    delete_deadline: tokio::time::Instant,
) -> Result<(HostCommandResult, bool), RuntimeErrorInfo> {
    match command {
        HostCommand::Runtime(RuntimeCommand::ResolvePluginPackage(request)) => {
            let key = permit
                .user_key()
                .ok_or_else(|| RuntimeError::PluginPackageUnavailable.to_protocol_info())?;
            let (center, token) = state
                .access
                .credentials
                .current_plugin_center(key)
                .map_err(|_| RuntimeError::PluginPackageUnavailable.to_protocol_info())?;
            let selected = center
                .resolve_plugin(&token, key, &request.name, request.expected_active_sha256)
                .await
                .map_err(|error| {
                    RuntimeErrorInfo::new(
                        assistant_protocol::RuntimeErrorCode::PluginPackageUnavailable,
                        error.user_message(),
                    )
                })?;
            Ok((
                HostCommandResult::Runtime(Box::new(RuntimeCommandResult::ResolvePluginPackage(
                    selected,
                ))),
                false,
            ))
        }
        HostCommand::Runtime(command) => {
            dispatch_runtime(state, services, command, &permit, delete_deadline)
                .await
                .map_err(|error| error.to_protocol_info())
        }
        HostCommand::DeviceGateway(command) => dispatch_device_gateway(services, command).await,
        HostCommand::AssistantChannel(command) => services
            .channels
            .command(command)
            .await
            .map(|result| (HostCommandResult::AssistantChannel(result), false)),
        HostCommand::HostAccess(command) => state
            .access
            .command(Some(command), permit)
            .await
            .map(|status| (HostCommandResult::HostAccess(status), false))
            .map_err(|error| error.protocol_info()),
    }
}

async fn dispatch_device_gateway(
    services: &super::ReadyServices,
    command: DeviceGatewayCommand,
) -> Result<(HostCommandResult, bool), RuntimeErrorInfo> {
    let result = match command {
        DeviceGatewayCommand::GetSnapshot(_) => DeviceGatewayCommandResult::GetSnapshot(
            services
                .device_gateway
                .snapshot()
                .await
                .map_err(|error| error.to_protocol_info())?,
        ),
        DeviceGatewayCommand::SetAccessEnabled(request) => {
            services
                .device_gateway
                .set_enabled(request.enabled)
                .await
                .map_err(|error| error.to_protocol_info())?;
            DeviceGatewayCommandResult::SetAccessEnabled(DeviceGatewayMutationResult {
                snapshot: services
                    .device_gateway
                    .snapshot()
                    .await
                    .map_err(|error| error.to_protocol_info())?,
            })
        }
        DeviceGatewayCommand::OpenPairingWindow(_) => {
            services
                .device_gateway
                .open_pairing_window()
                .await
                .map_err(|error| error.to_protocol_info())?;
            DeviceGatewayCommandResult::OpenPairingWindow(DeviceGatewayMutationResult {
                snapshot: services
                    .device_gateway
                    .snapshot()
                    .await
                    .map_err(|error| error.to_protocol_info())?,
            })
        }
        DeviceGatewayCommand::ClosePairingWindow(_) => {
            services.device_gateway.close_pairing_window().await;
            DeviceGatewayCommandResult::ClosePairingWindow(DeviceGatewayMutationResult {
                snapshot: services
                    .device_gateway
                    .snapshot()
                    .await
                    .map_err(|error| error.to_protocol_info())?,
            })
        }
        DeviceGatewayCommand::ConfirmPairing(request) => {
            services
                .device_gateway
                .confirm_pairing(request)
                .await
                .map_err(|error| error.to_protocol_info())?;
            DeviceGatewayCommandResult::ConfirmPairing(DeviceGatewayMutationResult {
                snapshot: services
                    .device_gateway
                    .snapshot()
                    .await
                    .map_err(|error| error.to_protocol_info())?,
            })
        }
        DeviceGatewayCommand::RejectPairing(request) => {
            services
                .device_gateway
                .reject_pairing(request)
                .await
                .map_err(|error| error.to_protocol_info())?;
            DeviceGatewayCommandResult::RejectPairing(DeviceGatewayMutationResult {
                snapshot: services
                    .device_gateway
                    .snapshot()
                    .await
                    .map_err(|error| error.to_protocol_info())?,
            })
        }
        DeviceGatewayCommand::ConnectDiscoveredDevice(request) => {
            services
                .device_gateway
                .connect_discovered_device(request)
                .await
                .map_err(|error| error.to_protocol_info())?;
            DeviceGatewayCommandResult::ConnectDiscoveredDevice(DeviceGatewayMutationResult {
                snapshot: services
                    .device_gateway
                    .snapshot()
                    .await
                    .map_err(|error| error.to_protocol_info())?,
            })
        }
        DeviceGatewayCommand::RenameDevice(request) => {
            services
                .runtime
                .rename_paired_device(request.device_id, request.display_name)
                .await
                .map_err(|error| error.to_protocol_info())?;
            services.device_gateway.notify_changed();
            DeviceGatewayCommandResult::RenameDevice(DeviceGatewayMutationResult {
                snapshot: services
                    .device_gateway
                    .snapshot()
                    .await
                    .map_err(|error| error.to_protocol_info())?,
            })
        }
        DeviceGatewayCommand::AssignDevice(request) => {
            services
                .runtime
                .assign_paired_device(request.device_id, request.assistant_id)
                .await
                .map_err(|error| error.to_protocol_info())?;
            services.device_gateway.notify_changed();
            DeviceGatewayCommandResult::AssignDevice(DeviceGatewayMutationResult {
                snapshot: services
                    .device_gateway
                    .snapshot()
                    .await
                    .map_err(|error| error.to_protocol_info())?,
            })
        }
        DeviceGatewayCommand::RevokeDevice(request) => {
            services
                .runtime
                .revoke_paired_device(request.device_id.clone())
                .await
                .map_err(|error| error.to_protocol_info())?;
            services
                .device_gateway
                .revoke_connection(&request.device_id)
                .await;
            services.device_gateway.notify_changed();
            DeviceGatewayCommandResult::RevokeDevice(DeviceGatewayMutationResult {
                snapshot: services
                    .device_gateway
                    .snapshot()
                    .await
                    .map_err(|error| error.to_protocol_info())?,
            })
        }
        DeviceGatewayCommand::GetSpeechConfiguration(_) => {
            let configuration = services
                .speech
                .get_configuration()
                .await
                .map_err(|error| error.to_protocol_info())?;
            DeviceGatewayCommandResult::GetSpeechConfiguration(configuration)
        }
        DeviceGatewayCommand::UpdateSpeechConfiguration(request) => {
            let configuration = services
                .speech
                .update_configuration(request)
                .await
                .map_err(|error| error.to_protocol_info())?;
            services.device_gateway.notify_changed();
            let snapshot = services
                .device_gateway
                .snapshot()
                .await
                .map_err(|error| error.to_protocol_info())?;
            DeviceGatewayCommandResult::UpdateSpeechConfiguration(UpdateSpeechConfigurationResult {
                configuration,
                snapshot,
            })
        }
        DeviceGatewayCommand::SaveAsrProfile(request) => {
            let configuration = services
                .speech
                .save_asr_profile(request)
                .await
                .map_err(|error| error.to_protocol_info())?;
            services.device_gateway.notify_changed();
            let snapshot = services
                .device_gateway
                .snapshot()
                .await
                .map_err(|error| error.to_protocol_info())?;
            DeviceGatewayCommandResult::SaveAsrProfile(UpdateSpeechConfigurationResult {
                configuration,
                snapshot,
            })
        }
        DeviceGatewayCommand::SaveTtsProfile(request) => {
            let configuration = services
                .speech
                .save_tts_profile(request)
                .await
                .map_err(|error| error.to_protocol_info())?;
            services.device_gateway.notify_changed();
            let snapshot = services
                .device_gateway
                .snapshot()
                .await
                .map_err(|error| error.to_protocol_info())?;
            DeviceGatewayCommandResult::SaveTtsProfile(UpdateSpeechConfigurationResult {
                configuration,
                snapshot,
            })
        }
        DeviceGatewayCommand::SetActiveSpeechProfile(request) => {
            let configuration = services
                .speech
                .set_active_profile(request)
                .await
                .map_err(|error| error.to_protocol_info())?;
            services.device_gateway.notify_changed();
            let snapshot = services
                .device_gateway
                .snapshot()
                .await
                .map_err(|error| error.to_protocol_info())?;
            DeviceGatewayCommandResult::SetActiveSpeechProfile(UpdateSpeechConfigurationResult {
                configuration,
                snapshot,
            })
        }
        DeviceGatewayCommand::DeleteSpeechProfile(request) => {
            let configuration = services
                .speech
                .delete_profile(request)
                .await
                .map_err(|error| error.to_protocol_info())?;
            services.device_gateway.notify_changed();
            let snapshot = services
                .device_gateway
                .snapshot()
                .await
                .map_err(|error| error.to_protocol_info())?;
            DeviceGatewayCommandResult::DeleteSpeechProfile(UpdateSpeechConfigurationResult {
                configuration,
                snapshot,
            })
        }
        DeviceGatewayCommand::TestAsrConfiguration(request) => {
            let result = services.speech.test_asr(request).await?;
            DeviceGatewayCommandResult::TestAsrConfiguration(result)
        }
        DeviceGatewayCommand::TestTtsConfiguration(request) => {
            let result = services.speech.test_tts(request).await?;
            DeviceGatewayCommandResult::TestTtsConfiguration(result)
        }
    };
    Ok((HostCommandResult::DeviceGateway(Box::new(result)), false))
}

async fn dispatch_runtime(
    state: &HttpState,
    services: &super::ReadyServices,
    command: RuntimeCommand,
    permit: &AccessPermit,
    delete_deadline: tokio::time::Instant,
) -> Result<(HostCommandResult, bool), RuntimeError> {
    let runtime = services.runtime.as_ref();
    let feedback = crate::access::enterprise::feedback::FeedbackAccess::for_permit(
        state.access.credentials.clone(),
        permit.clone(),
    );
    let (result, shutdown) = match command {
        RuntimeCommand::SendAssistantMessage(request) => (
            RuntimeCommandResult::SendAssistantMessage(
                services.runtime.send_assistant_message(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ListAssistantChatFiles(request) => (
            RuntimeCommandResult::ListAssistantChatFiles(
                runtime.list_assistant_chat_files(request).await?,
            ),
            false,
        ),
        RuntimeCommand::SearchAssistantChat(request) => (
            RuntimeCommandResult::SearchAssistantChat(
                runtime.search_assistant_chat(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetAssistantChat(request) => (
            RuntimeCommandResult::GetAssistantChat(runtime.get_assistant_chat(request).await?),
            false,
        ),
        RuntimeCommand::ListAssistantGroups {} => (
            RuntimeCommandResult::ListAssistantGroups(runtime.list_assistant_groups().await?),
            false,
        ),
        RuntimeCommand::CreateAssistantGroup(request) => (
            RuntimeCommandResult::CreateAssistantGroup(
                runtime.create_assistant_group(request).await?,
            ),
            false,
        ),
        RuntimeCommand::UpdateAssistantGroup(request) => (
            RuntimeCommandResult::UpdateAssistantGroup(
                runtime.update_assistant_group(request).await?,
            ),
            false,
        ),
        RuntimeCommand::DeleteAssistantGroup(request) => (
            RuntimeCommandResult::DeleteAssistantGroup(
                runtime.delete_assistant_group(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetAssistantGroupChat(request) => (
            RuntimeCommandResult::GetAssistantGroupChat(
                runtime.get_assistant_group_chat(request).await?,
            ),
            false,
        ),
        RuntimeCommand::SendAssistantGroupMessage(request) => (
            RuntimeCommandResult::SendAssistantGroupMessage(
                services
                    .runtime
                    .send_assistant_group_message(request)
                    .await?,
            ),
            false,
        ),
        RuntimeCommand::ListAssistants {} => (
            RuntimeCommandResult::ListAssistants(runtime.list_assistants().await?),
            false,
        ),
        RuntimeCommand::GetAssistantDebugGraph(request) => (
            RuntimeCommandResult::GetAssistantDebugGraph(Box::new(
                runtime.get_assistant_debug_graph(request).await?,
            )),
            false,
        ),
        RuntimeCommand::ListAssistantPeerExchanges(request) => (
            RuntimeCommandResult::ListAssistantPeerExchanges(
                runtime.list_assistant_peer_exchanges(request).await?,
            ),
            false,
        ),
        RuntimeCommand::AssistantDebugRead(request) => (
            RuntimeCommandResult::AssistantDebugRead(runtime.assistant_debug_read(request).await?),
            false,
        ),
        RuntimeCommand::ClearAssistantDebugSession(request) => (
            RuntimeCommandResult::ClearAssistantDebugSession(
                runtime.clear_assistant_debug_session(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ListAssistantContacts(request) => (
            RuntimeCommandResult::ListAssistantContacts(
                runtime.list_assistant_contacts(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ListAssistantConfirmations(request) => (
            RuntimeCommandResult::ListAssistantConfirmations(
                runtime.list_assistant_confirmations(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ListAssistantMemoryRequests(request) => (
            RuntimeCommandResult::ListAssistantMemoryRequests(
                runtime.list_assistant_memory_requests(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ResolveAssistantMemoryRequest(request) => (
            RuntimeCommandResult::ResolveAssistantMemoryRequest(
                runtime.resolve_assistant_memory_request(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ClearContactMemories(request) => (
            RuntimeCommandResult::ClearContactMemories(
                runtime.clear_contact_memories(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ResolveAssistantConfirmation(request) => (
            RuntimeCommandResult::ResolveAssistantConfirmation(
                services
                    .runtime
                    .resolve_assistant_confirmation(request)
                    .await?,
            ),
            false,
        ),
        RuntimeCommand::CreateAssistant(request) => (
            RuntimeCommandResult::CreateAssistant(runtime.create_assistant(request).await?),
            false,
        ),
        RuntimeCommand::PrepareDeleteAssistant(request) => (
            RuntimeCommandResult::PrepareDeleteAssistant(
                runtime.prepare_delete_assistant(request).await?,
            ),
            false,
        ),
        RuntimeCommand::DeleteAssistant(request) => {
            let runtime = services.runtime.clone();
            let terminals = state.terminals.clone();
            let owner = permit.user_key().cloned();
            let assistant_id = request.assistant_id.clone();
            runtime
                .delete_assistant_with_notification(request, delete_deadline, move |sessions| {
                    // PTY 回收与启动共用门禁，但不占用删除请求的剩余时间。
                    tokio::spawn(async move {
                        let _gate = terminals.source_gate.lock().await;
                        for session in sessions {
                            terminals
                                .source_removed(owner.as_ref(), Some(&session), None)
                                .await;
                        }
                    });
                })
                .await?;
            (
                RuntimeCommandResult::DeleteAssistant(assistant_protocol::DeleteAssistantResult {
                    assistant_id,
                }),
                false,
            )
        }
        RuntimeCommand::UpdateAssistant(request) => (
            RuntimeCommandResult::UpdateAssistant(runtime.update_assistant(request).await?),
            false,
        ),
        RuntimeCommand::GetFeedbackSupport {} => (
            RuntimeCommandResult::GetFeedbackSupport(feedback.support().await.into()),
            false,
        ),
        RuntimeCommand::SubmitFeedback(request) => (
            RuntimeCommandResult::SubmitFeedback(
                feedback
                    .submit(request, assistant_protocol::FeedbackSource::Manual)
                    .await
                    .into(),
            ),
            false,
        ),
        RuntimeCommand::ListSubmittedFeedback(request) => (
            RuntimeCommandResult::ListSubmittedFeedback(feedback.list(request).await.into()),
            false,
        ),
        RuntimeCommand::GetSubmittedFeedback(request) => (
            RuntimeCommandResult::GetSubmittedFeedback(feedback.detail(&request.id).await.into()),
            false,
        ),
        RuntimeCommand::ListFeedbackRequests(request) => (
            RuntimeCommandResult::ListFeedbackRequests(
                runtime.list_feedback_requests(request).await?,
            ),
            false,
        ),
        RuntimeCommand::AnswerFeedback(request) => (
            RuntimeCommandResult::AnswerFeedback(runtime.answer_feedback(request).await?),
            false,
        ),
        RuntimeCommand::CancelFeedback(request) => (
            RuntimeCommandResult::CancelFeedback(runtime.cancel_feedback(request).await?),
            false,
        ),
        RuntimeCommand::ListCustomAgents {} => (
            RuntimeCommandResult::ListCustomAgents(runtime.list_custom_agents().await?),
            false,
        ),
        RuntimeCommand::PrepareCustomAgent(request) => (
            RuntimeCommandResult::PrepareCustomAgent(runtime.prepare_custom_agent(request).await?),
            false,
        ),
        RuntimeCommand::SavePersonalAgent(request) => (
            RuntimeCommandResult::SavePersonalAgent(runtime.save_personal_agent(request).await?),
            false,
        ),
        RuntimeCommand::DeletePersonalAgent(request) => (
            RuntimeCommandResult::DeletePersonalAgent(
                runtime.delete_personal_agent(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ListPlugins {} => (
            RuntimeCommandResult::ListPlugins(runtime.list_plugins().await?),
            false,
        ),
        RuntimeCommand::MutatePluginSettings(request) => (
            RuntimeCommandResult::MutatePluginSettings(
                runtime.mutate_plugin_settings(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ListPluginMarket {} => {
            let key = permit
                .user_key()
                .ok_or(RuntimeError::PluginPackageUnavailable)?;
            let (center, token) = state
                .access
                .credentials
                .current_plugin_center(key)
                .map_err(|_| RuntimeError::PluginPackageUnavailable)?;
            let market = center
                .list_plugins(&token)
                .await
                .map_err(|_| RuntimeError::PluginPackageUnavailable)?;
            (RuntimeCommandResult::ListPluginMarket(market), false)
        }
        RuntimeCommand::ResolvePluginPackage(_) => unreachable!("handled in dispatch"),
        RuntimeCommand::BeginPluginInstall(request) => {
            if request
                .packages
                .iter()
                .any(|package| match &package.origin {
                    assistant_protocol::PluginPackageOrigin::Upload => false,
                    assistant_protocol::PluginPackageOrigin::Center {
                        center_id,
                        organization_id,
                    } => permit.user_key().is_none_or(|key| {
                        &key.center_id != center_id
                            || organization_id.as_ref() != Some(&key.organization_id)
                    }),
                })
            {
                return Err(RuntimeError::InvalidRequest {
                    reason: "plugin organization does not match current user",
                });
            }
            (
                RuntimeCommandResult::BeginPluginInstall(
                    runtime.begin_plugin_install(request).await?,
                ),
                false,
            )
        }
        RuntimeCommand::GetPluginOperation(request) => (
            RuntimeCommandResult::GetPluginOperation(runtime.get_plugin_operation(request).await?),
            false,
        ),
        RuntimeCommand::CancelPluginOperation(request) => (
            RuntimeCommandResult::CancelPluginOperation(
                runtime.cancel_plugin_operation(request).await?,
            ),
            false,
        ),
        RuntimeCommand::RetryPluginCleanup(request) => (
            RuntimeCommandResult::RetryPluginCleanup(runtime.retry_plugin_cleanup(request).await?),
            false,
        ),
        RuntimeCommand::UninstallPlugin(request) => (
            RuntimeCommandResult::UninstallPlugin(runtime.uninstall_plugin(request).await?),
            false,
        ),
        RuntimeCommand::ListProviders(_) => (
            RuntimeCommandResult::ListProviders(runtime.list_providers()?),
            false,
        ),
        RuntimeCommand::CreateProvider(request) => (
            RuntimeCommandResult::CreateProvider(runtime.create_provider(request).await?),
            false,
        ),
        RuntimeCommand::UpdateProvider(request) => (
            RuntimeCommandResult::UpdateProvider(runtime.update_provider(request).await?),
            false,
        ),
        RuntimeCommand::TestProviderConnection(request) => (
            RuntimeCommandResult::TestProviderConnection(
                runtime.test_provider_connection(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetProviderUsage(request)
        | RuntimeCommand::DeleteProvider(request)
        | RuntimeCommand::RefreshProviderModels(request)
            if request.source == assistant_protocol::ModelSelectionSource::Organization =>
        {
            return Err(RuntimeError::InvalidRequest {
                reason: "组织模型配置由企业中心管理。",
            });
        }
        RuntimeCommand::GetProviderUsage(request) => (
            RuntimeCommandResult::GetProviderUsage(
                runtime
                    .get_provider_usage(request.provider_instance_id)
                    .await?,
            ),
            false,
        ),
        RuntimeCommand::DeleteProvider(request) => (
            RuntimeCommandResult::DeleteProvider(
                runtime
                    .delete_provider(request.provider_instance_id)
                    .await?,
            ),
            false,
        ),
        RuntimeCommand::ListProviderModels(request) => (
            RuntimeCommandResult::ListProviderModels(
                if request.source == assistant_protocol::ModelSelectionSource::Organization {
                    runtime.list_organization_provider_models(request.provider_instance_id)?
                } else {
                    runtime
                        .list_provider_models(request.provider_instance_id)
                        .await?
                },
            ),
            false,
        ),
        RuntimeCommand::RefreshProviderModels(request) => (
            RuntimeCommandResult::RefreshProviderModels(
                runtime
                    .refresh_provider_models(request.provider_instance_id)
                    .await?,
            ),
            false,
        ),
        RuntimeCommand::RefreshModelSource {} => {
            let loader = services
                .models
                .as_ref()
                .ok_or(RuntimeError::InvalidRequest {
                    reason: "当前模型来源不支持此刷新。",
                })?;
            loader.refresh().await?;
            (
                RuntimeCommandResult::RefreshModelSource(runtime.get_model_settings()?),
                false,
            )
        }
        RuntimeCommand::GetModelSettings(_) => (
            RuntimeCommandResult::GetModelSettings(runtime.get_model_settings()?),
            false,
        ),
        RuntimeCommand::GetAgentShellSettings {} => (
            RuntimeCommandResult::GetAgentShellSettings(runtime.get_agent_shell_settings().await?),
            false,
        ),
        RuntimeCommand::SetDefaultAgentShell { shell } => (
            RuntimeCommandResult::SetDefaultAgentShell(
                runtime.set_default_agent_shell(shell).await?,
            ),
            false,
        ),
        RuntimeCommand::GetModelConfiguration(request) => (
            RuntimeCommandResult::GetModelConfiguration(
                runtime.get_model_configuration(request).await?,
            ),
            false,
        ),
        RuntimeCommand::SaveModelFixedConfig(request) => (
            RuntimeCommandResult::SaveModelFixedConfig(
                runtime.save_model_fixed_config(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ResetModelFixedConfig(request) => (
            RuntimeCommandResult::ResetModelFixedConfig(
                runtime.reset_model_fixed_config(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ListFixedModelConfigs(request) => (
            RuntimeCommandResult::ListFixedModelConfigs(
                runtime.list_fixed_model_configs(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetApplicationSnapshot(request) => (
            RuntimeCommandResult::GetApplicationSnapshot(
                runtime.get_application_snapshot(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetSessionView(request) => (
            RuntimeCommandResult::GetSessionView(Box::new(
                runtime.get_session_view(request).await?,
            )),
            false,
        ),
        RuntimeCommand::GetChildTaskView(request) => (
            RuntimeCommandResult::GetChildTaskView(Box::new(
                runtime.get_child_task_view(request).await?,
            )),
            false,
        ),
        RuntimeCommand::ListConversationPage(request) => (
            RuntimeCommandResult::ListConversationPage(
                runtime.list_conversation_page(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ListConversationNavigation(request) => (
            RuntimeCommandResult::ListConversationNavigation(
                runtime.list_conversation_navigation(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetConversationMessagePreview(request) => (
            RuntimeCommandResult::GetConversationMessagePreview(
                runtime.get_conversation_message_preview(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetConversationPageAroundRun(request) => (
            RuntimeCommandResult::GetConversationPageAroundRun(
                runtime.get_conversation_page_around_run(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetConversationPageAroundMessage(request) => (
            RuntimeCommandResult::GetConversationPageAroundMessage(
                runtime
                    .get_conversation_page_around_message(request)
                    .await?,
            ),
            false,
        ),
        RuntimeCommand::SearchConversationHistory(request) => (
            RuntimeCommandResult::SearchConversationHistory(
                runtime.search_conversation_history(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetConversationRecallWindow(request) => (
            RuntimeCommandResult::GetConversationRecallWindow(
                runtime.get_conversation_recall_window(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetToolDetail(request) => (
            RuntimeCommandResult::GetToolDetail(Box::new(runtime.get_tool_detail(request).await?)),
            false,
        ),
        RuntimeCommand::PrioritizeQueuedInput(request) => (
            RuntimeCommandResult::PrioritizeQueuedInput(
                runtime.prioritize_queued_input(request).await?,
            ),
            false,
        ),
        RuntimeCommand::InterveneQueuedInput(request) => (
            RuntimeCommandResult::InterveneQueuedInput(
                runtime.intervene_queued_input(request).await?,
            ),
            false,
        ),
        RuntimeCommand::InterruptRun(request) => (
            RuntimeCommandResult::InterruptRun(runtime.interrupt_run(request).await?),
            false,
        ),
        RuntimeCommand::ResumeQueuedInput(request) => (
            RuntimeCommandResult::ResumeQueuedInput(runtime.resume_queued_input(request).await?),
            false,
        ),
        RuntimeCommand::RejectApprovalAndStopRun(request) => (
            RuntimeCommandResult::RejectApprovalAndStopRun(
                runtime.reject_approval_and_stop_run(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetMcpConfiguration(request) => (
            RuntimeCommandResult::GetMcpConfiguration(
                runtime.get_mcp_configuration(request).await?,
            ),
            false,
        ),
        RuntimeCommand::PreviewMcpImport(request) => (
            RuntimeCommandResult::PreviewMcpImport(runtime.preview_mcp_import(request).await?),
            false,
        ),
        RuntimeCommand::MutateMcpConfiguration(request) => (
            RuntimeCommandResult::MutateMcpConfiguration(
                runtime.mutate_mcp_configuration(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ListMcpUiResources(request) => (
            RuntimeCommandResult::ListMcpUiResources(runtime.list_mcp_ui_resources(request).await?),
            false,
        ),
        RuntimeCommand::ListUiApps => (
            RuntimeCommandResult::ListUiApps(runtime.list_ui_apps().await?),
            false,
        ),
        RuntimeCommand::ReadUiApp(request) => (
            RuntimeCommandResult::ReadUiApp(Box::new(runtime.read_ui_app(request).await?)),
            false,
        ),
        RuntimeCommand::UiTool(request) => (
            RuntimeCommandResult::UiTool(Box::new(services.runtime.ui_tool(request).await?)),
            false,
        ),
        RuntimeCommand::SyncSessionUiApps(request) => (
            RuntimeCommandResult::SyncSessionUiApps(
                services.runtime.sync_session_ui_apps(request).await?,
            ),
            false,
        ),
        RuntimeCommand::UpdateUiAppModelContext(request) => (
            RuntimeCommandResult::UpdateUiAppModelContext(
                services
                    .runtime
                    .update_ui_app_model_context(request)
                    .await?,
            ),
            false,
        ),
        RuntimeCommand::RegisterUiAppActions(request) => (
            RuntimeCommandResult::RegisterUiAppActions(
                services.runtime.register_ui_app_actions(request).await?,
            ),
            false,
        ),
        RuntimeCommand::RespondUiAppInspect(request) => (
            RuntimeCommandResult::RespondUiAppInspect(
                services.runtime.respond_ui_app_inspect(request).await?,
            ),
            false,
        ),
        RuntimeCommand::RespondUiAppAct(request) => (
            RuntimeCommandResult::RespondUiAppAct(
                services.runtime.respond_ui_app_act(request).await?,
            ),
            false,
        ),
        RuntimeCommand::PublishAgentNotification(request) => (
            RuntimeCommandResult::PublishAgentNotification(
                services.runtime.publish_agent_notification(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ListMessageCards(request) => (
            RuntimeCommandResult::ListMessageCards(runtime.list_message_cards(request).await?),
            false,
        ),
        RuntimeCommand::MountMessageCard(request) => (
            RuntimeCommandResult::MountMessageCard(Box::new(
                runtime.mount_message_card(request).await?,
            )),
            false,
        ),
        RuntimeCommand::ReleaseMessageCard(request) => (
            RuntimeCommandResult::ReleaseMessageCard(runtime.release_message_card(request).await?),
            false,
        ),
        RuntimeCommand::SaveMessageCardSnapshot(request) => (
            RuntimeCommandResult::SaveMessageCardSnapshot(
                runtime.save_message_card_snapshot(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ResolveCardInteraction(request) => (
            RuntimeCommandResult::ResolveCardInteraction(
                runtime.resolve_card_interaction(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ReadMcpUiResource(request) => (
            RuntimeCommandResult::ReadMcpUiResource(runtime.read_mcp_ui_resource(request).await?),
            false,
        ),
        RuntimeCommand::RefreshMcpServer(request) => (
            RuntimeCommandResult::RefreshMcpServer(runtime.refresh_mcp_server(request).await?),
            false,
        ),
        RuntimeCommand::TestMcpServer(request) => (
            RuntimeCommandResult::TestMcpServer(runtime.test_mcp_server(*request).await?),
            false,
        ),
        RuntimeCommand::CancelMcpServerTest(request) => (
            RuntimeCommandResult::CancelMcpServerTest(runtime.cancel_mcp_server_test(request)?),
            false,
        ),
        RuntimeCommand::ListMcpServerOptions(request) => (
            RuntimeCommandResult::ListMcpServerOptions(
                runtime.list_mcp_server_options(request).await?,
            ),
            false,
        ),
        RuntimeCommand::SubmitSessionCommand(request) => (
            RuntimeCommandResult::SubmitSessionCommand(
                runtime.submit_session_command(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetConfigStatus(request) => (
            RuntimeCommandResult::GetConfigStatus(runtime.get_config_status(request)?),
            false,
        ),
        RuntimeCommand::ReloadConfig(request) => {
            let result = runtime.reload_config(request).await?;
            services.speech.reload().await;
            services.device_gateway.notify_changed();
            (RuntimeCommandResult::ReloadConfig(result), false)
        }
        RuntimeCommand::SetDefaultModel(request) => (
            RuntimeCommandResult::SetDefaultModel(runtime.set_default_model(request).await?),
            false,
        ),
        RuntimeCommand::SetAuxiliaryVisionModel(request) => (
            RuntimeCommandResult::SetAuxiliaryVisionModel(
                runtime.set_auxiliary_vision_model(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetMemoryCapabilities(request) => (
            RuntimeCommandResult::GetMemoryCapabilities(
                runtime.get_memory_capabilities(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetPersona(request) => (
            RuntimeCommandResult::GetPersona(runtime.get_persona(request).await?),
            false,
        ),
        RuntimeCommand::SetPersona(request) => (
            RuntimeCommandResult::SetPersona(runtime.set_persona(request).await?),
            false,
        ),
        RuntimeCommand::ListPinnedMemories(request) => (
            RuntimeCommandResult::ListPinnedMemories(runtime.list_pinned_memories(request).await?),
            false,
        ),
        RuntimeCommand::CreatePinnedMemory(request) => (
            RuntimeCommandResult::CreatePinnedMemory(runtime.create_pinned_memory(request).await?),
            false,
        ),
        RuntimeCommand::UpdatePinnedMemory(request) => (
            RuntimeCommandResult::UpdatePinnedMemory(runtime.update_pinned_memory(request).await?),
            false,
        ),
        RuntimeCommand::DeletePinnedMemory(request) => (
            RuntimeCommandResult::DeletePinnedMemory(runtime.delete_pinned_memory(request).await?),
            false,
        ),
        RuntimeCommand::GetSystemContext(request) => (
            RuntimeCommandResult::GetSystemContext(runtime.get_system_context(request).await?),
            false,
        ),
        RuntimeCommand::ReloadPermissions(request) => (
            RuntimeCommandResult::ReloadPermissions(runtime.reload_permissions(request).await?),
            false,
        ),
        RuntimeCommand::ReloadControllerPermissions(request) => (
            RuntimeCommandResult::ReloadControllerPermissions(
                runtime.reload_controller_permissions(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetPermissionDocument(request) => (
            RuntimeCommandResult::GetPermissionDocument(
                runtime.get_permission_document(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ReplacePermissionDocument(request) => (
            RuntimeCommandResult::ReplacePermissionDocument(
                runtime.replace_permission_document(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ListMcpAlwaysGrants(request) => (
            RuntimeCommandResult::ListMcpAlwaysGrants(
                runtime.list_mcp_always_grants(request).await?,
            ),
            false,
        ),
        RuntimeCommand::RevokeMcpAlwaysGrant(request) => (
            RuntimeCommandResult::RevokeMcpAlwaysGrant(
                runtime.revoke_mcp_always_grant(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ListPendingApprovals(request) => (
            RuntimeCommandResult::ListPendingApprovals(
                runtime.list_pending_approvals(request).await?,
            ),
            false,
        ),
        RuntimeCommand::DecideApproval(request) => (
            RuntimeCommandResult::DecideApproval(runtime.decide_approval(request).await?),
            false,
        ),
        RuntimeCommand::ValidateModelConnection(request) => (
            RuntimeCommandResult::ValidateModelConnection(
                runtime.validate_model_connection(request).await?,
            ),
            false,
        ),
        RuntimeCommand::RegisterWorkspace(request) => (
            RuntimeCommandResult::RegisterWorkspace(runtime.register_workspace(request).await?),
            false,
        ),
        RuntimeCommand::UpdateWorkspace(request) => (
            RuntimeCommandResult::UpdateWorkspace(runtime.update_workspace(request).await?),
            false,
        ),
        RuntimeCommand::GetWorkspace(request) => (
            RuntimeCommandResult::GetWorkspace(runtime.get_workspace(request)?),
            false,
        ),
        RuntimeCommand::ListWorkspaces(request) => (
            RuntimeCommandResult::ListWorkspaces(runtime.list_workspaces(request).await?),
            false,
        ),
        RuntimeCommand::ListSubscriptions(request) => (
            RuntimeCommandResult::ListSubscriptions(runtime.list_subscriptions(request).await?),
            false,
        ),
        RuntimeCommand::CreateSubscription(request) => (
            RuntimeCommandResult::CreateSubscription(runtime.create_subscription(request).await?),
            false,
        ),
        RuntimeCommand::UpdateSubscription(request) => (
            RuntimeCommandResult::UpdateSubscription(runtime.update_subscription(request).await?),
            false,
        ),
        RuntimeCommand::SetSubscriptionEnabled(request) => (
            RuntimeCommandResult::SetSubscriptionEnabled(
                runtime.set_subscription_enabled(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ResetSubscriptionToken(request) => (
            RuntimeCommandResult::ResetSubscriptionToken(
                runtime.reset_subscription_token(request).await?,
            ),
            false,
        ),
        RuntimeCommand::DeleteSubscription(request) => (
            RuntimeCommandResult::DeleteSubscription(runtime.delete_subscription(request).await?),
            false,
        ),
        RuntimeCommand::ListSchedules(request) => (
            RuntimeCommandResult::ListSchedules(runtime.list_schedules(request).await?),
            false,
        ),
        RuntimeCommand::GetSchedule(request) => (
            RuntimeCommandResult::GetSchedule(runtime.get_schedule(request).await?),
            false,
        ),
        RuntimeCommand::CreateSchedule(request) => (
            RuntimeCommandResult::CreateSchedule(runtime.create_schedule(*request).await?),
            false,
        ),
        RuntimeCommand::UpdateSchedule(request) => (
            RuntimeCommandResult::UpdateSchedule(runtime.update_schedule(*request).await?),
            false,
        ),
        RuntimeCommand::SetScheduleEnabled(request) => (
            RuntimeCommandResult::SetScheduleEnabled(runtime.set_schedule_enabled(request).await?),
            false,
        ),
        RuntimeCommand::PreviewSchedule(request) => (
            RuntimeCommandResult::PreviewSchedule(runtime.preview_schedule(request)?),
            false,
        ),
        RuntimeCommand::RetryScheduleResult(request) => (
            RuntimeCommandResult::RetryScheduleResult(
                runtime.retry_schedule_result(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetScheduleBackground(request) => (
            RuntimeCommandResult::GetScheduleBackground(
                runtime.get_schedule_background(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ReadScheduleBackgroundOutput(request) => (
            RuntimeCommandResult::ReadScheduleBackgroundOutput(
                runtime.read_schedule_background_output(request).await?,
            ),
            false,
        ),
        RuntimeCommand::StopScheduleBackground(request) => (
            RuntimeCommandResult::StopScheduleBackground(
                runtime.stop_schedule_background(request).await?,
            ),
            false,
        ),
        RuntimeCommand::DeleteSchedule(request) => (
            RuntimeCommandResult::DeleteSchedule(runtime.delete_schedule(request).await?),
            false,
        ),
        RuntimeCommand::RunScheduleNow(request) => (
            RuntimeCommandResult::RunScheduleNow(services.runtime.run_schedule_now(request).await?),
            false,
        ),
        RuntimeCommand::ListScheduleExecutions(request) => (
            RuntimeCommandResult::ListScheduleExecutions(
                runtime.list_schedule_executions(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetScheduleExecution(request) => (
            RuntimeCommandResult::GetScheduleExecution(
                runtime.get_schedule_execution(request).await?,
            ),
            false,
        ),
        RuntimeCommand::StopScheduleExecution(request) => (
            RuntimeCommandResult::StopScheduleExecution(
                runtime.stop_schedule_execution(request).await?,
            ),
            false,
        ),
        RuntimeCommand::RemoveWorkspace(request) => {
            let _gate = state.terminals.source_gate.lock().await;
            let id = request.workspace_id.clone();
            let result = runtime.remove_workspace(request).await?;
            state
                .terminals
                .source_removed(permit.user_key(), None, Some(&id))
                .await;
            (RuntimeCommandResult::RemoveWorkspace(result), false)
        }
        RuntimeCommand::RestoreWorkspace(request) => (
            RuntimeCommandResult::RestoreWorkspace(runtime.restore_workspace(request).await?),
            false,
        ),
        RuntimeCommand::GetAttachment(request) => (
            RuntimeCommandResult::GetAttachment(runtime.get_attachment(request).await?),
            false,
        ),
        RuntimeCommand::ListArtifacts(request) => (
            RuntimeCommandResult::ListArtifacts(runtime.list_artifacts(request).await?),
            false,
        ),
        RuntimeCommand::ListAttachments(request) => (
            RuntimeCommandResult::ListAttachments(runtime.list_attachments(request).await?),
            false,
        ),
        RuntimeCommand::CreateSession(request) => (
            RuntimeCommandResult::CreateSession(runtime.create_session(request).await?),
            false,
        ),
        RuntimeCommand::ForkSession(request) => (
            RuntimeCommandResult::ForkSession(runtime.fork_session(request).await?),
            false,
        ),
        RuntimeCommand::PrepareDeleteSession(request) => (
            RuntimeCommandResult::PrepareDeleteSession(
                runtime.prepare_delete_session(request).await?,
            ),
            false,
        ),
        RuntimeCommand::DeleteSession(request) => {
            let _gate = state.terminals.source_gate.lock().await;
            let id = request.session_id.clone();
            let result = runtime.delete_session(request).await?;
            state
                .terminals
                .source_removed(permit.user_key(), Some(&id), None)
                .await;
            (RuntimeCommandResult::DeleteSession(result), false)
        }
        RuntimeCommand::ClearSession(request) => (
            RuntimeCommandResult::ClearSession(runtime.clear_session(request).await?),
            false,
        ),
        RuntimeCommand::CompactSession(request) => (
            RuntimeCommandResult::CompactSession(runtime.compact_session(request).await?),
            false,
        ),
        RuntimeCommand::CancelSessionCompaction(request) => (
            RuntimeCommandResult::CancelSessionCompaction(
                runtime.cancel_session_compaction(request).await?,
            ),
            false,
        ),
        RuntimeCommand::ListSessions(request) => (
            RuntimeCommandResult::ListSessions(runtime.list_sessions(request).await?),
            false,
        ),
        RuntimeCommand::ListSkills(request) => (
            RuntimeCommandResult::ListSkills(runtime.list_skills(request).await?),
            false,
        ),
        RuntimeCommand::GetSkillDetail(request) => (
            RuntimeCommandResult::GetSkillDetail(runtime.get_skill_detail(request).await?),
            false,
        ),
        RuntimeCommand::SetSkillEnabled(request) => (
            RuntimeCommandResult::SetSkillEnabled(runtime.set_skill_enabled(request).await?),
            false,
        ),
        RuntimeCommand::GetSession(request) => (
            RuntimeCommandResult::GetSession(runtime.get_session(request).await?),
            false,
        ),
        RuntimeCommand::GetSessionMaterialization(request) => (
            RuntimeCommandResult::GetSessionMaterialization(Box::new({
                let mut result = runtime.get_session_materialization(request).await?;
                if let Some(materialization) = &mut result.materialization {
                    for attachment in &mut materialization.attachments {
                        attachment.agent_readable_path.clear();
                    }
                }
                result
            })),
            false,
        ),
        // v0.34.0 旧主控已退役，设备不再播报任何会话输出，桌面输入无需打断终端播报。
        RuntimeCommand::SubmitInput(request) => (
            RuntimeCommandResult::SubmitInput(
                runtime
                    .submit_session_input(assistant_runtime::SubmitSessionInputRequest {
                        input: request,
                        source: assistant_runtime::InputChannelSource::desktop_text(),
                    })
                    .await?,
            ),
            false,
        ),
        RuntimeCommand::ClearWorkPlan(request) => (
            RuntimeCommandResult::ClearWorkPlan(runtime.clear_work_plan(request).await?),
            false,
        ),
        RuntimeCommand::StopGoal(request) => (
            RuntimeCommandResult::StopGoal(runtime.stop_goal(request).await?),
            false,
        ),
        RuntimeCommand::ResumeGoal(request) => (
            RuntimeCommandResult::ResumeGoal(runtime.resume_goal(request).await?),
            false,
        ),
        RuntimeCommand::ClearGoal(request) => (
            RuntimeCommandResult::ClearGoal(runtime.clear_goal(request).await?),
            false,
        ),
        RuntimeCommand::CancelQueuedInput(request) => (
            RuntimeCommandResult::CancelQueuedInput(runtime.cancel_queued_input(request).await?),
            false,
        ),
        RuntimeCommand::ResumeSession(request) => (
            RuntimeCommandResult::ResumeSession(runtime.resume_session(request).await?),
            false,
        ),
        RuntimeCommand::RetryRun(request) => (
            RuntimeCommandResult::RetryRun(runtime.retry_run(request).await?),
            false,
        ),
        RuntimeCommand::GetRun(request) => (
            RuntimeCommandResult::GetRun(runtime.get_run(request).await?),
            false,
        ),
        RuntimeCommand::ListRuns(request) => (
            RuntimeCommandResult::ListRuns(runtime.list_runs(request).await?),
            false,
        ),
        RuntimeCommand::ListBackgroundRuns(request) => (
            RuntimeCommandResult::ListBackgroundRuns(runtime.list_background_runs(request)?),
            false,
        ),
        RuntimeCommand::ReadBackgroundOutput(request) => (
            RuntimeCommandResult::ReadBackgroundOutput(
                runtime.read_background_output(request).await?,
            ),
            false,
        ),
        RuntimeCommand::StopBackgroundRun(request) => (
            RuntimeCommandResult::StopBackgroundRun(runtime.stop_background_run(request).await?),
            false,
        ),
        RuntimeCommand::ListChildTasks(request) => (
            RuntimeCommandResult::ListChildTasks(runtime.list_child_tasks(request).await?),
            false,
        ),
        RuntimeCommand::GetChildTask(request) => (
            RuntimeCommandResult::GetChildTask(runtime.get_child_task(request).await?),
            false,
        ),
        RuntimeCommand::CancelChildTask(request) => (
            RuntimeCommandResult::CancelChildTask(runtime.cancel_child_task(request).await?),
            false,
        ),
        RuntimeCommand::ArchiveSession(request) => (
            RuntimeCommandResult::ArchiveSession(runtime.archive_session(request).await?),
            false,
        ),
        RuntimeCommand::RestoreSession(request) => (
            RuntimeCommandResult::RestoreSession(runtime.restore_session(request).await?),
            false,
        ),
        RuntimeCommand::RenameSession(request) => (
            RuntimeCommandResult::RenameSession(runtime.rename_session(request).await?),
            false,
        ),
        RuntimeCommand::GenerateSessionTitle(request) => (
            RuntimeCommandResult::GenerateSessionTitle(
                runtime.generate_session_title(request).await?,
            ),
            false,
        ),
        RuntimeCommand::MoveSidebarItem(request) => (
            RuntimeCommandResult::MoveSidebarItem(runtime.move_sidebar_item(request).await?),
            false,
        ),
        RuntimeCommand::ResetSidebarOrder(request) => (
            RuntimeCommandResult::ResetSidebarOrder(runtime.reset_sidebar_order(request).await?),
            false,
        ),
        RuntimeCommand::SetSessionPinned(request) => (
            RuntimeCommandResult::SetSessionPinned(runtime.set_session_pinned(request).await?),
            false,
        ),
        RuntimeCommand::SetMessageFeedback(request) => (
            RuntimeCommandResult::SetMessageFeedback(runtime.set_message_feedback(request).await?),
            false,
        ),
        RuntimeCommand::SetSessionModel(request) => (
            RuntimeCommandResult::SetSessionModel(runtime.set_session_model(request).await?),
            false,
        ),
        RuntimeCommand::SetSessionReasoningEffort(request) => (
            RuntimeCommandResult::SetSessionReasoningEffort(
                runtime.set_session_reasoning_effort(request).await?,
            ),
            false,
        ),
        RuntimeCommand::SetSessionVariant(request) => (
            RuntimeCommandResult::SetSessionVariant(runtime.set_session_variant(request).await?),
            false,
        ),
        RuntimeCommand::SetSessionApprovalMode(request) => (
            RuntimeCommandResult::SetSessionApprovalMode(
                runtime.set_session_approval_mode(request).await?,
            ),
            false,
        ),
        RuntimeCommand::GetUserMessageEdit(request) => (
            RuntimeCommandResult::GetUserMessageEdit(runtime.get_user_message_edit(request).await?),
            false,
        ),
        RuntimeCommand::ReenterFromUserMessage(request) => (
            RuntimeCommandResult::ReenterFromUserMessage(
                runtime.reenter_from_user_message(request).await?,
            ),
            false,
        ),
        RuntimeCommand::CancelRun(request) => (
            RuntimeCommandResult::CancelRun(runtime.cancel_run(request).await?),
            false,
        ),
        RuntimeCommand::ShutdownRuntime(request) => (
            RuntimeCommandResult::ShutdownRuntime(runtime.shutdown(request).await?),
            true,
        ),
    };
    Ok((HostCommandResult::Runtime(Box::new(result)), shutdown))
}
