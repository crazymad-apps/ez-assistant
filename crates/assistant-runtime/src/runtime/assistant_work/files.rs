//! 跨会话附件交接与本轮交付文件投影。
use super::*;

/// Store 返回的是目标会话内去重后的附件，文件视图和模型输入均使用这一权威 ID。
pub(in crate::runtime) async fn import_files(
    runtime: &AssistantRuntime,
    source: &SessionId,
    target: &SessionId,
    key: &IdempotencyKey,
    sources: Vec<crate::ChatFileSource>,
) -> RuntimeResult<Vec<agent_types::FileReference>> {
    if sources.is_empty() {
        return Ok(Vec::new());
    }
    let files = sources
        .into_iter()
        .enumerate()
        .map(|(index, file)| {
            let id =
                assistant_protocol::AttachmentId::new(format!("handoff_{}_{index}", key.as_str()))
                    .map_err(|_| RuntimeError::InvalidRequest {
                        reason: "invalid attachment receipt",
                    })?;
            Ok((id, file))
        })
        .collect::<RuntimeResult<_>>()?;
    let imported = runtime
        .store
        .import_session_files(crate::ImportSessionFiles {
            source_session_id: source.clone(),
            session_id: target.clone(),
            files,
            created_at_ms: super::super::now_ms()?,
        })
        .await
        .map_err(|e| RuntimeError::from_store("import work session files", e))?;
    let mut registry =
        runtime
            .attachments
            .write()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "attachment registry",
            })?;
    Ok(imported
        .into_iter()
        .map(|item| {
            let file = agent_types::FileReference {
                original_name: item.original_name.clone(),
                readable_path: item.agent_readable_path.clone(),
            };
            registry.insert(item.attachment_id.clone(), item);
            file
        })
        .collect())
}

/// 源会话持有结算锁。读取本 Run 已可靠声明且仍有效的文件，单个文件失败保留文字汇报。
pub(in crate::runtime) async fn report_files(
    runtime: &AssistantRuntime,
    source: &SessionController,
    draft: &mut super::super::controller::ProxyReportDraft,
) -> RuntimeResult<()> {
    let (artifacts, resources) = {
        let state = source.lock_state()?;
        // 交付正文与文件都来自交付投影；最终回复只留在工作会话里。
        draft.deliveries = state
            .journal
            .as_ref()
            .into_iter()
            .flat_map(|j| j.artifacts().deliveries(&draft.source_run_id))
            .map(str::to_owned)
            .collect();
        let artifacts = state
            .journal
            .as_ref()
            .into_iter()
            .flat_map(|j| j.artifacts().entries())
            // 已随立即交付送出的文件不在结算时重复导入。
            .filter(|a| {
                a.source_run_id == draft.source_run_id
                    && !state
                        .journal
                        .as_ref()
                        .is_some_and(|j| j.artifacts().sent_delivery(&draft.source_run_id))
            })
            .cloned()
            .collect::<Vec<_>>();
        (
            artifacts,
            state
                .active_run
                .as_ref()
                .and_then(|r| r.report_files.clone()),
        )
    };
    let receipt =
        super::super::controller::proxy_report_idempotency_key(source.id(), &draft.source_run_id)?;
    for (index, a) in artifacts.into_iter().enumerate() {
        let result = async {
            let original_name = std::path::Path::new(&a.locator.relative_path)
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("invalid file name")?
                .to_owned();
            let file = match resources.as_ref() {
                Some(resources) => resources.open_for_publish(&a.locator).await.ok(),
                None => None,
            };
            let selected = match file {
                Some(file) => crate::ChatFileSource::Opened {
                    original_name,
                    file,
                },
                None => crate::ChatFileSource::ImportReceiptOnly,
            };
            let key = IdempotencyKey::new(format!("{}_{index}", receipt.as_str()))
                .map_err(|_| "invalid receipt")?;
            import_files(
                runtime,
                source.id(),
                &draft.controller_session_id,
                &key,
                vec![selected],
            )
            .await
            .map_err(|_| "file cannot be read or imported")
        }
        .await;
        match result {
            Ok(files) => draft.files.extend(files),
            Err(reason) => draft.file_errors.push(format!("{} ({reason})", a.title)),
        }
    }
    Ok(())
}

/// 交付工具调用时立即把正文和文件送给所属主控或接待会话，不等源 Run 结算。
///
/// 委托办理开启关卡二时与结算汇报一样先登记待主人确认。同一调用重试按回执去重。
impl AssistantRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn deliver_work_now(
        self: &Arc<Self>,
        source_id: &SessionId,
        run_id: &RunId,
        call: &ToolCallId,
        chain: Option<InputId>,
        message: String,
        files: Vec<assistant_protocol::SessionResourceLocator>,
        resources: Option<&Arc<dyn crate::ArtifactFiles>>,
    ) -> RuntimeResult<()> {
        let source = self
            .session_loader
            .cached(source_id)?
            .ok_or(RuntimeError::ControllerUnavailable)?;
        let controller = self.controller_tool_coordinator();
        let target_id = controller
            .work_report_target(&source)
            .await?
            .ok_or(RuntimeError::ControllerUnavailable)?;
        let (title, goal_id, reply_route) = {
            let state = source.lock_state()?;
            let input = state
                .runs
                .get(run_id)
                .and_then(|run| state.inputs.get(run.input_id()))
                .ok_or(RuntimeError::InternalStateUnavailable {
                    component: "work delivery source input",
                })?;
            (
                state.title.clone(),
                input
                    .stored
                    .goal_binding
                    .as_ref()
                    .map(|binding| binding.goal_id.clone()),
                super::super::controller::reply_route_for_input(&input.stored),
            )
        };
        let receipt =
            super::super::controller::work_delivery_idempotency_key(source_id, run_id, call)?;
        let mut draft = super::super::controller::ProxyReportDraft {
            owner: source.assistant_id.clone(),
            contact_id: source.contact_id.clone(),
            chain,
            files: Vec::new(),
            file_errors: Vec::new(),
            questions: Vec::new(),
            source_session_id: source_id.clone(),
            source_title: title,
            source_run_id: run_id.clone(),
            source_goal_id: goal_id,
            goal_summary: None,
            source_run_status: assistant_protocol::RunStatus::Running,
            controller_session_id: target_id.clone(),
            deliveries: vec![message],
            error: None,
            accepted_at_ms: super::super::now_ms()?,
            reply_route,
            immediate: Some(call.clone()),
        };
        for (index, locator) in files.into_iter().enumerate() {
            let result = async {
                let original_name = std::path::Path::new(&locator.relative_path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or("invalid file name")?
                    .to_owned();
                let file = match resources {
                    Some(resources) => resources.open_for_publish(&locator).await.ok(),
                    None => None,
                };
                let selected = match file {
                    Some(file) => crate::ChatFileSource::Opened {
                        original_name,
                        file,
                    },
                    None => crate::ChatFileSource::ImportReceiptOnly,
                };
                let key = IdempotencyKey::new(format!("{}_{index}", receipt.as_str()))
                    .map_err(|_| "invalid receipt")?;
                import_files(self, source_id, &target_id, &key, vec![selected])
                    .await
                    .map_err(|_| "file cannot be read or imported")
            }
            .await;
            match result {
                Ok(imported) => draft.files.extend(imported),
                Err(reason) => draft
                    .file_errors
                    .push(format!("{} ({reason})", locator.relative_path)),
            }
        }
        // 关卡二已登记待确认或助理正在删除时返回 None，不直接入队。
        let Some(mut input) = controller.prepare_proxy_report(draft).await? else {
            return Ok(());
        };
        let target = self.session_loader.prepare_scoped(&target_id, true).await?;
        let gate = target.mutation().await;
        target.ensure_active()?;
        target.ensure_healthy()?;
        if self
            .find_message_acceptance(&target, &receipt)
            .await?
            .is_none()
        {
            input.input_id = super::super::allocate_new_input(
                self.store.as_ref(),
                &target,
                &mut input.message.id,
            )
            .await?;
            input.agent_variant = target.lock_state()?.current_variant;
            let accepted = self
                .store
                .accept_input(input)
                .await
                .map_err(|e| RuntimeError::from_store("accept work delivery", e))?;
            if !accepted.is_duplicate() {
                let mut state = target.lock_state()?;
                super::super::input::projection::project_accepted_input(
                    &mut state, accepted, None,
                )?;
                state.resume_required = false;
            }
        }
        drop(gate);
        self.wake_queue(target)
    }
}
