use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use crate::{
    Host,
    completion::{Error, NativeModel},
};
use agent_core::{ExchangeCompletion, ExchangeReceipt, RecordError, RecordFuture};
use agent_model::{
    ModelCallContext, ModelCapabilities, ModelError, ModelEvent, ModelEventStream, ModelRequest,
    ModelService, ModelStreamFuture, ToolChoiceCapabilities,
};
use agent_sdk::{
    AgentBuilder, AllowAllAuthorizer, ContextWindowEvaluator, ExecutionBudget, ExecutionContext,
    ExecutionInput, ExecutionOutcome, ExecutionRecorder, SystemPromptSnapshot,
};
use agent_tools::{Tool, ToolContext, ToolError, ToolExecuteFuture, ToolRegistry, ToolResolution};
use agent_types::{
    AssistantMessage, AssistantPart, ConversationMessage, ConversationSnapshot, FinishReason,
    MessageId, ModelIdentity, PartId, ProviderId, TextPart, ToolCall, ToolCallId, ToolMessage,
    ToolName, UserMessage, UserPart,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
pub struct Options {
    connection: Option<agent_sdk::model::ModelConnection>,
    #[serde(default)]
    stream_text: bool,
    #[serde(default)]
    stream_activity: bool,
    model: String,
    system: String,
    question: String,
    tools: Vec<ToolName>,
    #[serde(default)]
    budget: ExecutionBudget,
}

pub async fn run(options: Options, host: Host) -> Result<bool, Error> {
    let mut tools = ToolRegistry::new();
    for name in options.tools {
        tools.register(HostTool {
            name,
            host: host.clone(),
        })?;
    }
    let model: Arc<dyn ModelService> = if let Some(config) = options.connection {
        Arc::new(NativeModel::new(
            config,
            host.clone(),
            options.stream_text,
            options.stream_activity,
        )?)
    } else {
        Arc::new(HostModel {
            host: host.clone(),
            sequence: AtomicU32::new(0),
            identity: ModelIdentity::new(ProviderId::new("chat-completions")?, options.model),
            capabilities: ModelCapabilities {
                reasoning: true,
                image_input: false,
                tool_calls: true,
                multimodal_tool_result: false,
                tool_choice: ToolChoiceCapabilities::auto_only(),
                streaming: true,
            },
        })
    };
    let agent = AgentBuilder::new(
        model,
        SystemPromptSnapshot::new(vec![options.system]),
        Arc::new(ContextWindowEvaluator::new(1.0)?),
    )
    .tools(tools.snapshot())
    .budget(options.budget)
    .build()?;
    let user = UserMessage {
        origin: Default::default(),
        transcript_visibility: Default::default(),
        id: MessageId::new("user")?,
        parts: vec![UserPart::Text(TextPart {
            id: PartId::new("question")?,
            text: options.question,
        })],
    };
    let execution = agent.start(
        ExecutionInput {
            conversation: ConversationSnapshot::new(vec![ConversationMessage::User(user)]),
        },
        ExecutionContext {
            cancellation: host.cancel.clone(),
            authorizer: Arc::new(AllowAllAuthorizer),
            recorder: Arc::new(HostRecorder(host)),
        },
    );
    match execution.completion.await {
        ExecutionOutcome::Completed { .. }
        | ExecutionOutcome::ContinuationRequired {
            reason: agent_core::ContinuationReason::ReturnToHost,
            ..
        } => Ok(true),
        ExecutionOutcome::Failed { error, .. } => Err(error.into()),
        _ => Ok(false),
    }
}

#[derive(Deserialize)]
struct Reply {
    content: String,
    #[serde(default)]
    tool_calls: Vec<WireCall>,
}
#[derive(Deserialize)]
struct WireCall {
    id: ToolCallId,

    name: String,
    arguments: String,
}

struct HostModel {
    host: Host,
    sequence: AtomicU32,
    identity: ModelIdentity,
    capabilities: ModelCapabilities,
}

impl ModelService for HostModel {
    fn capabilities(&self) -> &ModelCapabilities {
        &self.capabilities
    }
    // The Go transport owns provider history and token accounting is unavailable for this port.
    fn context_window_tokens(&self) -> u64 {
        u64::MAX
    }

    fn stream(&self, request: ModelRequest, _: ModelCallContext) -> ModelStreamFuture<'_> {
        Box::pin(async move {
            let error = || ModelError::Protocol("invalid model bridge response".into());
            let names: Vec<_> = request.tools.iter().map(|tool| &tool.name).collect();
            let reply: Reply = self
                .host
                .request(json!({"op":"model", "tools":names}))
                .await
                .map_err(|_| error())?;
            let id = MessageId::new(format!(
                "model-{}",
                self.sequence.fetch_add(1, Ordering::Relaxed)
            ))
            .map_err(|_| error())?;
            let mut parts = Vec::new();
            if !reply.content.is_empty() {
                parts.push(AssistantPart::Text(TextPart {
                    id: PartId::new("text").map_err(|_| error())?,
                    text: reply.content,
                }));
            }
            let finish_reason = if reply.tool_calls.is_empty() {
                FinishReason::Stop
            } else {
                FinishReason::ToolCalls
            };
            for call in reply.tool_calls {
                // Malformed arguments become a failed tool resolution. The original wire text
                // stays in Go's provider history so the next request can repair the response.
                parts.push(AssistantPart::ToolCall(ToolCall {
                    id: call.id,
                    name: ToolName::new(call.name)
                        .unwrap_or_else(|_| ToolName::new("invalid_tool").unwrap()),
                    arguments: serde_json::from_str(&call.arguments).unwrap_or(Value::Null),
                }));
            }
            let message = AssistantMessage {
                purpose: Default::default(),
                id: id.clone(),
                model: self.identity.clone(),
                parts,
                finish_reason,
                usage: None,
            };
            // Go streams visible deltas to the reader while assembling the provider response.
            let events = [
                ModelEvent::TurnStarted {
                    message_id: id,
                    model: self.identity.clone(),
                },
                ModelEvent::TurnFinished { message },
            ];
            Ok(Box::pin(futures_util::stream::iter(events)) as ModelEventStream)
        })
    }
}

struct HostTool {
    name: ToolName,
    host: Host,
}
impl Tool for HostTool {
    type Input = BTreeMap<String, Value>;
    type ResolvedInput = Self::Input;
    type Output = Value;
    fn name(&self) -> ToolName {
        self.name.clone()
    }
    fn description(&self) -> String {
        self.name.to_string()
    }
    fn resolve(&self, input: Self::Input) -> Result<ToolResolution<Self::Input>, ToolError> {
        Ok(ToolResolution::general(input))
    }
    fn execute<'a>(&'a self, _: Self::Input, ctx: ToolContext) -> ToolExecuteFuture<'a, Value> {
        Box::pin(async move {
            self.host
                .request(json!({"op":"tool", "id":ctx.call_id(), "name":self.name}))
                .await
                .map_err(|_| ToolError::execution("host tool unavailable"))
        })
    }
}

struct HostRecorder(Host);
impl ExecutionRecorder for HostRecorder {
    fn begin_tool_exchange<'a>(
        &'a self,
        step: u32,
        _: AssistantMessage,
    ) -> RecordFuture<'a, ExchangeReceipt> {
        Box::pin(async move { ExchangeReceipt::new(format!("exchange-{step}")) })
    }
    fn mark_tool_execution_started<'a>(
        &'a self,
        _: &'a ExchangeReceipt,
        _: &'a ToolCallId,
    ) -> RecordFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn complete_tool_exchange<'a>(
        &'a self,
        _: &'a ExchangeReceipt,
        results: Vec<ToolMessage>,
    ) -> RecordFuture<'a, ExchangeCompletion> {
        Box::pin(async move {
            let results: Vec<_> = results
                .into_iter()
                .map(|msg| {
                    if let Some(value) = msg.result.content.as_single_json() {
                        json!({"id": msg.result.call_id, "value": value})
                    } else {
                        json!({"id": msg.result.call_id, "error": msg.result.content.as_single_text().unwrap_or("tool execution failed")})
                    }
                })
                .collect();
            let finish: bool = self
                .0
                .request(json!({"op":"settle","results":results}))
                .await
                .map_err(|_| RecordError {
                    message: "tool exchange could not be committed".into(),
                })?;
            Ok(if finish {
                ExchangeCompletion::ReturnToHost
            } else {
                ExchangeCompletion::Unchanged
            })
        })
    }
}
