//! 单个同步子任务的 Runtime 控制器。

use std::sync::{Arc, Mutex};

use agent_core::{ExecutionContext, ExecutionInput, ToolPolicy};
use agent_sdk::Agent;
use agent_tools::ToolError;
use agent_types::{ConversationMessage, ConversationSnapshot, ToolCallId};
use assistant_protocol::{
    AgentVariant, ChildTaskEvent, ChildTaskId, ChildTaskSnapshot, ChildTaskStatus,
    RuntimeErrorCode, RuntimeErrorInfo, RuntimeEvent,
};
use futures_util::StreamExt;
use serde_json::json;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::{
    ChildTaskRecord, ChildTaskRegistry,
    cancellation::{ActiveChildGuard, ChildTaskCancellation, ChildTimeoutGuard},
    input::child_user_message,
    settlement::{child_error, child_terminal, child_terminal_with_error, settle_accepted},
    tool::{DelegateTaskInput, DelegateTaskOutput},
};
use crate::{
    ChildTaskStart, ChildTaskWorkspaceFactory, NewStoredChildTask, RuntimeStore, StoredChildTask,
    StoredChildTaskSettlement,
    context_compaction::{
        MAX_AUTOMATIC_COMPACTIONS, compact_child_context, compaction_reason_label,
        consume_execution_budget,
    },
    id,
    mcp::McpRegistry,
    observation::ObservationCoordinator,
    permission::{
        ApprovalRegistry, PermissionCoordinator, PermissionGrantCoordinator, RunAuthorizationScope,
        RuntimeApprovalResolver, RuntimeToolAuthorizer,
    },
    run::RuntimeRecorder,
    session::SessionController,
    skill::{LoadSkillTool, ReadSkillReferenceTool, SkillActivationLatch, SkillCatalog},
};

/// 父 Run 冻结的一组子执行资源与委派配额。
pub(crate) struct ParentDelegationController {
    card_publisher: crate::cards::CardPublisher,
    mcp_call_tool: Option<crate::mcp::CallMcpTool>,
    context_management_mode: agent_model::ContextManagementMode,
    session: Arc<SessionController>,
    parent_run_id: assistant_protocol::RunId,
    variant: AgentVariant,
    context_window_tokens: u64,
    child_agent: Arc<Agent>,
    child_model_binding: Option<Arc<crate::runtime::model::OwnerModelBinding>>,
    child_compactor: Arc<crate::context_compaction::RuntimeContextCompactor>,
    store: Arc<dyn RuntimeStore>,
    registry: Arc<ChildTaskRegistry>,
    workspace_factory: Arc<dyn ChildTaskWorkspaceFactory>,
    permission_coordinator: Arc<PermissionCoordinator>,
    permission_grants: Arc<PermissionGrantCoordinator>,
    approval_registry: Arc<ApprovalRegistry>,
    channel_source: Option<crate::InputChannelSource>,
    infrastructure_policies: Vec<Arc<dyn ToolPolicy>>,
    attachment_read_source: Option<Arc<dyn agent_tools::FileReadSource>>,
    default_rules: Option<Arc<dyn crate::PermissionRuleSource>>,
    events: ObservationCoordinator,
    limits: crate::DelegationConfig,
    execution_permits: Arc<Semaphore>,
    created_tasks: Mutex<u32>,
    skill_catalog: SkillCatalog,
    skill_package_source: Arc<dyn crate::SkillPackageSource>,
    mcp_registry: Arc<McpRegistry>,
    disclosure_context: Option<agent_types::UserMessage>,
    resource_projection: crate::runtime::resource_reference::ResourceReferenceProjection,
    shell_context: Option<agent_types::UserMessage>,
}

pub(crate) struct ParentDelegationResources {
    pub(crate) card_publisher: crate::cards::CardPublisher,
    pub(crate) mcp_call_tool: Option<crate::mcp::CallMcpTool>,
    pub(crate) context_management_mode: agent_model::ContextManagementMode,
    pub(crate) session: Arc<SessionController>,
    pub(crate) parent_run_id: assistant_protocol::RunId,
    pub(crate) variant: AgentVariant,
    pub(crate) context_window_tokens: u64,
    pub(crate) child_agent: Arc<Agent>,
    pub(crate) child_model_binding: Option<Arc<crate::runtime::model::OwnerModelBinding>>,
    pub(crate) child_compactor: Arc<crate::context_compaction::RuntimeContextCompactor>,
    pub(crate) store: Arc<dyn RuntimeStore>,
    pub(crate) registry: Arc<ChildTaskRegistry>,
    pub(crate) workspace_factory: Arc<dyn ChildTaskWorkspaceFactory>,
    pub(crate) permission_coordinator: Arc<PermissionCoordinator>,
    pub(crate) permission_grants: Arc<PermissionGrantCoordinator>,
    pub(crate) approval_registry: Arc<ApprovalRegistry>,
    pub(crate) channel_source: Option<crate::InputChannelSource>,
    pub(crate) infrastructure_policies: Vec<Arc<dyn ToolPolicy>>,
    pub(crate) attachment_read_source: Option<Arc<dyn agent_tools::FileReadSource>>,
    pub(crate) default_rules: Option<Arc<dyn crate::PermissionRuleSource>>,
    pub(crate) events: ObservationCoordinator,
    pub(crate) limits: crate::DelegationConfig,
    pub(crate) skill_catalog: SkillCatalog,
    pub(crate) skill_package_source: Arc<dyn crate::SkillPackageSource>,
    pub(crate) mcp_registry: Arc<McpRegistry>,
    pub(crate) disclosure_context: Option<agent_types::UserMessage>,
    pub(crate) resource_projection: crate::runtime::resource_reference::ResourceReferenceProjection,
    pub(crate) shell_context: Option<agent_types::UserMessage>,
}

impl ParentDelegationController {
    pub(crate) fn new(resources: ParentDelegationResources) -> Self {
        let execution_permits = Arc::new(Semaphore::new(
            usize::try_from(resources.limits.max_concurrent_tasks().get())
                .expect("u32 concurrency limit fits usize"),
        ));
        Self {
            card_publisher: resources.card_publisher,
            mcp_call_tool: resources.mcp_call_tool,
            context_management_mode: resources.context_management_mode,
            session: resources.session,
            parent_run_id: resources.parent_run_id,
            variant: resources.variant,
            context_window_tokens: resources.context_window_tokens,
            child_agent: resources.child_agent,
            child_model_binding: resources.child_model_binding,
            child_compactor: resources.child_compactor,
            store: resources.store,
            registry: resources.registry,
            workspace_factory: resources.workspace_factory,
            permission_coordinator: resources.permission_coordinator,
            permission_grants: resources.permission_grants,
            approval_registry: resources.approval_registry,
            channel_source: resources.channel_source,
            infrastructure_policies: resources.infrastructure_policies,
            attachment_read_source: resources.attachment_read_source,
            default_rules: resources.default_rules,
            events: resources.events,
            limits: resources.limits,
            execution_permits,
            created_tasks: Mutex::new(0),
            skill_catalog: resources.skill_catalog,
            skill_package_source: resources.skill_package_source,
            mcp_registry: resources.mcp_registry,
            disclosure_context: resources.disclosure_context,
            resource_projection: resources.resource_projection,
            shell_context: resources.shell_context,
        }
    }

    pub(crate) async fn execute(
        &self,
        input: DelegateTaskInput,
        parent_call_id: ToolCallId,
        cancellation: CancellationToken,
    ) -> Result<DelegateTaskOutput, ToolError> {
        // 配额统计“父模型发起的委派尝试”而非只统计成功创建的 child。创建失败也不返还，
        // 避免异常存储/工作区状态驱动同一 Run 无界重试并制造更多部分资源。
        self.reserve_child_task_slot()?;
        let child_task_id = self
            .allocate_child_task_id()
            .await
            .map_err(internal_tool_error)?;
        let parent_tool_call_id = assistant_protocol::ToolCallId::new(parent_call_id.as_str())
            .map_err(|_| ToolError::execution("delegate_task call identity is invalid"))?;
        let child_cancellation = Arc::new(ChildTaskCancellation::child_of(&cancellation));
        let mut stored = {
            let _parent = self.session.mutation().await;
            if cancellation.is_cancelled() {
                return Err(ToolError::execution("parent execution was cancelled"));
            }
            self.session.ensure_healthy().map_err(internal_tool_error)?;
            let stored = self
                .store
                .create_child_task(NewStoredChildTask {
                    context_management_mode: self.context_management_mode,
                    context_window_tokens: self.context_window_tokens,
                    child_task_id: child_task_id.clone(),
                    session_id: self.session.id().clone(),
                    parent_run_id: self.parent_run_id.clone(),
                    parent_tool_call_id,
                    title: input.title().to_owned(),
                    system_prompt: self.child_agent.system_prompt().clone(),
                    agent_variant: self.variant,
                    created_at_ms: crate::runtime::now_ms().map_err(internal_tool_error)?,
                })
                .await
                .map_err(|_| ToolError::execution("child task could not be created"))?;
            self.events
                .publish_transition(|| {
                    self.registry.upsert(stored.clone())?;
                    self.registry
                        .activate(&stored, child_cancellation.clone())?;
                    Ok((
                        (),
                        Some(RuntimeEvent::ChildTaskEvent {
                            session_id: stored.session_id.clone(),
                            parent_run_id: stored.parent_run_id.clone(),
                            child_task_id: stored.child_task_id.clone(),
                            event: ChildTaskEvent::Created {
                                task: Box::new(child_snapshot(&stored, String::new())),
                            },
                        }),
                    ))
                })
                .map_err(internal_tool_error)?;
            stored
        };
        let _active = ActiveChildGuard::new(self.registry.clone(), child_task_id.clone());
        // accepted 任务可以等待 permit，但不会提前创建临时目录。父级或单独取消在排队期
        // 立即唤醒；Semaphore permit 只覆盖实际工作阶段并由 RAII 释放。
        let child_token = child_cancellation.token();
        let _permit = tokio::select! {
            biased;
            () = child_token.cancelled() => {
                self.settle_accepted_and_publish(
                    &mut stored,
                    ChildTaskStatus::Cancelled,
                    None,
                ).await?;
                return Err(child_error(
                    &stored,
                    RuntimeErrorInfo::new(RuntimeErrorCode::Cancelled, "child task was cancelled"),
                ));
            }
            permit = self.execution_permits.clone().acquire_owned() => {
                permit.map_err(|_| ToolError::execution("child task concurrency controller is unavailable"))?
            }
        };
        // timeout 从取得 permit 后开始；计时任务只发布取消，主 future 继续等待 Agent/工具
        // 完成协作式清理，不能通过 drop future 假装执行已经停止。
        let _timeout = ChildTimeoutGuard::start(
            self.limits.task_timeout(),
            cancellation,
            self.registry.clone(),
            self.session.id().clone(),
            self.parent_run_id.clone(),
            child_task_id.clone(),
        );

        // accepted 先于临时目录创建；即使 Host 无法准备目录，也会形成可恢复的 failed 终态。
        let workspace = match self.workspace_factory.create(&child_task_id).await {
            Ok(workspace) => workspace,
            Err(_) => {
                let error = RuntimeErrorInfo::new(
                    RuntimeErrorCode::Internal,
                    "child task workspace could not be prepared",
                );
                self.settle_accepted_and_publish(
                    &mut stored,
                    ChildTaskStatus::Failed,
                    Some(error.clone()),
                )
                .await?;
                return Err(child_error(&stored, error));
            }
        };
        let mut message = match child_user_message(
            &input,
            self.variant,
            self.session.environment(),
            workspace.path(),
        ) {
            Ok(message) => message,
            Err(_) => {
                let error = RuntimeErrorInfo::new(
                    RuntimeErrorCode::Internal,
                    "child task input could not be prepared",
                );
                self.settle_accepted_and_publish(
                    &mut stored,
                    ChildTaskStatus::Failed,
                    Some(error.clone()),
                )
                .await?;
                return Err(child_error(&stored, error));
            }
        };
        // child 的初始上下文与首条输入一并提交，后续 Step/压缩续接只读自己的 Journal。
        for context in [
            self.shell_context.as_ref(),
            self.disclosure_context.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            message.parts.extend(context.parts.iter().cloned());
        }
        let child_model = if let Some(binding) = &self.child_model_binding {
            match binding.compile_child(&stored.child_task_id, stored.body_generation) {
                Ok(model) => Some(model),
                Err(_) => {
                    let error = RuntimeErrorInfo::new(
                        RuntimeErrorCode::Internal,
                        "child model could not be compiled",
                    );
                    self.settle_accepted_and_publish(
                        &mut stored,
                        ChildTaskStatus::Failed,
                        Some(error.clone()),
                    )
                    .await?;
                    return Err(child_error(&stored, error));
                }
            }
        } else {
            None
        };
        let child_compactor = child_model
            .as_ref()
            .map(|model| self.child_compactor.with_model(model.clone()));
        let scoped_child_agent =
            if let (Some(binding), Some(model)) = (&self.child_model_binding, child_model) {
                match binding.bind_child_agent(&self.child_agent, &stored.child_task_id, model) {
                    Ok(agent) => Arc::new(agent),
                    Err(_) => {
                        let error = RuntimeErrorInfo::new(
                            RuntimeErrorCode::Internal,
                            "child model and tools could not be bound",
                        );
                        self.settle_accepted_and_publish(
                            &mut stored,
                            ChildTaskStatus::Failed,
                            Some(error.clone()),
                        )
                        .await?;
                        return Err(child_error(&stored, error));
                    }
                }
            } else {
                self.child_agent.clone()
            };
        let start_operation_id = match id::generate("append") {
            Ok(value) => value,
            Err(_) => {
                let error = RuntimeErrorInfo::new(
                    RuntimeErrorCode::Internal,
                    "child task operation id is unavailable",
                );
                self.settle_accepted_and_publish(
                    &mut stored,
                    ChildTaskStatus::Failed,
                    Some(error.clone()),
                )
                .await?;
                return Err(child_error(&stored, error));
            }
        };
        let started = {
            let _parent = self.session.mutation().await;
            self.session.ensure_healthy().map_err(internal_tool_error)?;
            let result: crate::RuntimeResult<i64> = async {
                // 不把等待 parent 读取屏障的时间计入 child 实际执行耗时。
                let started_at_ms = crate::runtime::now_ms()?;
                self.store
                    .start_child_task(ChildTaskStart {
                        operation_id: start_operation_id,
                        child_task_id: child_task_id.clone(),
                        session_id: self.session.id().clone(),
                        message: message.clone(),
                        started_at_ms,
                    })
                    .await
                    .map_err(|source| {
                        crate::RuntimeError::from_store("start child task", source)
                    })?;
                Ok(started_at_ms)
            }
            .await;
            if let Ok(started_at_ms) = result {
                stored.status = ChildTaskStatus::Running;
                stored.started_at_ms = Some(started_at_ms);
                stored.message_count = 1;
                self.events
                    .publish_transition(|| {
                        self.registry.upsert(stored.clone())?;
                        Ok((
                            (),
                            Some(RuntimeEvent::ChildTaskEvent {
                                session_id: stored.session_id.clone(),
                                parent_run_id: stored.parent_run_id.clone(),
                                child_task_id: stored.child_task_id.clone(),
                                event: ChildTaskEvent::Started {
                                    started_at_ms: Some(started_at_ms),
                                },
                            }),
                        ))
                    })
                    .map_err(internal_tool_error)?;
            }
            result.is_ok()
        };
        if !started {
            let error = RuntimeErrorInfo::new(
                RuntimeErrorCode::Internal,
                "child task input could not be persisted",
            );
            self.settle_accepted_and_publish(
                &mut stored,
                ChildTaskStatus::Failed,
                Some(error.clone()),
            )
            .await?;
            return Err(child_error(&stored, error));
        }

        let task = Arc::new(
            ChildTaskRecord::recovered(
                &stored,
                Some(ConversationSnapshot::new(vec![ConversationMessage::User(
                    message,
                )])),
            )
            .map_err(internal_tool_error)?,
        );
        let authorizer = Arc::new(
            RuntimeToolAuthorizer::new(
                RunAuthorizationScope {
                    variant: self.variant,
                    session_role: self.session.role().map_err(internal_tool_error)?,
                    channel_source: self.channel_source.clone(),
                },
                self.session.clone(),
                self.session.permission_scopes(),
                self.permission_coordinator.clone(),
                self.infrastructure_policies.clone(),
                self.session.environment(),
                Arc::new(RuntimeApprovalResolver {
                    assistant: self.session.assistant_id.is_some(),
                    scheduled: self.session.scheduled.clone(),
                    registry: self.approval_registry.clone(),
                    session_id: self.session.id().clone(),
                    run_id: self.parent_run_id.clone(),
                    child_task_id: Some(child_task_id.clone()),
                    variant: self.variant,
                    workspace_id: self.session.environment().workspace_id.clone(),
                    cancellation: child_token.clone(),
                    events: self.events.clone(),
                }),
            )
            .map(|authorizer| {
                authorizer
                    .with_attachment_read_source(self.attachment_read_source.clone())
                    .with_default_rules(self.default_rules.clone())
                    .with_permission_grants(
                        self.session
                            .contact_id
                            .is_none()
                            .then(|| self.permission_grants.clone()),
                    )
                    .with_mcp_registry(self.mcp_registry.clone())
            })
            .and_then(|authorizer| authorizer.with_additional_private_root(workspace.path()))
            .map_err(internal_tool_error)?,
        );
        let skill_activation_latch = Arc::new(SkillActivationLatch::new(Vec::new()));
        let recorder = Arc::new(RuntimeRecorder::for_child(
            task.clone(),
            self.session.clone(),
            self.store.clone(),
            self.events.clone(),
            skill_activation_latch.clone(),
        ));
        let conversation = task
            .lock_state()
            .map_err(|_| ToolError::execution("child task journal is unavailable"))?
            .journal
            .as_ref()
            .ok_or_else(|| ToolError::execution("child task journal is unavailable"))?
            .snapshot();
        let conversation = self.resource_projection.apply(conversation);
        let mut input = ExecutionInput { conversation };
        let mut compaction_count = 0_u32;
        let mut after_compaction = false;
        let mut child_agent = scoped_child_agent
            .try_with_tool(LoadSkillTool::new(
                self.skill_catalog.clone(),
                skill_activation_latch,
            ))
            .map_err(|_| ToolError::execution("child load_skill tool could not be created"))?;
        let external_contact = self
            .session
            .scheduled
            .as_deref()
            .is_some_and(|scheduled| scheduled.external_contact);
        let child_cards = self.card_publisher.for_child(child_task_id.clone());
        if !external_contact {
            child_agent = child_agent
                .try_with_tool(crate::cards::PublishCardTool(child_cards.clone()))
                .map_err(|_| ToolError::execution("child card tool could not be created"))?
                .try_with_tool(crate::cards::OpenUiAppTool(child_cards.clone()))
                .map_err(|_| ToolError::execution("child ui app tool could not be created"))?;
        }
        if let Some(tool) = &self.mcp_call_tool {
            child_agent = child_agent
                .try_with_tool(tool.clone().with_cards(child_cards))
                .map_err(|_| ToolError::execution("child MCP tool could not be created"))?;
        }
        if let Some(tool) = ReadSkillReferenceTool::for_catalog(
            &self.skill_catalog,
            self.skill_package_source.clone(),
        ) {
            child_agent = child_agent.try_with_tool(tool).map_err(|_| {
                ToolError::execution("child skill reference tool could not be created")
            })?;
        }
        let mut remaining_budget = child_agent.execution_budget().clone();
        let mut next_step = std::num::NonZeroU32::MIN;
        let (outcome, forced_error) = loop {
            let execution = {
                let start = if std::mem::take(&mut after_compaction) {
                    agent_sdk::Agent::start_after_compaction
                } else {
                    agent_sdk::Agent::start_with_budget_at_step
                };
                start(
                    &child_agent,
                    input.clone(),
                    ExecutionContext {
                        cancellation: child_token.clone(),
                        recorder: recorder.clone(),
                        authorizer: authorizer.clone(),
                    },
                    remaining_budget.clone(),
                    next_step,
                )
            };
            let mut events = execution.events;
            let event_sender = self.events.clone();
            let event_session_id = stored.session_id.clone();
            let event_parent_run_id = stored.parent_run_id.clone();
            let event_child_task_id = stored.child_task_id.clone();
            let event_mcp_registry = self.mcp_registry.clone();
            let event_child_registry = self.registry.clone();
            let event_drain = tokio::spawn(async move {
                while let Some(event) = events.next().await {
                    if let Some(event) = super::events::project(event, &event_mcp_registry) {
                        let step = match &event {
                            assistant_protocol::ChildTaskEvent::StepStarted { step }
                            | assistant_protocol::ChildTaskEvent::TextDelta { step, .. }
                            | assistant_protocol::ChildTaskEvent::ReasoningDelta { step, .. }
                            | assistant_protocol::ChildTaskEvent::ToolProposed { step, .. } => {
                                Some(*step)
                            }
                            _ => None,
                        };
                        let event = RuntimeEvent::ChildTaskEvent {
                            session_id: event_session_id.clone(),
                            parent_run_id: event_parent_run_id.clone(),
                            child_task_id: event_child_task_id.clone(),
                            event,
                        };
                        if let Some(step) = step {
                            let _ = event_sender.publish_transition(|| {
                                event_child_registry.observe_step(&event_child_task_id, step)?;
                                Ok(((), Some(event)))
                            });
                        } else {
                            let _ = event_sender.send(event);
                        }
                    }
                }
            });
            let outcome = execution.completion.await;
            let _ = event_drain.await;
            let (consumption, compaction_reason, compaction_request) = match &outcome {
                agent_core::ExecutionOutcome::CompactionRequired {
                    reason,
                    consumption,
                    handoff,
                    ..
                } => (
                    consumption,
                    Some(*reason),
                    handoff
                        .clone()
                        .map(agent_core::CompactionHandoff::into_request),
                ),
                agent_core::ExecutionOutcome::ContinuationRequired { consumption, .. } => {
                    (consumption, None, None)
                }
                _ => break (Some(outcome), None),
            };
            consume_execution_budget(
                &mut remaining_budget,
                consumption.steps,
                consumption.tool_calls,
            );
            let Some(advanced_step) = next_step.get().checked_add(consumption.steps) else {
                break (
                    None,
                    Some(RuntimeErrorInfo::new(
                        RuntimeErrorCode::Internal,
                        "child step sequence overflowed",
                    )),
                );
            };
            next_step = std::num::NonZeroU32::new(advanced_step)
                .expect("a non-zero step plus consumption stays non-zero");
            let Some(reason) = compaction_reason else {
                compaction_count = 0;
                input = ExecutionInput {
                    conversation: self.resource_projection.apply(
                        task.lock_state()
                            .map_err(|_| ToolError::execution("child task journal is unavailable"))?
                            .journal
                            .as_ref()
                            .ok_or_else(|| {
                                ToolError::execution("child task journal is unavailable")
                            })?
                            .snapshot(),
                    ),
                };
                continue;
            };
            let Some(normal_request) = compaction_request else {
                break (
                    None,
                    Some(RuntimeErrorInfo::new(
                        RuntimeErrorCode::ContextCompactionFailed,
                        "child context compaction handoff is missing the exact live request",
                    )),
                );
            };
            let made_progress =
                crate::context_compaction::latest_model_result_id(&input.conversation)
                    != crate::context_compaction::latest_model_result_id(
                        &normal_request.conversation,
                    );
            if made_progress {
                compaction_count = 0;
            }
            if compaction_count >= MAX_AUTOMATIC_COMPACTIONS
                || (compaction_count > 0 && !made_progress)
            {
                break (
                    None,
                    Some(RuntimeErrorInfo::new(
                        RuntimeErrorCode::ContextCompactionFailed,
                        format!(
                            "child context compaction recovery limit reached (reason={})",
                            compaction_reason_label(reason)
                        ),
                    )),
                );
            }
            compaction_count += 1;
            match compact_child_context(
                child_compactor
                    .as_ref()
                    .unwrap_or(self.child_compactor.as_ref()),
                task.as_ref(),
                self.session.as_ref(),
                self.store.as_ref(),
                normal_request,
                child_token.clone(),
                |replacement, committed| {
                    stored.body_generation = committed.result_generation;
                    stored.message_count = committed.product_message_count;
                    self.events.publish_transition(|| {
                        task.replace_conversation(replacement.clone(), committed.result_generation)
                            .map_err(crate::context_compaction::RuntimeCompactionError::into_runtime_error)?;
                        self.registry.upsert(stored.clone())?;
                        Ok((
                            (),
                            Some(RuntimeEvent::ConversationCommitted {
                                owner: assistant_protocol::ConversationOwner::ChildTask {
                                    session_id: stored.session_id.clone(),
                                    child_task_id: stored.child_task_id.clone(),
                                },
                                generation: stored.body_generation,
                            }),
                        ))
                    })
                },
            )
            .await
            {
                Ok((replacement, _committed)) => {
                    after_compaction = true;
                    if let Some(binding) = &self.child_model_binding {
                        let rebound = binding
                            .compile_child(&stored.child_task_id, stored.body_generation)
                            .and_then(|model| {
                                child_agent.try_with_model(model).map_err(|_| {
                                    crate::RuntimeError::InternalStateUnavailable {
                                        component: "child model",
                                    }
                                })
                            });
                        match rebound {
                            Ok(agent) => child_agent = agent,
                            Err(_) => {
                                break (
                                    None,
                                    Some(RuntimeErrorInfo::new(
                                        RuntimeErrorCode::Internal,
                                        "child model could not be rebound",
                                    )),
                                );
                            }
                        }
                    }
                    input = ExecutionInput {
                        conversation: self.resource_projection.apply(replacement),
                    };
                }
                Err(error) if !error.is_committed() && (error.is_cancelled() || child_token.is_cancelled()) => {
                    break (
                        Some(agent_core::ExecutionOutcome::Cancelled {
                            partial: None,
                            consumption: agent_core::ExecutionConsumption::default(),
                        }),
                        None,
                    );
                }
                Err(error) if error.is_committed() => {
                    // 不追加旧 child 终态；所属 Session 已隔离，父 Recorder／结算也拒绝写入。
                    return Err(ToolError::execution(error.to_protocol_info().message));
                }
                Err(error) => break (None, Some(error.to_protocol_info())),
            }
        };

        let terminal = match forced_error {
            Some(error) => child_terminal_with_error(error),
            None => child_terminal(
                outcome.expect("child execution without forced error has an outcome"),
                &task,
                child_cancellation.reason(),
            ),
        };
        let settlement = StoredChildTaskSettlement {
            operation_id: id::generate("append")
                .map_err(|_| ToolError::execution("child settlement id is unavailable"))?,
            child_task_id: child_task_id.clone(),
            session_id: self.session.id().clone(),
            status: terminal.status,
            cancel_requested: terminal.cancel_requested,
            error: terminal.error.clone(),
            messages: terminal.messages.clone(),
            final_message_id: terminal.final_message_id.clone(),
            finished_at_ms: crate::runtime::now_ms().map_err(internal_tool_error)?,
        };
        {
            let _parent = self.session.mutation().await;
            let _child = task.mutation().await;
            self.session.ensure_healthy().map_err(internal_tool_error)?;
            self.store
                .settle_child_task(settlement.clone())
                .await
                .map_err(|_| {
                    ToolError::execution("child task terminal state could not be persisted")
                })?;
            task.commit_terminal(&settlement.messages)
                .map_err(internal_tool_error)?;
            stored.status = settlement.status;
            stored.cancel_requested |= settlement.cancel_requested;
            stored.error = settlement.error.clone();
            stored.final_message_id = settlement.final_message_id;
            stored.finished_at_ms = Some(settlement.finished_at_ms);
            stored.message_count += u64::try_from(settlement.messages.len()).unwrap_or(u64::MAX);
            self.events
                .publish_batch_transition(|| {
                    self.registry.upsert(stored.clone())?;
                    let owner = assistant_protocol::ConversationOwner::ChildTask {
                        session_id: stored.session_id.clone(),
                        child_task_id: stored.child_task_id.clone(),
                    };
                    let mut events = vec![RuntimeEvent::ConversationCommitted {
                        owner: owner.clone(),
                        generation: stored.body_generation,
                    }];
                    if let Some(step) = terminal.final_step {
                        events.push(RuntimeEvent::StepCommitted {
                            owner,
                            step,
                            generation: stored.body_generation,
                        });
                    }
                    events.push(RuntimeEvent::ChildTaskEvent {
                        session_id: stored.session_id.clone(),
                        parent_run_id: stored.parent_run_id.clone(),
                        child_task_id: stored.child_task_id.clone(),
                        event: ChildTaskEvent::Finished {
                            finished_at_ms: stored.finished_at_ms,
                            status: stored.status,
                            error: stored.error.clone(),
                        },
                    });
                    Ok(((), events))
                })
                .map_err(internal_tool_error)?;
        }

        // workspace lease 到这里仍存活；只有终态已可靠提交后才允许 Drop 清理。
        drop(workspace);
        if terminal.status == ChildTaskStatus::Completed {
            Ok(DelegateTaskOutput::completed(
                &child_task_id,
                terminal.result.unwrap_or_default(),
            ))
        } else {
            let fallback_error = if terminal.status == ChildTaskStatus::Cancelled {
                RuntimeErrorInfo::new(RuntimeErrorCode::Cancelled, "child task was cancelled")
            } else {
                RuntimeErrorInfo::new(RuntimeErrorCode::Internal, "child task did not complete")
            };
            Err(child_error(
                &stored,
                terminal.error.unwrap_or(fallback_error),
            ))
        }
    }

    async fn allocate_child_task_id(&self) -> Result<ChildTaskId, crate::RuntimeError> {
        // 工具执行期间不持父 mutation 等待 I/O；这里只读同代目录，create 的
        // Store 操作还须再核对当前目录和真实控制，防止把继承 child 恢复为执行。
        let history =
            crate::runtime::load_identity_history(self.store.as_ref(), &self.session).await?;
        for _ in 0..id::GENERATION_ATTEMPTS {
            let value =
                id::generate("ct").map_err(|_| crate::RuntimeError::InternalStateUnavailable {
                    component: "child task id random source",
                })?;
            let task_id = ChildTaskId::new(value).map_err(|_| {
                crate::RuntimeError::InternalStateUnavailable {
                    component: "child task id generator",
                }
            })?;
            if !self.registry.contains(&task_id)?
                && !history
                    .child_tasks
                    .iter()
                    .any(|child| child.child_task_id == task_id)
            {
                return Ok(task_id);
            }
        }
        Err(crate::RuntimeError::InternalStateUnavailable {
            component: "child task id collision",
        })
    }

    async fn settle_accepted_and_publish(
        &self,
        stored: &mut StoredChildTask,
        status: ChildTaskStatus,
        error: Option<RuntimeErrorInfo>,
    ) -> Result<(), ToolError> {
        settle_accepted(
            self.session.as_ref(),
            self.store.as_ref(),
            self.registry.as_ref(),
            &self.events,
            stored,
            status,
            error,
        )
        .await
    }

    fn reserve_child_task_slot(&self) -> Result<(), ToolError> {
        let mut created = self
            .created_tasks
            .lock()
            .map_err(|_| ToolError::execution("child task controller is unavailable"))?;
        if *created >= self.limits.max_tasks_per_run().get() {
            return Err(ToolError::execution_with_details(
                "this run exceeded its child task limit",
                json!({"status": "rejected", "code": "task_limit"}),
            ));
        }
        *created += 1;
        Ok(())
    }
}

fn internal_tool_error(_error: crate::RuntimeError) -> ToolError {
    ToolError::execution("child task runtime state is unavailable")
}

fn child_snapshot(stored: &StoredChildTask, final_text: String) -> ChildTaskSnapshot {
    ChildTaskSnapshot {
        inherited: false,
        body_unavailable: stored.conversation_state == crate::StoredConversationState::Unavailable,
        child_task_id: stored.child_task_id.clone(),
        session_id: stored.session_id.clone(),
        parent_run_id: stored.parent_run_id.clone(),
        parent_tool_call_id: stored.parent_tool_call_id.clone(),
        title: stored.title.clone(),
        status: stored.status,
        variant: stored.agent_variant,
        cancel_requested: stored.cancel_requested,
        final_text,
        error: stored.error.clone(),
        created_at_ms: stored.created_at_ms,
        started_at_ms: stored.started_at_ms,
        finished_at_ms: stored.finished_at_ms,
    }
}
