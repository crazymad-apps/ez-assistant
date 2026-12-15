//! Portable text and function-call messages for SDK hosts. Canonical assistant state
//! carries the ordered parts and protocol-specific information needed for replay.
use agent_model::ModelRequest;
use agent_openai_compatible::{
    ChatTool, ChatToolCall, ChatToolCallFunction, ChatToolKind, retain_chat_arguments,
};
use agent_types::{
    AssistantMessage, AssistantPart, ConversationMessage, ConversationSnapshot, FinishReason,
    MessageId, ModelIdentity, PartId, ReasoningPart, TextPart, ToolCall, ToolCallId, ToolChoice,
    ToolDefinition, ToolMessage, ToolName, ToolResult, ToolResultContent, ToolResultStatus,
    UserMessage, UserPart,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
type Error = Box<dyn std::error::Error + Send + Sync>;

/// Ordered host history and the tools available for this model step.
#[derive(Deserialize, Serialize)]
pub struct ModelInput {
    pub messages: Vec<Message>,
    #[serde(default)]
    pub tools: Vec<ChatTool>,
}

/// A text or function message. Keep SDK state with returned assistant messages during replay.
#[derive(Deserialize, Serialize)]
pub struct Message {
    pub role: String,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ChatToolCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<ToolCallId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sdk_state: Option<AssistantMessage>,
}

impl Message {
    fn into_history(
        self,
        index: usize,
        model: ModelIdentity,
        compatible_chat: bool,
    ) -> Result<ConversationMessage, Error> {
        let id = MessageId::new(format!("host_message_{index}"))?;
        let part_id = || PartId::new("text").expect("static part ID");
        Ok(match self.role.as_str() {
            "user" => ConversationMessage::User(UserMessage {
                id,
                origin: Default::default(),
                transcript_visibility: Default::default(),
                parts: vec![UserPart::Text(TextPart {
                    id: part_id(),
                    text: self.content,
                })],
            }),
            "assistant" => {
                if let Some(message) = self.sdk_state {
                    return Ok(ConversationMessage::Assistant(message));
                }
                let mut parts = Vec::new();
                if let Some(text) = self.reasoning_content {
                    parts.push(AssistantPart::Reasoning(ReasoningPart {
                        id: PartId::new("reasoning")?,
                        source: Default::default(),
                        text,
                    }));
                }
                if !self.content.is_empty() {
                    parts.push(AssistantPart::Text(TextPart {
                        id: part_id(),
                        text: self.content,
                    }));
                }
                let finish_reason = if self.tool_calls.is_empty() {
                    FinishReason::Stop
                } else {
                    FinishReason::ToolCalls
                };
                for call in self.tool_calls {
                    let arguments = match serde_json::from_str(&call.function.arguments) {
                        Ok(value) => value,
                        Err(_) if compatible_chat => serde_json::Value::Null,
                        Err(error) => return Err(error.into()),
                    };
                    parts.push(AssistantPart::ToolCall(ToolCall {
                        id: ToolCallId::new(call.id)?,
                        name: ToolName::new(call.function.name)?,
                        arguments,
                    }));
                    if compatible_chat {
                        retain_chat_arguments(
                            &mut parts,
                            &model.provider,
                            &call.function.arguments,
                        )?;
                    }
                }
                ConversationMessage::Assistant(AssistantMessage {
                    id,
                    model,
                    parts,
                    finish_reason,
                    usage: None,
                    purpose: Default::default(),
                })
            }
            "tool" => ConversationMessage::Tool(ToolMessage {
                id,
                result: ToolResult {
                    call_id: self.tool_call_id.ok_or("missing tool call ID")?,
                    status: ToolResultStatus::Success,
                    content: ToolResultContent::text(self.content),
                    metadata: None,
                },
            }),
            _ => return Err("unsupported message role or misplaced system prompt".into()),
        })
    }

    /// Project the verified terminal message and its original argument strings for a host.
    pub fn from_assistant(
        message: AssistantMessage,
        mut raw: HashMap<ToolCallId, String>,
        offered_tools: bool,
    ) -> Result<Self, Error> {
        let mut content = String::new();
        let mut reasoning: Option<String> = None;
        let mut calls = Vec::new();
        for part in &message.parts {
            match part {
                AssistantPart::Reasoning(p) => {
                    reasoning.get_or_insert_with(String::new).push_str(&p.text)
                }
                AssistantPart::Text(p) => content.push_str(&p.text),
                AssistantPart::ToolCall(c) => calls.push(ChatToolCall {
                    id: c.id.to_string(),
                    kind: ChatToolKind::Function,
                    function: ChatToolCallFunction {
                        name: c.name.to_string(),
                        arguments: raw.remove(&c.id).unwrap_or_else(|| c.arguments.to_string()),
                    },
                }),
                AssistantPart::ProviderState(_) => {}
            }
        }
        match (&message.finish_reason, calls.is_empty()) {
            (FinishReason::Stop | FinishReason::Length, true) => {}
            (FinishReason::ToolCalls, false) if offered_tools => {}
            _ => return Err("model did not complete a valid text or tool response".into()),
        }
        Ok(Self {
            role: "assistant".into(),
            content,
            tool_calls: calls,
            tool_call_id: None,
            reasoning_content: reasoning,
            sdk_state: Some(message),
        })
    }
}

impl ModelInput {
    /// Convert host history, including older records without SDK state, into a model request.
    pub fn into_request(
        self,
        model: ModelIdentity,
        compatible_chat: bool,
    ) -> Result<ModelRequest, Error> {
        let mut history = self.messages.into_iter().peekable();
        let mut system = Vec::new();
        while let Some(msg) = history.next_if(|m| m.role == "system") {
            system.push(msg.content);
        }
        let messages = history
            .enumerate()
            .map(|(i, msg)| msg.into_history(i, model.clone(), compatible_chat))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ModelRequest {
            system: agent_model::SystemPromptSnapshot::new(system),
            conversation: ConversationSnapshot::new(messages),
            tools: self
                .tools
                .into_iter()
                .map(|t| {
                    Ok(ToolDefinition {
                        name: ToolName::new(t.function.name)?,
                        description: t.function.description,
                        input_schema: t.function.parameters,
                    })
                })
                .collect::<Result<Vec<_>, Error>>()?,
            generation: Default::default(),
            provider_options: Default::default(),
            reasoning: None,
            tool_choice: ToolChoice::Auto,
        })
    }
}
