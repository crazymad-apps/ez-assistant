//! 父 Run 编译时取一份助理设置，子任务、私聊发布和工具网关共用同一执行边界。
use super::assistant::lookup_assistant;
use crate::{AssistantLookup, RuntimeError, RuntimeResult, RuntimeStore};
use agent_tools::ToolSetSnapshot;
use assistant_protocol::{AssistantCapabilities, AssistantId};

#[derive(PartialEq)]
pub(super) struct ExecutionSettings {
    pub(super) model: Option<assistant_protocol::ModelSelection>,
    pub(super) capabilities: AssistantCapabilities,
}

pub(super) async fn load(
    store: &dyn RuntimeStore,
    id: Option<&AssistantId>,
) -> RuntimeResult<Option<ExecutionSettings>> {
    let Some(id) = id else { return Ok(None) };
    let assistant = lookup_assistant(store, AssistantLookup::Id(id.clone()))
        .await?
        .ok_or(RuntimeError::AssistantNotFound)?;
    let settings = assistant.item.assistant;
    Ok(Some(ExecutionSettings {
        model: settings.model_selection,
        capabilities: settings.capabilities,
    }))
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
