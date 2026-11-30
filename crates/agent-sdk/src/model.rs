//! Build a concrete model service from an explicit provider and protocol.
pub mod messages;

pub use agent_model::{
    ContextManagementMode, ModelCallContext, ModelCapabilities, ModelEvent, ModelProtocol,
    ModelRequest, ModelService, ReasoningEffort, ToolChoiceCapabilities, ToolImageProjection,
};
pub use agent_openai_compatible::{BearerCredential, TransportTimeouts};
use agent_openai_compatible::{
    ChatProtocolAdapter, FunctionOutputShape, OpenAiChatCompletionsService, OpenAiResponsesService,
    ReasoningReplayPolicy, ResponsesProtocolAdapter, Transport,
};
pub use agent_types::ProviderId;
use std::{collections::BTreeMap, num::NonZeroU64, sync::Arc};
use thiserror::Error;

/// Serializable configuration shared by language bindings for text and tool calls.
#[derive(serde::Deserialize)]
pub struct ModelConnection {
    pub provider: ProviderId,
    pub protocol: ModelProtocol,
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key: BearerCredential,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub compatible_chat_stream: bool,
    pub conversation_routing_id: Option<String>,
}

impl ModelConnection {
    /// Single-turn clients do not use a local context-window budget. They share the default
    /// HTTP pool across requests and send credentials only on the selected route.
    pub fn connect(&self) -> Result<Arc<dyn ModelService>, ModelBuildError> {
        if self.model.trim().is_empty() {
            return Err(ModelBuildError::Invalid("missing model name"));
        }
        static TRANSPORT: std::sync::OnceLock<Arc<agent_openai_compatible::ReqwestTransport>> =
            std::sync::OnceLock::new();
        let transport = match TRANSPORT.get() {
            Some(existing) => existing.clone(),
            None => {
                let new = Arc::new(
                    agent_openai_compatible::ReqwestTransport::new()
                        .map_err(ModelBuildError::source)?,
                );
                TRANSPORT.get_or_init(|| new).clone()
            }
        };
        let mut config = ModelConfig::new(
            &self.provider,
            self.protocol,
            &self.base_url,
            &self.model,
            self.api_key.clone(),
            u64::MAX,
        );
        config.capabilities.reasoning = self.reasoning;
        config.compatible_chat_stream = self.compatible_chat_stream;
        config.conversation_routing_id = self.conversation_routing_id.as_deref();
        config.build_with_transport(Some(transport))
    }
}

/// A resolved route. Credentials stay on the service and never enter model requests or history.
pub struct ModelConfig<'a> {
    pub provider: &'a ProviderId,
    pub protocol: ModelProtocol,
    pub endpoint: &'a str,
    pub model: &'a str,
    pub credential: BearerCredential,
    pub context_window_tokens: u64,
    pub max_input_tokens: Option<u64>,
    pub timeouts: TransportTimeouts,
    pub capabilities: ModelCapabilities,
    pub tool_image_projection: ToolImageProjection,
    pub reasoning_efforts: BTreeMap<ReasoningEffort, serde_json::Value>,
    pub conversation_routing_id: Option<&'a str>,
    pub client_identity: &'a str,
    pub context_management_mode: ContextManagementMode,
    pub server_history_binding: Option<&'a str>,
    pub provider_state_binding: Option<&'a str>,
    pub input_token_count_supported: bool,
    pub compaction_threshold_tokens: NonZeroU64,
    /// Accept minimal Chat streams and return invalid tool arguments to the host for settlement.
    pub compatible_chat_stream: bool,
}

#[derive(Debug, Error)]
pub enum ModelBuildError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("could not construct model service")]
    Service(#[source] Box<dyn std::error::Error + Send + Sync>),
}
impl ModelBuildError {
    fn source(err: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Service(Box::new(err))
    }
}

impl<'a> ModelConfig<'a> {
    /// A text and function-calling route using local history.
    pub fn new(
        provider: &'a ProviderId,
        protocol: ModelProtocol,
        endpoint: &'a str,
        model: &'a str,
        credential: BearerCredential,
        context_window_tokens: u64,
    ) -> Self {
        Self {
            provider,
            protocol,
            endpoint,
            model,
            credential,
            context_window_tokens,
            max_input_tokens: None,
            timeouts: Default::default(),
            capabilities: ModelCapabilities {
                reasoning: false,
                image_input: false,
                tool_calls: true,
                multimodal_tool_result: false,
                tool_choice: ToolChoiceCapabilities::auto_only(),
                streaming: true,
            },
            reasoning_efforts: BTreeMap::new(),
            tool_image_projection: ToolImageProjection::Unsupported,
            conversation_routing_id: None,
            client_identity: concat!("agent-sdk/", env!("CARGO_PKG_VERSION")),
            context_management_mode: ContextManagementMode::LocalSummary,
            server_history_binding: None,
            provider_state_binding: None,
            input_token_count_supported: false,
            compaction_threshold_tokens: NonZeroU64::MIN,
            compatible_chat_stream: false,
        }
    }
    /// Build using the configured connection and idle timeouts.
    pub fn build(self) -> Result<Arc<dyn ModelService>, ModelBuildError> {
        self.build_with_transport(None)
    }
    /// Supply an observed or mock transport, or use the configured HTTP transport.
    pub fn build_with_transport(
        self,
        transport: Option<Arc<dyn Transport>>,
    ) -> Result<Arc<dyn ModelService>, ModelBuildError> {
        let opencode_identity = if self.provider.as_str() == "opencode" {
            if self.context_management_mode != agent_model::ContextManagementMode::LocalSummary
                || self.server_history_binding.is_some()
                || self.input_token_count_supported
            {
                return Err(ModelBuildError::Invalid(
                    "OpenCode 暂不支持服务端压缩、历史续接或输入计量。",
                ));
            }
            Some(
                agent_openai_compatible::OpenCodeRequestIdentity::new(
                    self.conversation_routing_id
                        .ok_or(ModelBuildError::Invalid("OpenCode 缺少稳定会话路由。"))?,
                    self.client_identity,
                )
                .map_err(ModelBuildError::source)?,
            )
        } else {
            None
        };
        if self.context_management_mode == agent_model::ContextManagementMode::ServerCompaction
            && (self.protocol != ModelProtocol::OpenAiResponses
                || self.provider_state_binding.is_none())
        {
            return Err(ModelBuildError::Invalid(
                "native compaction requires a scoped Responses route",
            ));
        }
        let transport = match transport {
            Some(transport) => transport,
            None => Arc::new(
                agent_openai_compatible::ReqwestTransport::with_timeouts(self.timeouts)
                    .map_err(ModelBuildError::source)?,
            ),
        };
        let effort_values = self.reasoning_efforts;
        let service: Arc<dyn ModelService> = match self.protocol {
            ModelProtocol::OpenAiChatCompletions => {
                let mut adapter = chat_adapter(self.provider, self.capabilities.reasoning);
                if self.capabilities.reasoning {
                    let effort_field = (!effort_values.is_empty()).then_some("reasoning_effort");
                    adapter = if adapter.supports_reasoning() {
                        adapter.with_reasoning_efforts(effort_field, effort_values)
                    } else {
                        adapter.with_reasoning(
                            Some("reasoning_content"),
                            effort_field,
                            effort_values,
                        )
                    };
                    if let Some(policy) = reasoning_replay_policy(self.provider) {
                        adapter = adapter.with_reasoning_replay(policy);
                    }
                }
                adapter = adapter.with_compatible_stream(self.compatible_chat_stream);
                adapter = adapter.with_tool_image_projection(self.tool_image_projection);
                let service = OpenAiChatCompletionsService::with_transport_and_capabilities(
                    self.endpoint,
                    self.credential,
                    self.model,
                    self.context_window_tokens,
                    adapter,
                    self.capabilities.clone(),
                    transport,
                )
                .map_err(ModelBuildError::source)?
                .with_max_input_tokens(self.max_input_tokens)
                .map_err(ModelBuildError::source)?;
                Arc::new(match opencode_identity {
                    Some(identity) => service.with_opencode_identity(identity),
                    None => service,
                })
            }
            ModelProtocol::OpenAiResponses => {
                let mut adapter = responses_adapter(self.provider)
                    .with_reasoning_efforts(effort_values)
                    .with_tool_choice(self.capabilities.tool_choice)
                    .with_tool_image_projection(self.tool_image_projection);
                if self.tool_image_projection
                    == agent_model::ToolImageProjection::NativeFunctionOutput
                {
                    adapter = adapter.with_function_output_shape(FunctionOutputShape::ContentParts);
                }
                let service = OpenAiResponsesService::with_transport_and_capabilities(
                    self.endpoint,
                    self.credential,
                    self.model,
                    self.context_window_tokens,
                    adapter,
                    self.capabilities.clone(),
                    transport,
                )
                .map_err(ModelBuildError::source)?
                .with_max_input_tokens(self.max_input_tokens)
                .map_err(ModelBuildError::source)?;
                // 由 Runtime 保持主会话／子任务身份稳定；企业代理地址不改变 Provider 语义。
                let service = if self.provider.as_str() == "openai"
                    && let Some(key) = self.conversation_routing_id
                {
                    service.with_prompt_cache_key(key)
                } else {
                    service
                };
                let service = match opencode_identity {
                    Some(identity) => service.with_opencode_identity(identity),
                    None => service,
                };
                let service = if self.context_management_mode
                    == agent_model::ContextManagementMode::ServerCompaction
                {
                    service
                        .with_server_compaction(
                            self.provider_state_binding.expect("scope checked"),
                            self.compaction_threshold_tokens,
                        )
                        .map_err(ModelBuildError::source)?
                } else {
                    service
                };
                let service = service.with_input_token_count(self.input_token_count_supported);
                let service = match self.server_history_binding {
                    Some(binding) => service
                        .with_server_history(binding)
                        .map_err(ModelBuildError::source)?,
                    None => service,
                };
                Arc::new(service)
            }
        };
        Ok(service)
    }
}

/// 根据显式 Provider 身份选择 Chat Completions wire 方言。
///
/// `local` 仍是普通 OpenAI-compatible；只有 `provider = "vllm"` 才启用 vLLM 当前
/// `reasoning` 字段及旧 `reasoning_content` 响应兼容，不能根据 loopback endpoint 猜测。
fn chat_adapter(
    provider: &agent_types::ProviderId,
    reasoning_enabled: bool,
) -> ChatProtocolAdapter {
    match (provider.as_str(), reasoning_enabled) {
        ("opencode", _) => ChatProtocolAdapter::opencode(),
        ("deepseek", true) => ChatProtocolAdapter::deepseek(),
        ("vllm", true) => ChatProtocolAdapter::vllm(),
        _ => ChatProtocolAdapter::openai_compatible(provider.clone()),
    }
}

fn responses_adapter(provider: &agent_types::ProviderId) -> ResponsesProtocolAdapter {
    match provider.as_str() {
        "opencode" => ResponsesProtocolAdapter::opencode(),
        "deepseek" => ResponsesProtocolAdapter::deepseek(),
        "dashscope_api" | "dashscope_plan" => ResponsesProtocolAdapter::qwen(),
        "moonshot" => ResponsesProtocolAdapter::kimi(),
        "openai" => ResponsesProtocolAdapter::openai(),
        _ => ResponsesProtocolAdapter::openai_compatible(provider.clone()),
    }
}

/// 思考历史编码属于服务商方言；是否思考由生效模型能力决定，不按模型 ID 分支。
fn reasoning_replay_policy(provider: &agent_types::ProviderId) -> Option<ReasoningReplayPolicy> {
    match provider.as_str() {
        "compatible" | "dashscope_api" | "dashscope_plan" | "moonshot" => {
            Some(ReasoningReplayPolicy::PreserveAll)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use agent_types::ProviderId;
    #[test]
    fn provider_rules_select_responses_and_reasoning_replay_without_model_identity() {
        use agent_openai_compatible::{ReasoningReplayPolicy, ResponsesProtocolAdapter};
        for (name, adapter, replay) in [
            ("deepseek", ResponsesProtocolAdapter::deepseek(), None),
            (
                "dashscope_api",
                ResponsesProtocolAdapter::qwen(),
                Some(ReasoningReplayPolicy::PreserveAll),
            ),
            (
                "moonshot",
                ResponsesProtocolAdapter::kimi(),
                Some(ReasoningReplayPolicy::PreserveAll),
            ),
            ("openai", ResponsesProtocolAdapter::openai(), None),
        ] {
            let provider = ProviderId::new(name).unwrap();
            assert_eq!(super::responses_adapter(&provider), adapter);
            assert_eq!(super::reasoning_replay_policy(&provider), replay);
        }
    }

    #[test]
    fn vllm_chat_dialect_requires_explicit_provider_and_reasoning() {
        let vllm = ProviderId::new("vllm").expect("provider id");
        let local = ProviderId::new("local").expect("provider id");
        assert_eq!(
            super::chat_adapter(&vllm, true),
            agent_openai_compatible::ChatProtocolAdapter::vllm()
        );
        assert_eq!(
            super::chat_adapter(&vllm, false),
            agent_openai_compatible::ChatProtocolAdapter::openai_compatible(vllm)
        );
        assert_eq!(
            super::chat_adapter(&local, true),
            agent_openai_compatible::ChatProtocolAdapter::openai_compatible(local)
        );
    }
}
