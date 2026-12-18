//! Store 启动投影到 Runtime Session registry 的唯一转换。

use std::{collections::BTreeMap, sync::Arc};

use assistant_protocol::{
    AttachmentId, ChildTaskId, DeviceId, InputId, RunId, RunStatus, SessionId, WorkspaceId,
};

use crate::{
    RecoveredRuntime, RuntimeError, RuntimeResult, StoredAttachment, StoredChildTask,
    StoredInputState, StoredRunSettlement, StoredTerminalRunInputReconciliation, StoredWorkspace,
    goal::GoalControl, session::SessionController, work_plan::WorkPlan,
};

pub(super) enum PreparedRunRecovery {
    Settlement(Box<StoredRunSettlement>),
    TerminalInput(StoredTerminalRunInputReconciliation),
}

pub(super) struct RecoveredRegistries {
    pub devices: BTreeMap<DeviceId, crate::PairedDevice>,
    pub workspaces: BTreeMap<WorkspaceId, StoredWorkspace>,
    pub attachments: BTreeMap<AttachmentId, StoredAttachment>,
    pub sessions: BTreeMap<SessionId, Arc<SessionController>>,
    pub child_tasks: BTreeMap<ChildTaskId, StoredChildTask>,
}

pub(super) fn prepare_interrupted_run_settlements(
    recovered: &RecoveredRuntime,
    finished_at_ms: i64,
) -> RuntimeResult<Vec<PreparedRunRecovery>> {
    let sessions = recovered
        .sessions
        .iter()
        .map(|session| (session.session_id.clone(), session))
        .collect::<BTreeMap<_, _>>();
    let inputs = recovered
        .inputs
        .iter()
        .map(|input| (input.input_id.clone(), input))
        .collect::<BTreeMap<_, _>>();
    let mut recoveries = Vec::new();
    for run in &recovered.runs {
        let Some(input) = inputs.get(&run.input_id).copied() else {
            continue;
        };
        if input.session_id != run.session_id {
            return Err(invalid_recovery());
        }
        let interrupted = matches!(run.status, RunStatus::Running | RunStatus::Cancelling)
            || run.status == RunStatus::Accepted;
        let reconcile_terminal_input =
            run.status.is_terminal() && input.state == StoredInputState::Queued;
        if !interrupted && !reconcile_terminal_input {
            continue;
        }
        let source = sessions
            .get(&run.session_id)
            .copied()
            .ok_or_else(invalid_recovery)?;
        // Store 已隔离的会话可能仍持有无法提交的工具交换。保留现场，禁止在全局
        // 启动阶段再次结算它，更不能让单会话故障阻止其他会话提供服务。
        if source.conversation_state == crate::StoredConversationState::Unavailable {
            continue;
        }
        let queued_user_message = if input.state == StoredInputState::Queued {
            let message = input.queued_message.clone().ok_or_else(invalid_recovery)?;
            if message.id != input.user_message_id {
                return Err(invalid_recovery());
            }
            Some(message)
        } else {
            if input.queued_message.is_some() {
                return Err(invalid_recovery());
            }
            None
        };
        let operation_id = crate::id::generate("recovery-settlement").map_err(|_| {
            RuntimeError::InternalStateUnavailable {
                component: "recovery settlement operation id",
            }
        })?;
        if reconcile_terminal_input {
            recoveries.push(PreparedRunRecovery::TerminalInput(
                StoredTerminalRunInputReconciliation {
                    operation_id,
                    run_id: run.run_id.clone(),
                    session_id: run.session_id.clone(),
                    input_id: input.input_id.clone(),
                    user_message: queued_user_message.expect("queued input message validated"),
                    recovered_at_ms: finished_at_ms,
                },
            ));
        } else {
            recoveries.push(PreparedRunRecovery::Settlement(Box::new(
                StoredRunSettlement {
                    operation_id,
                    run_id: run.run_id.clone(),
                    session_id: run.session_id.clone(),
                    status: RunStatus::Interrupted,
                    cancel_requested: run.cancel_requested,
                    error: None,
                    queued_user_message,
                    messages: Vec::new(),
                    message_step: None,
                    goal_effect: None,
                    proxy_report: None,
                    finished_at_ms,
                },
            )));
        }
    }
    Ok(recoveries)
}

pub(super) fn recover_registries(
    recovered: RecoveredRuntime,
) -> RuntimeResult<RecoveredRegistries> {
    recover_registries_with_identities(recovered, Vec::new())
}

pub(super) fn recover_session_registries(
    loaded: crate::LoadedSession,
) -> RuntimeResult<RecoveredRegistries> {
    recover_registries_with_identities(loaded.state, loaded.identities)
}

fn recover_registries_with_identities(
    recovered: RecoveredRuntime,
    identities: Vec<(SessionId, crate::SessionRole, crate::StoredSessionLifecycle)>,
) -> RuntimeResult<RecoveredRegistries> {
    let devices = recovered
        .devices
        .iter()
        .map(|device| (device.device_id.clone(), device.clone()))
        .collect::<BTreeMap<_, _>>();
    if devices.len() != recovered.devices.len() {
        return Err(invalid_recovery());
    }
    let mut session_roles = recovered
        .sessions
        .iter()
        .map(|session| {
            (
                session.session_id.clone(),
                (session.role, session.lifecycle),
            )
        })
        .collect::<BTreeMap<_, _>>();
    if session_roles.len() != recovered.sessions.len() {
        return Err(invalid_recovery());
    }
    for (id, role, lifecycle) in identities {
        if let Some(existing) = session_roles.insert(id, (role, lifecycle))
            && existing != (role, lifecycle)
        {
            return Err(invalid_recovery());
        }
    }
    if recovered.sessions.iter().any(|session| {
        session.role == crate::SessionRole::Controller
            && (session.proxy.is_some()
                || session.lifecycle != crate::StoredSessionLifecycle::Active)
            || session.pc_output_hosting.as_ref().is_some_and(|hosting| {
                session.role != crate::SessionRole::Controller
                    || devices.get(&hosting.device_id).is_none_or(|device| {
                        device.lifecycle != crate::DeviceLifecycle::Paired
                            || device.display_name != hosting.device_name
                    })
            })
            || session.proxy.as_ref().is_some_and(|proxy| {
                session.role != crate::SessionRole::Standard
                    || proxy.controller_session_id == session.session_id
                    || session_roles.get(&proxy.controller_session_id)
                        != Some(&(
                            crate::SessionRole::Controller,
                            crate::StoredSessionLifecycle::Active,
                        ))
            })
    }) {
        return Err(invalid_recovery());
    }
    let mut workspaces = BTreeMap::new();
    for workspace in recovered.workspaces {
        if workspaces
            .insert(workspace.workspace_id.clone(), workspace)
            .is_some()
        {
            return Err(invalid_recovery());
        }
    }
    let mut input_sessions = BTreeMap::<InputId, SessionId>::new();
    let mut input_messages = BTreeMap::new();
    let mut input_activations = BTreeMap::new();
    for input in &recovered.inputs {
        let target_role = session_roles.get(&input.session_id).copied();
        let source_is_valid = match (
            &input.origin,
            input
                .cross_session
                .as_ref()
                .map(|envelope| &envelope.binding),
        ) {
            (crate::InputOrigin::User, None) => match input.channel_source.as_ref() {
                Some(crate::InputChannelSource::Desktop(_)) => true,
                Some(crate::InputChannelSource::Device(source)) => {
                    !source.client_input_id.trim().is_empty() && target_role.is_some()
                }
                None => false,
            },
            (crate::InputOrigin::Runtime, None) => {
                input.channel_source.is_none()
                    && (input.goal_binding.is_some()
                        || target_role
                            .is_some_and(|(role, _)| role == crate::SessionRole::Controller))
            }
            (
                crate::InputOrigin::Runtime,
                Some(crate::CrossSessionInputBinding::ControllerDelivery {
                    controller_session_id,
                    ..
                }),
            ) => {
                input.channel_source.is_none()
                    && target_role.is_some_and(|(role, _)| role == crate::SessionRole::Standard)
                    && session_roles.get(controller_session_id)
                        == Some(&(
                            crate::SessionRole::Controller,
                            crate::StoredSessionLifecycle::Active,
                        ))
            }
            (
                crate::InputOrigin::Runtime,
                Some(
                    crate::CrossSessionInputBinding::ProxyReport { .. }
                    | crate::CrossSessionInputBinding::WorkDelivery { .. }
                    | crate::CrossSessionInputBinding::AssistantPeerDeleted { .. }
                    | crate::CrossSessionInputBinding::AssistantMessage { .. }
                    | crate::CrossSessionInputBinding::ContactDelegation { .. }
                    | crate::CrossSessionInputBinding::ContactDelivery { .. }
                    | crate::CrossSessionInputBinding::ContactConfirmationReceipt { .. }
                    | crate::CrossSessionInputBinding::WorkSessionQuestion { .. }
                    | crate::CrossSessionInputBinding::AssistantHostRestart
                    | crate::CrossSessionInputBinding::AssistantMatterDigest
                    | crate::CrossSessionInputBinding::SubscriptionEvents { .. }
                    | crate::CrossSessionInputBinding::WorkResultConfirmed { .. },
                ),
            ) => {
                input.goal_binding.is_none()
                    && input.channel_source.is_none()
                    && target_role
                        == Some((
                            crate::SessionRole::Controller,
                            crate::StoredSessionLifecycle::Active,
                        ))
            }
            // F03：定时结果可汇报给主控（旧主控与助理主控）或活动中的协作会话。
            (
                crate::InputOrigin::Runtime,
                Some(crate::CrossSessionInputBinding::ScheduleReport { .. }),
            ) => {
                input.goal_binding.is_none()
                    && input.channel_source.is_none()
                    && matches!(
                        target_role,
                        Some((
                            crate::SessionRole::Controller | crate::SessionRole::Standard,
                            crate::StoredSessionLifecycle::Active,
                        ))
                    )
            }
            (crate::InputOrigin::User, Some(_)) => false,
        };
        if !source_is_valid {
            return Err(invalid_recovery());
        }
        if input_sessions
            .insert(input.input_id.clone(), input.session_id.clone())
            .is_some()
        {
            return Err(invalid_recovery());
        }
        input_messages.insert(input.input_id.clone(), input.user_message_id.clone());
        if let Some(activation) = input.skill_activation.as_ref()
            && input_activations
                .insert(
                    (
                        activation.session_id.clone(),
                        None::<String>,
                        activation.activation_id.clone(),
                    ),
                    activation.clone(),
                )
                .is_some()
        {
            return Err(invalid_recovery());
        }
    }
    let mut command_ids = std::collections::BTreeSet::new();
    let mut command_message_ids = input_messages
        .values()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    for command in &recovered.session_commands {
        let valid_result = match command.state {
            crate::StoredSessionCommandState::Queued => command.result.is_none(),
            crate::StoredSessionCommandState::Committed => command
                .result
                .as_ref()
                .is_some_and(|result| result.matches_command(&command.command)),
        };
        if !session_roles.contains_key(&command.session_id)
            || input_sessions.contains_key(&command.input_id)
            || !command_ids.insert(command.input_id.clone())
            || !command_message_ids.insert(command.user_message_id.clone())
            || !valid_result
        {
            return Err(invalid_recovery());
        }
    }
    let mut selections_by_session = BTreeMap::<SessionId, Vec<_>>::new();
    let mut selection_ids = std::collections::BTreeSet::new();
    let mut selected_inputs = std::collections::BTreeSet::new();
    for selection in recovered.mcp_input_selections {
        let input_invalid = selection.input_id.as_ref().is_some_and(|input_id| {
            input_sessions.get(input_id) != Some(&selection.session_id)
                || input_messages.get(input_id) != Some(&selection.message_id)
                || !selected_inputs.insert(input_id.clone())
        });
        if !session_roles.contains_key(&selection.session_id)
            || !selection_ids.insert((selection.session_id.clone(), selection.selection_id.clone()))
            || input_invalid
        {
            return Err(invalid_recovery());
        }
        selections_by_session
            .entry(selection.session_id.clone())
            .or_default()
            .push(selection);
    }
    let mut stored_goals_by_session = BTreeMap::new();
    for goal in &recovered.goals {
        if stored_goals_by_session
            .insert(goal.session_id.clone(), goal)
            .is_some()
        {
            return Err(invalid_recovery());
        }
    }
    let mut queued_goal_inputs = BTreeMap::<SessionId, usize>::new();
    for input in &recovered.inputs {
        if input.state == crate::StoredInputState::Queued
            && let Some(binding) = input.goal_binding.as_ref()
        {
            let Some(goal) = stored_goals_by_session.get(&input.session_id) else {
                return Err(invalid_recovery());
            };
            if binding.goal_id != goal.goal_id || binding.generation > goal.generation {
                return Err(invalid_recovery());
            }
            let count = queued_goal_inputs
                .entry(input.session_id.clone())
                .or_default();
            *count += 1;
            if *count > 1 {
                return Err(invalid_recovery());
            }
        }
    }
    let mut referenced_inputs = std::collections::BTreeSet::new();
    let mut run_sessions = BTreeMap::<RunId, SessionId>::new();
    let mut historical_identities = BTreeMap::new();
    let mut input_attempts = BTreeMap::new();
    let mut history_by_session = BTreeMap::<SessionId, Vec<_>>::new();
    for (session_id, run) in recovered.run_history {
        if !session_roles.contains_key(&session_id) {
            return Err(invalid_recovery());
        }
        if run.inherited || run.partial {
            continue;
        }
        let Some(input_id) = run.input_id.as_ref() else {
            continue;
        };
        if input_sessions
            .get(input_id)
            .is_some_and(|owner| owner != &session_id)
            || run_sessions
                .insert(run.run_id.clone(), session_id.clone())
                .is_some()
            || input_attempts
                .insert(
                    (session_id.clone(), input_id.clone(), run.attempt),
                    run.run_id.clone(),
                )
                .is_some()
        {
            return Err(invalid_recovery());
        }
        referenced_inputs.insert(input_id.clone());
        historical_identities.insert(run.run_id.clone(), (input_id.clone(), run.attempt));
        history_by_session.entry(session_id).or_default().push(run);
    }
    let mut control_ids = std::collections::BTreeSet::new();
    for run in &recovered.runs {
        if input_sessions.get(&run.input_id) != Some(&run.session_id)
            || !control_ids.insert(run.run_id.clone())
            || historical_identities
                .get(&run.run_id)
                .is_some_and(|identity| identity != &(run.input_id.clone(), run.attempt))
            || input_attempts
                .get(&(run.session_id.clone(), run.input_id.clone(), run.attempt))
                .is_some_and(|id| id != &run.run_id)
        {
            return Err(invalid_recovery());
        }
        referenced_inputs.insert(run.input_id.clone());
        if run_sessions
            .insert(run.run_id.clone(), run.session_id.clone())
            .is_some_and(|owner| owner != run.session_id)
        {
            return Err(invalid_recovery());
        }
    }
    if recovered.inputs.iter().any(|input| {
        input.state != StoredInputState::Queued && !referenced_inputs.contains(&input.input_id)
    }) {
        return Err(invalid_recovery());
    }
    let mut runs_by_session = BTreeMap::<SessionId, Vec<_>>::new();
    for run in recovered.runs {
        runs_by_session
            .entry(run.session_id.clone())
            .or_default()
            .push(run);
    }
    let mut inputs_by_session = BTreeMap::<SessionId, Vec<_>>::new();
    for input in recovered.inputs {
        inputs_by_session
            .entry(input.session_id.clone())
            .or_default()
            .push(input);
    }
    let mut commands_by_session = BTreeMap::<SessionId, Vec<_>>::new();
    for command in recovered.session_commands {
        commands_by_session
            .entry(command.session_id.clone())
            .or_default()
            .push(command);
    }
    let mut ledger_activation_ids = std::collections::BTreeSet::new();
    let mut activations_by_session = BTreeMap::<SessionId, Vec<_>>::new();
    for activation in recovered.skill_activations {
        // 文件事实的身份只在完整 owner 内唯一，不能沿用 SQL 历史全局主键约束。
        let owner = match &activation.owner {
            crate::SkillActivationOwner::Session(_) => None,
            crate::SkillActivationOwner::ChildTask(id) => Some(id.clone()),
        };
        let key = (
            activation.session_id.clone(),
            owner,
            activation.activation_id.clone(),
        );
        if !ledger_activation_ids.insert(key.clone())
            || activation.input_id.as_ref().is_some_and(|input_id| {
                input_sessions.get(input_id) != Some(&activation.session_id)
            })
            || activation
                .run_id
                .as_ref()
                .is_some_and(|run_id| run_sessions.get(run_id) != Some(&activation.session_id))
            || activation.input_id.is_some() && input_activations.get(&key) != Some(&activation)
        {
            return Err(invalid_recovery());
        }
        activations_by_session
            .entry(activation.session_id.clone())
            .or_default()
            .push(activation);
    }
    if input_activations
        .keys()
        .any(|activation_id| !ledger_activation_ids.contains(activation_id))
    {
        return Err(invalid_recovery());
    }
    let mut work_plans_by_session = BTreeMap::<SessionId, WorkPlan>::new();
    for stored in recovered.work_plans {
        let session_id = stored.session_id.clone();
        let plan = WorkPlan::try_from(stored).map_err(|_| invalid_recovery())?;
        if work_plans_by_session.insert(session_id, plan).is_some() {
            return Err(invalid_recovery());
        }
    }
    let mut goals_by_session = BTreeMap::<SessionId, GoalControl>::new();
    for mut stored in recovered.goals {
        if stored.state == crate::StoredGoalState::Running {
            // 只读投影与手动执行前落盘的暂停世代一致，避免用户刚读取的 CAS 立即过期。
            stored.generation = stored
                .generation
                .checked_add(1)
                .ok_or_else(invalid_recovery)?;
            stored.state = crate::StoredGoalState::Paused;
            stored.pause_reason = Some(crate::StoredGoalPauseReason::RecoveryRequired);
        }
        let session_id = stored.session_id.clone();
        let goal = GoalControl::try_from(stored).map_err(|_| invalid_recovery())?;
        if goals_by_session.insert(session_id, goal).is_some() {
            return Err(invalid_recovery());
        }
    }

    let recovered_children = recovered
        .child_tasks
        .iter()
        .map(|child| {
            (
                child.child_task_id.as_str().to_owned(),
                child.session_id.clone(),
                child.parent_run_id.clone(),
            )
        })
        .chain(
            recovered
                .child_history
                .iter()
                .filter(|(_, child)| !child.inherited)
                .map(|(session, child)| {
                    (
                        child.child_task_id.as_str().to_owned(),
                        session.clone(),
                        child.parent_run_id.clone(),
                    )
                }),
        )
        .collect::<Vec<_>>();
    let mut sessions = BTreeMap::new();
    for stored in recovered.sessions {
        if let Some(workspace_id) = stored.environment.workspace_id.as_ref()
            && !workspaces.contains_key(workspace_id)
        {
            return Err(invalid_recovery());
        }
        let session_id = stored.session_id.clone();
        let activations = activations_by_session
            .remove(&session_id)
            .unwrap_or_default();
        if activations.iter().any(|activation| {
            !activation.has_valid_definition_identity()
                || match &activation.owner {
                    crate::SkillActivationOwner::Session(owner) => owner != &session_id,
                    crate::SkillActivationOwner::ChildTask(owner) => !recovered_children
                        .iter()
                        .any(|(child_id, child_session_id, parent_run_id)| {
                            child_id == owner
                                && child_session_id == &session_id
                                && activation.run_id.as_ref() == Some(parent_run_id)
                        }),
                }
        }) {
            return Err(invalid_recovery());
        }
        let controller = Arc::new(SessionController::recovered(
            stored,
            runs_by_session.remove(&session_id).unwrap_or_default(),
            history_by_session.remove(&session_id).unwrap_or_default(),
            inputs_by_session.remove(&session_id).unwrap_or_default(),
            commands_by_session.remove(&session_id).unwrap_or_default(),
            selections_by_session
                .remove(&session_id)
                .unwrap_or_default(),
            work_plans_by_session.remove(&session_id),
            goals_by_session.remove(&session_id),
            activations,
        ));
        if sessions.insert(session_id, controller).is_some() {
            return Err(invalid_recovery());
        }
    }
    if !runs_by_session.is_empty()
        || !history_by_session.is_empty()
        || !inputs_by_session.is_empty()
        || !commands_by_session.is_empty()
        || !selections_by_session.is_empty()
        || !work_plans_by_session.is_empty()
        || !goals_by_session.is_empty()
        || !activations_by_session.is_empty()
    {
        return Err(invalid_recovery());
    }
    let mut child_tasks = BTreeMap::new();
    for mut child in recovered
        .child_tasks
        .into_iter()
        .filter(|task| !task.status.is_terminal())
    {
        if !child.status.is_terminal() {
            child.status = assistant_protocol::ChildTaskStatus::Interrupted;
        }
        if !sessions.contains_key(&child.session_id)
            || run_sessions.get(&child.parent_run_id) != Some(&child.session_id)
            || child_tasks
                .insert(child.child_task_id.clone(), child)
                .is_some()
        {
            return Err(invalid_recovery());
        }
    }
    let mut attachments = BTreeMap::new();
    let mut attachment_keys = std::collections::BTreeSet::new();
    for attachment in recovered.attachments {
        if !sessions.contains_key(&attachment.session_id)
            || !attachment_keys
                .insert((attachment.session_id.clone(), attachment.blob_hash.clone()))
            || attachments
                .insert(attachment.attachment_id.clone(), attachment)
                .is_some()
        {
            return Err(invalid_recovery());
        }
    }
    Ok(RecoveredRegistries {
        devices,
        workspaces,
        attachments,
        sessions,
        child_tasks,
    })
}

fn invalid_recovery() -> RuntimeError {
    RuntimeError::StorageUnavailable {
        operation: "recover runtime",
        source: None,
    }
}
