//! OpenAI Chat Completions 协议方言、Schema、Codec 与服务实现。

mod adapter;
mod decode;
mod encode;
mod schema;
mod service;

#[cfg(test)]
mod tests;

pub use adapter::{ChatProtocolAdapter, ReasoningReplayPolicy};
pub use decode::{ChunkAssembler, decode_assistant_message, decode_error_body, decode_response};
pub use encode::encode_request;
pub(crate) use encode::encode_request_with_images;
pub use schema::{
    ChatAssistantMessage, ChatChunk, ChatChunkChoice, ChatChunkDelta, ChatCompletionTokensDetails,
    ChatContentPart, ChatErrorBody, ChatErrorDetail, ChatFunctionDefinition, ChatMessage,
    ChatNamedToolChoice, ChatNamedToolChoiceFunction, ChatPromptTokensDetails, ChatRequest,
    ChatResponse, ChatResponseChoice, ChatStreamOptions, ChatSystemMessage, ChatTool, ChatToolCall,
    ChatToolCallDelta, ChatToolCallFunction, ChatToolCallFunctionDelta, ChatToolChoice,
    ChatToolChoiceMode, ChatToolKind, ChatToolMessage, ChatUsage, ChatUserContent, ChatUserMessage,
};
pub use service::{OpenAiChatCompletionsService, OpenAiChatCompletionsServiceError};

/// Raw Chat spelling for the immediately preceding canonical tool call.
const RAW_ARGUMENTS_STATE: &str = "chat.tool_arguments.raw";

/// Preserve the wire spelling of the immediately preceding tool call when needed for Chat replay.
pub fn retain_chat_arguments(
    parts: &mut Vec<agent_types::AssistantPart>,
    provider: &agent_types::ProviderId,
    raw: &str,
) -> Result<(), agent_model::ModelError> {
    let Some(agent_types::AssistantPart::ToolCall(call)) = parts.last() else {
        return Err(agent_model::ModelError::Protocol(
            "orphaned Chat tool arguments".into(),
        ));
    };
    let canonical_json = call.arguments.to_string();
    if raw != canonical_json {
        let state = agent_types::OpaqueProviderState::new(
            provider.clone(),
            agent_types::ProtocolId::new("openai.chat_completions").expect("constant protocol"),
            RAW_ARGUMENTS_STATE,
            "text/plain",
            1,
            raw.as_bytes().to_vec(),
        )
        .map_err(|_| {
            agent_model::ModelError::Protocol(
                "tool argument replay data exceeds the supported limit".into(),
            )
        })?;
        parts.push(agent_types::AssistantPart::ProviderState(state));
    }
    Ok(())
}
