use super::*;

impl VolatileRuntimeStore {
    pub(super) fn search_conversation_titles(
        &self,
        request: ConversationSearchRequest,
    ) -> StoreFuture<'_, ConversationSearchPage<assistant_protocol::ConversationHistoryHit>> {
        Box::pin(async move {
            let state = self.lock()?;
            let query = request.query.to_lowercase();
            let mut hits = Vec::new();
            for session in state.sessions.values() {
                let included = match &request.scope {
                    ConversationSearchScope::Global => true,
                    ConversationSearchScope::Session { session_id } => {
                        &session.session_id == session_id
                    }
                    ConversationSearchScope::Workspace { workspace_id } => {
                        session.environment.workspace_id.as_ref() == Some(workspace_id)
                    }
                };
                if session.assistant_id.is_some()
                    || !included
                    || crate::runtime::schedule::is_scheduled_session(&session.session_id)
                {
                    continue;
                }
                let lifecycle = match session.lifecycle {
                    StoredSessionLifecycle::Active => assistant_protocol::SessionLifecycle::Active,
                    StoredSessionLifecycle::Archived => {
                        assistant_protocol::SessionLifecycle::Archived
                    }
                };
                if session.title.to_lowercase().contains(&query) {
                    hits.push(assistant_protocol::ConversationHistoryHit {
                        owner: ConversationOwner::MainSession {
                            session_id: session.session_id.clone(),
                        },
                        session_title: session.title.clone(),
                        child_task_title: None,
                        message_id: None,
                        created_at_ms: Some(session.updated_at_ms),
                        snippet: session.title.clone(),
                        match_kind: assistant_protocol::ConversationHistoryMatchKind::Title,
                        lifecycle,
                    });
                }
                for (_, child) in state
                    .recovered_child_history(Some(&session.session_id))
                    .into_iter()
                    .filter(|(_, child)| child.title.to_lowercase().contains(&query))
                {
                    hits.push(assistant_protocol::ConversationHistoryHit {
                        owner: ConversationOwner::ChildTask {
                            session_id: session.session_id.clone(),
                            child_task_id: child.child_task_id.clone(),
                        },
                        session_title: session.title.clone(),
                        child_task_title: Some(child.title.clone()),
                        message_id: None,
                        created_at_ms: Some(child.finished_at_ms.unwrap_or(child.created_at_ms)),
                        snippet: child.title.clone(),
                        match_kind: assistant_protocol::ConversationHistoryMatchKind::Title,
                        lifecycle,
                    });
                }
            }
            hits.sort_by_key(|hit| std::cmp::Reverse(hit.created_at_ms));
            hits.truncate(request.limit.min(200));
            Ok(ConversationSearchPage {
                hits,
                partial: false,
                failed_owners: Vec::new(),
            })
        })
    }

    pub(super) fn load_runtime_globals(&self) -> StoreFuture<'_, RecoveredRuntime> {
        Box::pin(async move {
            let marked: Vec<_> = self
                .lock()?
                .assistants
                .iter()
                .filter(|(_, (row, _))| row.deleting)
                .map(|(id, _)| id.clone())
                .collect();
            for id in marked {
                self.finish_assistant_deletion_inner(id)?;
            }
            let state = self.lock()?;
            Ok(RecoveredRuntime {
                devices: state.devices.values().cloned().collect(),
                workspaces: state.workspaces.values().cloned().collect(),
                ..Default::default()
            })
        })
    }

    pub(super) fn prepare_session_execution(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, crate::LoadedSession> {
        let session_id = session_id.clone();
        Box::pin(async move {
            self.recover_interrupted_exchanges(&session_id).await?;
            {
                let mut state = self.lock()?;
                let mut goals = BTreeMap::new();
                if let Some(goal) = state.goals.get(&session_id) {
                    goals.insert(session_id.clone(), goal.clone());
                }
                pause_running_goals_for_recovery(&mut goals)?;
                state.goals.extend(goals);
                let generation = state.goals.get(&session_id).map(|g| g.generation);
                let stale = state
                    .inputs
                    .values()
                    .filter(|i| {
                        i.session_id == session_id
                            && i.state == StoredInputState::Queued
                            && i.origin == InputOrigin::Runtime
                            && i.goal_binding
                                .as_ref()
                                .is_some_and(|b| generation.is_some_and(|g| b.generation < g))
                    })
                    .map(|i| i.input_id.clone())
                    .collect::<BTreeSet<_>>();
                state.inputs.retain(|id, _| !stale.contains(id));
                state.input_identities.retain(|id, _| !stale.contains(id));
                state.runs.retain(|_, r| !stale.contains(&r.input_id));
                state
                    .skill_activations
                    .retain(|_, a| a.input_id.as_ref().is_none_or(|id| !stale.contains(id)));
                state
                    .mcp_input_selections
                    .retain(|_, a| a.input_id.as_ref().is_none_or(|id| !stale.contains(id)));
            }
            self.load_session_state(&session_id).await
        })
    }

    pub(super) fn load_session_environment(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, crate::SessionExecutionEnvironment> {
        let session_id = session_id.clone();
        Box::pin(async move {
            self.lock()?
                .sessions
                .get(&session_id)
                .map(|s| s.environment.clone())
                .ok_or_else(|| conflict("session does not exist"))
        })
    }

    pub(super) fn load_session_state(
        &self,
        session_id: &SessionId,
    ) -> StoreFuture<'_, crate::LoadedSession> {
        let session_id = session_id.clone();
        Box::pin(async move {
            let state = self.lock()?;
            Ok(crate::LoadedSession {
                execution_window: None,
                identities: state
                    .sessions
                    .values()
                    .map(|s| (s.session_id.clone(), s.role, s.lifecycle))
                    .collect(),
                state: RecoveredRuntime {
                    run_history: state.recovered_run_history(Some(&session_id)),
                    child_history: state.recovered_child_history(Some(&session_id)),
                    devices: state.devices.values().cloned().collect(),
                    workspaces: state.workspaces.values().cloned().collect(),
                    attachments: state
                        .attachments
                        .values()
                        .filter(|row| row.session_id == session_id)
                        .cloned()
                        .collect(),
                    sessions: state
                        .sessions
                        .values()
                        .filter(|row| row.session_id == session_id)
                        .cloned()
                        .collect(),
                    inputs: state.input_projections(Some(&session_id))?,
                    session_commands: state.command_projections(Some(&session_id)),
                    mcp_input_selections: state.mcp_selection_projections(Some(&session_id)),
                    runs: state
                        .runs
                        .values()
                        .filter(|row| {
                            row.session_id == session_id
                                && (!row.status.is_terminal()
                                    || state.inputs.get(&row.input_id).is_some_and(|input| {
                                        input.state == StoredInputState::Queued
                                    }))
                        })
                        .cloned()
                        .collect(),
                    child_tasks: state
                        .child_tasks
                        .values()
                        .filter(|row| row.session_id == session_id && !row.status.is_terminal())
                        .cloned()
                        .collect(),
                    work_plans: state
                        .work_plans
                        .values()
                        .filter(|row| row.session_id == session_id)
                        .cloned()
                        .collect(),
                    goals: state
                        .goals
                        .values()
                        .filter(|row| row.session_id == session_id)
                        .cloned()
                        .collect(),
                    skill_activations: state.skill_activation_projections(Some(&session_id)),
                },
            })
        })
    }

    pub(super) fn query_workspaces(
        &self,
        request: assistant_protocol::ListWorkspacesRequest,
    ) -> StoreFuture<'_, crate::WorkspacePage> {
        Box::pin(async move { Ok(workspace_page(&*self.lock()?, request)) })
    }

    pub(super) fn query_sidebar(
        &self,
        request: assistant_protocol::GetApplicationSnapshotRequest,
    ) -> StoreFuture<'_, crate::SidebarSnapshot> {
        Box::pin(async move {
            use assistant_protocol::{
                SessionGroup, SessionGroupRequest, SessionGroupSnapshot, SessionListFilter,
            };
            let state = self.lock()?;
            let workspaces = workspace_page(
                &state,
                assistant_protocol::ListWorkspacesRequest {
                    limit: Some(request.workspaces_limit.unwrap_or(crate::SIDEBAR_PAGE_SIZE)),
                    ..Default::default()
                },
            );
            let requests = request.session_groups.unwrap_or_else(|| {
                workspaces
                    .workspaces
                    .iter()
                    .map(|w| SessionGroupRequest {
                        group: SessionGroup::Workspace {
                            workspace_id: w.workspace_id.clone(),
                        },
                        filter: SessionListFilter::Active,
                        limit: None,
                    })
                    .chain(std::iter::once(SessionGroupRequest {
                        group: SessionGroup::Unbound,
                        filter: SessionListFilter::Active,
                        limit: None,
                    }))
                    .collect()
            });
            let mut session_groups = Vec::new();
            for request in requests {
                if request.filter == SessionListFilter::All {
                    return Err(conflict("sidebar group requires one lifecycle"));
                }
                let limit = request
                    .limit
                    .unwrap_or(crate::SIDEBAR_PAGE_SIZE)
                    .clamp(1, u32::MAX - 1);
                let mut sessions = session_rows(
                    &state,
                    crate::SessionSummaryQuery {
                        group: Some(request.group.clone()),
                        filter: request.filter,
                        limit: limit + 1,
                        ..Default::default()
                    },
                )?;
                let next_offset = (sessions.len() > limit as usize).then_some(limit);
                sessions.truncate(limit as usize);
                session_groups.push(SessionGroupSnapshot {
                    group: request.group,
                    filter: request.filter,
                    sessions,
                    next_offset,
                });
            }
            let pinned_sessions = session_rows(
                &state,
                crate::SessionSummaryQuery {
                    pinned_only: true,
                    limit: 2048,
                    ..Default::default()
                },
            )?;
            Ok(crate::SidebarSnapshot {
                workspaces,
                session_groups,
                pinned_sessions,
            })
        })
    }

    pub(super) fn query_session_summaries(
        &self,
        query: crate::SessionSummaryQuery,
    ) -> StoreFuture<'_, Vec<assistant_protocol::SessionSummary>> {
        Box::pin(async move {
            let state = self.lock()?;
            session_rows(&state, query)
        })
    }

    pub(super) fn load_runtime(&self) -> StoreFuture<'_, RecoveredRuntime> {
        Box::pin(async move {
            let mut state = self.lock()?;
            state.work_plans.retain(|_, plan| {
                plan.items.is_empty()
                    || plan
                        .items
                        .iter()
                        .any(|item| item.status != StoredTodoItemStatus::Completed)
            });
            state
                .goals
                .retain(|_, goal| goal.state != StoredGoalState::Completed);
            pause_running_goals_for_recovery(&mut state.goals)?;
            let stale_goal_inputs = state
                .inputs
                .values()
                .filter(|input| {
                    input.state == StoredInputState::Queued
                        && input.origin == InputOrigin::Runtime
                        && input.goal_binding.as_ref().is_some_and(|binding| {
                            state.goals.get(&input.session_id).is_some_and(|goal| {
                                goal.goal_id == binding.goal_id
                                    && binding.generation < goal.generation
                            })
                        })
                })
                .map(|input| input.input_id.clone())
                .collect::<BTreeSet<_>>();
            state
                .inputs
                .retain(|input_id, _| !stale_goal_inputs.contains(input_id));
            state
                .input_identities
                .retain(|id, _| !stale_goal_inputs.contains(id));
            state
                .runs
                .retain(|_, run| !stale_goal_inputs.contains(&run.input_id));
            state.skill_activations.retain(|_, activation| {
                activation
                    .input_id
                    .as_ref()
                    .is_none_or(|input_id| !stale_goal_inputs.contains(input_id))
            });
            state.mcp_input_selections.retain(|_, selection| {
                selection
                    .input_id
                    .as_ref()
                    .is_none_or(|input_id| !stale_goal_inputs.contains(input_id))
            });
            Ok(RecoveredRuntime {
                devices: state.devices.values().cloned().collect(),
                workspaces: state.workspaces.values().cloned().collect(),
                attachments: state.attachments.values().cloned().collect(),
                run_history: state.recovered_run_history(None),
                child_history: state.recovered_child_history(None),
                sessions: state.sessions.values().cloned().collect(),
                inputs: state.input_projections(None)?,
                session_commands: state.command_projections(None),
                mcp_input_selections: state.mcp_selection_projections(None),
                runs: state
                    .runs
                    .values()
                    .filter(|run| {
                        !run.status.is_terminal()
                            || state
                                .inputs
                                .get(&run.input_id)
                                .is_some_and(|input| input.state == StoredInputState::Queued)
                    })
                    .cloned()
                    .collect(),
                child_tasks: state
                    .child_tasks
                    .values()
                    .filter(|task| !task.status.is_terminal())
                    .cloned()
                    .collect(),
                work_plans: state.work_plans.values().cloned().collect(),
                goals: state.goals.values().cloned().collect(),
                skill_activations: state.skill_activation_projections(None),
            })
        })
    }

    pub(super) fn register_paired_device(
        &self,
        device: NewPairedDevice,
    ) -> StoreFuture<'_, PairedDevice> {
        Box::pin(async move {
            if device.display_name.trim().is_empty() {
                return Err(conflict("device display name is empty"));
            }
            let mut state = self.lock()?;
            if let Some(existing) = state.devices.get_mut(&device.device_id) {
                if existing.lifecycle == DeviceLifecycle::Paired
                    && existing.public_key == device.public_key
                {
                    return Ok(existing.clone());
                }
                if existing.lifecycle == DeviceLifecycle::Revoked
                    && existing.public_key == device.public_key
                {
                    existing.display_name = device.display_name;
                    existing.assistant_id = device.assistant_id;
                    existing.lifecycle = DeviceLifecycle::Paired;
                    existing.paired_at_ms = device.paired_at_ms;
                    existing.updated_at_ms = device.paired_at_ms;
                    existing.revoked_at_ms = None;
                    return Ok(existing.clone());
                }
                return Err(conflict("device identity already exists"));
            }
            if state
                .devices
                .values()
                .any(|existing| existing.public_key == device.public_key)
            {
                return Err(conflict("device public key already exists"));
            }
            let stored = PairedDevice {
                device_id: device.device_id.clone(),
                display_name: device.display_name,
                public_key: device.public_key,
                lifecycle: DeviceLifecycle::Paired,
                paired_at_ms: device.paired_at_ms,
                updated_at_ms: device.paired_at_ms,
                revoked_at_ms: None,
                assistant_id: device.assistant_id,
            };
            state.devices.insert(device.device_id, stored.clone());
            Ok(stored)
        })
    }

    pub(super) fn rename_device(&self, change: DeviceNameChange) -> StoreFuture<'_, PairedDevice> {
        Box::pin(async move {
            if change.display_name.trim().is_empty() {
                return Err(conflict("device display name is empty"));
            }
            let mut state = self.lock()?;
            let device = state
                .devices
                .get_mut(&change.device_id)
                .ok_or_else(|| conflict("device does not exist"))?;
            if device.lifecycle != DeviceLifecycle::Paired {
                return Err(conflict("device is revoked"));
            }
            device.display_name = change.display_name.clone();
            device.updated_at_ms = change.changed_at_ms;
            let device = device.clone();
            for session in state.sessions.values_mut() {
                if let Some(hosting) = session.pc_output_hosting.as_mut()
                    && hosting.device_id == change.device_id
                {
                    hosting.device_name = change.display_name.clone();
                }
            }
            Ok(device)
        })
    }

    pub(super) fn revoke_device(
        &self,
        change: DeviceRevocation,
    ) -> StoreFuture<'_, DeviceRevocationResult> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let device = state
                .devices
                .get_mut(&change.device_id)
                .ok_or_else(|| conflict("device does not exist"))?;
            let changed = device.lifecycle == DeviceLifecycle::Paired;
            if changed {
                device.lifecycle = DeviceLifecycle::Revoked;
                device.updated_at_ms = change.revoked_at_ms;
                device.revoked_at_ms = Some(change.revoked_at_ms);
            }
            device.assistant_id = None;
            let device = device.clone();
            let mut cleared_session_ids = Vec::new();
            for session in state.sessions.values_mut() {
                if session
                    .pc_output_hosting
                    .as_ref()
                    .is_some_and(|hosting| hosting.device_id == change.device_id)
                {
                    session.pc_output_hosting = None;
                    cleared_session_ids.push(session.session_id.clone());
                }
            }
            Ok(DeviceRevocationResult {
                device,
                cleared_session_ids,
                changed,
            })
        })
    }

    pub(super) fn assign_device(
        &self,
        change: crate::DeviceAssignment,
    ) -> StoreFuture<'_, PairedDevice> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let device = state
                .devices
                .get_mut(&change.device_id)
                .ok_or_else(|| conflict("device does not exist"))?;
            if device.lifecycle != DeviceLifecycle::Paired {
                return Err(conflict("device is revoked"));
            }
            if device.assistant_id != change.assistant_id {
                device.assistant_id = change.assistant_id;
                device.updated_at_ms = change.changed_at_ms;
            }
            Ok(device.clone())
        })
    }

    pub(super) fn set_pc_output_hosting(
        &self,
        change: PcOutputHostingChange,
    ) -> StoreFuture<'_, bool> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let target = change
                .device_id
                .as_ref()
                .map(|device_id| {
                    state
                        .devices
                        .get(device_id)
                        .filter(|device| device.lifecycle == DeviceLifecycle::Paired)
                        .cloned()
                        .ok_or_else(|| conflict("hosting device is not paired"))
                })
                .transpose()?;
            let session = state
                .sessions
                .get_mut(&change.controller_session_id)
                .ok_or_else(|| conflict("controller session does not exist"))?;
            if session.assistant_id.is_some() || session.role != SessionRole::Controller {
                return Err(conflict("hosting target session is not controller"));
            }
            let next = target.map(|device| PcOutputHosting {
                device_id: device.device_id,
                device_name: device.display_name,
            });
            if session.pc_output_hosting == next {
                return Ok(false);
            }
            session.pc_output_hosting = next;
            Ok(true)
        })
    }

    pub(super) fn list_skill_name_states(&self) -> StoreFuture<'_, Vec<SkillNameState>> {
        Box::pin(async move { Ok(self.lock()?.skill_name_states.values().cloned().collect()) })
    }

    pub(super) fn set_skill_enabled(
        &self,
        change: SkillNameStateChange,
    ) -> StoreFuture<'_, SkillNameState> {
        Box::pin(async move {
            let state = SkillNameState {
                name: change.name,
                enabled: change.enabled,
                updated_at_ms: change.updated_at_ms,
            };
            self.lock()?
                .skill_name_states
                .insert(state.name.clone(), state.clone());
            Ok(state)
        })
    }

    pub(super) fn load_memory_context(&self) -> StoreFuture<'_, MemoryContextSnapshot> {
        Box::pin(async move {
            let state = self.lock()?;
            Ok(MemoryContextSnapshot {
                persona: state.persona.clone(),
                pinned_collection_revision: state.pinned_collection_revision,
                pinned_memories: state.pinned_memories.values().cloned().collect(),
                assistant_memories: Vec::new(),
                contact_memories: Vec::new(),
                reception: false,
            })
        })
    }

    pub(super) fn get_persona(&self) -> StoreFuture<'_, PersonaSnapshot> {
        Box::pin(async move { Ok(self.lock()?.persona.clone()) })
    }

    pub(super) fn set_persona(
        &self,
        mutation: PersonaMutation,
    ) -> StoreFuture<'_, PersonaSnapshot> {
        Box::pin(async move {
            let mut state = self.lock()?;
            if state.persona.revision != mutation.expected_revision {
                return Err(conflict("persona revision changed"));
            }
            let next_revision = mutation
                .expected_revision
                .checked_add(1)
                .ok_or_else(|| conflict("persona revision exhausted"))?;
            state.persona = PersonaSnapshot {
                enabled: mutation.enabled,
                content: mutation.content,
                revision: next_revision,
                updated_at_ms: mutation.updated_at_ms,
            };
            Ok(state.persona.clone())
        })
    }

    pub(super) fn list_permission_grants(
        &self,
        include_exhausted: bool,
    ) -> StoreFuture<'_, Vec<crate::StoredPermissionGrant>> {
        Box::pin(async move {
            let state = self.lock()?;
            let mut grants = state
                .permission_grants
                .values()
                .filter(|grant| include_exhausted || grant.remaining_uses > 0)
                .cloned()
                .collect::<Vec<_>>();
            grants.sort_by(|left, right| {
                left.created_at_ms
                    .cmp(&right.created_at_ms)
                    .then_with(|| left.grant_id.cmp(&right.grant_id))
            });
            Ok(grants)
        })
    }

    pub(super) fn create_permission_grant(
        &self,
        grant: crate::StoredPermissionGrant,
    ) -> StoreFuture<'_, crate::StoredPermissionGrant> {
        Box::pin(async move {
            let mut state = self.lock()?;
            if state.permission_grants.contains_key(&grant.grant_id) {
                return Err(conflict("permission grant already exists"));
            }
            state
                .permission_grants
                .insert(grant.grant_id.clone(), grant.clone());
            Ok(grant)
        })
    }

    pub(super) fn consume_permission_grant(
        &self,
        grant_id: &str,
        consumed_at_ms: i64,
    ) -> StoreFuture<'_, Option<crate::StoredPermissionGrant>> {
        let grant_id = grant_id.to_owned();
        Box::pin(async move {
            let mut state = self.lock()?;
            let Some(grant) = state.permission_grants.get_mut(&grant_id) else {
                return Ok(None);
            };
            if grant.remaining_uses == 0
                || grant.expires_at_ms.is_some_and(|exp| exp <= consumed_at_ms)
            {
                return Ok(None);
            }
            grant.remaining_uses -= 1;
            if grant.remaining_uses == 0 {
                grant.consumed_at_ms = Some(consumed_at_ms);
            }
            Ok(Some(grant.clone()))
        })
    }

    pub(super) fn revoke_permission_grant(&self, grant_id: &str) -> StoreFuture<'_, bool> {
        let grant_id = grant_id.to_owned();
        Box::pin(async move {
            let mut state = self.lock()?;
            Ok(state.permission_grants.remove(&grant_id).is_some())
        })
    }

    pub(super) fn load_pinned_collection(
        &self,
        scope: crate::PinnedMemoryScope,
    ) -> StoreFuture<'_, crate::PinnedMemoryCollection> {
        Box::pin(async move {
            let state = self.lock()?;
            let (revision, memories) = match &scope {
                crate::PinnedMemoryScope::Global => {
                    (state.pinned_collection_revision, &state.pinned_memories)
                }
                crate::PinnedMemoryScope::Assistant(id) => {
                    if !state.assistants.contains_key(id) {
                        return Err(StoreError::new(
                            StoreErrorKind::InvalidInput,
                            "assistant does not exist",
                        ));
                    }
                    match state.assistant_memories.get(id) {
                        Some((revision, memories)) => (*revision, memories),
                        None => return Ok(crate::PinnedMemoryCollection::default()),
                    }
                }
                crate::PinnedMemoryScope::Contact {
                    assistant_id,
                    contact_id,
                } => {
                    if !contact_in_scope(&state, assistant_id, contact_id) {
                        return Err(StoreError::new(
                            StoreErrorKind::InvalidInput,
                            "assistant contact does not exist",
                        ));
                    }
                    match state.contact_memories.get(contact_id) {
                        Some((revision, memories)) => (*revision, memories),
                        None => return Ok(crate::PinnedMemoryCollection::default()),
                    }
                }
            };
            Ok(crate::PinnedMemoryCollection {
                revision,
                memories: memories.values().cloned().collect(),
            })
        })
    }

    pub(super) fn mutate_pinned_memory(
        &self,
        scope: crate::PinnedMemoryScope,
        mutation: PinnedMemoryMutation,
    ) -> StoreFuture<'_, PinnedMemoryMutationResult> {
        Box::pin(async move {
            let mut guard = self.lock()?;
            let state = &mut *guard;
            let (revision, memories) = scope_collection_mut(state, scope)?;
            let memory = apply_memory_mutation(*revision, memories, mutation)?;
            *revision = revision
                .checked_add(1)
                .ok_or_else(|| conflict("pinned memory collection revision exhausted"))?;
            Ok(PinnedMemoryMutationResult {
                memory,
                collection_revision: *revision,
            })
        })
    }
}

impl VolatileRuntimeStore {
    pub(super) fn clear_pinned_memories(
        &self,
        scope: crate::PinnedMemoryScope,
    ) -> StoreFuture<'_, crate::PinnedMemoryCollection> {
        Box::pin(async move {
            let mut guard = self.lock()?;
            let state = &mut *guard;
            let (revision, memories) = scope_collection_mut(state, scope)?;
            memories.clear();
            *revision = revision
                .checked_add(1)
                .ok_or_else(|| conflict("pinned memory collection revision exhausted"))?;
            Ok(crate::PinnedMemoryCollection {
                revision: *revision,
                memories: Vec::new(),
            })
        })
    }

    pub(super) fn submit_memory_request(
        &self,
        request: crate::StoredMemoryRequest,
    ) -> StoreFuture<'_, crate::MemoryRequestSubmission> {
        Box::pin(async move {
            let mut state = self.lock()?;
            if !contact_in_scope(&state, &request.assistant_id, &request.contact_id) {
                return Err(StoreError::new(
                    StoreErrorKind::InvalidInput,
                    "assistant contact does not exist",
                ));
            }
            if let Some(existing) = state
                .memory_requests
                .values()
                .find(|existing| existing.same_change(&request))
            {
                return Ok(crate::MemoryRequestSubmission::Existing(existing.clone()));
            }
            let pending = state
                .memory_requests
                .values()
                .filter(|existing| existing.contact_id == request.contact_id)
                .count();
            if pending >= crate::MAX_PENDING_MEMORY_REQUESTS_PER_CONTACT {
                return Ok(crate::MemoryRequestSubmission::LimitReached);
            }
            state
                .memory_requests
                .insert(request.request_id.clone(), request.clone());
            Ok(crate::MemoryRequestSubmission::Created(request))
        })
    }

    pub(super) fn list_memory_requests(
        &self,
        assistant_id: assistant_protocol::AssistantId,
    ) -> StoreFuture<'_, Vec<crate::StoredMemoryRequest>> {
        Box::pin(async move {
            let state = self.lock()?;
            let mut requests: Vec<_> = state
                .memory_requests
                .values()
                .filter(|request| request.assistant_id == assistant_id)
                .cloned()
                .collect();
            requests.sort_by(|a, b| {
                (a.created_at_ms, &a.request_id).cmp(&(b.created_at_ms, &b.request_id))
            });
            Ok(requests)
        })
    }

    pub(super) fn resolve_memory_request(
        &self,
        assistant_id: assistant_protocol::AssistantId,
        request_id: String,
        resolution: crate::MemoryRequestResolution,
    ) -> StoreFuture<'_, Option<PinnedMemoryMutationResult>> {
        Box::pin(async move {
            let mut guard = self.lock()?;
            let state = &mut *guard;
            if !state
                .memory_requests
                .get(&request_id)
                .is_some_and(|request| request.assistant_id == assistant_id)
            {
                return Err(StoreError::new(
                    StoreErrorKind::InvalidInput,
                    "memory request does not exist",
                ));
            }
            let result = match resolution {
                crate::MemoryRequestResolution::Reject => None,
                crate::MemoryRequestResolution::Apply(mutation) => {
                    let (revision, memories) = scope_collection_mut(
                        state,
                        crate::PinnedMemoryScope::Assistant(assistant_id),
                    )?;
                    let memory = apply_memory_mutation(*revision, memories, mutation)?;
                    *revision = revision
                        .checked_add(1)
                        .ok_or_else(|| conflict("pinned memory collection revision exhausted"))?;
                    Some(PinnedMemoryMutationResult {
                        memory,
                        collection_revision: *revision,
                    })
                }
            };
            state.memory_requests.remove(&request_id);
            Ok(result)
        })
    }
}

/// 可写范围的集合；助理或联系人不存在时按 InvalidInput 拒绝。
fn scope_collection_mut(
    state: &mut State,
    scope: crate::PinnedMemoryScope,
) -> Result<(&mut u64, &mut BTreeMap<String, StoredPinnedMemory>), StoreError> {
    match scope {
        crate::PinnedMemoryScope::Global => Ok((
            &mut state.pinned_collection_revision,
            &mut state.pinned_memories,
        )),
        crate::PinnedMemoryScope::Assistant(id) => {
            if !state.assistants.get(&id).is_some_and(|(a, _)| !a.deleting) {
                return Err(StoreError::new(
                    StoreErrorKind::InvalidInput,
                    "assistant does not exist",
                ));
            }
            let (revision, memories) = state.assistant_memories.entry(id).or_default();
            Ok((revision, memories))
        }
        crate::PinnedMemoryScope::Contact {
            assistant_id,
            contact_id,
        } => {
            if !contact_in_scope(state, &assistant_id, &contact_id) {
                return Err(StoreError::new(
                    StoreErrorKind::InvalidInput,
                    "assistant contact does not exist",
                ));
            }
            let (revision, memories) = state.contact_memories.entry(contact_id).or_default();
            Ok((revision, memories))
        }
    }
}

/// 联系人属于该助理，且助理未在删除中。
fn contact_in_scope(
    state: &State,
    assistant_id: &assistant_protocol::AssistantId,
    contact_id: &assistant_protocol::AssistantContactId,
) -> bool {
    state
        .contacts
        .get(contact_id)
        .is_some_and(|contact| &contact.assistant_id == assistant_id)
        && state
            .assistants
            .get(assistant_id)
            .is_some_and(|(assistant, _)| !assistant.deleting)
}

/// 在一个范围的集合上执行 CAS 变更；集合修订由调用方递增。
fn apply_memory_mutation(
    collection_revision: u64,
    memories: &mut BTreeMap<String, StoredPinnedMemory>,
    mutation: PinnedMemoryMutation,
) -> Result<Option<StoredPinnedMemory>, StoreError> {
    match mutation {
        PinnedMemoryMutation::Create {
            entry,
            created_by,
            expected_collection_revision,
            changed_at_ms,
        } => {
            if collection_revision != expected_collection_revision {
                return Err(conflict("pinned memory collection revision changed"));
            }
            if memories.contains_key(entry.id.as_str()) {
                return Err(conflict("pinned memory already exists"));
            }
            let stored = StoredPinnedMemory {
                entry,
                created_by,
                created_at_ms: changed_at_ms,
                updated_at_ms: changed_at_ms,
                revision: 1,
            };
            memories.insert(stored.entry.id.as_str().to_owned(), stored.clone());
            Ok(Some(stored))
        }
        PinnedMemoryMutation::Replace {
            entry,
            expected_revision,
            changed_at_ms,
        } => {
            let existing = memories
                .get_mut(entry.id.as_str())
                .ok_or_else(|| conflict("pinned memory does not exist"))?;
            if existing.revision != expected_revision {
                return Err(conflict("pinned memory revision changed"));
            }
            let next_revision = existing
                .revision
                .checked_add(1)
                .ok_or_else(|| conflict("pinned memory revision exhausted"))?;
            existing.entry = entry;
            existing.updated_at_ms = changed_at_ms;
            existing.revision = next_revision;
            Ok(Some(existing.clone()))
        }
        PinnedMemoryMutation::Delete {
            id,
            expected_revision,
            changed_at_ms: _,
        } => {
            let existing = memories
                .get(id.as_str())
                .ok_or_else(|| conflict("pinned memory does not exist"))?;
            if existing.revision != expected_revision {
                return Err(conflict("pinned memory revision changed"));
            }
            memories.remove(id.as_str());
            Ok(None)
        }
    }
}

fn session_rows(
    state: &State,
    query: crate::SessionSummaryQuery,
) -> Result<Vec<assistant_protocol::SessionSummary>, StoreError> {
    let mut rows = Vec::new();
    for stored in state.sessions.values() {
        if stored.assistant_id != query.assistant_id || stored.contact_id != query.contact_id {
            continue;
        }
        if query
            .session_id
            .as_ref()
            .is_some_and(|id| id != &stored.session_id)
        {
            continue;
        }
        let mut row = crate::session::SessionController::new(stored.clone())
            .summary()
            .map_err(|_| conflict("session summary unavailable"))?;
        if query
            .query
            .as_ref()
            .is_some_and(|q| !row.title.to_lowercase().contains(&q.to_lowercase()))
        {
            continue;
        }
        if let Some(group) = &query.group {
            let workspace = match group {
                assistant_protocol::SessionGroup::Workspace { workspace_id } => Some(workspace_id),
                assistant_protocol::SessionGroup::Unbound => None,
            };
            if row.workspace_id.as_ref() != workspace
                || row.role != assistant_protocol::SessionRoleSnapshot::Standard
            {
                continue;
            }
        }
        if (query.group.is_some() || query.pinned_only)
            && row.workspace_id.as_ref().is_some_and(|id| {
                state
                    .workspaces
                    .get(id)
                    .is_none_or(|w| w.lifecycle != StoredWorkspaceLifecycle::Active)
            })
        {
            continue;
        }
        if query.pinned_only
            && (!row.is_pinned
                || row.role != assistant_protocol::SessionRoleSnapshot::Standard
                || row.lifecycle != assistant_protocol::SessionLifecycle::Active)
        {
            continue;
        }
        if query.role.is_some_and(|role| role != row.role) {
            continue;
        }
        if crate::runtime::schedule::is_scheduled_session(&row.session_id) {
            continue;
        }
        if !match query.filter {
            assistant_protocol::SessionListFilter::All => true,
            assistant_protocol::SessionListFilter::Active => {
                row.lifecycle == assistant_protocol::SessionLifecycle::Active
            }
            assistant_protocol::SessionListFilter::Archived => {
                row.lifecycle == assistant_protocol::SessionLifecycle::Archived
            }
        } {
            continue;
        }
        row.queued_input_count = state
            .inputs
            .values()
            .filter(|i| {
                i.session_id == row.session_id
                    && i.state == StoredInputState::Queued
                    && (query.assistant_id.is_some()
                        || (i.origin == InputOrigin::User && i.goal_binding.is_none()))
            })
            .count() as u64;
        row.resume_required = row.queued_input_count > 0
            || state.session_commands.values().any(|c| {
                c.session_id == row.session_id
                    && c.state == super::StoredSessionCommandState::Queued
            });
        rows.push(row);
    }
    rows.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    let order = if query.pinned_only {
        Some(state.sidebar.pins.as_slice())
    } else {
        query.group.as_ref().and_then(|g| {
            let key = match g {
                assistant_protocol::SessionGroup::Workspace { workspace_id } => {
                    Some(workspace_id.clone())
                }
                assistant_protocol::SessionGroup::Unbound => None,
            };
            state.sidebar.sessions.get(&key).map(Vec::as_slice)
        })
    };
    if let Some(order) = order {
        let positions: BTreeMap<_, _> = order.iter().enumerate().map(|(i, id)| (id, i)).collect();
        rows.sort_by_key(|row| positions.get(&row.session_id).map(|i| i + 1).unwrap_or(0));
    }
    Ok(rows
        .into_iter()
        .skip(query.offset as usize)
        .take(query.limit.max(1) as usize)
        .collect())
}

fn workspace_page(
    state: &State,
    request: assistant_protocol::ListWorkspacesRequest,
) -> crate::WorkspacePage {
    let removed = request.lifecycle == Some(assistant_protocol::WorkspaceLifecycle::Removed);
    let mut workspaces: Vec<_> = state
        .workspaces
        .values()
        .filter(|w| (w.lifecycle == StoredWorkspaceLifecycle::Removed) == removed)
        .cloned()
        .collect();
    workspaces.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| a.workspace_id.cmp(&b.workspace_id))
    });
    let positions: BTreeMap<_, _> = state
        .sidebar
        .workspaces
        .iter()
        .enumerate()
        .map(|(i, id)| (id, i))
        .collect();
    workspaces.sort_by_key(|row| positions.get(&row.workspace_id).map(|i| i + 1).unwrap_or(0));
    let mut workspaces: Vec<_> = workspaces
        .into_iter()
        .skip(request.offset as usize)
        .collect();
    let limit = request.limit.map(|n| n.clamp(1, u32::MAX - 1));
    let has_more = limit.is_some_and(|n| workspaces.len() > n as usize);
    if let Some(n) = limit {
        workspaces.truncate(n as usize);
    }
    crate::WorkspacePage {
        workspaces,
        has_more,
    }
}
