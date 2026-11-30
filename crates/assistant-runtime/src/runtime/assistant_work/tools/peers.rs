//! 助理主控发现同事、发起请求和按原请求答复的工具。
use super::super::peers::{PeerProfile, PeerReceipt, PeerRequest};
use super::*;
use assistant_protocol::AssistantMessageId;

struct ListPeers(WorkController);
struct SendPeer {
    controller: WorkController,
    resources: Option<Arc<dyn crate::ArtifactFiles>>,
    restricted_files: bool,
    restricted_requests: bool,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    assistant_id: String,
    message: String,
    #[serde(default)]
    files: Vec<String>,
    reply_to: Option<String>,
}
impl Tool for ListPeers {
    type Input = ListInput;
    type ResolvedInput = ListInput;
    type Output = Vec<PeerProfile>;
    fn name(&self) -> ToolName {
        ToolName::new("list_assistants").expect("static tool name")
    }
    fn description(&self) -> String {
        "List the owner's other assistants, their equipped specialists and whether they can only reply.".into()
    }
    fn resolve(&self, input: ListInput) -> Result<ToolResolution<ListInput>, ToolError> {
        facts(input)
    }
    fn execute<'a>(&'a self, _: ListInput, _: ToolContext) -> ToolExecuteFuture<'a, Self::Output> {
        Box::pin(async move { self.0.peers().await.map_err(tool_error) })
    }
}
impl Tool for SendPeer {
    type Input = Input;
    type ResolvedInput = PeerRequest;
    type Output = PeerReceipt;
    fn name(&self) -> ToolName {
        ToolName::new("send_to_assistant").expect("static tool name")
    }
    fn description(&self) -> String {
        "Queue a private request for another assistant, or reply to an actual request from them using reply_to. Attach files by path. An accepted receipt confirms delivery only. Restricted assistants can only reply.".into()
    }
    fn resolve(&self, input: Input) -> Result<ToolResolution<PeerRequest>, ToolError> {
        if input.message.trim().is_empty() && input.files.is_empty() {
            return Err(ToolError::invalid_input("send text or files"));
        }
        let semantic = serde_json::to_value(&input)
            .map_err(|_| ToolError::invalid_input("invalid peer message"))?;
        let runtime = self.controller.runtime().map_err(tool_error)?;
        let (files, paths) = resolve_files(
            &self.controller.session,
            &runtime.attachments,
            self.resources.as_deref(),
            self.restricted_files,
            input.files,
        )?;
        let resolved = PeerRequest {
            to: AssistantId::new(input.assistant_id)
                .map_err(|_| ToolError::invalid_input("invalid assistant id"))?,
            message: input.message,
            files,
            reply_to: input
                .reply_to
                .map(AssistantMessageId::new)
                .transpose()
                .map_err(|_| ToolError::invalid_input("invalid reply id"))?,
        };
        Ok(if paths.is_empty() {
            ToolResolution::with_facts(resolved, ControllerAuthorizationFacts, semantic)
        } else {
            ToolResolution::with_facts(
                resolved,
                FileBatchAuthorizationFacts {
                    operation: FileOperation::Read,
                    paths,
                },
                semantic,
            )
        })
    }
    fn execute<'a>(
        &'a self,
        input: PeerRequest,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, Self::Output> {
        Box::pin(async move {
            self.controller
                .send_peer(
                    input,
                    receipt(&self.controller, &context, "send_to_assistant")?,
                    self.resources.clone(),
                    self.restricted_requests,
                )
                .await
                .map_err(tool_error)
        })
    }
}
pub(super) fn register(
    registry: &mut ToolRegistry,
    controller: &WorkController,
    resources: Option<Arc<dyn crate::ArtifactFiles>>,
    restricted_files: bool,
    restricted_requests: bool,
) -> Result<(), agent_tools::RegisterToolError> {
    registry.register(ListPeers(controller.clone()))?;
    registry.register(SendPeer {
        controller: controller.clone(),
        resources,
        restricted_files,
        restricted_requests,
    })?;
    Ok(())
}
