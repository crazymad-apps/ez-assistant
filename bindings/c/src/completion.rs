//! Relay canonical SDK model events to the C host and the Agent Core execution.
use super::Host;
use agent_model::{
    ModelCallContext, ModelCapabilities, ModelError, ModelEvent, ModelEventStream, ModelRequest,
    ModelService, ModelStreamFuture,
};
use agent_sdk::model::ModelConnection;
use agent_sdk::model::messages::{Message, ModelInput};
use agent_types::{ModelIdentity, ToolCallId};
use futures_util::StreamExt;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;

pub(super) type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Deserialize)]
pub(super) struct Completion {
    config: ModelConnection,
    #[serde(flatten)]
    input: ModelInput,
    stream_text: bool,
    #[serde(default)]
    stream_activity: bool,
}

pub(super) async fn run(input: Completion, host: Host) -> Result<Message, Error> {
    let native = NativeModel::new(
        input.config,
        host.clone(),
        input.stream_text,
        input.stream_activity,
    )?;
    let mut stream = native
        .events(input.input, ModelCallContext::new(host.cancel.clone()))
        .await?;
    while let Some(event) = stream.next().await {
        match event? {
            (_, Some(message)) => return Ok(message),
            (ModelEvent::TurnFailed { error }, _) => return Err(error.into()),
            _ => {}
        }
    }
    Err("model stream closed without a terminal event".into())
}

impl Host {
    async fn activity(&self, kind: &str, tool: Option<&str>) -> Result<(), ModelError> {
        self.request::<bool>(
            serde_json::json!({"op":"activity","activity":{"kind":kind,"tool":tool}}),
        )
        .await
        .map(|_| ())
        .map_err(|_| ModelError::Cancelled)
    }
}

/// Attach the registered model service to the Core loop. The host supplies its current
/// history and step-specific tool schemas, and receives the exact message for its session.
pub(super) struct NativeModel {
    service: Arc<dyn ModelService>,
    identity: ModelIdentity,
    compatible_chat: bool,
    host: Host,
    stream_text: bool,
    stream_activity: bool,
}
impl NativeModel {
    pub(super) fn new(
        config: ModelConnection,
        host: Host,
        stream_text: bool,
        stream_activity: bool,
    ) -> Result<Self, Error> {
        let service = config.connect()?;
        Ok(Self {
            service,
            compatible_chat: config.compatible_chat_stream
                && config.protocol == agent_sdk::ModelProtocol::OpenAiChatCompletions,
            identity: ModelIdentity::new(config.provider, config.model),
            host,
            stream_text,
            stream_activity,
        })
    }

    async fn events(
        &self,
        input: ModelInput,
        ctx: ModelCallContext,
    ) -> Result<
        impl futures_util::Stream<Item = Result<(ModelEvent, Option<Message>), ModelError>>
        + Unpin
        + Send
        + 'static,
        ModelError,
    > {
        let offered_tools = !input.tools.is_empty();
        let request = input
            .into_request(self.identity.clone(), self.compatible_chat)
            .map_err(|err| ModelError::Config(err.to_string()))?;
        if self.stream_activity {
            self.host.activity("thinking", None).await?;
        }
        let mut stream = self.service.stream(request, ctx).await?;
        let stream_activity = self.stream_activity;
        let host = self.host.clone();
        let stream_text = self.stream_text;
        Ok(Box::pin(async_stream::try_stream! {
            let mut raw = HashMap::<ToolCallId, String>::new();
            // Phase boundaries are enough for progress. Never send reasoning text or arguments.
            let mut phase = "thinking";
            while let Some(event) = stream.next().await {
                if stream_activity {
                    let next = match &event {
                        ModelEvent::ReasoningStarted { .. } | ModelEvent::ReasoningDelta { .. } => Some(("thinking", None)),
                        ModelEvent::TextDelta { delta, .. } if !delta.is_empty() => Some(("writing", None)),
                        ModelEvent::ToolCallStarted { name, .. } => Some(("tool_call", Some(name.as_str()))),
                        _ => None,
                    };
                    if let Some((kind, name)) = next && (kind != phase || name.is_some()) {
                        host.activity(kind, name).await?;
                        phase = kind;
                    }
                }
                let mut reply = None;
                match &event {
                    ModelEvent::TextDelta { delta, .. } if stream_text => {
                        host.request::<bool>(serde_json::json!({"op":"text","delta":delta}))
                            .await.map_err(|_| ModelError::Cancelled)?;
                    }
                    ModelEvent::ToolCallDelta { id, arguments_delta } => {
                        raw.entry(id.clone()).or_default().push_str(arguments_delta);
                    }
                    ModelEvent::TurnFinished { message } => {
                        let message = Message::from_assistant(message.clone(), std::mem::take(&mut raw), offered_tools)
                            .map_err(|err| ModelError::Protocol(err.to_string()))?;
                        reply = Some(message);
                    }
                    _ => {}
                }
                yield (event, reply);
            }
        }))
    }
}

impl ModelService for NativeModel {
    fn capabilities(&self) -> &ModelCapabilities {
        self.service.capabilities()
    }
    fn context_window_tokens(&self) -> u64 {
        self.service.context_window_tokens()
    }
    fn stream(&self, request: ModelRequest, ctx: ModelCallContext) -> ModelStreamFuture<'_> {
        Box::pin(async move {
            let names: Vec<_> = request.tools.iter().map(|tool| &tool.name).collect();
            let input: ModelInput = self
                .host
                .request(serde_json::json!({"op":"model_input","tools":names}))
                .await
                .map_err(|_| ModelError::Cancelled)?;
            let mut events = self.events(input, ctx).await?;
            let host = self.host.clone();
            let stream = async_stream::stream! {
                while let Some(result) = events.next().await {
                    match result {
                        Ok((event, reply)) => {
                            if let Some(message) = reply
                                && host.request::<bool>(serde_json::json!({"op":"assistant","message":message})).await.is_err()
                            {
                                yield ModelEvent::TurnFailed { error: ModelError::Cancelled };
                                return;
                            }
                            yield event;
                        }
                        Err(error) => {
                            yield ModelEvent::TurnFailed { error };
                            return;
                        }
                    }
                }
            };
            Ok(Box::pin(stream) as ModelEventStream)
        })
    }
}
