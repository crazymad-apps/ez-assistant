use super::*;

struct FirstCallGatedModel {
    capabilities: ModelCapabilities,
    entered: Arc<Notify>,
    release: Arc<Notify>,
    calls: AtomicUsize,
}

impl ModelService for FirstCallGatedModel {
    fn capabilities(&self) -> &ModelCapabilities {
        &self.capabilities
    }

    fn context_window_tokens(&self) -> u64 {
        8_192
    }

    fn stream(&self, _request: ModelRequest, _context: ModelCallContext) -> ModelStreamFuture<'_> {
        let first = self.calls.fetch_add(1, Ordering::SeqCst) == 0;
        let entered = self.entered.clone();
        let release = self.release.clone();
        let message = if first {
            assistant_text("gated-source-final", "gated result")
        } else {
            assistant_text("gated-report-final", "report handled")
        };
        let events = message_events(&message);
        Box::pin(async move {
            if first {
                entered.notify_one();
                release.notified().await;
            }
            Ok(Box::pin(futures_util::stream::iter(events)) as agent_model::ModelEventStream)
        })
    }
}

#[tokio::test]
async fn work_creation_and_intervention_replay_keep_one_session_and_input() {
    use crate::runtime::{
        assistant_work::WorkController,
        controller::{TaskDelivery, WorkDelivery},
    };
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let runtime = Arc::new(runtime(Arc::new(FirstCallGatedModel {
        capabilities: model_capabilities(true),
        entered: entered.clone(),
        release: release.clone(),
        calls: AtomicUsize::new(0),
    })));
    let row = assistant_fixture(&runtime, "owner").await;
    let controller = runtime.session(&row.controller_session_id).await.unwrap();
    let source = runtime
        .submit_started_input(SubmitInputRequest {
            session_id: controller.id().clone(),
            message: "hold".into(),
            variant: assistant_protocol::AgentVariant::Build,
            mode: Default::default(),
            delivery: Default::default(),
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    entered.notified().await;
    let owner = WorkController {
        runtime: Arc::downgrade(&runtime),
        owner: row.item.assistant.assistant_id,
        session: controller.clone(),
        run: source.run.run_id,
        chain: source.input_id,
        reply: None,
    };
    let key = assistant_protocol::IdempotencyKey::new("create-once").unwrap();
    let (first, second) = tokio::join!(
        owner.create("first".into(), None, None, &key),
        owner.create("second".into(), None, None, &key)
    );
    let id = first.unwrap();
    assert_eq!(id, second.unwrap());
    let target = runtime
        .session_loader
        .prepare_scoped(&id, true)
        .await
        .unwrap();
    assert!(target.lock_state().unwrap().inputs.is_empty());
    target.lock_state().unwrap().queue_paused_by_user = true;
    let call = assistant_protocol::ToolCallId::new("redirect").unwrap();
    let coordinator = runtime.controller_tool_coordinator();
    let send = || {
        coordinator.deliver_to(
            TaskDelivery {
                controller: controller.id(),
                run: &owner.run,
                call: &call,
                message: "task".into(),
            },
            &target,
            Some(WorkDelivery {
                runtime: &runtime,
                controller: &owner,
                key: assistant_protocol::IdempotencyKey::new("deliver-once").unwrap(),
                files: vec![],
                resources: None,
                interrupt: true,
            }),
        )
    };
    let first = send().await.unwrap();
    assert_eq!(first.status, "queued");
    let second = send().await.unwrap();
    assert_eq!(second.input_id, first.input_id);
    assert_eq!(second.status, "already_accepted");
    assert_eq!(target.lock_state().unwrap().queue_item_ids.len(), 1);
    // 容量检查在幂等命中之后，同一工作会话的重试不占新名额。
    for index in 1..crate::MAX_ASSISTANT_WORK_SESSIONS {
        owner
            .create(
                format!("work {index}"),
                None,
                None,
                &assistant_protocol::IdempotencyKey::new(format!("slot-{index}")).unwrap(),
            )
            .await
            .unwrap();
    }
    let over = assistant_protocol::IdempotencyKey::new("over-capacity").unwrap();
    assert!(matches!(
        owner.create("one too many".into(), None, None, &over).await,
        Err(RuntimeError::InvalidRequest { .. })
    ));
    assert_eq!(
        owner
            .create("replay at limit".into(), None, None, &key)
            .await
            .unwrap(),
        id
    );
    release.notify_one();
}

async fn assistant_fixture(runtime: &AssistantRuntime, name: &str) -> crate::StoredAssistant {
    let a = runtime
        .create_assistant(assistant_protocol::CreateAssistantRequest {
            work_model_selection: None,
            reasoning_effort: None,
            work_reasoning_effort: None,
            work_instructions: String::new(),
            digest_interval_minutes: None,
            name: name.into(),
            model_selection: None,
            specialist_agents: vec![],
            capabilities: Default::default(),
            idempotency_key: assistant_protocol::IdempotencyKey::new(name).unwrap(),
        })
        .await
        .unwrap();
    runtime
        .store
        .assistants(crate::AssistantLookup::Id(a.assistant_id.clone()))
        .await
        .unwrap()
        .pop()
        .unwrap()
}

#[tokio::test]
async fn peer_admission_rechecks_concurrent_candidates_and_replays_committed_receipts() {
    use crate::{
        CrossSessionInputBinding, CrossSessionInputEnvelope, PeerAdmission, PeerSend,
        internal_boundary::{
            InternalBoundaryCoordinator, InternalBoundaryRequest, InternalBoundarySource,
        },
    };
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let runtime = Arc::new(runtime(Arc::new(FirstCallGatedModel {
        entered: entered.clone(),
        release: release.clone(),
        calls: AtomicUsize::new(0),
        capabilities: model_capabilities(true),
    })));
    let a = assistant_fixture(&runtime, "first").await;
    let b = assistant_fixture(&runtime, "second").await;
    let source = runtime
        .submit_started_input(SubmitInputRequest {
            session_id: a.controller_session_id,
            message: "hold source open".into(),
            variant: assistant_protocol::AgentVariant::Build,
            mode: Default::default(),
            delivery: Default::default(),
            attachment_ids: vec![],
            quotes: vec![],
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    entered.notified().await;
    let target = runtime
        .prepared_session(&b.controller_session_id)
        .await
        .unwrap();
    let limits = crate::compile_runtime_config(
        "schema_version=1\n[assistant.collaboration]\nmax_messages_per_chain=1",
    )
    .active()
    .unwrap()
    .collaboration();
    let mut candidates = Vec::new();
    for key in ["first-receipt", "second-receipt"] {
        let send = PeerSend {
            from: a.item.assistant.assistant_id.clone(),
            to: b.item.assistant.assistant_id.clone(),
            source_run: source.run.run_id.clone(),
            chain: source.input_id.clone(),
            receipt: assistant_protocol::IdempotencyKey::new(key).unwrap(),
            message_id: assistant_protocol::AssistantMessageId::new(format!("peer-{key}")).unwrap(),
            reply_to: None,
            limits,
            summary: "peer task".into(),
            created_at_ms: super::super::now_ms().unwrap(),
        };
        let preview = runtime
            .store
            .accept_assistant_message(send.clone(), None)
            .await
            .unwrap();
        assert!(matches!(preview, PeerAdmission::Ready { .. }));
        let (message, _) = InternalBoundaryCoordinator::hidden_message(InternalBoundaryRequest {
            source: InternalBoundarySource::AssistantMessage,
            text: send.summary.clone(),
        })
        .unwrap();
        let envelope = CrossSessionInputEnvelope {
            binding: CrossSessionInputBinding::AssistantMessage {
                message_id: send.message_id.clone(),
                from_assistant_id: send.from.clone(),
                in_reply_to: None,
            },
            chain_id: Some(send.chain.clone()),
            reply_route: Default::default(),
        };
        let input = runtime
            .assistant_internal_input(&target, message, send.receipt.clone(), envelope)
            .await
            .unwrap();
        // 普通接纳端口不能绕过计数，错投也不会占用该链的唯一名额。
        assert!(runtime.store.accept_input(input.clone()).await.is_err());
        let mut wrong = input.clone();
        wrong.cross_session.as_mut().unwrap().chain_id = None;
        assert!(
            runtime
                .store
                .accept_assistant_message(send.clone(), Some(wrong))
                .await
                .is_err()
        );
        candidates.push((send, input));
    }
    let submit = |(send, input): &(PeerSend, crate::NewStoredInput)| {
        runtime
            .store
            .accept_assistant_message(send.clone(), Some(input.clone()))
    };
    let (first, second) = tokio::join!(submit(&candidates[0]), submit(&candidates[1]));
    let accepted = match (first.unwrap(), second.unwrap()) {
        (PeerAdmission::Accepted(_), PeerAdmission::Rejected("chain_limit:messages")) => 0,
        (PeerAdmission::Rejected("chain_limit:messages"), PeerAdmission::Accepted(_)) => 1,
        _ => panic!("exactly one candidate must consume the final slot"),
    };
    assert!(matches!(
        submit(&candidates[accepted]).await.unwrap(),
        PeerAdmission::Duplicate(ref id) if id == &candidates[accepted].0.message_id
    ));
    assert!(matches!(
        submit(&candidates[1 - accepted]).await.unwrap(),
        PeerAdmission::Rejected("chain_paused")
    ));
    release.notify_one();
}
