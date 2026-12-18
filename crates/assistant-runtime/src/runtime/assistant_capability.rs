//! 父 Run 编译时取一份助理设置，子任务、私聊发布和工具网关共用同一执行边界。
use super::assistant::lookup_assistant;
use crate::{
    AssistantLookup, RuntimeError, RuntimeResult, RuntimeStore, SessionRole,
    session::SessionController,
};
use agent_tools::ToolSetSnapshot;
use assistant_protocol::{
    AssistantCapabilities, AssistantContactId, AssistantId, AssistantReceptionMode,
};

#[derive(Debug, PartialEq)]
pub(super) struct ExecutionSettings {
    pub(super) model: Option<assistant_protocol::ModelSelection>,
    pub(super) capabilities: AssistantCapabilities,
    /// 主人为该模型选择的思考强度，尚未按模型能力收窄。
    pub(super) reasoning_effort: Option<assistant_protocol::ReasoningEffortKey>,
    pub(super) reception_mode: Option<AssistantReceptionMode>,
}

/// 仅答复与委托办理的接待聊天（及仅答复下的工作会话）的有效能力：全部禁止、三项白名单为空。
pub(super) fn restricted_reception_capabilities() -> AssistantCapabilities {
    AssistantCapabilities {
        deny_shell: true,
        deny_file_access: true,
        ..Default::default()
    }
}

/// 自行办理接待会话（及其工作会话）的有效能力：助理能力与接待权限取交集。
pub(super) fn intersect_capabilities(
    assistant: &AssistantCapabilities,
    reception: &AssistantCapabilities,
) -> AssistantCapabilities {
    AssistantCapabilities {
        deny_shell: assistant.deny_shell || reception.deny_shell,
        deny_file_access: assistant.deny_file_access || reception.deny_file_access,
        mcp_allowlist: intersect_names(&assistant.mcp_allowlist, &reception.mcp_allowlist),
        skill_allowlist: intersect_names(&assistant.skill_allowlist, &reception.skill_allowlist),
        plugin_allowlist: intersect_names(&assistant.plugin_allowlist, &reception.plugin_allowlist),
    }
}

fn intersect_names(assistant: &[String], reception: &[String]) -> Vec<String> {
    assistant
        .iter()
        .filter(|name| reception.contains(name))
        .cloned()
        .collect()
}

/// 读取会话当前适用的助理设置；协作模式的会话没有。
pub(super) async fn for_session(
    store: &dyn RuntimeStore,
    session: &SessionController,
) -> RuntimeResult<Option<ExecutionSettings>> {
    if let Some(capabilities) = session
        .scheduled
        .as_ref()
        .and_then(|scheduled| scheduled.capabilities_override.as_ref())
    {
        let (model, reasoning_effort) = match session.assistant_id.as_ref() {
            Some(id) => {
                let assistant = lookup_assistant(store, AssistantLookup::Id(id.clone()))
                    .await?
                    .ok_or(RuntimeError::AssistantNotFound)?;
                let settings = assistant.item.assistant;
                match settings.work_model_selection {
                    Some(model) => (Some(model), settings.work_reasoning_effort),
                    None => (settings.model_selection, settings.reasoning_effort),
                }
            }
            None => (None, None),
        };
        return Ok(Some(ExecutionSettings {
            model,
            reasoning_effort,
            capabilities: capabilities.clone(),
            reception_mode: None,
        }));
    }
    load(
        store,
        session.assistant_id.as_ref(),
        session.contact_id.as_ref(),
        session.role()?,
    )
    .await
}

pub(super) async fn load(
    store: &dyn RuntimeStore,
    id: Option<&AssistantId>,
    contact_id: Option<&AssistantContactId>,
    role: SessionRole,
) -> RuntimeResult<Option<ExecutionSettings>> {
    let Some(id) = id else { return Ok(None) };
    let assistant = lookup_assistant(store, AssistantLookup::Id(id.clone()))
        .await?
        .ok_or(RuntimeError::AssistantNotFound)?;
    let settings = assistant.item.assistant;
    // 工作会话和助理的定时任务使用工作模型，聊天使用聊天模型。
    let (model, reasoning_effort) = match settings.work_model_selection {
        Some(model) if role != SessionRole::Controller => {
            (Some(model), settings.work_reasoning_effort)
        }
        _ => (settings.model_selection, settings.reasoning_effort),
    };
    let Some(contact_id) = contact_id else {
        return Ok(Some(ExecutionSettings {
            model,
            reasoning_effort,
            capabilities: settings.capabilities,
            reception_mode: None,
        }));
    };
    let contact = store
        .assistant_contacts(id.clone())
        .await
        .map_err(|source| RuntimeError::from_store("load assistant contacts", source))?
        .into_iter()
        .find(|item| &item.contact_id == contact_id);
    let reception = if let Some(contact) = contact {
        store
            .assistant_channels()
            .await
            .map_err(|source| RuntimeError::from_store("load assistant channels", source))?
            .into_iter()
            .find(|channel| channel.channel_id == contact.channel_id)
            .map(|channel| contact.reception(&channel).clone())
    } else {
        None
    };
    let (reception_mode, capabilities) = match reception {
        Some(reception) if reception.mode == AssistantReceptionMode::SelfService => (
            AssistantReceptionMode::SelfService,
            intersect_capabilities(&settings.capabilities, &reception.permissions),
        ),
        // 委托办理时为同事做的后台工作按助理自身设置执行；接待聊天本身仍全部禁止。
        Some(reception)
            if reception.mode == AssistantReceptionMode::Delegate
                && role != SessionRole::Controller =>
        {
            (AssistantReceptionMode::Delegate, settings.capabilities)
        }
        Some(reception) => (reception.mode, restricted_reception_capabilities()),
        None => (
            AssistantReceptionMode::ReplyOnly,
            restricted_reception_capabilities(),
        ),
    };
    Ok(Some(ExecutionSettings {
        model,
        reasoning_effort,
        capabilities,
        reception_mode: Some(reception_mode),
    }))
}

/// 联系人会话（接待会话及其工作会话）一律移除访问主人全局记忆、全局对话检索与反馈的工具。
pub(super) fn strip_contact_unsafe_tools(mut tools: ToolSetSnapshot) -> ToolSetSnapshot {
    for name in [
        "list_pinned_memories",
        "pin_memory",
        "update_pinned_memory",
        "unpin_memory",
        "recall_memory",
        "submit_feedback",
    ] {
        tools = tools.without_tool(name);
    }
    tools
}

/// 有分身记忆的接待会话：记忆工具绑定本联系人范围，仍移除历史召回与反馈。
pub(super) fn strip_contact_recall(mut tools: ToolSetSnapshot) -> ToolSetSnapshot {
    for name in ["recall_memory", "submit_feedback"] {
        tools = tools.without_tool(name);
    }
    tools
}

/// 助理的工作会话只读全局记忆：保留列出，移除写入工具。需要记住的事由工作汇报带回助理。
pub(super) fn strip_memory_writes(mut tools: ToolSetSnapshot) -> ToolSetSnapshot {
    for name in ["pin_memory", "update_pinned_memory", "unpin_memory"] {
        tools = tools.without_tool(name);
    }
    tools
}

/// 先裁剪公共基础工具，再分别装配父 Run 与 child 可用的附加工具。
pub(super) fn filter(
    mut tools: ToolSetSnapshot,
    settings: &AssistantCapabilities,
) -> ToolSetSnapshot {
    if settings.deny_shell {
        for name in [
            "shell",
            "list_background_runs",
            "read_background_output",
            "stop_background_run",
        ] {
            tools = tools.without_tool(name);
        }
    }
    if settings.deny_file_access {
        for name in [
            "list_directory",
            "find_files",
            "search_content",
            "write_file",
            "edit_file",
            "delete_file",
        ] {
            tools = tools.without_tool(name);
        }
    }
    tools.without_tool("ask_user")
}

/// 设置随 Run 冻结，附件登记随来信更新。只有本 Session 的有效视图能定位 Blob。
pub(super) struct AttachmentReads {
    pub(super) session: assistant_protocol::SessionId,
    pub(super) directory: std::path::PathBuf,
    pub(super) attachments: std::sync::Arc<
        std::sync::RwLock<
            std::collections::BTreeMap<assistant_protocol::AttachmentId, crate::StoredAttachment>,
        >,
    >,
    pub(super) factory: std::sync::Arc<dyn crate::RunToolFactory>,
}

impl agent_tools::FileReadSource for AttachmentReads {
    fn source(&self, logical: &agent_tools::AbsolutePath) -> Option<agent_tools::AbsolutePath> {
        let relative = logical.as_path().strip_prefix(&self.directory).ok()?;
        let id = assistant_protocol::AttachmentId::new(relative.iter().next()?.to_str()?).ok()?;
        let registry = self.attachments.read().ok()?;
        let item = registry.get(&id)?;
        if item.session_id != self.session
            || item.state != crate::StoredAttachmentState::Ready
            || std::path::Path::new(&item.agent_readable_path) != logical.as_path()
            || crate::attachment_stable_view_path(&self.directory, &id, &item.original_name)
                != logical.as_path()
        {
            return None;
        }
        self.factory.attachment_read_source(item)
    }
}

impl super::AssistantRuntime {
    /// v0.35.0 升级后的一次性能力补全。
    ///
    /// v0.34.0 的助理只限制 MCP，Skill 与插件卡片不受限。迁移已把原 MCP 引用换算为独立 MCP 与
    /// 插件白名单；这里再把当前已安装的独立 Skill 与“不含 MCP 的插件”补入，避免升级悄悄收紧。
    /// 补全写入与标记移除在同一事务；扫描不完整时不补全，下次启动重试。
    ///
    /// # Errors
    /// 读取标记、扫描目录或写入失败时返回错误；已补全的助理不会回滚。
    pub async fn complete_capability_backfill(&self) -> RuntimeResult<u32> {
        let pending = self
            .store
            .pending_capability_backfills()
            .await
            .map_err(|e| RuntimeError::from_store("read capability backfill", e))?;
        if pending.is_empty() {
            return Ok(0);
        }
        let catalog = super::skills::prepare_catalog(
            self.store.as_ref(),
            self.skill_package_source.as_ref(),
            self.plugin.as_ref(),
            Vec::new(),
        )
        .await?;
        if !matches!(
            catalog.status,
            crate::SkillCatalogStatus::Ready | crate::SkillCatalogStatus::Empty
        ) {
            return Err(RuntimeError::InternalStateUnavailable {
                component: "skill catalog for capability backfill",
            });
        }
        let skills: Vec<String> = catalog
            .definitions
            .iter()
            .filter(|definition| definition.plugin_name.is_none())
            .map(|definition| definition.name.as_str().to_owned())
            .collect();
        let plugins: Vec<String> = self
            .plugin
            .list()
            .await?
            .plugins
            .into_iter()
            .filter(|plugin| plugin.mcp.is_empty())
            .map(|plugin| plugin.name)
            .collect();
        let mut completed = 0;
        for id in pending {
            let capabilities =
                match lookup_assistant(self.store.as_ref(), crate::AssistantLookup::Id(id.clone()))
                    .await
                {
                    Ok(Some(row)) => {
                        let mut capabilities = row.item.assistant.capabilities;
                        extend_unique(&mut capabilities.skill_allowlist, &skills);
                        extend_unique(&mut capabilities.plugin_allowlist, &plugins);
                        Some(capabilities)
                    }
                    Ok(None) | Err(RuntimeError::AssistantDeleting) => None,
                    Err(error) => return Err(error),
                };
            let changed = capabilities.is_some();
            self.store
                .finish_capability_backfill(id.clone(), capabilities)
                .await
                .map_err(|e| RuntimeError::from_store("finish capability backfill", e))?;
            if changed {
                completed += 1;
                self.publish(assistant_protocol::RuntimeEvent::AssistantChanged {
                    assistant_id: id,
                });
            }
        }
        Ok(completed)
    }
}

fn extend_unique(target: &mut Vec<String>, names: &[String]) {
    for name in names {
        if !target.contains(name) {
            target.push(name.clone());
        }
    }
}
