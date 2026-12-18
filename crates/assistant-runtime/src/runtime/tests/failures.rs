use std::sync::atomic::{AtomicUsize, Ordering};

use agent_model::{ModelEvent, ModelEventStream};

use super::{store::FaultInjectingStore, *};

struct GatedCompletionModel {
    capabilities: ModelCapabilities,
    events: Vec<ModelEvent>,
    entered: Arc<Notify>,
    release: Arc<Notify>,
    calls: AtomicUsize,
}

impl ModelService for GatedCompletionModel {
    fn capabilities(&self) -> &ModelCapabilities {
        &self.capabilities
    }

    fn context_window_tokens(&self) -> u64 {
        8_192
    }

    fn stream(&self, _request: ModelRequest, _context: ModelCallContext) -> ModelStreamFuture<'_> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let events = self.events.clone();
        let entered = self.entered.clone();
        let release = self.release.clone();
        Box::pin(async move {
            entered.notify_one();
            release.notified().await;
            Ok(Box::pin(futures_util::stream::iter(events)) as ModelEventStream)
        })
    }
}

#[tokio::test]
async fn failed_stream_output_is_committed_once_and_only_text_enters_the_next_request() {
    let mut partial = assistant_text("failed-partial", "partial answer");
    partial.parts.insert(
        0,
        AssistantPart::Reasoning(agent_types::ReasoningPart {
            id: agent_types::PartId::new("partial-reasoning").unwrap(),
            source: agent_types::ReasoningSource::Summary,
            text: "partial reasoning".into(),
        }),
    );
    let mut events = message_events(&partial);
    *events.last_mut().unwrap() = ModelEvent::TurnFailed {
        error: ModelError::Protocol("fixture interruption".into()),
    };
    partial.finish_reason = agent_types::FinishReason::Failed;
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(false),
        8_192,
        [
            ModelScript::Events(events),
            ModelScript::Events(message_events(&assistant_text(
                "next-answer",
                "next answer",
            ))),
        ],
    ));
    let runtime = runtime(model.clone());
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let mut request = SubmitInputRequest {
        delivery: Default::default(),
        session_id: session_id.clone(),
        message: "first question".into(),
        mode: assistant_protocol::SubmitInputMode::Normal,
        variant: assistant_protocol::AgentVariant::Build,
        attachment_ids: vec![],
        quotes: vec![],
        skill_name: None,
        mcp_server_key: None,
        idempotency_key: None,
    };
    let first = runtime.submit_started_input(request.clone()).await.unwrap();
    let run_id = first.run.run_id;
    assert_eq!(
        wait_for_terminal(&runtime, &session_id, &run_id)
            .await
            .status,
        assistant_protocol::RunStatus::Failed
    );
    let history = runtime.conversation_snapshot(&session_id).await.unwrap();
    assert_eq!(
        &history.messages[1..],
        &[ConversationMessage::Assistant(partial.clone())]
    );
    let view = runtime
        .get_session_view(GetSessionViewRequest {
            session_id: session_id.clone(),
        })
        .await
        .unwrap()
        .snapshot
        .value;
    assert!(
        matches!(&view.conversation.items[1], assistant_protocol::ConversationItem::Assistant(message)
        if message.run_id.as_ref() == Some(&run_id) && message.step == Some(1)
            && message.status == Some(assistant_protocol::RunStatus::Failed))
    );
    request.message = "next question".into();
    let next = runtime.submit_started_input(request).await.unwrap();
    assert_eq!(
        wait_for_terminal(&runtime, &session_id, &next.run.run_id)
            .await
            .status,
        assistant_protocol::RunStatus::Completed
    );
    partial.parts.remove(0);
    let requests = model.take_requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].conversation.messages[1],
        ConversationMessage::Assistant(partial)
    );
}

#[tokio::test]
async fn failed_partial_output_settlement_does_not_publish_a_terminal_run() {
    let store = Arc::new(FaultInjectingStore::fail_settlement());
    let mut script = message_events(&assistant_text("not-committed", "uncommitted output"));
    *script.last_mut().unwrap() = ModelEvent::TurnFailed {
        error: ModelError::Protocol("fixture interruption".into()),
    };
    let runtime = runtime_with_store(
        Arc::new(ScriptedModelService::new(
            model_capabilities(false),
            8_192,
            [ModelScript::Events(script)],
        )),
        store.clone(),
        RuntimeConfig::new(NonZeroUsize::new(32).unwrap()),
    )
    .await;
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let mut events = runtime.subscribe_events();
    let accepted = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session_id.clone(),
            message: "fixture input".into(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let session = runtime.session_for_test(&session_id).await;
    tokio::time::timeout(Duration::from_secs(1), async {
        while !session.lock_state().unwrap().is_faulted {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    while let Ok(event) = events.try_recv() {
        assert!(
            !matches!(event, RuntimeEvent::RunFinished { run_id, .. } if run_id == accepted.run.run_id)
        );
    }
    let persisted = store.load_session_state(&session_id).await.unwrap();
    assert_eq!(
        persisted
            .state
            .runs
            .iter()
            .find(|run| run.run_id == accepted.run.run_id)
            .unwrap()
            .status,
        assistant_protocol::RunStatus::Running
    );
    let history = store.load_conversation(&session_id).await.unwrap();
    assert!(matches!(
        history.messages.as_slice(),
        [ConversationMessage::User(_)]
    ));
}

#[tokio::test]
async fn intervention_waiter_returns_queued_input_on_old_run_settlement_fault() {
    use assistant_protocol::{
        IdempotencyKey, InputDelivery, InterventionNotExecuted, SubmitInputMode,
    };

    let entered = Arc::new(Notify::new());
    let store = Arc::new(FaultInjectingStore::fail_settlement());
    let runtime = runtime_with_store(
        Arc::new(CancellationAwareModel {
            capabilities: model_capabilities(false),
            entered: entered.clone(),
        }),
        store.clone(),
        RuntimeConfig::new(NonZeroUsize::new(32).unwrap()),
    )
    .await;
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let mut request = SubmitInputRequest {
        delivery: InputDelivery::Queued,
        mode: SubmitInputMode::Normal,
        session_id: session_id.clone(),
        message: "old execution".into(),
        variant: AgentVariant::Build,
        attachment_ids: vec![],
        quotes: vec![],
        skill_name: None,
        mcp_server_key: None,
        idempotency_key: None,
    };
    runtime.submit_started_input(request.clone()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    request.delivery = InputDelivery::Intervention;
    request.message = "retained guidance".into();
    request.idempotency_key = Some(IdempotencyKey::new("fault-guidance").unwrap());
    let result = tokio::time::timeout(Duration::from_secs(3), runtime.submit_input(request))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        result.not_executed,
        Some(InterventionNotExecuted::SessionFaulted)
    );
    assert!(result.run.is_none());
    assert!(result.user_message.is_none());
    let stored = store.load_session_state(&session_id).await.unwrap();
    assert!(
        stored
            .state
            .inputs
            .iter()
            .any(|input| input.input_id == result.input_id
                && input.state == crate::StoredInputState::Queued)
    );
    assert!(
        !stored
            .state
            .runs
            .iter()
            .any(|run| run.input_id == result.input_id)
    );
}

#[tokio::test]
async fn complete_response_racing_cancellation_is_committed_only_once() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let completed = assistant_text_with_usage("raced-completion", "complete answer", 100);
    let runtime = runtime(Arc::new(GatedCompletionModel {
        capabilities: model_capabilities(false),
        events: message_events(&completed),
        entered: entered.clone(),
        release: release.clone(),
        calls: AtomicUsize::new(0),
    }));
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let run = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session_id.clone(),
            message: "complete while stopping".into(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .run;
    tokio::time::timeout(Duration::from_secs(1), entered.notified())
        .await
        .unwrap();
    let request = CancelRunRequest {
        session_id: session_id.clone(),
        run_id: run.run_id.clone(),
    };
    // 让取消先排在结算 gate 上，同时让 Core 先读到模型的完整终态。
    let session = runtime.session_for_test(&session_id).await;
    let mutation = session.mutation().await;
    let mut events = runtime.subscribe_events();
    let cancellation = runtime.cancel_run(request.clone());
    tokio::pin!(cancellation);
    assert!(futures_util::poll!(&mut cancellation).is_pending());
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if matches!(events.recv().await.unwrap(), RuntimeEvent::UsageUpdated { run_id, .. } if run_id == run.run_id) {
                break;
            }
        }
    }).await.unwrap();
    drop(mutation);
    assert_eq!(
        cancellation.await.unwrap().run.status,
        assistant_protocol::RunStatus::Cancelling
    );
    let settled = wait_for_terminal(&runtime, &session_id, &run.run_id).await;
    assert_eq!(settled.status, assistant_protocol::RunStatus::Completed);
    assert_eq!(runtime.cancel_run(request).await.unwrap().run, settled);
    let history = runtime.conversation_snapshot(&session_id).await.unwrap();
    assert_eq!(
        &history.messages[1..],
        &[ConversationMessage::Assistant(completed)]
    );
}

#[tokio::test]
async fn failed_run_history_is_compacted_before_overflow_failure_settles() {
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(false),
        8_192,
        [
            ModelScript::FailEstablishment(ModelError::Provider {
                message: "fixture failure".to_owned(),
                status: Some(500),
            }),
            ModelScript::FailEstablishment(ModelError::ContextOverflow {
                message: "fixture overflow".to_owned(),
            }),
            ModelScript::FailEstablishment(ModelError::Provider {
                message: "fixture compaction failure".to_owned(),
                status: Some(400),
            }),
        ],
    ));
    let runtime = runtime(model.clone());
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session");

    let failed = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session.session.session_id.clone(),
            message: "fail once".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("failed run accepted");
    let failed = wait_for_terminal(&runtime, &session.session.session_id, &failed.run.run_id).await;
    assert_eq!(failed.status, assistant_protocol::RunStatus::Failed);
    assert!(failed.error.is_some());

    let compact = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session.session.session_id.clone(),
            message: "overflow once".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("compaction run accepted");
    let compact =
        wait_for_terminal(&runtime, &session.session.session_id, &compact.run.run_id).await;
    assert_eq!(compact.status, assistant_protocol::RunStatus::Failed);
    assert_eq!(
        compact.error.as_ref().map(|error| error.code),
        Some(assistant_protocol::RuntimeErrorCode::ContextCompactionFailed)
    );
    assert!(
        compact
            .error
            .as_ref()
            .is_some_and(|error| error.message.contains("status=400"))
    );
    assert_eq!(model.take_requests().len(), 3);
    assert_eq!(
        runtime
            .conversation_snapshot(&session.session.session_id)
            .await
            .expect("conversation")
            .messages
            .len(),
        2
    );
}

#[tokio::test]
async fn threshold_compaction_replaces_history_and_continues_the_same_run() {
    let mut first = assistant_text("assistant-before-compaction", "long prior answer");
    first.usage = Some(agent_types::TokenUsage {
        input_tokens: 7_000,
        output_tokens: 500,
        total_tokens: 7_500,
        cached_input_tokens: Some(6_000),
        reasoning_tokens: None,
    });
    let summary = assistant_text("summary-generated", "prior request and answer summarized");
    let final_message = assistant_text("assistant-after-compaction", "continued after compaction");
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(false),
        8_192,
        [
            ModelScript::Events(message_events(&first)),
            ModelScript::Events(message_events(&summary)),
            ModelScript::Events(message_events(&final_message)),
        ],
    ));
    let runtime = runtime(model.clone());
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session");

    let first_run = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session.session.session_id.clone(),
            message: "first turn".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("first run accepted");
    assert_eq!(
        wait_for_terminal(&runtime, &session.session.session_id, &first_run.run.run_id)
            .await
            .status,
        assistant_protocol::RunStatus::Completed
    );

    let mut events = runtime.subscribe_events();
    let continued = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session.session.session_id.clone(),
            message: "continue".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("continuation accepted");
    let continued =
        wait_for_terminal(&runtime, &session.session.session_id, &continued.run.run_id).await;
    assert_eq!(continued.status, assistant_protocol::RunStatus::Completed);

    let conversation = runtime
        .conversation_snapshot(&session.session.session_id)
        .await
        .expect("compacted conversation");
    agent_context::ContextLayout::build(&conversation)
        .expect("compacted parent conversation remains structurally valid");
    assert!(matches!(
        conversation.messages.first(),
        Some(ConversationMessage::ContextSummary(summary))
            if summary.text == "prior request and answer summarized"
    ));
    assert!(matches!(
        conversation.messages.last(),
        Some(ConversationMessage::Assistant(message))
            if message.id.as_str() == "assistant-after-compaction"
    ));
    let requests = model.take_requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[1].tools.is_empty());
    assert_eq!(requests[1].tool_choice, ToolChoice::None);
    let view = runtime
        .get_session_view(GetSessionViewRequest {
            session_id: session.session.session_id.clone(),
        })
        .await
        .expect("compacted session view")
        .snapshot
        .value;
    assert_eq!(view.conversation_generation, 2);
    assert!(view.conversation.items.iter().any(|item| matches!(
        item,
        assistant_protocol::ConversationItem::ContextSummary { .. }
    )));
    assert!(view.session.active_compaction.is_none());
    let mut saw_started = false;
    let mut saw_finished = false;
    while let Ok(event) = events.try_recv() {
        match event {
            assistant_protocol::RuntimeEvent::SessionCompactionStarted { compaction, .. } => {
                saw_started = true;
                assert!(matches!(
                    compaction.trigger,
                    assistant_protocol::SessionCompactionTriggerSnapshot::Automatic {
                        reason:
                            assistant_protocol::SessionCompactionReasonSnapshot::ThresholdReached,
                        ..
                    }
                ));
            }
            assistant_protocol::RuntimeEvent::SessionCompactionFinished {
                outcome: assistant_protocol::SessionCompactionFinishedOutcome::Compacted { .. },
                ..
            } => saw_finished = true,
            _ => {}
        }
    }
    assert!(saw_started && saw_finished);
}

#[tokio::test]
async fn one_user_long_run_can_compact_three_times_without_replaying_tools_or_resetting_steps() {
    let call = |number: u32| {
        let mut message = assistant_tool_call(&format!("long-call-{number}"), "large_result_tool");
        let AssistantPart::ToolCall(call) = &mut message.parts[0] else {
            unreachable!();
        };
        call.id = ToolCallId::new(format!("unique-call-{number}")).unwrap();
        call.arguments = json!({"value": number});
        message
    };
    let mut scripts = vec![
        ModelScript::Events(message_events(&call(1))),
        ModelScript::Events(message_events(&call(2))),
    ];
    for number in 1..=3 {
        scripts.push(ModelScript::FailEstablishment(
            ModelError::ContextOverflow {
                message: "synthetic window overflow".into(),
            },
        ));
        scripts.push(ModelScript::Events(message_events(&assistant_text(
            &format!("long-summary-{number}"),
            "Keep the original task constraints and completed results.",
        ))));
        if number < 3 {
            scripts.push(ModelScript::Events(message_events(&call(number + 2))));
        }
    }
    scripts.push(ModelScript::Events(message_events(&assistant_text(
        "long-finished",
        "done",
    ))));
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        scripts,
    ));
    let tool = ScriptedTool::succeed(
        "large_result_tool",
        json!({"payload": "large result ".repeat(300)}),
        OrderLog::new(),
    );
    let mut tools = ToolRegistry::new();
    tools.register(tool.clone()).unwrap();
    let runtime = runtime_with_tools(model.clone(), tools.snapshot());
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    set_auto_approval(&runtime, &session_id).await;
    let accepted = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session_id.clone(),
            message: "Do all four batches and preserve my constraints".into(),
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let terminal = wait_for_terminal(&runtime, &session_id, &accepted.run.run_id).await;
    assert_eq!(
        terminal.status,
        assistant_protocol::RunStatus::Completed,
        "{:?}",
        terminal.error
    );
    assert_eq!(tool.executed_inputs().len(), 4);
    let history = runtime.store.load_conversation(&session_id).await.unwrap();
    assert_eq!(
        history
            .messages
            .iter()
            .filter(|message| matches!(message, ConversationMessage::ContextSummary(_)))
            .count(),
        3
    );
    assert_eq!(history.messages.iter().filter(|message| matches!(message, ConversationMessage::User(user) if user.transcript_visibility == agent_types::TranscriptVisibility::Visible)).count(), 1);
    let effective = crate::execution_context_from_product_history(&history);
    effective.validate_tool_exchange_pairs().unwrap();
    assert!(matches!(
        &effective.messages[1],
        ConversationMessage::User(_)
    ));
    assert_eq!(model.take_requests().len(), 11);
}

#[tokio::test]
async fn fault_isomorphic_usage_is_subtracted_before_the_next_model_request() {
    const CONTEXT_WINDOW: u64 = 256_000;
    const HEAD_USAGE: u64 = 150_000;
    const RETAINED_USAGE: u64 = 230_821;

    let mut first = assistant_text_with_usage(
        "fault-old-assistant",
        &"old answer ".repeat(1_000),
        HEAD_USAGE,
    );
    first.usage.as_mut().unwrap().cached_input_tokens = Some(140_000);
    let mut tool_call = assistant_tool_call("fault-retained-assistant", "echo_tool");
    tool_call.usage = Some(agent_types::TokenUsage {
        input_tokens: RETAINED_USAGE - 421,
        output_tokens: 421,
        total_tokens: RETAINED_USAGE,
        cached_input_tokens: Some(165_000),
        reasoning_tokens: None,
    });
    let mut summary = assistant_text("fault-summary", "old turn summarized");
    summary.usage = Some(agent_types::TokenUsage {
        input_tokens: 231_000,
        output_tokens: 200,
        total_tokens: 231_200,
        cached_input_tokens: Some(160_000),
        reasoning_tokens: None,
    });
    let final_message = assistant_text_with_usage(
        "fault-after-compaction",
        "continued with new provider usage",
        42_000,
    );
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        CONTEXT_WINDOW,
        [
            ModelScript::Events(message_events(&first)),
            ModelScript::Events(message_events(&tool_call)),
            ModelScript::Events(message_events(&summary)),
            ModelScript::Events(message_events(&final_message)),
        ],
    ));
    let tool = ScriptedTool::succeed("echo_tool", json!({"echo": "done"}), OrderLog::new());
    let mut tools = ToolRegistry::new();
    tools.register(tool.clone()).unwrap();
    let runtime = runtime_with_tools(model.clone(), tools.snapshot());
    let mut parameters = model_fixture::parameters();
    parameters.context_window_tokens = assistant_protocol::ModelTokenLimit::Known(
        std::num::NonZeroU64::new(CONTEXT_WINDOW).unwrap(),
    );
    model_fixture::save_fixed(&runtime, "fixture", parameters).await;
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap();
    let session_id = session.session.session_id;
    set_auto_approval(&runtime, &session_id).await;

    submit_completed_turn(&runtime, &session_id, &"old user context ".repeat(1_000)).await;
    let mut events = runtime.subscribe_events();
    let continued = submit_completed_turn(&runtime, &session_id, "use the tool and continue").await;
    assert_eq!(tool.executed_inputs().len(), 1, "tool must not be replayed");

    let history = runtime.store.load_conversation(&session_id).await.unwrap();
    let summary_index = history
        .messages
        .iter()
        .position(|message| matches!(message, ConversationMessage::ContextSummary(_)))
        .expect("one compaction boundary");
    assert_eq!(
        history
            .messages
            .iter()
            .filter(|message| matches!(message, ConversationMessage::ContextSummary(_)))
            .count(),
        1
    );
    let ConversationMessage::ContextSummary(stored_summary) = &history.messages[summary_index]
    else {
        unreachable!()
    };
    assert_eq!(
        stored_summary.usage_adjustment,
        Some(agent_types::ContextUsageAdjustment::Subtract {
            retained_assistant_id: MessageId::new("fault-retained-assistant").unwrap(),
            subtract_total_tokens: HEAD_USAGE,
        })
    );
    assert!(history.messages.iter().any(|message| matches!(
        message,
        ConversationMessage::Assistant(assistant)
            if assistant.id.as_str() == "fault-old-assistant"
                && assistant.usage.as_ref().map(|usage| usage.total_tokens) == Some(HEAD_USAGE)
    )));
    assert!(history.messages.iter().any(|message| matches!(
        message,
        ConversationMessage::Tool(tool_message)
            if tool_message.result.status == agent_types::ToolResultStatus::Success
    )));
    let effective = crate::execution_context_from_product_history(&history);
    let effective_usage = agent_context::context_token_usage(&effective);
    assert_eq!(effective_usage.completed_tokens, Some(42_000));
    assert_eq!(effective_usage.pending_tokens, 0);

    let requests = model.take_requests();
    assert_eq!(
        requests.len(),
        4,
        "one summary request and one resumed request"
    );
    let normal_tool_request = &requests[1];
    let summary_request = &requests[2];
    assert_eq!(summary_request.system, normal_tool_request.system);
    assert!(summary_request.tools.is_empty());
    assert_eq!(requests[3].tools, normal_tool_request.tools);
    assert_eq!(summary_request.reasoning, normal_tool_request.reasoning);
    assert_eq!(
        summary_request.provider_options,
        normal_tool_request.provider_options
    );
    assert_eq!(summary_request.tool_choice, ToolChoice::None);
    let source_messages = history.messages[..summary_index]
        .iter()
        .chain(history.messages[summary_index + 1..].iter())
        .take_while(|message| {
            !matches!(
                message,
                ConversationMessage::Assistant(assistant)
                    if assistant.id.as_str() == "fault-after-compaction"
            )
        })
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        &summary_request.conversation.messages[..source_messages.len()],
        source_messages.as_slice()
    );
    assert_eq!(
        summary_request.conversation.messages.len(),
        source_messages.len() + 1
    );
    let resumed = requests.last().unwrap();
    assert!(matches!(
        resumed.conversation.messages.first(),
        Some(ConversationMessage::ContextSummary(_))
    ));

    let view = runtime
        .get_session_view(GetSessionViewRequest {
            session_id: session_id.clone(),
        })
        .await
        .unwrap()
        .snapshot
        .value;
    assert_eq!(view.conversation_generation, 2);
    assert_eq!(
        runtime
            .get_run(assistant_protocol::GetRunRequest {
                session_id: session_id.clone(),
                run_id: continued,
            })
            .await
            .unwrap()
            .run
            .status,
        assistant_protocol::RunStatus::Completed
    );
    let mut compacted = 0;
    while let Ok(event) = events.try_recv() {
        if matches!(
            event,
            RuntimeEvent::SessionCompactionFinished {
                outcome: assistant_protocol::SessionCompactionFinishedOutcome::Compacted { .. },
                ..
            }
        ) {
            compacted += 1;
        }
    }
    assert_eq!(
        compacted, 1,
        "old usage must not trigger a second compaction"
    );
}

#[tokio::test]
async fn oversized_protected_tool_tail_stops_without_summarizing_the_same_input_again() {
    let first = assistant_text_with_usage(
        "bounded-old-assistant",
        &"compressible old answer ".repeat(500),
        1_000,
    );
    let mut tool_call = assistant_tool_call("bounded-tool-assistant", "large_result_tool");
    tool_call.usage = Some(agent_types::TokenUsage {
        input_tokens: 1_400,
        output_tokens: 100,
        total_tokens: 1_500,
        cached_input_tokens: None,
        reasoning_tokens: None,
    });
    let first_summary = assistant_text("bounded-summary-one", &"summary ".repeat(50));
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        [
            ModelScript::Events(message_events(&first)),
            ModelScript::Events(message_events(&tool_call)),
            ModelScript::Events(message_events(&first_summary)),
        ],
    ));
    let tool = ScriptedTool::succeed(
        "large_result_tool",
        // 受保护的工具结果本身就超出 8K 窗口，压缩无法让它放下。
        json!({"payload": "x".repeat(40_000)}),
        OrderLog::new(),
    );
    let mut tools = ToolRegistry::new();
    tools.register(tool.clone()).unwrap();
    let runtime = runtime_with_tools(model.clone(), tools.snapshot());
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    set_auto_approval(&runtime, &session_id).await;
    submit_completed_turn(&runtime, &session_id, &"compressible old user ".repeat(500)).await;
    let mut events = runtime.subscribe_events();

    let accepted = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session_id.clone(),
            message: "produce one large protected tool result".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let terminal = wait_for_terminal(&runtime, &session_id, &accepted.run.run_id).await;
    assert_eq!(terminal.status, assistant_protocol::RunStatus::Failed);
    let error = terminal.error.expect("bounded compaction failure");
    assert_eq!(
        error.code,
        assistant_protocol::RuntimeErrorCode::ContextCompactionFailed
    );
    assert!(error.message.contains("recovery limit reached"));
    assert_eq!(tool.executed_inputs().len(), 1, "tool must not be replayed");
    assert_eq!(model.take_requests().len(), 3);

    let history = runtime.store.load_conversation(&session_id).await.unwrap();
    assert_eq!(
        history
            .messages
            .iter()
            .filter(|message| matches!(message, ConversationMessage::ContextSummary(_)))
            .count(),
        1,
        "the reliable recovery generation remains in product history"
    );
    assert!(history.messages.iter().any(|message| matches!(
        message,
        ConversationMessage::Tool(tool_message)
            if tool_message
                .result
                .content
                .as_single_json()
                .and_then(|value| value.get("payload"))
                .and_then(serde_json::Value::as_str)
                .is_some_and(|payload| payload.len() == 40_000)
    )));
    let effective = crate::execution_context_from_product_history(&history);
    assert_eq!(
        effective
            .messages
            .iter()
            .filter(|message| matches!(message, ConversationMessage::ContextSummary(_)))
            .count(),
        1,
        "execution context starts at only the latest summary"
    );
    let view = runtime
        .get_session_view(GetSessionViewRequest {
            session_id: session_id.clone(),
        })
        .await
        .unwrap()
        .snapshot
        .value;
    assert_eq!(view.conversation_generation, 2);
    let mut completed_compactions = 0;
    while let Ok(event) = events.try_recv() {
        if matches!(
            event,
            RuntimeEvent::SessionCompactionFinished {
                outcome: assistant_protocol::SessionCompactionFinishedOutcome::Compacted { .. },
                ..
            }
        ) {
            completed_compactions += 1;
        }
    }
    assert_eq!(completed_compactions, 1);
}

#[tokio::test]
async fn provider_overflow_continuation_advances_the_same_run_step() {
    let first = assistant_text("assistant-before-overflow", "prior answer");
    let summary = assistant_text("summary-after-overflow", "prior turn summarized");
    let final_message = assistant_text("assistant-after-overflow", "continued after overflow");
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(false),
        8_192,
        [
            ModelScript::Events(message_events(&first)),
            ModelScript::FailEstablishment(ModelError::ContextOverflow {
                message: "fixture overflow".to_owned(),
            }),
            ModelScript::Events(message_events(&summary)),
            ModelScript::Events(message_events(&final_message)),
        ],
    ));
    let runtime = runtime(model);
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session");

    let first_run = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session.session.session_id.clone(),
            message: "first turn".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("first run accepted");
    assert_eq!(
        wait_for_terminal(&runtime, &session.session.session_id, &first_run.run.run_id)
            .await
            .status,
        assistant_protocol::RunStatus::Completed
    );

    let mut events = runtime.subscribe_events();
    let continued = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session.session.session_id.clone(),
            message: "continue after provider overflow".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("continuation accepted");
    let terminal =
        wait_for_terminal(&runtime, &session.session.session_id, &continued.run.run_id).await;
    assert_eq!(terminal.status, assistant_protocol::RunStatus::Completed);

    let observed = tokio::time::timeout(Duration::from_secs(1), async {
        let mut observed = Vec::new();
        loop {
            let event = events.recv().await.expect("runtime event");
            let finished = matches!(
                &event,
                RuntimeEvent::RunFinished { run_id, .. } if run_id == &continued.run.run_id
            );
            observed.push(event);
            if finished {
                return observed;
            }
        }
    })
    .await
    .expect("terminal event");
    assert_eq!(
        observed
            .iter()
            .filter_map(|event| match event {
                RuntimeEvent::StepStarted { run_id, step, .. }
                    if run_id == &continued.run.run_id =>
                {
                    Some(*step)
                }
                _ => None,
            })
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert!(
        observed
            .iter()
            .any(|event| matches!(event, RuntimeEvent::StepCommitted { step: 2, .. }))
    );
}

#[tokio::test]
async fn retry_exhaustion_persists_safe_attempt_diagnostics() {
    const PRIVATE_PROVIDER_DETAIL: &str = "private-provider-overload-detail";
    let failure = || ModelError::Unavailable {
        message: PRIVATE_PROVIDER_DETAIL.to_owned(),
        status: Some(503),
        retry_after_ms: None,
    };
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(false),
        8_192,
        (0..4).map(|_| ModelScript::FailEstablishment(failure())),
    ));
    let runtime = runtime(model.clone());
    runtime.config_registry.replace_document_for_test(&format!(
        "{TEST_CONFIG}\n[runtime.model_retry]\nretry_on = [\"unavailable\"]\ndelays_ms = [1, 1, 1]\nmax_retry_after_ms = 10\n"
    ));
    let mut events = runtime.subscribe_events();
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session");
    let started = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session.session.session_id.clone(),
            message: "retry unavailable model".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("run accepted");

    let terminal =
        wait_for_terminal(&runtime, &session.session.session_id, &started.run.run_id).await;
    let error = terminal.error.expect("model failure");
    assert_eq!(
        error.code,
        assistant_protocol::RuntimeErrorCode::ModelExecutionFailed
    );
    assert_eq!(
        error.message,
        "model execution failed before stream establishment (kind=service_unavailable, attempts=4, retries=3, output_observed=false)"
    );
    assert!(!error.message.contains(PRIVATE_PROVIDER_DETAIL));
    assert_eq!(model.take_requests().len(), 4);

    let observed = tokio::time::timeout(Duration::from_secs(1), async {
        let mut observed = Vec::new();
        loop {
            let event = events.recv().await.expect("runtime event");
            let finished = matches!(
                &event,
                RuntimeEvent::RunFinished { run_id, .. } if run_id == &started.run.run_id
            );
            observed.push(event);
            if finished {
                return observed;
            }
        }
    })
    .await
    .expect("terminal event");
    assert_eq!(
        observed
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ModelAttemptStarted { .. }))
            .count(),
        4
    );
    assert_eq!(
        observed
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ModelRetryScheduled { .. }))
            .count(),
        3
    );
    assert!(observed.iter().any(|event| matches!(
        event,
        RuntimeEvent::ModelAttemptFailed {
            attempt: 4,
            kind: assistant_protocol::ModelFailureKind::ServiceUnavailable,
            will_retry: false,
            ..
        }
    )));
}

#[tokio::test]
async fn in_stream_failure_reports_establishment_and_partial_output_without_retry() {
    const PRIVATE_STREAM_DETAIL: &str = "private-stream-disconnect-detail";
    let message_id = MessageId::new("stream-failure-message").expect("message id");
    let part_id = PartId::new("stream-failure-text").expect("part id");
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(false),
        8_192,
        [ModelScript::Events(vec![
            ModelEvent::TurnStarted {
                message_id,
                model: ModelIdentity::new(
                    ProviderId::new("fixture").expect("provider id"),
                    "fixture-model",
                ),
            },
            ModelEvent::TextStarted {
                id: part_id.clone(),
            },
            ModelEvent::TextDelta {
                id: part_id,
                delta: "partial".to_owned(),
            },
            ModelEvent::TurnFailed {
                error: ModelError::Transport {
                    kind: ModelTransportErrorKind::Interrupted,
                    message: PRIVATE_STREAM_DETAIL.to_owned(),
                },
            },
        ])],
    ));
    let runtime = runtime(model.clone());
    // 此用例验证不重试的断流诊断；重试行为由 model_retry 模块独立覆盖。
    runtime.config_registry.replace_document_for_test(&format!(
        "{TEST_CONFIG}\n[runtime.model_retry]\nenabled=false\n"
    ));
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session");
    let started = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session.session.session_id.clone(),
            message: "stream then fail".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("run accepted");

    let terminal =
        wait_for_terminal(&runtime, &session.session.session_id, &started.run.run_id).await;
    let error = terminal.error.expect("model failure");
    assert_eq!(
        error.code,
        assistant_protocol::RuntimeErrorCode::ModelExecutionFailed
    );
    assert_eq!(
        error.message,
        "model execution failed after stream establishment (kind=stream_interrupted, attempts=1, retries=0, output_observed=true)"
    );
    assert!(!error.message.contains(PRIVATE_STREAM_DETAIL));
    assert_eq!(model.take_requests().len(), 1);
}

#[tokio::test]
async fn core_engine_panic_becomes_internal_failure_and_session_is_not_left_busy() {
    let model = Arc::new(PanicModel {
        capabilities: model_capabilities(false),
    });
    let runtime = runtime(model);
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session");
    let started = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session.session.session_id.clone(),
            message: "panic".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("run accepted");

    let terminal =
        wait_for_terminal(&runtime, &session.session.session_id, &started.run.run_id).await;
    assert_eq!(terminal.status, assistant_protocol::RunStatus::Failed);
    let error = terminal.error.expect("internal failure");
    assert_eq!(error.code, assistant_protocol::RuntimeErrorCode::Internal);
    assert_eq!(
        error.message,
        "agent execution task terminated unexpectedly"
    );
    assert!(!error.message.contains("private model panic payload"));
    assert_eq!(
        runtime
            .get_session(GetSessionRequest {
                session_id: session.session.session_id,
            })
            .await
            .expect("session query")
            .session
            .active_run_id,
        None
    );
}

#[tokio::test]
async fn prestart_settlement_failure_faults_the_session_without_partial_commit() {
    let store = Arc::new(FaultInjectingStore::fail_settlement());
    let runtime = runtime_with_store(
        empty_model(),
        store.clone(),
        RuntimeConfig::new(NonZeroUsize::new(32).expect("capacity")),
    )
    .await;
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session")
        .session;
    runtime
        .config_registry
        .replace_document_for_test("invalid runtime configuration");
    let accepted = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session.session_id.clone(),
            message: "must remain recoverable".to_owned(),
            variant: assistant_protocol::AgentVariant::Build,
            mode: assistant_protocol::SubmitInputMode::Normal,
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("accepted input");
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if runtime
                .session_for_test(&session.session_id)
                .await
                .lock_state()
                .expect("state")
                .is_faulted
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("session faulted after settlement failure");
    let persisted = store.load_session_state(&session.session_id).await.unwrap();
    let input = persisted
        .state
        .inputs
        .iter()
        .find(|input| input.input_id == accepted.input_id)
        .expect("source input");
    assert_eq!(input.state, crate::StoredInputState::Queued);
    assert!(input.queued_message.is_some());
    let run = persisted
        .state
        .runs
        .iter()
        .find(|run| run.run_id == accepted.run.run_id)
        .expect("source run");
    assert_eq!(run.status, assistant_protocol::RunStatus::Accepted);
    assert!(
        store
            .load_conversation(&session.session_id)
            .await
            .unwrap()
            .messages
            .is_empty()
    );
}

#[tokio::test]
async fn runtime_task_panic_settles_current_run_and_faults_session_without_waking_queue() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let model = Arc::new(GatedCompletionModel {
        capabilities: model_capabilities(false),
        events: message_events(&assistant_text("assistant-final", "done")),
        entered: entered.clone(),
        release: release.clone(),
        calls: AtomicUsize::new(0),
    });
    let store = Arc::new(FaultInjectingStore::panic_once_on_settlement());
    let runtime = runtime_with_store(
        model.clone(),
        store,
        RuntimeConfig::new(NonZeroUsize::new(32).expect("capacity")),
    )
    .await;
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session");
    let first = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session.session.session_id.clone(),
            message: "first".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("first input");
    tokio::time::timeout(Duration::from_secs(1), entered.notified())
        .await
        .expect("first model entered");
    runtime
        .submit_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session.session.session_id.clone(),
            message: "must remain queued".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("second input queued");
    release.notify_one();

    let terminal =
        wait_for_terminal(&runtime, &session.session.session_id, &first.run.run_id).await;
    assert_eq!(terminal.status, assistant_protocol::RunStatus::Failed);
    let summary = runtime
        .get_session(GetSessionRequest {
            session_id: session.session.session_id.clone(),
        })
        .await
        .expect("session summary")
        .session;
    assert_eq!(summary.active_run_id, None);
    assert_eq!(summary.queued_input_count, 1);
    assert_eq!(model.calls.load(Ordering::Relaxed), 1);
    assert!(matches!(
        runtime
            .submit_started_input(SubmitInputRequest {
                delivery: Default::default(),
                mode: assistant_protocol::SubmitInputMode::Normal,
                variant: assistant_protocol::AgentVariant::Build,
                session_id: session.session.session_id,
                message: "must be rejected".to_owned(),
                attachment_ids: Vec::new(),
                quotes: Vec::new(),
                skill_name: None,
                mcp_server_key: None,
                idempotency_key: None,
            })
            .await,
        Err(RuntimeError::SessionFaulted { .. })
    ));
}

#[tokio::test]
async fn blank_message_and_unknown_run_do_not_mutate_conversation() {
    let runtime = runtime(empty_model());
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session");
    assert!(matches!(
        runtime
            .submit_started_input(SubmitInputRequest {
                delivery: Default::default(),
                mode: assistant_protocol::SubmitInputMode::Normal,
                variant: assistant_protocol::AgentVariant::Build,
                session_id: session.session.session_id.clone(),
                message: " \n\t".to_owned(),
                attachment_ids: Vec::new(),
                quotes: Vec::new(),
                skill_name: None,
                mcp_server_key: None,
                idempotency_key: None,
            })
            .await,
        Err(RuntimeError::InvalidRequest { .. })
    ));
    assert!(
        runtime
            .conversation_snapshot(&session.session.session_id)
            .await
            .expect("conversation")
            .messages
            .is_empty()
    );
    let missing = RunId::new("r_missing").expect("run id");
    assert!(matches!(
        runtime.get_run(GetRunRequest {
            session_id: session.session.session_id.clone(),
            run_id: missing.clone(),
        }).await,
        Err(RuntimeError::RunNotFound { run_id, .. }) if run_id == missing
    ));
}

#[tokio::test]
async fn duplicate_provider_message_id_settles_as_failure_without_replaying_tools() {
    let tool_call = assistant_tool_call("duplicate-provider-id", "echo_tool");
    let final_message = assistant_text("duplicate-provider-id", "invalid duplicate response");
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8_192,
        [
            ModelScript::Events(message_events(&tool_call)),
            ModelScript::Events(message_events(&final_message)),
        ],
    ));
    let tool = ScriptedTool::succeed("echo_tool", json!({"ok": true}), OrderLog::new());
    let mut tools = ToolRegistry::new();
    tools.register(tool.clone()).unwrap();
    let runtime = runtime_with_tools(model, tools.snapshot());
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    set_auto_approval(&runtime, &session_id).await;
    let accepted = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session_id.clone(),
            message: "call the tool".into(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let terminal = wait_for_terminal(&runtime, &session_id, &accepted.run.run_id).await;
    assert_eq!(terminal.status, assistant_protocol::RunStatus::Failed);
    assert_eq!(tool.executed_inputs().len(), 1);
}

#[tokio::test]
async fn uncommitted_continuation_candidate_is_absent_after_recorder_failure_and_restart() {
    let mut assistant = assistant_tool_call("uncommitted-response", "echo_tool");
    assistant
        .parts
        .push(agent_types::AssistantPart::ProviderState(
            agent_types::OpaqueProviderState::new_routed(
                agent_types::ProviderId::new("openai").unwrap(),
                agent_types::ProtocolId::new("responses").unwrap(),
                "responses.continuation",
                "application/json",
                1,
                None,
                "a".repeat(64),
                br#"{"response_id":"uncommitted-response"}"#.to_vec(),
            )
            .unwrap(),
        ));
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(true),
        8192,
        [ModelScript::Events(message_events(&assistant))],
    ));
    let store = Arc::new(FaultInjectingStore::healthy());
    store.fail_next_begin.store(true, Ordering::SeqCst);
    let runtime = runtime_with_store(
        model.clone(),
        store.clone(),
        RuntimeConfig::new(NonZeroUsize::new(64).unwrap()),
    )
    .await;
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let submitted = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session_id.clone(),
            message: "failed durable candidate".into(),
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let result = wait_for_terminal(&runtime, &session_id, &submitted.run.run_id).await;
    assert_eq!(result.status, assistant_protocol::RunStatus::Failed);
    assert_eq!(
        model.take_requests().len(),
        1,
        "persistence failure cannot start a continuation request"
    );
    let saved = store.load_conversation(&session_id).await.unwrap();
    assert!(
        !saved
            .messages
            .iter()
            .any(|message| matches!(message, ConversationMessage::Assistant(_)))
    );
    runtime.shutdown(Default::default()).await.unwrap();
    let restarted = runtime_with_store(
        empty_model(),
        store,
        RuntimeConfig::new(NonZeroUsize::new(64).unwrap()),
    )
    .await;
    let restored = restarted.conversation_snapshot(&session_id).await.unwrap();
    assert_eq!(restored, saved);
}

#[tokio::test]
async fn parent_compaction_projection_failure_keeps_committed_history_without_terminal_append() {
    let mut first = assistant_text("m1-parent-first", "old answer");
    first.usage = Some(agent_types::TokenUsage {
        input_tokens: 7_000,
        output_tokens: 500,
        total_tokens: 7_500,
        cached_input_tokens: None,
        reasoning_tokens: None,
    });
    let model = Arc::new(ScriptedModelService::new(
        model_capabilities(false),
        8_192,
        [
            ModelScript::Events(message_events(&first)),
            ModelScript::Events(message_events(&assistant_text(
                "m1-parent-summary",
                "short summary",
            ))),
        ],
    ));
    let store = Arc::new(super::store::FaultInjectingStore::healthy());
    let runtime = runtime_with_store(
        model.clone(),
        store.clone(),
        RuntimeConfig::new(NonZeroUsize::new(128).unwrap()),
    )
    .await;
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    submit_completed_turn(&runtime, &session_id, "old turn").await;
    let owner = runtime.session(&session_id).await.unwrap();
    let damaged = owner.clone();
    *store.context_write_hook.lock().unwrap() = Some(Box::new(move |_, committed| {
        if committed.is_some() {
            damaged.lock_state().unwrap().journal = None;
        }
    }));
    let started = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session_id.clone(),
            message: "continue".into(),
            variant: assistant_protocol::AgentVariant::Build,
            mode: assistant_protocol::SubmitInputMode::Normal,
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await;
    assert!(started.is_ok() || matches!(started, Err(RuntimeError::SnapshotStale)));
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if owner.lock_state().unwrap().is_faulted {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    runtime.tasks.close();
    assert!(runtime.tasks.wait_or_abort(Duration::from_secs(2)).await);
    let state = store.load_session_state(&session_id).await.unwrap().state;
    assert!(
        state
            .runs
            .iter()
            .any(|r| r.status == assistant_protocol::RunStatus::Running)
    );
    assert!(
        store
            .load_conversation(&session_id)
            .await
            .unwrap()
            .messages
            .iter()
            .any(|m| matches!(m, ConversationMessage::ContextSummary(_)))
    );
    assert_eq!(model.take_requests().len(), 2);
}

#[tokio::test]
async fn volatile_work_proxy_report_with_delivery_succeeds_when_queue_is_non_empty() {
    use crate::RuntimeStore;

    let store = crate::storage::VolatileRuntimeStore::default();
    let assistant_id = assistant_protocol::AssistantId::new("a-vol-delivery").unwrap();
    let controller_session_id = assistant_protocol::SessionId::new("s-vol-controller").unwrap();
    let work_session_id = assistant_protocol::SessionId::new("s-vol-work").unwrap();
    let base_prompt = agent_model::SystemPromptSnapshot::new(vec!["system".into()]);
    let env = crate::SessionExecutionEnvironment {
        workspace_id: None,
        working_directory: "/tmp/ez-test-work".into(),
        additional_workspace_directories: Vec::new(),
        workspace_private_directory: None,
        session_attachment_directory: "/tmp/ez-test-att".into(),
        session_tool_image_directory: "/tmp/ez-test-tool-img".into(),
        session_private_directory: "/tmp/ez-test-priv".into(),
    };
    store
        .create_session(crate::NewStoredSession {
            assistant: Some(crate::NewAssistant {
                snapshot: assistant_protocol::AssistantSnapshot {
                    assistant_id: assistant_id.clone(),
                    name: "Alex".into(),
                    avatar_hash: None,
                    model_selection: None,
                    work_model_selection: None,
                    reasoning_effort: None,
                    work_reasoning_effort: None,
                    work_instructions: String::new(),
                    digest_interval_minutes: 0,
                    default_channel: Default::default(),
                    specialist_agents: Vec::new(),
                    capabilities: Default::default(),
                    notifications_muted: false,
                    created_at_ms: 1,
                    updated_at_ms: 1,
                },
                idempotency_key: assistant_protocol::IdempotencyKey::new("vol-assistant-key")
                    .unwrap(),
            }),
            work_owner: None,
            contact_id: None,
            custom_agent: None,
            agent_shell_environment: None,
            agent_shell_kind: None,
            session_id: controller_session_id.clone(),
            title: "Alex".into(),
            title_origin: assistant_protocol::SessionTitleOrigin::User,
            model_selection: None,
            reasoning_effort: None,
            system_prompt: base_prompt.clone(),
            environment: env.clone(),
            current_variant: assistant_protocol::AgentVariant::Build,
            approval_mode: assistant_protocol::ApprovalMode::Auto,
            role: crate::SessionRole::Controller,
            materialization_key: None,
            automatic_title_pending: false,
            created_at_ms: 1,
        })
        .await
        .expect("create assistant and controller");
    store
        .create_session(crate::NewStoredSession {
            assistant: None,
            work_owner: Some(assistant_id),
            contact_id: None,
            custom_agent: None,
            agent_shell_environment: None,
            agent_shell_kind: None,
            session_id: work_session_id.clone(),
            title: "Work".into(),
            title_origin: assistant_protocol::SessionTitleOrigin::User,
            model_selection: None,
            reasoning_effort: None,
            system_prompt: base_prompt,
            environment: env,
            current_variant: assistant_protocol::AgentVariant::Build,
            approval_mode: assistant_protocol::ApprovalMode::Auto,
            role: crate::SessionRole::Standard,
            materialization_key: None,
            automatic_title_pending: false,
            created_at_ms: 2,
        })
        .await
        .expect("create work session");

    let run_id = assistant_protocol::RunId::new("r-vol-work-1").unwrap();
    let input_id = assistant_protocol::InputId::new("i-vol-work-1").unwrap();
    let user_message = agent_types::UserMessage {
        id: agent_types::MessageId::new("m-vol-work-1").unwrap(),
        origin: agent_types::UserMessageOrigin::User,
        transcript_visibility: agent_types::TranscriptVisibility::Visible,
        parts: vec![agent_types::UserPart::Text(agent_types::TextPart {
            id: agent_types::PartId::new("p-vol-work-1").unwrap(),
            text: "find images".into(),
        })],
    };
    store
        .accept_input(crate::NewStoredInput {
            feedback_answer: None,
            agent_shell_target: None,
            input_id: input_id.clone(),
            session_id: work_session_id.clone(),
            idempotency_key: None,
            agent_variant: assistant_protocol::AgentVariant::Build,
            origin: crate::InputOrigin::User,
            goal_binding: None,
            cross_session: None,
            channel_source: Some(crate::InputChannelSource::desktop_text()),
            skill_activation: None,
            mcp_selection: None,
            message: user_message.clone(),
            new_goal: None,
            resumed_goal: None,
            generated_title: None,
            accepted_at_ms: 10,
        })
        .await
        .expect("accept work input");
    store
        .claim_input(
            crate::StoredRun {
                shell: None,
                run_id: run_id.clone(),
                session_id: work_session_id.clone(),
                input_id: input_id.clone(),
                attempt: 1,
                status: assistant_protocol::RunStatus::Accepted,
                agent_variant: assistant_protocol::AgentVariant::Build,
                approval_mode: assistant_protocol::ApprovalMode::Auto,
                reasoning_effort: None,
                cancel_requested: false,
                error: None,
                message_ids: Vec::new(),
                message_steps: Default::default(),
                created_at_ms: 10,
                started_at_ms: None,
                finished_at_ms: None,
            },
            None,
        )
        .await
        .expect("claim work input");
    store
        .commit_user_message(crate::UserMessageCommit {
            operation_id: "commit-vol-work-1".into(),
            input_id,
            run_id: run_id.clone(),
            session_id: work_session_id.clone(),
            message: Some(user_message),
            context_management_mode: agent_model::ContextManagementMode::LocalSummary,
            shell: None,
            reasoning_effort: None,
            created_at_ms: 11,
        })
        .await
        .expect("start work run");
    store
        .accept_input(crate::NewStoredInput {
            feedback_answer: None,
            agent_shell_target: None,
            input_id: assistant_protocol::InputId::new("i-vol-work-queued").unwrap(),
            session_id: work_session_id.clone(),
            idempotency_key: None,
            agent_variant: assistant_protocol::AgentVariant::Build,
            origin: crate::InputOrigin::User,
            goal_binding: None,
            cross_session: None,
            channel_source: Some(crate::InputChannelSource::desktop_text()),
            skill_activation: None,
            mcp_selection: None,
            message: agent_types::UserMessage {
                id: agent_types::MessageId::new("m-vol-work-queued").unwrap(),
                origin: agent_types::UserMessageOrigin::User,
                transcript_visibility: agent_types::TranscriptVisibility::Visible,
                parts: vec![agent_types::UserPart::Text(agent_types::TextPart {
                    id: agent_types::PartId::new("p-vol-work-queued").unwrap(),
                    text: "hurry up".into(),
                })],
            },
            new_goal: None,
            resumed_goal: None,
            generated_title: None,
            accepted_at_ms: 12,
        })
        .await
        .expect("queue follow-up");

    let build_report = |has_delivery: bool| crate::NewStoredInput {
        feedback_answer: None,
        agent_shell_target: None,
        input_id: assistant_protocol::InputId::new("i-vol-proxy-report").unwrap(),
        session_id: controller_session_id.clone(),
        idempotency_key: Some(assistant_protocol::IdempotencyKey::new("vol-pr-key").unwrap()),
        agent_variant: assistant_protocol::AgentVariant::Build,
        origin: crate::InputOrigin::Runtime,
        goal_binding: None,
        cross_session: Some(crate::CrossSessionInputEnvelope {
            chain_id: None,
            binding: crate::CrossSessionInputBinding::ProxyReport {
                source_session_id: work_session_id.clone(),
                source_run_id: run_id.clone(),
                source_goal_id: None,
                source_run_status: assistant_protocol::RunStatus::Completed,
                has_delivery,
            },
            reply_route: crate::ReplyRoute::SessionDefault,
        }),
        channel_source: None,
        skill_activation: None,
        mcp_selection: None,
        message: agent_types::UserMessage {
            id: agent_types::MessageId::new("m-vol-proxy-report").unwrap(),
            origin: agent_types::UserMessageOrigin::Runtime,
            transcript_visibility: agent_types::TranscriptVisibility::Visible,
            parts: vec![
                agent_types::UserPart::Text(agent_types::TextPart {
                    id: agent_types::PartId::new("p-vol-proxy-text").unwrap(),
                    text: "Work session delivery".into(),
                }),
                agent_types::UserPart::InternalContext(
                    agent_types::InternalContextPart::new(
                        agent_types::PartId::new("p-vol-proxy-ctx").unwrap(),
                        "b-vol-proxy",
                        "proxy_report",
                        "report",
                    )
                    .unwrap(),
                ),
            ],
        },
        new_goal: None,
        resumed_goal: None,
        generated_title: None,
        accepted_at_ms: 13,
    };

    let rejected = store
        .settle_run(crate::StoredRunSettlement {
            operation_id: "settle-vol-rejected".into(),
            run_id: run_id.clone(),
            session_id: work_session_id.clone(),
            status: assistant_protocol::RunStatus::Completed,
            cancel_requested: false,
            error: None,
            queued_user_message: None,
            messages: Vec::new(),
            message_step: None,
            goal_effect: None,
            proxy_report: Some(Box::new(build_report(false))),
            finished_at_ms: 13,
        })
        .await
        .expect_err("notice without delivery must still be rejected when queue is non-empty");
    assert_eq!(rejected.kind(), crate::StoreErrorKind::Conflict);

    let accepted = store
        .settle_run(crate::StoredRunSettlement {
            operation_id: "settle-vol-accepted".into(),
            run_id: run_id.clone(),
            session_id: work_session_id.clone(),
            status: assistant_protocol::RunStatus::Completed,
            cancel_requested: false,
            error: None,
            queued_user_message: None,
            messages: Vec::new(),
            message_step: None,
            goal_effect: None,
            proxy_report: Some(Box::new(build_report(true))),
            finished_at_ms: 13,
        })
        .await
        .expect("proxy report with delivery must succeed when queue is non-empty");
    assert!(accepted.accepted_proxy_report.is_some());
}

#[tokio::test]
async fn settlement_fault_emits_session_changed_and_clears_active_run() {
    let store = Arc::new(FaultInjectingStore::fail_settlement());
    let runtime = runtime_with_store(
        Arc::new(ScriptedModelService::new(
            model_capabilities(false),
            8_192,
            [ModelScript::Events(message_events(&assistant_text(
                "fault-reply",
                "fixture reply",
            )))],
        )),
        store,
        RuntimeConfig::new(NonZeroUsize::new(32).unwrap()),
    )
    .await;
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let mut events = runtime.subscribe_events();
    runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            session_id: session_id.clone(),
            message: "trigger fault".into(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let session = runtime.session_for_test(&session_id).await;
    tokio::time::timeout(Duration::from_secs(1), async {
        while !session.lock_state().unwrap().is_faulted {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(session.lock_state().unwrap().active_run.is_none());
    let mut saw_session_changed = false;
    while let Ok(event) = events.try_recv() {
        if matches!(event, RuntimeEvent::SessionChanged { session_id: ref id } if id == &session_id)
        {
            saw_session_changed = true;
        }
    }
    assert!(
        saw_session_changed,
        "faulting a session on settlement failure must emit SessionChanged"
    );
}
