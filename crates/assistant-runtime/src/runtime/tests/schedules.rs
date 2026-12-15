use super::*;
use assistant_protocol::{
    AssistantId, ContextPageRequest, ListSchedulesRequest, ScheduleOwner, ScheduleReportTarget,
    ScheduleTarget, UpdateScheduleRequest,
};

#[tokio::test]
async fn volatile_store_lists_replaces_and_deletes_schedules() {
    let runtime = runtime(Arc::new(NeverModel {
        capabilities: ModelCapabilities::default(),
    }));
    let created = runtime
        .create_schedule(
            serde_json::from_value(json!({
                "name":"fixture", "enabled":true,
                "rule":{"type":"weekly","weekdays":["monday","friday"],"time":"09:00"},
                "action":{"type":"script","command":"echo fixture"}
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    assert!(created.next_run_at.is_some());
    let target = ScheduleTarget {
        schedule_id: created.schedule_id.clone(),
    };
    // 定时任务页的创建缺省不汇报，归属为主人。
    assert_eq!(created.owner, ScheduleOwner::User);
    let mut settings = created.settings;
    assert_eq!(settings.report_target, ScheduleReportTarget::None);
    assert!(!settings.report_target_invalidated);
    settings.configuration.enabled = false;
    // 客户端不能自行声明失效标记；目标未变且原先未失效时保持 false。
    settings.report_target_invalidated = true;
    let paused = runtime
        .update_schedule(UpdateScheduleRequest {
            expected_settings: None,
            schedule_id: target.schedule_id.clone(),
            settings,
        })
        .await
        .unwrap();
    assert!(paused.next_run_at.is_none());
    assert!(!paused.settings.report_target_invalidated);
    let page = runtime
        .list_schedules(ListSchedulesRequest {
            page: Some(ContextPageRequest {
                offset: Some(0),
                limit: Some(1),
            }),
            owner: None,
        })
        .await
        .unwrap();
    assert_eq!(page.page.total, 1);
    assert_eq!(page.schedules, [paused]);
    // 按助理归属过滤时，主人的计划不出现，总数也只计该归属。
    let assistant_page = runtime
        .list_schedules(ListSchedulesRequest {
            page: None,
            owner: Some(ScheduleOwner::Assistant {
                assistant_id: AssistantId::new("assistant-fixture").unwrap(),
            }),
        })
        .await
        .unwrap();
    assert_eq!(assistant_page.page.total, 0);
    assert!(assistant_page.schedules.is_empty());
    runtime.delete_schedule(target.clone()).await.unwrap();
    assert!(matches!(
        runtime.get_schedule(target).await,
        Err(RuntimeError::ScheduleNotFound)
    ));
}

#[tokio::test]
async fn scheduler_keeps_the_user_runtime_alive_only_while_a_script_has_a_deadline() {
    struct Executor;
    impl crate::ScheduleScriptExecutor for Executor {
        fn execute<'a>(
            &'a self,
            _: &'a assistant_protocol::ScheduleId,
            _: &'a assistant_protocol::ScheduleExecutionId,
            _: Option<&'a crate::StoredWorkspace>,
            _: String,
            _: tokio_util::sync::CancellationToken,
        ) -> crate::ScheduleScriptFuture<'a> {
            panic!("future fixture must never start its script")
        }
    }

    let runtime = Arc::new(runtime(Arc::new(NeverModel {
        capabilities: ModelCapabilities::default(),
    })));
    runtime.start_schedules(Arc::new(Executor)).await.unwrap();
    assert!(!runtime.has_background_work());
    let mut work = runtime.subscribe_work_changes();
    let plan = runtime
        .create_schedule(
            serde_json::from_value(json!({
                "name":"fixture", "enabled":true,
                "rule":{"type":"once","date":"2099-01-01","time":"09:00"},
                "action":{"type":"script","command":"echo fixture"}
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    assert!(runtime.has_background_work());
    let mut settings = plan.settings;
    settings.configuration.enabled = false;
    runtime
        .update_schedule(UpdateScheduleRequest {
            expected_settings: None,
            schedule_id: plan.schedule_id,
            settings,
        })
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while runtime.has_background_work() {
            work.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    runtime
        .shutdown(ShutdownRuntimeRequest::default())
        .await
        .unwrap();
}

async fn create_test_assistant(runtime: &AssistantRuntime, key: &str) -> AssistantId {
    runtime
        .create_assistant(
            serde_json::from_value(json!({"name":key,"idempotency_key":key})).unwrap(),
        )
        .await
        .unwrap()
        .assistant_id
}

fn script_plan(name: &str) -> assistant_protocol::CreateScheduleRequest {
    serde_json::from_value(json!({
        "name":name, "enabled":true,
        "rule":{"type":"once","date":"2099-01-01","time":"09:00"},
        "action":{"type":"script","command":"echo fixture"}
    }))
    .unwrap()
}

fn agent_plan(name: &str, extra: serde_json::Value) -> assistant_protocol::CreateScheduleRequest {
    let mut action = json!({"type":"agent","instructions":"follow up","approval_mode":"auto"});
    action
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(json!({
        "name":name, "enabled":true,
        "rule":{"type":"once","date":"2099-01-01","time":"09:00"},
        "action":action
    }))
    .unwrap()
}

/// 计划工具按调用方限定范围：协作会话只见主人的计划，助理只见自己的计划，
/// 范围外的计划按「不存在」处理；客户端可见全部，但不能改写助理计划的定义。
#[tokio::test]
async fn schedule_callers_only_see_and_manage_their_own_plans() {
    use super::super::schedule::ScheduleCaller;
    let runtime = Arc::new(runtime(Arc::new(NeverModel {
        capabilities: ModelCapabilities::default(),
    })));
    let a = create_test_assistant(&runtime, "a").await;
    let b = create_test_assistant(&runtime, "b").await;
    let session = runtime
        .create_session(CreateSessionRequest {
            title: Some("协作".into()),
            model_selection: None,
            workspace_id: None,
        })
        .await
        .unwrap()
        .session
        .session_id;
    let as_session = ScheduleCaller::Session(session.clone());
    let as_a = ScheduleCaller::Assistant(a.clone());
    let as_b = ScheduleCaller::Assistant(b.clone());

    // 协作会话新建计划：归属主人，缺省汇报给本会话。
    let user_plan = runtime
        .create_schedule_as(&as_session, script_plan("user"))
        .await
        .unwrap();
    assert_eq!(user_plan.owner, ScheduleOwner::User);
    assert_eq!(
        user_plan.settings.report_target,
        ScheduleReportTarget::Session {
            session_id: session.clone()
        }
    );
    // 助理新建计划：归属本助理，请求中的目标被忽略，固定汇报给本助理。
    let mut request = agent_plan("assistant", json!({}));
    request.report_target = Some(ScheduleReportTarget::Session {
        session_id: session.clone(),
    });
    let a_plan = runtime.create_schedule_as(&as_a, request).await.unwrap();
    assert_eq!(
        a_plan.owner,
        ScheduleOwner::Assistant {
            assistant_id: a.clone()
        }
    );
    assert_eq!(
        a_plan.settings.report_target,
        ScheduleReportTarget::Assistant {
            assistant_id: a.clone()
        }
    );

    let list = |caller: ScheduleCaller| {
        let runtime = runtime.clone();
        async move {
            runtime
                .list_schedules_as(&caller, ListSchedulesRequest::default())
                .await
                .unwrap()
                .schedules
                .into_iter()
                .map(|plan| plan.schedule_id)
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(
        list(as_session.clone()).await,
        std::slice::from_ref(&user_plan.schedule_id)
    );
    assert_eq!(
        list(as_a.clone()).await,
        std::slice::from_ref(&a_plan.schedule_id)
    );
    assert!(list(as_b.clone()).await.is_empty());
    // 定时任务页缺省只列主人的计划；右侧栏按助理筛选。
    assert_eq!(
        list(ScheduleCaller::Client).await,
        std::slice::from_ref(&user_plan.schedule_id)
    );

    let target = |plan: &assistant_protocol::ScheduleSnapshot| ScheduleTarget {
        schedule_id: plan.schedule_id.clone(),
    };
    for (caller, plan) in [
        (&as_b, &a_plan),
        (&as_session, &a_plan),
        (&as_a, &user_plan),
    ] {
        assert!(matches!(
            runtime.get_schedule_as(caller, target(plan)).await,
            Err(RuntimeError::ScheduleNotFound)
        ));
        assert!(matches!(
            runtime.delete_schedule_as(caller, target(plan)).await,
            Err(RuntimeError::ScheduleNotFound)
        ));
    }
    // 客户端不能改写助理计划的定义，但可以启停。
    assert!(matches!(
        runtime
            .update_schedule(UpdateScheduleRequest {
                schedule_id: a_plan.schedule_id.clone(),
                settings: a_plan.settings.clone(),
                expected_settings: None,
            })
            .await,
        Err(RuntimeError::InvalidRequest { .. })
    ));
    let paused = runtime
        .set_schedule_enabled(assistant_protocol::SetScheduleEnabledRequest {
            schedule_id: a_plan.schedule_id.clone(),
            enabled: false,
        })
        .await
        .unwrap();
    assert!(!paused.settings.configuration.enabled);
    runtime.delete_schedule(target(&a_plan)).await.unwrap();
}

/// 助理计划的定义规则，以及开启「禁止 Shell」后脚本型计划的受阻原因。
#[tokio::test]
async fn assistant_plans_follow_the_assistant_model_specialists_and_shell_setting() {
    use super::super::schedule::ScheduleCaller;
    let runtime = Arc::new(runtime(Arc::new(NeverModel {
        capabilities: ModelCapabilities::default(),
    })));
    let a = create_test_assistant(&runtime, "rules").await;
    let as_a = ScheduleCaller::Assistant(a.clone());
    let rejected = |result: RuntimeResult<assistant_protocol::ScheduleSnapshot>| {
        matches!(result, Err(RuntimeError::InvalidRequest { .. }))
    };
    assert!(rejected(
        runtime
            .create_schedule_as(
                &as_a,
                agent_plan(
                    "model",
                    json!({"model_selection":{"provider_instance_id":"p","model_id":"m"}})
                ),
            )
            .await
    ));
    assert!(rejected(
        runtime
            .create_schedule_as(
                &as_a,
                agent_plan(
                    "specialist",
                    json!({"custom_agent":{"name":"review","source":{"type":"personal"}}})
                ),
            )
            .await
    ));
    let script = runtime
        .create_schedule_as(&as_a, script_plan("script"))
        .await
        .unwrap();
    assert_eq!(script.blocked_reason, None);
    runtime
        .update_assistant(
            serde_json::from_value(json!({
                "assistant_id": a,
                "capabilities": {"deny_shell":true,"deny_file_access":false,"mcp_allowlist":[]}
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let blocked = runtime
        .get_schedule(ScheduleTarget {
            schedule_id: script.schedule_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        blocked.blocked_reason,
        Some(assistant_protocol::ScheduleExecutionReason::ShellDenied)
    );
    assert!(rejected(
        runtime
            .create_schedule_as(&as_a, script_plan("denied"))
            .await
    ));
}

/// 汇报目标只接受活动中的协作会话或存在的助理；目标归档后计划改为不汇报并标记失效。
#[tokio::test]
async fn report_targets_are_validated_and_invalidated_when_the_session_is_archived() {
    let runtime = Arc::new(runtime(Arc::new(NeverModel {
        capabilities: ModelCapabilities::default(),
    })));
    let session = runtime
        .create_session(CreateSessionRequest {
            title: Some("汇报会话".into()),
            model_selection: None,
            workspace_id: None,
        })
        .await
        .unwrap()
        .session
        .session_id;
    let mut missing = script_plan("missing");
    missing.report_target = Some(ScheduleReportTarget::Assistant {
        assistant_id: AssistantId::new("absent").unwrap(),
    });
    assert!(matches!(
        runtime.create_schedule(missing).await,
        Err(RuntimeError::InvalidRequest { .. })
    ));
    let mut request = script_plan("to session");
    request.report_target = Some(ScheduleReportTarget::Session {
        session_id: session.clone(),
    });
    let plan = runtime.create_schedule(request).await.unwrap();
    runtime
        .archive_session(assistant_protocol::ArchiveSessionRequest {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    let invalidated = runtime
        .get_schedule(ScheduleTarget {
            schedule_id: plan.schedule_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        invalidated.settings.report_target,
        ScheduleReportTarget::None
    );
    assert!(invalidated.settings.report_target_invalidated);
    // 重新选择目标即清除失效标记；归档的会话不能再被选为目标。
    let mut settings = invalidated.settings.clone();
    settings.report_target = ScheduleReportTarget::Session {
        session_id: session.clone(),
    };
    assert!(matches!(
        runtime
            .update_schedule(UpdateScheduleRequest {
                schedule_id: plan.schedule_id.clone(),
                settings: settings.clone(),
                expected_settings: None,
            })
            .await,
        Err(RuntimeError::InvalidRequest { .. })
    ));
}

/// 执行开始时按当前设置判定：受限助理的脚本型计划记为跳过，不启动进程；
/// 助理 Agent 计划的执行会话归属该助理，从而继承能力设置并对协作侧隐藏。
#[tokio::test]
async fn assistant_plan_executions_follow_the_owner() {
    use super::super::schedule::ScheduleCaller;
    struct Executor;
    impl crate::ScheduleScriptExecutor for Executor {
        fn execute<'a>(
            &'a self,
            _: &'a assistant_protocol::ScheduleId,
            _: &'a assistant_protocol::ScheduleExecutionId,
            _: Option<&'a crate::StoredWorkspace>,
            _: String,
            _: tokio_util::sync::CancellationToken,
        ) -> crate::ScheduleScriptFuture<'a> {
            panic!("a shell-denied assistant must never start its script")
        }
    }
    let runtime = Arc::new(runtime(Arc::new(NeverModel {
        capabilities: ModelCapabilities::default(),
    })));
    runtime.start_schedules(Arc::new(Executor)).await.unwrap();
    let a = create_test_assistant(&runtime, "owner").await;
    let as_a = ScheduleCaller::Assistant(a.clone());
    let script = runtime
        .create_schedule_as(&as_a, script_plan("script"))
        .await
        .unwrap();
    let agent = runtime
        .create_schedule_as(&as_a, agent_plan("agent", json!({})))
        .await
        .unwrap();
    runtime
        .update_assistant(
            serde_json::from_value(json!({
                "assistant_id": a,
                "capabilities": {"deny_shell":true,"deny_file_access":false,"mcp_allowlist":[]}
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let run = |plan: &assistant_protocol::ScheduleSnapshot, key: &str| {
        let runtime = runtime.clone();
        let request = assistant_protocol::RunScheduleNowRequest {
            schedule_id: plan.schedule_id.clone(),
            idempotency_key: assistant_protocol::IdempotencyKey::new(key).unwrap(),
        };
        async move {
            match runtime.run_schedule_now(request).await.unwrap() {
                assistant_protocol::RunScheduleNowResult::Accepted { execution } => {
                    execution.execution_id
                }
                other => panic!("unexpected admission: {other:?}"),
            }
        }
    };
    let wait = |id: assistant_protocol::ScheduleExecutionId,
                ready: fn(&assistant_protocol::ScheduleExecution) -> bool| {
        let runtime = runtime.clone();
        async move {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let execution = runtime
                        .get_schedule_execution(assistant_protocol::ScheduleExecutionTarget {
                            execution_id: id.clone(),
                        })
                        .await
                        .unwrap();
                    if ready(&execution) {
                        return execution;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap()
        }
    };
    let skipped = wait(run(&script, "script-run").await, |execution| {
        execution.summary.status != assistant_protocol::ScheduleExecutionStatus::Running
    })
    .await;
    assert_eq!(
        skipped.summary.status,
        assistant_protocol::ScheduleExecutionStatus::Skipped
    );
    assert_eq!(
        skipped.script_result.unwrap().reason,
        Some(assistant_protocol::ScheduleExecutionReason::ShellDenied)
    );
    let started = wait(run(&agent, "agent-run").await, |execution| {
        execution.agent_session_id.is_some()
    })
    .await;
    // 定时执行会话对公共会话查询隐藏，这里读 Runtime 的会话登记。
    let session = runtime
        .session_loader
        .cached(&started.agent_session_id.unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(session.assistant_id.as_ref(), Some(&a));
    runtime
        .shutdown(ShutdownRuntimeRequest::default())
        .await
        .unwrap();
}
