use super::*;
use crate::{
    ChannelOutput, ChannelOutputDispatchError, ChannelOutputDispatcher, ChannelOutputFuture,
    ChannelSpeechRequirementFuture, ChannelSpeechSegment, DeviceDeliveryPreference,
    DeviceInputSource, DevicePublicKey, InputChannelSource, InputModality, NewPairedDevice,
    OutputPreference, ResolvedChannelDelivery, SubmitSessionInputRequest,
};
use agent_types::{TranscriptVisibility, UserMessageOrigin};

#[derive(Default)]
struct CapturingDispatcher {
    outputs: Mutex<Vec<ChannelOutput>>,
    speeches: Mutex<Vec<ChannelSpeechSegment>>,
    failure: Option<ChannelOutputDispatchError>,
    fail_after: Option<usize>,
}

impl CapturingDispatcher {
    fn cancelling() -> Self {
        Self {
            outputs: Mutex::new(Vec::new()),
            speeches: Mutex::new(Vec::new()),
            failure: Some(ChannelOutputDispatchError::Cancelled),
            fail_after: None,
        }
    }

    async fn wait_for_output(&self) -> ChannelOutput {
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if let Some(output) = self.outputs.lock().expect("output log").pop() {
                    return output;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("channel output")
    }
}

impl ChannelOutputDispatcher for CapturingDispatcher {
    fn dispatch(&self, output: ChannelOutput) -> ChannelOutputFuture {
        self.outputs.lock().expect("output log").push(output);
        let result = self.failure.map_or(Ok(()), Err);
        Box::pin(std::future::ready(result))
    }

    fn dispatch_speech(&self, segment: ChannelSpeechSegment) -> ChannelOutputFuture {
        let mut speeches = self.speeches.lock().expect("speech log");
        speeches.push(segment);
        let result = if self.fail_after.is_none_or(|n| speeches.len() >= n) {
            self.failure.map_or(Ok(()), Err)
        } else {
            Ok(())
        };
        Box::pin(std::future::ready(result))
    }

    fn requires_speech(
        &self,
        deliveries: Vec<ResolvedChannelDelivery>,
    ) -> ChannelSpeechRequirementFuture {
        Box::pin(std::future::ready(!deliveries.is_empty()))
    }
}

fn paired_device(device_id: &str, display_name: &str) -> NewPairedDevice {
    let mut public_key = [7; 32];
    public_key[0] = device_id
        .bytes()
        .fold(0_u8, |digest, byte| digest.wrapping_add(byte));
    NewPairedDevice {
        device_id: assistant_protocol::DeviceId::new(device_id).expect("device id"),
        display_name: display_name.to_owned(),
        public_key: DevicePublicKey::new(public_key),
        paired_at_ms: 1_000,
        assistant_id: None,
    }
}

fn device_session_input(
    session_id: assistant_protocol::SessionId,
    source: DeviceInputSource,
    message: &str,
) -> SubmitSessionInputRequest {
    SubmitSessionInputRequest {
        input: assistant_protocol::SubmitInputRequest {
            delivery: Default::default(),
            session_id,
            message: message.to_owned(),
            variant: assistant_protocol::AgentVariant::Build,
            mode: assistant_protocol::SubmitInputMode::Normal,
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        },
        source: InputChannelSource::Device(source),
    }
}

fn speak_call(message_id: &str, call_id: &str, text: &str) -> AssistantMessage {
    AssistantMessage {
        purpose: agent_types::AssistantMessagePurpose::ModelResponse,
        id: MessageId::new(message_id).expect("message id"),
        model: ModelIdentity::new(
            ProviderId::new("fixture").expect("provider id"),
            "fixture-model",
        ),
        parts: vec![AssistantPart::ToolCall(ToolCall {
            id: ToolCallId::new(call_id).expect("tool call id"),
            name: ToolName::new("speak").expect("tool name"),
            arguments: json!({"text": text}),
        })],
        finish_reason: FinishReason::ToolCalls,
        usage: None,
    }
}

#[tokio::test]
async fn controller_speak_dispatches_every_segment_in_tool_call_order() {
    let dispatcher = Arc::new(CapturingDispatcher::default());
    let runtime = runtime(Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        [
            ModelScript::Events(message_events(&speak_call(
                "speak-first-message",
                "speak-first-call",
                "第一版播报",
            ))),
            ModelScript::Events(message_events(&speak_call(
                "speak-last-message",
                "speak-last-call",
                "第二版播报",
            ))),
            ModelScript::Events(message_events(&speak_call(
                "speak-third-message",
                "speak-third-call",
                "最终简短播报。",
            ))),
            ModelScript::Events(message_events(&assistant_text(
                "speak-final-answer",
                "这是保留在 Desktop Conversation 中的完整回答。",
            ))),
        ],
    )))
    .with_channel_output_dispatcher(dispatcher.clone());
    let controller = runtime
        .create_session_inner(
            assistant_protocol::CreateSessionRequest::default(),
            crate::SessionRole::Controller,
            "主控会话",
        )
        .await
        .expect("controller");
    let device = runtime
        .register_paired_device(paired_device("device-speak", "播报终端"))
        .await
        .expect("paired device");
    let accepted = runtime
        .submit_started_session_input(device_session_input(
            controller.session.session_id.clone(),
            DeviceInputSource {
                device_id: device.device_id.clone(),
                client_input_id: "client-speak".to_owned(),
                modality: InputModality::Text,
                requested_output: OutputPreference::Audio,
            },
            "请给我完整说明，并准备一段播报",
        ))
        .await
        .expect("device input");
    let terminal = wait_for_terminal(
        &runtime,
        &controller.session.session_id,
        &accepted.run.run_id,
    )
    .await;
    assert_eq!(
        terminal.status,
        assistant_protocol::RunStatus::Completed,
        "unexpected terminal error: {:?}",
        terminal.error
    );
    let output = dispatcher.wait_for_output().await;
    assert_eq!(
        output.assistant_text.as_deref(),
        Some("这是保留在 Desktop Conversation 中的完整回答。")
    );
    assert!(output.speech_completed);
    let speeches = dispatcher.speeches.lock().expect("speech log");
    assert_eq!(speeches.len(), 3);
    assert_eq!(speeches[0].text, "第一版播报");
    assert_eq!(speeches[1].text, "第二版播报");
    assert_eq!(speeches[2].text, "最终简短播报。");
}

#[tokio::test]
async fn controller_speak_automatically_splits_long_text_without_repeating_it() {
    let dispatcher = Arc::new(CapturingDispatcher::default());
    let runtime = runtime(Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        [
            ModelScript::Events(message_events(&speak_call(
                "speak-first-message",
                "speak-first-call",
                &"甲".repeat(129),
            ))),
            ModelScript::Events(message_events(&speak_call(
                "speak-last-message",
                "speak-last-call",
                "第二版播报",
            ))),
            ModelScript::Events(message_events(&speak_call(
                "speak-third-message",
                "speak-third-call",
                "最终简短播报。",
            ))),
            ModelScript::Events(message_events(&assistant_text(
                "speak-final-answer",
                "这是保留在 Desktop Conversation 中的完整回答。",
            ))),
        ],
    )))
    .with_channel_output_dispatcher(dispatcher.clone());
    let controller = runtime
        .create_session_inner(
            assistant_protocol::CreateSessionRequest::default(),
            crate::SessionRole::Controller,
            "主控会话",
        )
        .await
        .expect("controller");
    let device = runtime
        .register_paired_device(paired_device("device-speak", "播报终端"))
        .await
        .expect("paired device");
    let accepted = runtime
        .submit_started_session_input(device_session_input(
            controller.session.session_id.clone(),
            DeviceInputSource {
                device_id: device.device_id.clone(),
                client_input_id: "client-speak".to_owned(),
                modality: InputModality::Text,
                requested_output: OutputPreference::Audio,
            },
            "请给我完整说明，并准备一段播报",
        ))
        .await
        .expect("device input");
    let terminal = wait_for_terminal(
        &runtime,
        &controller.session.session_id,
        &accepted.run.run_id,
    )
    .await;
    assert_eq!(
        terminal.status,
        assistant_protocol::RunStatus::Completed,
        "unexpected terminal error: {:?}",
        terminal.error
    );
    let output = dispatcher.wait_for_output().await;
    assert_eq!(
        output.assistant_text.as_deref(),
        Some("这是保留在 Desktop Conversation 中的完整回答。")
    );
    assert!(output.speech_completed);
    let speeches = dispatcher.speeches.lock().expect("speech log");
    assert_eq!(speeches.len(), 5);
    assert_eq!(
        speeches[..3]
            .iter()
            .map(|p| p.text.as_str())
            .collect::<String>(),
        "甲".repeat(129)
    );
    assert!(speeches.iter().all(|p| p.text.chars().count() <= 60));
    let ids = speeches
        .iter()
        .map(|p| p.segment_id.as_str())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(ids.len(), speeches.len());
    assert_eq!(speeches[3].text, "第二版播报");
    assert_eq!(speeches[4].text, "最终简短播报。");
}

#[tokio::test]
async fn interrupted_speak_is_a_successful_takeover_instead_of_a_tool_failure() {
    let dispatcher = Arc::new(CapturingDispatcher::cancelling());
    let runtime = runtime(Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        [
            ModelScript::Events(message_events(&speak_call(
                "interrupted-speak-message",
                "interrupted-speak-call",
                "这段播报被用户接管。",
            ))),
            ModelScript::Events(message_events(&assistant_text(
                "interrupted-speak-final",
                "用户接管后的正常结束。",
            ))),
        ],
    )))
    .with_channel_output_dispatcher(dispatcher.clone());
    let controller = runtime
        .create_session_inner(
            assistant_protocol::CreateSessionRequest::default(),
            crate::SessionRole::Controller,
            "主控会话",
        )
        .await
        .expect("controller");
    let device = runtime
        .register_paired_device(paired_device("device-takeover", "接管测试终端"))
        .await
        .expect("paired device");
    let accepted = runtime
        .submit_started_session_input(device_session_input(
            controller.session.session_id.clone(),
            DeviceInputSource {
                device_id: device.device_id,
                client_input_id: "client-takeover".to_owned(),
                modality: InputModality::Text,
                requested_output: OutputPreference::Audio,
            },
            "测试用户接管",
        ))
        .await
        .expect("device input");

    let terminal = wait_for_terminal(
        &runtime,
        &controller.session.session_id,
        &accepted.run.run_id,
    )
    .await;
    assert_eq!(
        terminal.status,
        assistant_protocol::RunStatus::Completed,
        "unexpected terminal error: {:?}",
        terminal.error
    );
    assert_eq!(dispatcher.speeches.lock().expect("speech log").len(), 1);
}

#[tokio::test]
async fn automatic_speak_stops_remaining_segments_when_user_takes_over() {
    let dispatcher = Arc::new(CapturingDispatcher {
        fail_after: Some(2),
        ..CapturingDispatcher::cancelling()
    });
    let runtime = runtime(Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        [
            ModelScript::Events(message_events(&speak_call(
                "interrupted-speak-message",
                "interrupted-speak-call",
                &"甲".repeat(129),
            ))),
            ModelScript::Events(message_events(&assistant_text(
                "interrupted-speak-final",
                "用户接管后的正常结束。",
            ))),
        ],
    )))
    .with_channel_output_dispatcher(dispatcher.clone());
    let controller = runtime
        .create_session_inner(
            assistant_protocol::CreateSessionRequest::default(),
            crate::SessionRole::Controller,
            "主控会话",
        )
        .await
        .expect("controller");
    let device = runtime
        .register_paired_device(paired_device("device-takeover", "接管测试终端"))
        .await
        .expect("paired device");
    let accepted = runtime
        .submit_started_session_input(device_session_input(
            controller.session.session_id.clone(),
            DeviceInputSource {
                device_id: device.device_id,
                client_input_id: "client-takeover".to_owned(),
                modality: InputModality::Text,
                requested_output: OutputPreference::Audio,
            },
            "测试用户接管",
        ))
        .await
        .expect("device input");

    let terminal = wait_for_terminal(
        &runtime,
        &controller.session.session_id,
        &accepted.run.run_id,
    )
    .await;
    assert_eq!(
        terminal.status,
        assistant_protocol::RunStatus::Completed,
        "unexpected terminal error: {:?}",
        terminal.error
    );
    assert_eq!(dispatcher.speeches.lock().expect("speech log").len(), 2);
}

#[tokio::test]
async fn twenty_first_speak_is_rejected_before_channel_dispatch() {
    let dispatcher = Arc::new(CapturingDispatcher::default());
    let mut scripts = (0..21)
        .map(|index| {
            ModelScript::Events(message_events(&speak_call(
                &format!("limited-speak-message-{index}"),
                &format!("limited-speak-call-{index}"),
                &format!("第{}段播报。", index + 1),
            )))
        })
        .collect::<Vec<_>>();
    scripts.push(ModelScript::Events(message_events(&assistant_text(
        "limited-speak-final-answer",
        "完整回答。",
    ))));
    let runtime = runtime(Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        scripts,
    )))
    .with_channel_output_dispatcher(dispatcher.clone());
    let controller = runtime
        .create_session_inner(
            assistant_protocol::CreateSessionRequest::default(),
            crate::SessionRole::Controller,
            "主控会话",
        )
        .await
        .expect("controller");
    let device = runtime
        .register_paired_device(paired_device("device-speak-limit", "播报上限终端"))
        .await
        .expect("paired device");
    let accepted = runtime
        .submit_started_session_input(device_session_input(
            controller.session.session_id.clone(),
            DeviceInputSource {
                device_id: device.device_id,
                client_input_id: "client-speak-limit".to_owned(),
                modality: InputModality::Text,
                requested_output: OutputPreference::Audio,
            },
            "验证播报分段上限",
        ))
        .await
        .expect("device input");

    assert_eq!(
        wait_for_terminal(
            &runtime,
            &controller.session.session_id,
            &accepted.run.run_id,
        )
        .await
        .status,
        assistant_protocol::RunStatus::Completed
    );
    let output = dispatcher.wait_for_output().await;
    assert!(output.speech_completed);
    let speeches = dispatcher.speeches.lock().expect("speech log");
    assert_eq!(speeches.len(), 20);
    assert_eq!(
        speeches.last().map(|segment| segment.text.as_str()),
        Some("第20段播报。")
    );
}

#[tokio::test]
async fn missing_speak_creates_one_hidden_delivery_reminder_in_the_same_output_cycle() {
    let dispatcher = Arc::new(CapturingDispatcher::default());
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        [
            ModelScript::Events(message_events(&assistant_text(
                "answer-before-reminder",
                "这是用户在 Desktop 中看到的完整回答。",
            ))),
            ModelScript::Events(message_events(&speak_call(
                "reminder-speak-message",
                "reminder-speak-call",
                "这是自然的简短播报。",
            ))),
            ModelScript::Events(message_events(&assistant_text("reminder-finished", ""))),
        ],
    ));
    let runtime = runtime(model.clone()).with_channel_output_dispatcher(dispatcher.clone());
    let controller = runtime
        .create_session_inner(
            assistant_protocol::CreateSessionRequest::default(),
            crate::SessionRole::Controller,
            "主控会话",
        )
        .await
        .expect("controller");
    let device = runtime
        .register_paired_device(paired_device("device-reminder", "提醒测试终端"))
        .await
        .expect("paired device");
    let accepted = runtime
        .submit_started_session_input(device_session_input(
            controller.session.session_id.clone(),
            DeviceInputSource {
                device_id: device.device_id,
                client_input_id: "client-reminder".to_owned(),
                modality: InputModality::Text,
                requested_output: OutputPreference::TextAndAudio,
            },
            "请给我回答",
        ))
        .await
        .expect("device input");
    assert_eq!(
        wait_for_terminal(
            &runtime,
            &controller.session.session_id,
            &accepted.run.run_id,
        )
        .await
        .status,
        assistant_protocol::RunStatus::Completed
    );
    let output = dispatcher.wait_for_output().await;
    assert_eq!(
        output.assistant_text.as_deref(),
        Some("这是用户在 Desktop 中看到的完整回答。")
    );
    assert!(output.speech_completed);
    let speeches = dispatcher.speeches.lock().expect("speech log");
    assert_eq!(speeches.len(), 1);
    assert_eq!(speeches[0].text, "这是自然的简短播报。");
    drop(speeches);

    let requests = model.take_requests();
    assert_eq!(requests.len(), 3);
    let reminder = requests[1]
        .conversation
        .messages
        .iter()
        .find_map(|message| match message {
            ConversationMessage::User(message)
                if message.origin == UserMessageOrigin::Runtime
                    && message.transcript_visibility == TranscriptVisibility::Hidden =>
            {
                Some(message)
            }
            _ => None,
        })
        .expect("hidden speech reminder");
    assert!(reminder.parts.iter().any(|part| {
        matches!(part, UserPart::InternalContext(part) if part.kind == "speech_delivery_reminder")
    }));
}

#[tokio::test]
async fn speech_delivery_reminder_is_not_repeated_when_the_model_still_omits_speak() {
    let dispatcher = Arc::new(CapturingDispatcher::default());
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        [
            ModelScript::Events(message_events(&assistant_text(
                "answer-without-speak",
                "完整回答",
            ))),
            ModelScript::Events(message_events(&assistant_text(
                "reminder-without-speak",
                "",
            ))),
        ],
    ));
    let runtime = runtime(model.clone()).with_channel_output_dispatcher(dispatcher.clone());
    let controller = runtime
        .create_session_inner(
            assistant_protocol::CreateSessionRequest::default(),
            crate::SessionRole::Controller,
            "主控会话",
        )
        .await
        .expect("controller");
    let device = runtime
        .register_paired_device(paired_device("device-one-reminder", "单次提醒终端"))
        .await
        .expect("paired device");
    runtime
        .submit_started_session_input(device_session_input(
            controller.session.session_id,
            DeviceInputSource {
                device_id: device.device_id,
                client_input_id: "client-one-reminder".to_owned(),
                modality: InputModality::Text,
                requested_output: OutputPreference::Audio,
            },
            "请回答",
        ))
        .await
        .expect("device input");
    let output = dispatcher.wait_for_output().await;
    assert_eq!(output.assistant_text.as_deref(), Some("完整回答"));
    assert!(!output.speech_completed);
    assert!(dispatcher.speeches.lock().expect("speech log").is_empty());
    assert_eq!(model.take_requests().len(), 2);
}

#[tokio::test]
async fn failed_run_does_not_retract_an_already_dispatched_speech_segment() {
    let dispatcher = Arc::new(CapturingDispatcher::default());
    let runtime = runtime(Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        [
            ModelScript::Events(message_events(&speak_call(
                "speak-before-failure",
                "speak-before-failure-call",
                "这段内容不应播放。",
            ))),
            ModelScript::FailEstablishment(ModelError::Auth("fixture failure".to_owned())),
        ],
    )))
    .with_channel_output_dispatcher(dispatcher.clone());
    let controller = runtime
        .create_session_inner(
            assistant_protocol::CreateSessionRequest::default(),
            crate::SessionRole::Controller,
            "主控会话",
        )
        .await
        .expect("controller");
    let device = runtime
        .register_paired_device(paired_device("device-failed-speak", "失败测试终端"))
        .await
        .expect("paired device");
    let accepted = runtime
        .submit_started_session_input(device_session_input(
            controller.session.session_id.clone(),
            DeviceInputSource {
                device_id: device.device_id,
                client_input_id: "client-failed-speak".to_owned(),
                modality: InputModality::Text,
                requested_output: OutputPreference::Audio,
            },
            "触发失败",
        ))
        .await
        .expect("device input");
    assert_eq!(
        wait_for_terminal(
            &runtime,
            &controller.session.session_id,
            &accepted.run.run_id,
        )
        .await
        .status,
        assistant_protocol::RunStatus::Failed
    );
    tokio::task::yield_now().await;
    assert!(dispatcher.outputs.lock().expect("output log").is_empty());
}

#[tokio::test]
async fn device_input_is_idempotent_and_keeps_its_frozen_output_preference() {
    let dispatcher = Arc::new(CapturingDispatcher::default());
    let store = Arc::new(crate::storage::VolatileRuntimeStore::default());
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(false),
        8_192,
        [ModelScript::Events(message_events(&assistant_text(
            "device-answer",
            "device response",
        )))],
    ));
    let runtime = runtime_with_store(
        model.clone(),
        store.clone(),
        RuntimeConfig::new(NonZeroUsize::new(32).expect("capacity")),
    )
    .await
    .with_channel_output_dispatcher(dispatcher.clone());
    let controller = runtime
        .create_session_inner(
            assistant_protocol::CreateSessionRequest::default(),
            crate::SessionRole::Controller,
            "主控会话",
        )
        .await
        .expect("controller");
    let device = runtime
        .register_paired_device(paired_device("device-living-room", "客厅终端"))
        .await
        .expect("paired device");
    let request = device_session_input(
        controller.session.session_id.clone(),
        DeviceInputSource {
            device_id: device.device_id.clone(),
            client_input_id: "client-input-1".to_owned(),
            modality: InputModality::SpeechTranscript,
            requested_output: OutputPreference::Audio,
        },
        "设备语音输入",
    );

    let first = runtime
        .submit_started_session_input(request.clone())
        .await
        .expect("first device input");
    let repeated = runtime
        .submit_started_session_input(request)
        .await
        .expect("idempotent device input");
    assert_eq!(repeated.input_id, first.input_id);
    assert_eq!(repeated.run.run_id, first.run.run_id);
    assert_eq!(
        wait_for_terminal(&runtime, &controller.session.session_id, &first.run.run_id,)
            .await
            .status,
        assistant_protocol::RunStatus::Completed
    );

    let output = dispatcher.wait_for_output().await;
    assert_eq!(output.assistant_text.as_deref(), Some("device response"));
    assert_eq!(
        output.deliveries,
        vec![ResolvedChannelDelivery::Device {
            device_id: device.device_id.clone(),
            preference: DeviceDeliveryPreference::Frozen(OutputPreference::Audio),
        }]
    );
    let requests = model.take_requests();
    assert_eq!(requests.len(), 1);
    let ConversationMessage::User(user) = &requests[0].conversation.messages[0] else {
        panic!("device model request must start with its UserMessage")
    };
    let channel = user
        .parts
        .iter()
        .find_map(|part| match part {
            UserPart::InternalContext(part) if part.kind == "channel_input" => Some(part),
            _ => None,
        })
        .expect("device channel context");
    assert_eq!(
        channel.text,
        "<channel_input>\nsource: intelligent_terminal\ninput_modality: speech_transcript\nreply_preference: audio\nreply_instruction: Call the speak tool with a concise, natural spoken reply for this turn before final completion.\n</channel_input>"
    );

    runtime
        .revoke_paired_device(device.device_id.clone())
        .await
        .expect("revoke source device");
    let source = runtime
        .list_conversation_page(assistant_protocol::ListConversationPageRequest {
            owner: assistant_protocol::ConversationOwner::MainSession {
                session_id: controller.session.session_id,
            },
            cursor: None,
            turn_limit: Some(20),
        })
        .await
        .expect("conversation after revoke")
        .snapshot
        .value
        .items
        .into_iter()
        .find_map(|item| match item {
            assistant_protocol::ConversationItem::User(user) => Some(user.source),
            _ => None,
        })
        .expect("device input source");
    assert_eq!(
        source,
        assistant_protocol::ConversationInputSourceSnapshot::Device {
            device_id: device.device_id,
            device_name: "已移除设备".to_owned(),
            modality: assistant_protocol::InputModalitySnapshot::SpeechTranscript,
            requested_output: assistant_protocol::OutputPreferenceSnapshot::Audio,
        }
    );
    super::super::recovery::recover_registries(
        store.load_runtime().await.expect("recover revoked history"),
    )
    .expect("revoked source remains recoverable");
}

#[tokio::test]
async fn trusted_device_input_can_target_a_standard_session() {
    let runtime = runtime(Arc::new(ScriptedModelService::new(
        model_capabilities(false),
        8_192,
        [ModelScript::Events(message_events(&assistant_text(
            "standard-device-answer",
            "standard session response",
        )))],
    )));
    let session = runtime
        .create_session(assistant_protocol::CreateSessionRequest::default())
        .await
        .expect("standard session");
    let device = runtime
        .register_paired_device(paired_device("device-standard", "普通会话终端"))
        .await
        .expect("paired device");
    let accepted = runtime
        .submit_started_session_input(device_session_input(
            session.session.session_id.clone(),
            DeviceInputSource {
                device_id: device.device_id,
                client_input_id: "client-standard".to_owned(),
                modality: InputModality::Text,
                requested_output: OutputPreference::Text,
            },
            "发送到普通会话",
        ))
        .await
        .expect("device input for a standard session");

    assert_eq!(
        wait_for_terminal(&runtime, &session.session.session_id, &accepted.run.run_id,)
            .await
            .status,
        assistant_protocol::RunStatus::Completed
    );
    let recovered = runtime
        .store
        .load_runtime()
        .await
        .expect("recover device input facts");
    super::super::recovery::recover_registries(recovered)
        .expect("standard-session Device input survives Runtime recovery");
}

async fn create_assistant(
    runtime: &AssistantRuntime,
    name: &str,
) -> assistant_protocol::AssistantId {
    runtime
        .create_assistant(
            serde_json::from_value(json!({
                "name": name, "idempotency_key": format!("create-{name}"),
            }))
            .expect("create request"),
        )
        .await
        .expect("create assistant")
        .assistant_id
}

/// v0.37.0：终端只属于一个助理；换助理需先移出，撤销与删除助理都让它回到未归属。
#[tokio::test]
async fn terminal_belongs_to_one_assistant_until_removed() {
    let runtime = Arc::new(runtime(empty_model()));
    let first = create_assistant(&runtime, "家务").await;
    let second = create_assistant(&runtime, "写作").await;
    let mut paired = paired_device("device-room", "客厅");
    paired.assistant_id = Some(first.clone());
    let device = runtime
        .register_paired_device(paired)
        .await
        .expect("pair into assistant");
    assert_eq!(device.assistant_id.as_ref(), Some(&first));

    let error = runtime
        .assign_paired_device(device.device_id.clone(), Some(second.clone()))
        .await
        .expect_err("already assigned elsewhere");
    assert!(matches!(error, RuntimeError::DeviceAssignedElsewhere));
    let same = runtime
        .assign_paired_device(device.device_id.clone(), Some(first.clone()))
        .await
        .expect("same owner is a no-op");
    assert_eq!(same.updated_at_ms, device.updated_at_ms);

    runtime
        .assign_paired_device(device.device_id.clone(), None)
        .await
        .expect("remove");
    let moved = runtime
        .assign_paired_device(device.device_id.clone(), Some(second.clone()))
        .await
        .expect("join another assistant");
    assert_eq!(moved.assistant_id.as_ref(), Some(&second));

    let prepared = runtime
        .prepare_delete_assistant(assistant_protocol::PrepareDeleteAssistantRequest {
            assistant_id: second.clone(),
        })
        .await
        .expect("prepare delete");
    runtime
        .delete_assistant(assistant_protocol::DeleteAssistantRequest {
            assistant_id: second.clone(),
            confirmation_token: prepared.confirmation_token,
        })
        .await
        .expect("delete assistant");
    let device_id = device.device_id.clone();
    assert_eq!(
        runtime
            .paired_device(&device_id)
            .expect("registry")
            .expect("still paired")
            .assistant_id,
        None
    );

    runtime
        .assign_paired_device(device_id.clone(), Some(first.clone()))
        .await
        .expect("join again");
    runtime
        .revoke_paired_device(device_id.clone())
        .await
        .expect("revoke");
    assert_eq!(
        runtime
            .registered_device(&device_id)
            .expect("registry")
            .expect("kept")
            .assistant_id,
        None
    );
    let missing = assistant_protocol::AssistantId::new("missing").expect("id");
    let mut other = paired_device("device-study", "书房");
    other.assistant_id = Some(missing);
    assert!(matches!(
        runtime.register_paired_device(other).await,
        Err(RuntimeError::AssistantNotFound)
    ));
}

/// 只做分段规划的端口：终端文字合为一段，文件单独成段；发送不在此测试。
struct PlanOnlyPort;

impl crate::ChatChannelPort for PlanOnlyPort {
    fn plan(
        &self,
        _platform: assistant_protocol::AssistantChannelPlatform,
        parts: &[crate::ChatPartKind],
    ) -> Vec<crate::PlannedFragment> {
        parts
            .iter()
            .enumerate()
            .map(|(index, kind)| crate::PlannedFragment {
                part_start: index,
                part_end: index + 1,
                kind: match kind {
                    crate::ChatPartKind::File => crate::ChatFragmentKind::File,
                    _ => crate::ChatFragmentKind::Text,
                },
            })
            .collect()
    }

    fn send(&self, _request: crate::ChannelSendRequest) -> crate::ChannelSendFuture {
        Box::pin(std::future::ready(crate::ChannelSendOutcome::Unknown))
    }
}

/// v0.37.0：终端来信并入所属助理的主人私聊并标明终端；重发同一输入不重复；
/// 未归属的终端得到明确拒绝；助理的回复回到这台终端，移出后退回内置私聊。
#[tokio::test]
async fn terminal_speech_joins_the_owner_chat_and_replies_go_back_to_it() {
    let runtime = Arc::new(runtime(empty_model()));
    let assistant = create_assistant(&runtime, "家务").await;
    let device = runtime
        .register_paired_device(paired_device("device-hall", "门厅"))
        .await
        .expect("pair");
    let inbound = |client_input_id: &str| crate::DeviceInbound {
        device_id: device.device_id.clone(),
        client_input_id: client_input_id.to_owned(),
        text: "明天几点开会".to_owned(),
    };
    let error = runtime
        .accept_device_message(inbound("input-0"))
        .await
        .expect_err("unassigned terminal");
    assert!(matches!(error, RuntimeError::DeviceUnassigned));

    runtime
        .assign_paired_device(device.device_id.clone(), Some(assistant.clone()))
        .await
        .expect("join");
    let message = runtime
        .accept_device_message(inbound("input-1"))
        .await
        .expect("accepted");
    assert_eq!(
        message.sender,
        assistant_protocol::AssistantChatSender::Owner
    );
    assert_eq!(
        message.channel,
        Some(assistant_protocol::AssistantChannelPlatform::Device)
    );
    assert_eq!(message.channel_device_id.as_ref(), Some(&device.device_id));
    let again = runtime
        .accept_device_message(inbound("input-1"))
        .await
        .expect("retry");
    assert_eq!(again.message_id, message.message_id);

    let port: Arc<dyn crate::ChatChannelPort> = Arc::new(PlanOnlyPort);
    let kinds = [crate::ChatPartKind::Text, crate::ChatPartKind::File];
    let destination = |devices: Vec<assistant_protocol::DeviceId>| {
        let runtime = runtime.clone();
        let port = port.clone();
        let assistant = assistant.clone();
        async move {
            super::assistant_chat::outbound::resolve_destination(
                runtime.store.as_ref(),
                Some(&port),
                super::assistant_chat::outbound::DestinationRequest {
                    assistant: &assistant,
                    devices: &devices,
                    target: None,
                    source: None,
                    reply_to: None,
                    run_source: Some(message.sequence),
                    parts: &kinds,
                },
            )
            .await
        }
    };
    match destination(runtime.assistant_devices(&assistant)).await {
        Ok(super::assistant_chat::outbound::Destination::External {
            platform,
            device_id,
            fragments,
        }) => {
            assert_eq!(
                platform,
                assistant_protocol::AssistantChannelPlatform::Device
            );
            assert_eq!(device_id.as_ref(), Some(&device.device_id));
            assert_eq!(fragments.len(), 2);
        }
        _ => panic!("reply should go back to the terminal"),
    }
    runtime
        .assign_paired_device(device.device_id.clone(), None)
        .await
        .expect("remove");
    assert!(matches!(
        destination(runtime.assistant_devices(&assistant)).await,
        Ok(super::assistant_chat::outbound::Destination::Builtin)
    ));
}

/// v0.37.0 M3：去向为显式目标 → 本轮主人来信的渠道 → 托管渠道；托管渠道指向的终端被移出后
/// 退回内置私聊；显式 `device` 在只有一台终端时直接用它。
#[tokio::test]
async fn unaddressed_messages_follow_the_run_source_then_the_default_channel() {
    use super::assistant_chat::outbound::{Destination, DestinationRequest, resolve_destination};
    use assistant_protocol::{AssistantChannelPlatform, AssistantDefaultChannel};
    let runtime = Arc::new(runtime(empty_model()));
    let assistant = create_assistant(&runtime, "家务").await;
    let mut paired = paired_device("device-hall", "门厅");
    paired.assistant_id = Some(assistant.clone());
    let device = runtime.register_paired_device(paired).await.expect("pair");
    let other = create_assistant(&runtime, "写作").await;
    let update = |id: &assistant_protocol::AssistantId, channel| {
        serde_json::from_value::<assistant_protocol::UpdateAssistantRequest>(json!({
            "assistant_id": id, "default_channel": channel,
        }))
        .expect("update request")
    };
    let error = runtime
        .update_assistant(update(
            &other,
            json!({"kind": "device", "device_id": "device-hall"}),
        ))
        .await
        .expect_err("another assistant's terminal");
    assert!(matches!(error, RuntimeError::InvalidRequest { .. }));
    let error = runtime
        .update_assistant(update(
            &assistant,
            json!({"kind": "platform", "platform": "dingtalk"}),
        ))
        .await
        .expect_err("not connected");
    assert!(matches!(error, RuntimeError::InvalidRequest { .. }));
    let snapshot = runtime
        .update_assistant(update(
            &assistant,
            json!({"kind": "device", "device_id": "device-hall"}),
        ))
        .await
        .expect("terminal as default channel");
    assert_eq!(
        snapshot.default_channel,
        AssistantDefaultChannel::Device {
            device_id: device.device_id.clone()
        }
    );

    let owner = runtime
        .send_assistant_message(assistant_protocol::SendAssistantMessageRequest {
            assistant_id: assistant.clone(),
            idempotency_key: assistant_protocol::IdempotencyKey::new("desk-1").unwrap(),
            parts: vec![assistant_protocol::AssistantChatInputPart::Text {
                text: "帮我查一下".to_owned(),
            }],
            reply_to_message_id: None,
        })
        .await
        .expect("desktop message");
    let port: Arc<dyn crate::ChatChannelPort> = Arc::new(PlanOnlyPort);
    let kinds = [crate::ChatPartKind::Text];
    let resolve = |target: Option<&'static str>, run_source: Option<i64>| {
        let runtime = runtime.clone();
        let port = port.clone();
        let assistant = assistant.clone();
        async move {
            let devices = runtime.assistant_devices(&assistant);
            resolve_destination(
                runtime.store.as_ref(),
                Some(&port),
                DestinationRequest {
                    assistant: &assistant,
                    devices: &devices,
                    target,
                    source: None,
                    reply_to: None,
                    run_source,
                    parts: &kinds,
                },
            )
            .await
        }
    };
    let is_terminal = |destination: &Result<Destination, _>| matches!(destination, Ok(Destination::External { platform: AssistantChannelPlatform::Device, device_id: Some(id), .. }) if id == &device.device_id);
    // 本轮由桌面来信触发：回到内置私聊，不去托管渠道。
    assert!(matches!(
        resolve(None, Some(owner.sequence)).await,
        Ok(Destination::Builtin)
    ));
    // 没有本轮来源（定时任务等）：去托管渠道。
    assert!(is_terminal(&resolve(None, None).await));
    // 显式指定只对这一条有效。
    assert!(is_terminal(
        &resolve(Some("device"), Some(owner.sequence)).await
    ));
    assert!(matches!(
        resolve(Some("builtin"), None).await,
        Ok(Destination::Builtin)
    ));
    assert!(matches!(
        resolve(Some("device:device-none"), None).await,
        Err(super::assistant_chat::outbound::DestinationError::TargetUnavailable)
    ));

    runtime
        .assign_paired_device(device.device_id.clone(), None)
        .await
        .expect("remove");
    assert!(matches!(
        resolve(None, None).await,
        Ok(Destination::Builtin)
    ));
}
