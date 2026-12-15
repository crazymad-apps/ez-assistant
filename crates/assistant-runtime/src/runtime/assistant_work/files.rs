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
            .filter(|a| a.source_run_id == draft.source_run_id)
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
