//! 已编译 Runtime 模型配置到 OpenAI-compatible Adapter 的 Host 装配。

mod discovery;
mod managed;
#[cfg(test)]
mod opencode_tests;
#[cfg(test)]
mod prompt_cache_tests;
pub(crate) use managed::CenterModelLoader;
pub(crate) use managed::CenterModelServiceFactory;

use std::{collections::BTreeMap, path::Path, sync::Arc};

use agent_model::{ModelCapabilities, ModelServiceBundle, ReasoningEffort};
use agent_sdk::model::{BearerCredential, TransportTimeouts};
use assistant_runtime::{
    ModelServiceFactory, ModelServiceFactoryError, ModelServiceFactoryRequest, ReasoningEffortKey,
    ReasoningEffortWireValue,
};

use crate::image::HostModelImagePreprocessor;

#[cfg(test)]
use agent_model::ModelProtocol;

pub(crate) struct HostModelServiceFactory {
    image_preprocessor: Arc<HostModelImagePreprocessor>,
}

impl HostModelServiceFactory {
    pub(crate) fn new(runtime_home: &Path) -> Self {
        Self {
            image_preprocessor: Arc::new(HostModelImagePreprocessor::new(runtime_home)),
        }
    }
}

impl ModelServiceFactory for HostModelServiceFactory {
    fn discover_models<'a>(
        &'a self,
        request: assistant_runtime::ModelDiscoveryRequest<'a>,
    ) -> assistant_runtime::ModelDiscoveryFuture<'a> {
        Box::pin(discovery::discover(request))
    }

    fn create_model(
        &self,
        request: ModelServiceFactoryRequest<'_>,
    ) -> Result<ModelServiceBundle, ModelServiceFactoryError> {
        self.create_with_transport(request, None)
    }
}

impl HostModelServiceFactory {
    fn create_with_transport(
        &self,
        request: ModelServiceFactoryRequest<'_>,
        transport: Option<Arc<dyn agent_openai_compatible::Transport>>,
    ) -> Result<ModelServiceBundle, ModelServiceFactoryError> {
        let capabilities = ModelCapabilities {
            reasoning: request.capabilities.reasoning_enabled(),
            image_input: request.capabilities.image_input,
            tool_calls: request.capabilities.tool_calls,
            multimodal_tool_result: request.capabilities.tool_image_projection
                != agent_model::ToolImageProjection::Unsupported,
            tool_choice: request.capabilities.tool_choice,
            streaming: request.capabilities.streaming,
        };
        let config = agent_sdk::model::ModelConfig {
            provider: request.provider,
            protocol: request.protocol,
            endpoint: request.endpoint,
            model: request.model,
            credential: BearerCredential::new(request.api_key),
            context_window_tokens: request.context_window_tokens,
            max_input_tokens: request.max_input_tokens,
            capabilities,
            tool_image_projection: request.capabilities.tool_image_projection,
            reasoning_efforts: compile_effort_values(request.capabilities),
            timeouts: TransportTimeouts {
                connect: request.connect_timeout,
                request: request.request_timeout,
            },
            conversation_routing_id: request.conversation_routing_id,
            client_identity: &format!("ez-assistant/{}", assistant_protocol::SOFTWARE_VERSION),
            context_management_mode: request.context_management_mode,
            provider_state_binding: request.provider_state_binding,
            server_history_binding: request.server_history_binding,
            input_token_count_supported: request.input_token_count_supported,
            compaction_threshold_tokens: request.compaction_threshold_tokens,
            compatible_chat_stream: false,
        };
        let service = config
            .build_with_transport(transport)
            .map_err(|err| match err {
                agent_sdk::model::ModelBuildError::Invalid(message) => {
                    ModelServiceFactoryError::new(message)
                }
                err => model_service_error(err),
            })?;
        if request.capabilities.image_input {
            Ok(ModelServiceBundle::with_image_preprocessor(
                service,
                self.image_preprocessor.clone(),
            ))
        } else {
            Ok(ModelServiceBundle::text_only(service))
        }
    }
}

fn compile_effort_values(
    capabilities: &assistant_runtime::ResolvedModelCapabilities,
) -> BTreeMap<ReasoningEffort, serde_json::Value> {
    capabilities
        .reasoning
        .iter()
        .flat_map(|reasoning| &reasoning.efforts)
        .map(|effort| {
            let key = match effort.key {
                ReasoningEffortKey::Low => ReasoningEffort::Low,
                ReasoningEffortKey::Medium => ReasoningEffort::Medium,
                ReasoningEffortKey::High => ReasoningEffort::High,
                ReasoningEffortKey::XHigh => ReasoningEffort::XHigh,
                ReasoningEffortKey::Max => ReasoningEffort::Max,
            };
            let value = match &effort.wire_value {
                ReasoningEffortWireValue::String(value) => serde_json::Value::String(value.clone()),
                ReasoningEffortWireValue::PositiveInteger(value) => serde_json::Value::from(*value),
            };
            (key, value)
        })
        .collect()
}

fn model_service_error(
    source: impl std::error::Error + Send + Sync + 'static,
) -> ModelServiceFactoryError {
    ModelServiceFactoryError::with_source("model service could not be created", source)
}

#[cfg(test)]
mod tests {
    use agent_types::ProviderId;
    #[test]
    fn opencode_execution_requires_a_stable_conversation_route() {
        use super::*;
        let home = tempfile::tempdir().unwrap();
        let factory = HostModelServiceFactory::new(home.path());
        let provider = ProviderId::new("opencode").unwrap();
        let capabilities = assistant_runtime::ResolvedModelCapabilities {
            image_input: false,
            reasoning: None,
            tool_calls: false,
            tool_image_projection: agent_model::ToolImageProjection::Unsupported,
            tool_choice: agent_model::ToolChoiceCapabilities::default(),
            streaming: true,
        };
        for protocol in [
            ModelProtocol::OpenAiResponses,
            ModelProtocol::OpenAiChatCompletions,
        ] {
            let result = factory.create_model(ModelServiceFactoryRequest {
                conversation_routing_id: None,
                context_management_mode: agent_model::ContextManagementMode::LocalSummary,
                server_history_binding: None,
                provider_state_binding: None,
                input_token_count_supported: false,
                compaction_threshold_tokens: std::num::NonZeroU64::new(1024).unwrap(),
                external_configuration: None,
                provider: &provider,
                protocol,
                capabilities: &capabilities,
                endpoint: "https://center.test/api/llm/providers/fixture/v1",
                model: "test-model",
                api_key: "fixture",
                context_window_tokens: 8192,
                max_input_tokens: None,
                connect_timeout: std::time::Duration::from_secs(1),
                request_timeout: std::time::Duration::from_secs(1),
            });
            assert!(result.err().unwrap().to_string().contains("OpenCode"));
        }
    }

    #[test]
    fn both_protocols_bind_input_limits_without_changing_the_context_window() {
        use super::*;
        use assistant_runtime::ResolvedModelCapabilities;
        let home = tempfile::tempdir().unwrap();
        let factory = HostModelServiceFactory::new(home.path());
        let provider = ProviderId::new("openai").unwrap();
        let capabilities = ResolvedModelCapabilities {
            image_input: false,
            reasoning: None,
            tool_calls: false,
            tool_image_projection: agent_model::ToolImageProjection::Unsupported,
            tool_choice: agent_model::ToolChoiceCapabilities::default(),
            streaming: true,
        };
        let build = |protocol, limit, context_management_mode| {
            factory.create_model(ModelServiceFactoryRequest {
                conversation_routing_id: None,
                context_management_mode,
                server_history_binding: None,
                provider_state_binding: None,
                input_token_count_supported: false,
                compaction_threshold_tokens: std::num::NonZeroU64::new(102400).unwrap(),
                external_configuration: None,
                provider: &provider,
                protocol,
                capabilities: &capabilities,
                endpoint: "https://example.test/v1",
                model: "org/model",
                api_key: "artificial-key",
                context_window_tokens: 128000,
                max_input_tokens: limit,
                connect_timeout: std::time::Duration::from_secs(1),
                request_timeout: std::time::Duration::from_secs(1),
            })
        };
        assert!(
            build(
                ModelProtocol::OpenAiResponses,
                None,
                agent_model::ContextManagementMode::ServerCompaction
            )
            .is_err()
        );
        for protocol in [
            ModelProtocol::OpenAiChatCompletions,
            ModelProtocol::OpenAiResponses,
        ] {
            for limit in [None, Some(64000), Some(0), Some(128001)] {
                let result = build(
                    protocol,
                    limit,
                    agent_model::ContextManagementMode::LocalSummary,
                );
                if matches!(limit, Some(0 | 128001)) {
                    assert!(result.is_err());
                    continue;
                }
                let bundle = result.unwrap();
                assert_eq!(bundle.model.context_window_tokens(), 128000);
                assert_eq!(bundle.model.max_input_tokens(), limit);
            }
        }
    }
}
