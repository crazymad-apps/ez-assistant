//! 只在所属助理的主控父 Run 装配。含文件的派工走与私聊发布相同的逐路径授权。
use super::super::{
    assistant_chat::publish::{PublishFile, resolve_files},
    controller::ControllerAuthorizationFacts,
};
use super::*;
use agent_tools::{
    FileBatchAuthorizationFacts, FileOperation, Tool, ToolContext, ToolError, ToolExecuteFuture,
    ToolRegistry, ToolResolution, ToolSetSnapshot,
};
use agent_types::ToolName;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Source {
    Personal,
    Center {
        center_id: String,
        organization_id: Option<String>,
    },
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Specialist {
    name: String,
    source: Source,
}
impl From<Specialist> for CustomAgentSelection {
    fn from(value: Specialist) -> Self {
        Self {
            name: value.name,
            source: match value.source {
                Source::Personal => assistant_protocol::CustomAgentSource::Personal,
                Source::Center {
                    center_id,
                    organization_id,
                } => assistant_protocol::CustomAgentSource::Center {
                    center_id,
                    organization_id,
                },
            },
        }
    }
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateInput {
    title: String,
    workspace_id: Option<String>,
    specialist: Option<Specialist>,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    /// Also return the 20 most recently archived sessions.
    #[serde(default)]
    include_archived: bool,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ArchiveInput {
    session_id: String,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SendInput {
    session_id: String,
    message: String,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    interrupt: bool,
}

struct Create(WorkController);
struct List(WorkController);
struct Answer(WorkController);

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AnswerInput {
    session_id: String,
    request_id: String,
    answers: Vec<AnswerItem>,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AnswerItem {
    #[serde(default)]
    selected_options: Vec<u32>,
    #[serde(default)]
    text: String,
}
impl Tool for Answer {
    type Input = AnswerInput;
    type ResolvedInput = AnswerInput;
    type Output = &'static str;
    fn name(&self) -> ToolName {
        ToolName::new("answer_work_session_question").expect("static tool name")
    }
    fn description(&self) -> String {
        "Answer one of your work session's pending questions. Supply one answer per question in order, with zero-based selected_options and/or text. A live wait continues immediately; a stopped session receives a new task.".into()
    }
    fn resolve(&self, input: AnswerInput) -> Result<ToolResolution<AnswerInput>, ToolError> {
        facts(input)
    }
    fn execute<'a>(
        &'a self,
        input: AnswerInput,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, Self::Output> {
        Box::pin(async move {
            self.0
                .answer(
                    &session_id(input.session_id)?,
                    input.request_id,
                    input
                        .answers
                        .into_iter()
                        .map(|a| assistant_protocol::FeedbackAnswer {
                            selected_options: a.selected_options,
                            text: a.text,
                        })
                        .collect(),
                    call_id(&context)?,
                )
                .await
                .map_err(tool_error)
        })
    }
}
struct Archive(WorkController);
struct SendTask {
    controller: WorkController,
    resources: Option<Arc<dyn crate::ArtifactFiles>>,
    restricted: bool,
}
#[derive(Serialize)]
struct SendResolved {
    session: SessionId,
    message: String,
    files: Vec<PublishFile>,
    interrupt: bool,
}

pub(super) fn facts<T: Serialize>(value: T) -> Result<ToolResolution<T>, ToolError> {
    let semantic =
        serde_json::to_value(&value).map_err(|_| ToolError::invalid_input("invalid arguments"))?;
    Ok(ToolResolution::with_facts(
        value,
        ControllerAuthorizationFacts,
        semantic,
    ))
}
pub(super) fn tool_error(error: RuntimeError) -> ToolError {
    ToolError::execution(error.to_protocol_info().message)
}
fn call_id(context: &ToolContext) -> Result<ToolCallId, ToolError> {
    let id = context
        .call_id()
        .ok_or_else(|| ToolError::execution("missing tool call identity"))?;
    ToolCallId::new(id.as_str()).map_err(|_| ToolError::invalid_input("invalid tool call identity"))
}
pub(super) fn receipt(
    controller: &WorkController,
    context: &ToolContext,
    tool: &str,
) -> Result<IdempotencyKey, ToolError> {
    let call = context
        .call_id()
        .ok_or_else(|| ToolError::execution("missing tool call identity"))?;
    let state = controller.session.lock_state().map_err(tool_error)?;
    let (exchange, index) = state
        .journal
        .as_ref()
        .and_then(|journal| journal.pending_tool_position(&controller.run, call, tool))
        .ok_or_else(|| ToolError::execution("missing pending work exchange"))?;
    let identity = ToolCallId::new(crate::ChatReceipt::publish_key(exchange, index))
        .map_err(|_| ToolError::execution("invalid work exchange identity"))?;
    controller.key(&identity).map_err(tool_error)
}
fn session_id(raw: String) -> Result<SessionId, ToolError> {
    SessionId::new(raw).map_err(|_| ToolError::invalid_input("invalid session id"))
}
impl Tool for Create {
    type Input = CreateInput;
    type ResolvedInput = CreateInput;
    type Output = SessionId;
    fn name(&self) -> ToolName {
        ToolName::new("create_work_session").expect("static tool name")
    }
    fn description(&self) -> String {
        "Create an empty work session for this assistant, only for a task unrelated to existing sessions or that must run in parallel; continue related work (revisions, follow-ups, next steps on its files) in the session that did it with send_to_work_session. Without workspace_id the session gets its own private directory; sessions given the same workspace_id share that project's directory and AGENTS.md. Optionally select an equipped specialist by exact name and source. Send its first task separately.".into()
    }
    fn resolve(&self, input: CreateInput) -> Result<ToolResolution<CreateInput>, ToolError> {
        facts(input)
    }
    fn execute<'a>(
        &'a self,
        input: CreateInput,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, SessionId> {
        Box::pin(async move {
            self.0
                .create(
                    input.title,
                    input
                        .workspace_id
                        .map(WorkspaceId::new)
                        .transpose()
                        .map_err(|_| ToolError::invalid_input("invalid workspace id"))?,
                    input.specialist.map(Into::into),
                    &receipt(&self.0, &context, "create_work_session")?,
                )
                .await
                .map_err(tool_error)
        })
    }
}
impl Tool for List {
    type Input = ListInput;
    type ResolvedInput = ListInput;
    type Output = super::WorkList;
    fn name(&self) -> ToolName {
        ToolName::new("list_work_sessions").expect("static tool name")
    }
    fn description(&self) -> String {
        "List this assistant's active work sessions, running flag, queue length and pending questions. A null field means that detail could not be read. An empty question list means there are no pending questions. Sessions idle for 7 days are archived automatically; archived_count says how many are archived (200 means at least that many), and include_archived also lists the 20 archived most recently, so you can continue earlier work there.".into()
    }
    fn resolve(&self, input: ListInput) -> Result<ToolResolution<ListInput>, ToolError> {
        facts(input)
    }
    fn execute<'a>(
        &'a self,
        input: ListInput,
        _: ToolContext,
    ) -> ToolExecuteFuture<'a, Self::Output> {
        Box::pin(async move {
            self.0
                .list(input.include_archived)
                .await
                .map_err(tool_error)
        })
    }
}
impl Tool for Archive {
    type Input = ArchiveInput;
    type ResolvedInput = SessionId;
    type Output = SessionId;
    fn name(&self) -> ToolName {
        ToolName::new("archive_work_session").expect("static tool name")
    }
    fn description(&self) -> String {
        "Archive one of this assistant's work sessions and stop its ongoing work. Use it for sessions you no longer need; their conversation and files are kept, and sending a task restores the session along with any tasks still queued in it.".into()
    }
    fn resolve(&self, input: ArchiveInput) -> Result<ToolResolution<SessionId>, ToolError> {
        facts(session_id(input.session_id)?)
    }
    fn execute<'a>(&'a self, id: SessionId, _: ToolContext) -> ToolExecuteFuture<'a, SessionId> {
        Box::pin(async move {
            self.0.archive(&id).await.map_err(tool_error)?;
            Ok(id)
        })
    }
}
/// 送达结果；委托办理开启关卡一时为等待主人确认。
#[derive(Serialize)]
#[serde(untagged)]
enum SendOutcome {
    Delivered(super::super::controller::DeliveryReceipt),
    Pending {
        status: &'static str,
        confirmation_id: assistant_protocol::AssistantConfirmationId,
        note: &'static str,
    },
}

impl Tool for SendTask {
    type Input = SendInput;
    type ResolvedInput = SendResolved;
    type Output = SendOutcome;
    fn name(&self) -> ToolName {
        ToolName::new("send_to_work_session").expect("static tool name")
    }
    fn description(&self) -> String {
        "Send a task to an owned work session, optionally with files. Prefer the session that did related earlier work: it keeps its files and context after finishing. The work session pursues each task as a goal on its own until it is done or blocked. A message sent while it is working takes effect at its next step; use interrupt to stop the current step and redirect at once. Sending to an archived session restores it.".into()
    }
    fn resolve(&self, input: SendInput) -> Result<ToolResolution<SendResolved>, ToolError> {
        let runtime = self.controller.runtime().map_err(tool_error)?;
        let semantic =
            serde_json::to_value(&input).map_err(|_| ToolError::invalid_input("invalid task"))?;
        let (files, paths) = resolve_files(
            &self.controller.session,
            &runtime.attachments,
            self.resources.as_deref(),
            self.restricted,
            input.files,
        )?;
        let resolved = SendResolved {
            session: session_id(input.session_id)?,
            message: input.message,
            files,
            interrupt: input.interrupt,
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
        input: SendResolved,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, Self::Output> {
        Box::pin(async move {
            let runtime = self.controller.runtime().map_err(tool_error)?;
            let _op = runtime.operation_gate.read().await;
            runtime.ensure_running().map_err(tool_error)?;
            let _binding = runtime.model_binding_gate.read().await;
            self.controller
                .assistant(&runtime)
                .await
                .map_err(tool_error)?;
            let target = self
                .controller
                .target(&runtime, &input.session)
                .await
                .map_err(tool_error)?;
            let key = receipt(&self.controller, &context, "send_to_work_session")?;
            let call = call_id(&context)?;
            // 委托办理开启关卡一时，任务先等主人确认，放行后才送达工作会话。
            if let Some(contact) = &self.controller.session.contact_id
                && let Some(gates) = runtime
                    .delegate_gates(&self.controller.owner, contact)
                    .await
                    .map_err(tool_error)?
                && gates.confirm_task
            {
                let confirmation_id = runtime
                    .hold_work_task(super::super::assistant_reception::HeldWorkTask {
                        reception: self.controller.session.clone(),
                        context: self.controller.reception_context(),
                        gates,
                        work_session_id: target.id().clone(),
                        key,
                        call,
                        chain: self.controller.chain.clone(),
                        message: input.message,
                        files: input.files,
                        resources: self.resources.clone(),
                    })
                    .await
                    .map_err(tool_error)?;
                return Ok(SendOutcome::Pending {
                    status: "pending_owner_confirmation",
                    confirmation_id,
                    note: "The task waits for the owner's confirmation and is not running yet. You receive a receipt when the owner decides.",
                });
            }
            let delivery = super::super::controller::WorkDelivery {
                key,
                controller: &self.controller,
                runtime: &runtime,
                files: input.files,
                resources: self.resources.as_deref(),
                interrupt: input.interrupt,
            };
            runtime
                .controller_tool_coordinator()
                .deliver_to(
                    super::super::controller::TaskDelivery {
                        controller: self.controller.session.id(),
                        run: &self.controller.run,
                        call: &call,
                        message: input.message,
                    },
                    &target,
                    Some(delivery),
                )
                .await
                .map(SendOutcome::Delivered)
                .map_err(tool_error)
        })
    }
}
mod peers;

pub(in crate::runtime) fn work_tool_set(
    controller: WorkController,
    resources: Option<Arc<dyn crate::ArtifactFiles>>,
    restricted: bool,
    restricted_requests: bool,
    main_assistant: bool,
) -> Result<ToolSetSnapshot, agent_tools::RegisterToolError> {
    let mut registry = ToolRegistry::new();
    registry.register(Create(controller.clone()))?;
    registry.register(List(controller.clone()))?;
    registry.register(Archive(controller.clone()))?;
    registry.register(Answer(controller.clone()))?;
    // 助理间通信与工作区只给助理主控，分身不可见。
    if main_assistant {
        registry.register(super::workspaces::List(controller.clone()))?;
        registry.register(super::workspaces::Create {
            controller: controller.clone(),
            restricted,
        })?;
        peers::register(
            &mut registry,
            &controller,
            resources.clone(),
            restricted,
            restricted_requests,
        )?;
    }
    registry.register(SendTask {
        controller,
        resources,
        restricted,
    })?;
    Ok(registry.snapshot())
}
