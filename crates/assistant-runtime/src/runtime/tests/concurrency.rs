use super::{store::FaultInjectingStore, *};

fn intervention_request(session_id: &SessionId, text: &str) -> SubmitInputRequest {
    SubmitInputRequest {
        delivery: assistant_protocol::InputDelivery::Intervention,
        session_id: session_id.clone(),
        message: text.into(),
        variant: assistant_protocol::AgentVariant::Build,
        mode: assistant_protocol::SubmitInputMode::Normal,
        attachment_ids: vec![],
        quotes: vec![],
        skill_name: None,
        mcp_server_key: None,
        idempotency_key: Some(assistant_protocol::IdempotencyKey::new(text).unwrap()),
    }
}

#[tokio::test]
async fn concurrent_interventions_serialize_and_same_key_cannot_cancel_the_next_run() {
    let entered = Arc::new(Notify::new());
    let runtime = runtime(Arc::new(CancellationAwareModel {
        capabilities: model_capabilities(false),
        entered: entered.clone(),
    }));
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let mut initial = intervention_request(&session_id, "original");
    initial.delivery = assistant_protocol::InputDelivery::Queued;
    let old = runtime.submit_started_input(initial).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    let mut invalid = intervention_request(&session_id, "invalid-guidance");
    invalid.attachment_ids =
        vec![assistant_protocol::AttachmentId::new("missing-attachment").unwrap()];
    assert!(runtime.submit_input(invalid).await.is_err());
    assert!(
        !runtime
            .session_for_test(&session_id)
            .await
            .lock_state()
            .unwrap()
            .active_run
            .as_ref()
            .unwrap()
            .cancellation
            .is_cancelled()
    );
    let a = intervention_request(&session_id, "guidance-a");
    let b = intervention_request(&session_id, "guidance-b");
    let (first, second) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(biased; runtime.submit_input(a.clone()), runtime.submit_input(b))
    })
    .await
    .unwrap();
    let first = first.unwrap();
    let second = second.unwrap();
    let first_run = first.run.unwrap();
    let second_run = second.run.unwrap();
    assert_eq!(first.user_message.unwrap().text, "guidance-a");
    assert_eq!(second.user_message.unwrap().text, "guidance-b");
    for run in [old.run, first_run.clone()] {
        assert_eq!(
            wait_for_terminal(&runtime, &session_id, &run.run_id)
                .await
                .status,
            assistant_protocol::RunStatus::Cancelled
        );
    }
    let retry = runtime.submit_input(a).await.unwrap();
    assert_eq!(retry.input_id, first.input_id);
    assert_eq!(retry.run.unwrap().run_id, first_run.run_id);
    let session = runtime.session_for_test(&session_id).await;
    let state = session.lock_state().unwrap();
    let active = state.active_run.as_ref().unwrap();
    assert_eq!(active.run_id, second_run.run_id);
    assert!(!active.cancellation.is_cancelled());
}

#[tokio::test]
async fn explicit_stop_while_intervention_waits_preserves_queue_head() {
    let entered = Arc::new(Notify::new());
    let runtime = runtime(Arc::new(CancellationAwareModel {
        capabilities: model_capabilities(false),
        entered: entered.clone(),
    }));
    let session_id = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .unwrap()
        .session
        .session_id;
    let mut initial = intervention_request(&session_id, "original");
    initial.delivery = assistant_protocol::InputDelivery::Queued;
    let old = runtime.submit_started_input(initial).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    let mut tail = intervention_request(&session_id, "tail");
    tail.delivery = assistant_protocol::InputDelivery::Queued;
    let tail = runtime.submit_input(tail).await.unwrap();
    let session = runtime.session_for_test(&session_id).await;
    // 单线程测试中先把介入推进到等待点，随后在旧执行任务恢复前调用产品停止入口。
    let intervention = runtime.submit_input(intervention_request(&session_id, "paused-guidance"));
    tokio::pin!(intervention);
    assert!(futures_util::poll!(&mut intervention).is_pending());
    assert!(
        session
            .lock_state()
            .unwrap()
            .active_run
            .as_ref()
            .unwrap()
            .cancellation
            .is_cancelled()
    );
    runtime
        .interrupt_run(InterruptRunRequest {
            session_id: session_id.clone(),
            run_id: old.run.run_id,
        })
        .await
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(3), intervention)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        result.not_executed,
        Some(assistant_protocol::InterventionNotExecuted::QueuePaused)
    );
    assert!(result.run.is_none());
    assert_eq!(
        session
            .lock_state()
            .unwrap()
            .queue_item_ids
            .iter()
            .cloned()
            .collect::<Vec<_>>(),
        [result.input_id.clone(), tail.input_id]
    );
    runtime
        .resume_session(assistant_protocol::ResumeSessionRequest {
            session_id: session_id.clone(),
        })
        .await
        .unwrap();
    runtime
        .wait_for_input_claim(&session_id, &result.input_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn host_recycling_rechecks_work_after_inflight_admission_and_observes_its_completion() {
    let runtime = Arc::new(runtime(empty_model()));
    let mut changed = runtime.subscribe_work_changes();
    let admission = runtime.operation_gate.read().await;
    let closing = runtime.clone();
    let attempt = tokio::spawn(async move { closing.request_shutdown_if_unused(|| true).await });
    tokio::task::yield_now().await;
    assert!(!attempt.is_finished());
    let finished = Arc::new(Notify::new());
    let complete = finished.clone();
    runtime.tasks.spawn(
        async move {
            complete.notified().await;
        },
        async {},
    );
    drop(admission);
    assert!(!attempt.await.unwrap().unwrap());
    assert_eq!(runtime.lifecycle().unwrap(), RuntimeLifecycle::Running);
    assert!(runtime.has_background_work());
    changed.changed().await.unwrap();
    finished.notify_one();
    tokio::time::timeout(Duration::from_secs(1), async {
        while runtime.has_background_work() {
            changed.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert!(!runtime.request_shutdown_if_unused(|| false).await.unwrap());
    assert!(runtime.request_shutdown_if_unused(|| true).await.unwrap());
    runtime
        .shutdown(ShutdownRuntimeRequest::default())
        .await
        .unwrap();
    assert_eq!(runtime.lifecycle().unwrap(), RuntimeLifecycle::Stopped);
}

/// 模型事件投影先进入发布边界再取会话锁；取消与停机必须同序，否则整个 Runtime 会互相等待。
#[tokio::test]
async fn cancellation_enters_publication_before_locking_the_session() {
    for shutdown in [false, true] {
        let entered = Arc::new(Notify::new());
        let runtime = runtime(Arc::new(CancellationAwareModel {
            capabilities: model_capabilities(false),
            entered: entered.clone(),
        }));
        let session_id = runtime
            .create_session(CreateSessionRequest::default())
            .await
            .unwrap()
            .session
            .session_id;
        let mut input = intervention_request(&session_id, "original");
        input.delivery = assistant_protocol::InputDelivery::Queued;
        let run_id = runtime
            .submit_started_input(input)
            .await
            .unwrap()
            .run
            .run_id;
        tokio::time::timeout(Duration::from_secs(2), entered.notified())
            .await
            .unwrap();
        let session = runtime.session_for_test(&session_id).await;

        let (held, holding) = std::sync::mpsc::channel();
        let events = runtime.event_sender.clone();
        let observed = session.clone();
        let observer = std::thread::spawn(move || {
            // 取消先停在审批清理的发布上；随后只扣住会话锁，让它走到登记取消的位置。
            let state = events
                .publish_transition(|| {
                    held.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(200));
                    Ok((observed.lock_state()?, None))
                })
                .unwrap();
            std::thread::sleep(Duration::from_millis(200));
            let (entered, publication) = std::sync::mpsc::channel();
            let probe = events.clone();
            std::thread::spawn(move || {
                let _ = probe.publish_transition(|| Ok(((), None)));
                let _ = entered.send(());
            });
            let is_waiting_inside_publication = publication
                .recv_timeout(Duration::from_millis(200))
                .is_err();
            drop(state);
            is_waiting_inside_publication
        });
        holding.recv().unwrap();
        if shutdown {
            runtime
                .request_active_run_cancellation(vec![session])
                .await
                .unwrap();
        } else {
            let _mutation = session.mutation().await;
            runtime
                .cancel_active_run_locked(&session, &run_id)
                .await
                .unwrap();
        }
        assert!(observer.join().unwrap(), "shutdown={shutdown}");
    }
}

#[tokio::test]
async fn sessions_run_concurrently_and_cancellation_is_isolated_and_idempotent() {
    let entered = Arc::new(Notify::new());
    let cleanup = Arc::new(Notify::new());
    let runtime = hanging_runtime(2, Some("reused"), entered.clone(), cleanup);
    let mut events = runtime.subscribe_events();
    let first = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("first session");
    let second = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("second session");
    set_auto_approval(&runtime, &first.session.session_id).await;
    set_auto_approval(&runtime, &second.session.session_id).await;

    let first_run = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: first.session.session_id.clone(),
            message: "first".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("first run");
    tokio::time::timeout(Duration::from_secs(1), entered.notified())
        .await
        .expect("first run entered tool");
    let second_run = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: second.session.session_id.clone(),
            message: "second".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("second run while first remains active");
    tokio::time::timeout(Duration::from_secs(1), entered.notified())
        .await
        .expect("second run entered tool concurrently");

    let first_cancel = runtime
        .cancel_run(CancelRunRequest {
            session_id: first.session.session_id.clone(),
            run_id: first_run.run.run_id.clone(),
        })
        .await
        .expect("first cancellation");
    assert_eq!(
        first_cancel.run.status,
        assistant_protocol::RunStatus::Cancelling
    );
    let repeated = runtime
        .cancel_run(CancelRunRequest {
            session_id: first.session.session_id.clone(),
            run_id: first_run.run.run_id.clone(),
        })
        .await
        .expect("repeated cancellation");
    assert_eq!(repeated.run, first_cancel.run);
    let first_terminal =
        wait_for_terminal(&runtime, &first.session.session_id, &first_run.run.run_id).await;
    assert_eq!(
        first_terminal.status,
        assistant_protocol::RunStatus::Cancelled
    );
    assert_eq!(
        runtime
            .cancel_run(CancelRunRequest {
                session_id: first.session.session_id.clone(),
                run_id: first_run.run.run_id.clone(),
            })
            .await
            .expect("terminal cancellation is idempotent")
            .run,
        first_terminal
    );
    assert_eq!(
        runtime
            .get_run(GetRunRequest {
                session_id: second.session.session_id.clone(),
                run_id: second_run.run.run_id.clone(),
            })
            .await
            .expect("second run query")
            .run
            .status,
        assistant_protocol::RunStatus::Running
    );

    let reused = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: first.session.session_id.clone(),
            message: "reuse first session".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("cancelled session is reusable while another session runs");
    assert_eq!(
        wait_for_terminal(&runtime, &first.session.session_id, &reused.run.run_id)
            .await
            .status,
        assistant_protocol::RunStatus::Completed
    );
    runtime
        .cancel_run(CancelRunRequest {
            session_id: second.session.session_id.clone(),
            run_id: second_run.run.run_id.clone(),
        })
        .await
        .expect("second run cleanup cancellation");
    assert_eq!(
        wait_for_terminal(&runtime, &second.session.session_id, &second_run.run.run_id)
            .await
            .status,
        assistant_protocol::RunStatus::Cancelled
    );

    let mut observed = Vec::new();
    while let Ok(event) = events.try_recv() {
        observed.push(event);
    }
    assert_eq!(
        observed
            .iter()
            .filter(|event| matches!(
                event,
                RuntimeEvent::RunCancelling { run_id, .. }
                    if run_id == &first_run.run.run_id
            ))
            .count(),
        1
    );
    for run_id in [
        &first_run.run.run_id,
        &second_run.run.run_id,
        &reused.run.run_id,
    ] {
        assert_eq!(
            observed
                .iter()
                .filter(|event| matches!(
                    event,
                    RuntimeEvent::RunFinished {
                        run_id: finished,
                        ..
                    } if finished == run_id
                ))
                .count(),
            1
        );
    }
    let missing = RunId::new("r_missing").expect("run id");
    assert!(matches!(
        runtime.cancel_run(CancelRunRequest {
            session_id: first.session.session_id,
            run_id: missing.clone(),
        }).await,
        Err(RuntimeError::RunNotFound { run_id, .. }) if run_id == missing
    ));
}

#[tokio::test]
async fn shutdown_cancels_active_runs_waits_for_settlement_and_is_idempotent() {
    let entered = Arc::new(Notify::new());
    let cleanup = Arc::new(Notify::new());
    let runtime = hanging_runtime(2, None, entered.clone(), cleanup);
    let first = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("first session");
    let second = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("second session");
    set_auto_approval(&runtime, &first.session.session_id).await;
    set_auto_approval(&runtime, &second.session.session_id).await;
    let mut runs = Vec::new();
    for session_id in [&first.session.session_id, &second.session.session_id] {
        let run = runtime
            .submit_started_input(SubmitInputRequest {
                delivery: Default::default(),
                mode: assistant_protocol::SubmitInputMode::Normal,
                variant: assistant_protocol::AgentVariant::Build,
                session_id: session_id.clone(),
                message: "hang".to_owned(),
                attachment_ids: Vec::new(),
                quotes: Vec::new(),
                skill_name: None,
                mcp_server_key: None,
                idempotency_key: None,
            })
            .await
            .expect("run accepted");
        tokio::time::timeout(Duration::from_secs(1), entered.notified())
            .await
            .expect("run entered tool");
        runs.push((session_id.clone(), run.run.run_id));
    }

    let result = tokio::time::timeout(
        Duration::from_secs(1),
        runtime.shutdown(ShutdownRuntimeRequest::default()),
    )
    .await
    .expect("shutdown completes")
    .expect("shutdown succeeds");
    assert_eq!(result.lifecycle, RuntimeLifecycle::Stopped);
    assert_eq!(
        runtime.lifecycle().expect("lifecycle"),
        RuntimeLifecycle::Stopped
    );
    for (session_id, run_id) in &runs {
        let snapshot = runtime
            .get_run(GetRunRequest {
                session_id: session_id.clone(),
                run_id: run_id.clone(),
            })
            .await
            .expect("settled run")
            .run;
        assert_eq!(snapshot.status, assistant_protocol::RunStatus::Cancelled);
        assert!(
            runtime
                .get_session(GetSessionRequest {
                    session_id: session_id.clone(),
                })
                .await
                .expect("session")
                .session
                .active_run_id
                .is_none()
        );
    }
    assert!(matches!(
        runtime
            .create_session(CreateSessionRequest::default())
            .await,
        Err(RuntimeError::RuntimeNotRunning {
            lifecycle: RuntimeLifecycle::Stopped
        })
    ));
    assert_eq!(
        runtime
            .shutdown(ShutdownRuntimeRequest::default())
            .await
            .expect("repeated shutdown")
            .lifecycle,
        RuntimeLifecycle::Stopped
    );
}

#[tokio::test]
async fn shutdown_timeout_aborts_supervisor_and_force_settles_active_run() {
    let entered = Arc::new(Notify::new());
    let model = Arc::new(EnteredNeverModel {
        capabilities: model_capabilities(false),
        entered: entered.clone(),
    });
    let runtime = runtime_with_factories_and_config(
        Arc::new(StaticModelFactory::new(model)),
        Arc::new(StaticSystemPromptFactory),
        ToolSetSnapshot::default(),
        RuntimeConfig::new(NonZeroUsize::new(32).expect("capacity"))
            .with_shutdown_timeout(Duration::from_millis(10)),
    );
    // 本用例专门覆盖不响应取消的底层请求；禁用会主动响应取消的重试包装。
    runtime.config_registry.replace_document_for_test(&format!(
        "{TEST_CONFIG}\n[runtime.model_retry]\nenabled=false\n"
    ));
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session");
    let run = runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session.session.session_id.clone(),
            message: "never completes".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("run");
    tokio::time::timeout(Duration::from_secs(1), entered.notified())
        .await
        .expect("model entered");

    let shutdown = tokio::time::timeout(
        Duration::from_secs(1),
        runtime.shutdown(ShutdownRuntimeRequest::default()),
    )
    .await
    .expect("bounded shutdown")
    .expect("shutdown result");
    assert_eq!(shutdown.lifecycle, RuntimeLifecycle::Stopped);

    let snapshot = runtime
        .get_run(GetRunRequest {
            session_id: session.session.session_id.clone(),
            run_id: run.run.run_id,
        })
        .await
        .expect("forced settlement")
        .run;
    assert_eq!(snapshot.status, assistant_protocol::RunStatus::Failed);
    assert_eq!(
        snapshot.error.expect("internal failure").code,
        assistant_protocol::RuntimeErrorCode::Internal
    );
    assert!(
        runtime
            .get_session(GetSessionRequest {
                session_id: session.session.session_id,
            })
            .await
            .expect("session snapshot")
            .session
            .active_run_id
            .is_none()
    );
}

#[tokio::test]
async fn storage_shutdown_timeout_is_bounded_and_observable() {
    let store = Arc::new(FaultInjectingStore::hang_shutdown());
    let runtime = runtime_with_store(
        empty_model(),
        store.clone(),
        RuntimeConfig::new(NonZeroUsize::new(32).expect("capacity"))
            .with_shutdown_timeout(Duration::from_millis(10)),
    )
    .await;

    let result = tokio::time::timeout(
        Duration::from_secs(1),
        runtime.shutdown(ShutdownRuntimeRequest::default()),
    )
    .await
    .expect("shutdown timeout is bounded")
    .expect_err("hanging store must fail shutdown");
    assert!(matches!(result, RuntimeError::StorageUnavailable { .. }));
    assert!(store.shutdown_called());
    assert_eq!(
        runtime.lifecycle().expect("lifecycle"),
        RuntimeLifecycle::ShuttingDown
    );
}

#[tokio::test]
async fn force_settlement_failure_still_shuts_down_store() {
    let entered = Arc::new(Notify::new());
    let model = Arc::new(EnteredNeverModel {
        capabilities: model_capabilities(false),
        entered: entered.clone(),
    });
    let store = Arc::new(FaultInjectingStore::fail_settlement());
    let runtime = runtime_with_store(
        model,
        store.clone(),
        RuntimeConfig::new(NonZeroUsize::new(32).expect("capacity"))
            .with_shutdown_timeout(Duration::from_millis(10)),
    )
    .await;
    // 本用例专门覆盖不响应取消的底层请求；禁用会主动响应取消的重试包装。
    runtime.config_registry.replace_document_for_test(&format!(
        "{TEST_CONFIG}\n[runtime.model_retry]\nenabled=false\n"
    ));
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session");
    runtime
        .submit_started_input(SubmitInputRequest {
            delivery: Default::default(),
            mode: assistant_protocol::SubmitInputMode::Normal,
            variant: assistant_protocol::AgentVariant::Build,
            session_id: session.session.session_id,
            message: "never completes".to_owned(),
            attachment_ids: Vec::new(),
            quotes: Vec::new(),
            skill_name: None,
            mcp_server_key: None,
            idempotency_key: None,
        })
        .await
        .expect("run");
    tokio::time::timeout(Duration::from_secs(1), entered.notified())
        .await
        .expect("model entered");

    assert!(matches!(
        runtime.shutdown(ShutdownRuntimeRequest::default()).await,
        Err(RuntimeError::StorageUnavailable { .. })
    ));
    assert!(store.shutdown_called());
    assert_eq!(
        runtime.lifecycle().expect("lifecycle"),
        RuntimeLifecycle::Stopped
    );
}

#[tokio::test]
async fn start_and_shutdown_race_has_no_untracked_active_run() {
    let final_message = assistant_text("assistant-final", "done");
    let model = Arc::new(ScriptedModelService::completing(
        model_capabilities(false),
        8_192,
        final_message,
    ));
    let runtime = Arc::new(runtime(model));
    let session = runtime
        .create_session(CreateSessionRequest::default())
        .await
        .expect("session");
    let barrier = Arc::new(Barrier::new(3));
    let start_runtime = runtime.clone();
    let start_barrier = barrier.clone();
    let session_id = session.session.session_id.clone();
    let start = tokio::spawn(async move {
        start_barrier.wait().await;
        start_runtime
            .submit_started_input(SubmitInputRequest {
                delivery: Default::default(),
                mode: assistant_protocol::SubmitInputMode::Normal,
                variant: assistant_protocol::AgentVariant::Build,
                session_id,
                message: "race".to_owned(),
                attachment_ids: Vec::new(),
                quotes: Vec::new(),
                skill_name: None,
                mcp_server_key: None,
                idempotency_key: None,
            })
            .await
    });
    let shutdown_runtime = runtime.clone();
    let shutdown_barrier = barrier.clone();
    let shutdown = tokio::spawn(async move {
        shutdown_barrier.wait().await;
        shutdown_runtime
            .shutdown(ShutdownRuntimeRequest::default())
            .await
    });
    barrier.wait().await;

    let start_result = start.await.expect("start task");
    assert_eq!(
        shutdown
            .await
            .expect("shutdown task")
            .expect("shutdown result")
            .lifecycle,
        RuntimeLifecycle::Stopped
    );
    match start_result {
        Ok(started) => {
            assert!(
                runtime
                    .get_run(GetRunRequest {
                        session_id: session.session.session_id.clone(),
                        run_id: started.run.run_id,
                    })
                    .await
                    .expect("accepted run was tracked")
                    .run
                    .status
                    .is_terminal()
            );
        }
        Err(RuntimeError::RuntimeNotRunning { .. }) => {}
        Err(error) => panic!("unexpected start result: {error}"),
    }
    assert!(
        runtime
            .get_session(GetSessionRequest {
                session_id: session.session.session_id,
            })
            .await
            .expect("session")
            .session
            .active_run_id
            .is_none()
    );
}
