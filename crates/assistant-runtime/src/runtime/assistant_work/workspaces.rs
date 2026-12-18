//! 助理主控查看与新建工作区（v0.37.2 F04）。工作区与协作模式共用；分身不装配这两个工具。
use super::{
    WorkController,
    tools::{facts, receipt, tool_error},
};
use crate::{RuntimeError, StoredWorkspace};
use agent_tools::{
    AbsolutePath, FileAuthorizationFacts, FileOperation, Tool, ToolContext, ToolError,
    ToolExecuteFuture, ToolResolution,
};
use agent_types::ToolName;
use assistant_protocol::{AssistantId, ListWorkspacesRequest, WorkspaceId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const LIST_LIMIT: u32 = 200;

#[derive(Serialize)]
pub(super) struct WorkspaceView {
    workspace_id: WorkspaceId,
    name: String,
    directory: String,
    created_by_you: bool,
}

#[derive(Serialize)]
pub(super) struct WorkspaceList {
    workspaces: Vec<WorkspaceView>,
    has_more: bool,
}

fn created_view(stored: StoredWorkspace, owner: &AssistantId) -> WorkspaceView {
    WorkspaceView {
        directory: stored.effective_working_directory().to_owned(),
        created_by_you: stored.created_by.as_ref() == Some(owner),
        workspace_id: stored.workspace_id,
        name: stored.label,
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ListInput {}

pub(super) struct List(pub(super) WorkController);

impl Tool for List {
    type Input = ListInput;
    type ResolvedInput = ListInput;
    type Output = WorkspaceList;
    fn name(&self) -> ToolName {
        ToolName::new("list_workspaces").expect("static tool name")
    }
    fn description(&self) -> String {
        "List the available workspaces (projects) with their ids, names and directories, including those your owner set up.".into()
    }
    fn resolve(&self, input: ListInput) -> Result<ToolResolution<ListInput>, ToolError> {
        facts(input)
    }
    fn execute<'a>(&'a self, _: ListInput, _: ToolContext) -> ToolExecuteFuture<'a, Self::Output> {
        Box::pin(async move {
            let runtime = self.0.runtime().map_err(tool_error)?;
            self.0.assistant(&runtime).await.map_err(tool_error)?;
            let page = runtime
                .list_workspaces(ListWorkspacesRequest {
                    limit: Some(LIST_LIMIT),
                    ..Default::default()
                })
                .await
                .map_err(tool_error)?;
            Ok(WorkspaceList {
                workspaces: page
                    .workspaces
                    .into_iter()
                    .map(|workspace| WorkspaceView {
                        created_by_you: workspace.created_by_assistant_id.as_ref()
                            == Some(&self.0.owner),
                        workspace_id: workspace.workspace_id,
                        name: workspace.label,
                        directory: workspace
                            .user_directory
                            .unwrap_or(workspace.agent_directory),
                    })
                    .collect(),
                has_more: page.has_more,
            })
        })
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateInput {
    /// Project name, 1 to 80 characters.
    name: String,
    /// Absolute path of an existing directory. Only when your owner named it; omit it to get a new managed directory.
    #[serde(default)]
    directory: Option<String>,
}

pub(super) struct Create {
    pub(super) controller: WorkController,
    /// 助理被禁止读写本机文件时，不能登记已有目录。
    pub(super) restricted: bool,
}

impl Tool for Create {
    type Input = CreateInput;
    type ResolvedInput = CreateInput;
    type Output = WorkspaceView;
    fn name(&self) -> ToolName {
        ToolName::new("create_workspace").expect("static tool name")
    }
    fn description(&self) -> String {
        "Create a workspace (project) for ongoing work whose files several work sessions share. Check list_workspaces first and reuse a fitting one. A directory that already belongs to a workspace returns that workspace unchanged. Your owner sees the workspace in their project list.".into()
    }
    fn resolve(&self, input: CreateInput) -> Result<ToolResolution<CreateInput>, ToolError> {
        let Some(directory) = &input.directory else {
            return facts(input);
        };
        if self.restricted {
            return Err(ToolError::invalid_input(
                "you may not access local files, so an existing directory cannot be used; omit directory",
            ));
        }
        let path = AbsolutePath::new(directory)
            .map_err(|_| ToolError::invalid_input("directory must be an absolute path"))?;
        let semantic = serde_json::to_value(&input)
            .map_err(|_| ToolError::invalid_input("invalid arguments"))?;
        Ok(ToolResolution::with_facts(
            input,
            FileAuthorizationFacts {
                operation: FileOperation::Read,
                path,
            },
            semantic,
        ))
    }
    fn execute<'a>(
        &'a self,
        input: CreateInput,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, WorkspaceView> {
        Box::pin(async move {
            let runtime = self.controller.runtime().map_err(tool_error)?;
            let _operation = runtime.operation_gate.read().await;
            runtime.ensure_running().map_err(tool_error)?;
            self.controller
                .assistant(&runtime)
                .await
                .map_err(tool_error)?;
            let key = receipt(&self.controller, &context, "create_workspace")?;
            let workspace_id = WorkspaceId::new(format!("w_{}", key.as_str()))
                .map_err(|_| ToolError::execution("invalid workspace identity"))?;
            let stored = runtime
                .register_assistant_workspace(
                    workspace_id,
                    self.controller.owner.clone(),
                    input.name,
                    input.directory,
                )
                .await
                .map_err(|error| match error {
                    RuntimeError::WorkspaceRemoved { .. } => ToolError::execution(
                        "your owner removed the workspace that uses this directory; ask them before using it again",
                    ),
                    RuntimeError::WorkspaceUnavailable { .. } => ToolError::execution(
                        "the directory does not exist or cannot be used",
                    ),
                    other => tool_error(other),
                })?;
            Ok(created_view(stored, &self.controller.owner))
        })
    }
}
