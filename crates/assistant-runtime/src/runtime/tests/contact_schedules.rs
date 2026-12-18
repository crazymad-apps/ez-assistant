//! 分身为联系人管理定时任务：范围、上限、关卡与执行（v0.37.2 F02 M1）。
use super::super::schedule::ScheduleCaller;
use super::contact_confirmations::{
    DynamicModel, SeenModelRequests, no_reply_events, runtime_with_ttl,
    setup_assistant_and_channel, tool_call_events, wait_for,
};
use super::*;
use assistant_protocol::{
    AssistantChannelReception, AssistantChatInputPart, AssistantConfirmationAction,
    AssistantConfirmationKind, AssistantConfirmationPurpose, AssistantConfirmationSnapshot,
    AssistantContactId, AssistantId, AssistantReceptionMode, ListAssistantConfirmationsRequest,
    ListSchedulesRequest, ResolveAssistantConfirmationRequest, ScheduleExecutionReason,
    ScheduleExecutionStatus, ScheduleOwner, ScheduleSnapshot,
};

const ASK: &str = "每天九点把库存报表发给我";
const PLAN_TEXT: &str = "PLAN-整理库存报表";
const EDITED: &str = "EDITED-只整理仓库甲的库存";
const REPORT: &str = "REPORT-库存报表已整理";

fn is_reception(tools: &[String]) -> bool {
    tools.iter().any(|t| t == "manage_contact_schedules")
}

/// 定时执行会话：无人值守，不能回复联系人也不能提问。
fn is_scheduled(tools: &[String]) -> bool {
    !tools.iter().any(|t| t == "publish_message") && !tools.iter().any(|t| t == "ask_user")
}

fn requests(seen: &SeenModelRequests, which: fn(&[String]) -> bool) -> Vec<(Vec<String>, String)> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(tools, _)| which(tools))
        .cloned()
        .collect()
}

fn quiet_model(seen: SeenModelRequests) -> Arc<DynamicModel> {
    Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen,
        responder: Arc::new(|idx, _, _| no_reply_events(&format!("quiet-{idx}"))),
    })
}

pub(super) async fn message_from(
    runtime: &Arc<AssistantRuntime>,
    channel_id: &assistant_protocol::AssistantChannelId,
    account: &str,
    name: &str,
    text: &str,
) {
    runtime
        .accept_channel_message(crate::ChannelInbound {
            channel_id: channel_id.clone(),
            remote_message_id: format!("m-{account}-{}", text.len()),
            sender_account: account.into(),
            sender_name: name.into(),
            group_account: None,
            parts: vec![AssistantChatInputPart::Text { text: text.into() }],
            quote: None,
        })
        .await
        .expect("accept contact message");
}

pub(super) async fn contact_named(
    runtime: &Arc<AssistantRuntime>,
    assistant_id: &AssistantId,
    name: &str,
) -> AssistantContactId {
    wait_for_async(|| async {
        runtime
            .store
            .assistant_contacts(assistant_id.clone())
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.display_name == name && c.reception_session_id.is_some())
            .map(|c| c.contact_id)
    })
    .await
}

async fn wait_for_async<F, Fut, T>(mut probe: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(value) = probe().await {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("timed out")
}

fn daily(name: &str, action: serde_json::Value) -> assistant_protocol::CreateScheduleRequest {
    serde_json::from_value(json!({
        "name": name, "enabled": true,
        "rule": {"type": "daily", "time": "09:00"},
        "action": action,
    }))
    .unwrap()
}

fn agent(name: &str) -> assistant_protocol::CreateScheduleRequest {
    daily(
        name,
        json!({"type": "agent", "instructions": "整理库存", "approval_mode": "auto"}),
    )
}

async fn list(
    runtime: &AssistantRuntime,
    caller: &ScheduleCaller,
    owner: Option<ScheduleOwner>,
) -> Vec<ScheduleSnapshot> {
    runtime
        .list_schedules_as(caller, ListSchedulesRequest { page: None, owner })
        .await
        .unwrap()
        .schedules
}

struct NoScript;
impl crate::ScheduleScriptExecutor for NoScript {
    fn execute<'a>(
        &'a self,
        _: &'a assistant_protocol::ScheduleId,
        _: &'a assistant_protocol::ScheduleExecutionId,
        _: Option<&'a crate::StoredWorkspace>,
        _: String,
        _: tokio_util::sync::CancellationToken,
    ) -> crate::ScheduleScriptFuture<'a> {
        panic!("contact schedules never run scripts")
    }
}

async fn run_now(
    runtime: &Arc<AssistantRuntime>,
    plan: &ScheduleSnapshot,
    key: &str,
) -> assistant_protocol::ScheduleExecutionId {
    match runtime
        .run_schedule_now(assistant_protocol::RunScheduleNowRequest {
            schedule_id: plan.schedule_id.clone(),
            idempotency_key: assistant_protocol::IdempotencyKey::new(key).unwrap(),
        })
        .await
        .unwrap()
    {
        assistant_protocol::RunScheduleNowResult::Accepted { execution } => execution.execution_id,
        other => panic!("unexpected admission: {other:?}"),
    }
}

async fn execution(
    runtime: &Arc<AssistantRuntime>,
    id: &assistant_protocol::ScheduleExecutionId,
    ready: fn(&assistant_protocol::ScheduleExecution) -> bool,
) -> assistant_protocol::ScheduleExecution {
    wait_for_async(|| async {
        let execution = runtime
            .get_schedule_execution(assistant_protocol::ScheduleExecutionTarget {
                execution_id: id.clone(),
            })
            .await
            .unwrap();
        ready(&execution).then_some(execution)
    })
    .await
}

/// 联系人的计划只对本联系人的分身可见；主人在联系人口径下看到；助理主控与定时任务页看不到。
/// 只能是 Agent 型且不另指定模型；每位联系人最多 10 个；主人不能改写内容但能暂停。
/// 接待改为仅答复后计划标明原因且执行被跳过；执行会话归属该联系人。
#[tokio::test]
async fn contact_schedules_are_scoped_capped_and_follow_the_reception() {
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let runtime = runtime_with_ttl(quiet_model(seen.clone()), Duration::from_secs(60));
    runtime.start_schedules(Arc::new(NoScript)).await.unwrap();
    let (assistant_id, channel_id) = setup_assistant_and_channel(
        &runtime,
        AssistantChannelReception {
            enabled: true,
            mode: AssistantReceptionMode::SelfService,
            ..Default::default()
        },
    )
    .await;
    message_from(&runtime, &channel_id, "staff-zhang", "张三", "你好").await;
    message_from(&runtime, &channel_id, "staff-li", "李四", "你好").await;
    let zhang = contact_named(&runtime, &assistant_id, "张三").await;
    let li = contact_named(&runtime, &assistant_id, "李四").await;
    let as_zhang = ScheduleCaller::Contact(assistant_id.clone(), zhang.clone());
    let as_li = ScheduleCaller::Contact(assistant_id.clone(), li.clone());
    let zhang_owner = ScheduleOwner::Contact {
        assistant_id: assistant_id.clone(),
        contact_id: zhang.clone(),
    };

    let plan = runtime
        .create_schedule_as(&as_zhang, agent("库存"))
        .await
        .unwrap();
    assert_eq!(plan.owner, zhang_owner);
    assert!(matches!(
        plan.settings.report_target,
        assistant_protocol::ScheduleReportTarget::Contact { ref contact_id, .. } if contact_id == &zhang
    ));
    assert_eq!(plan.blocked_reason, None);

    // 范围：李四的分身、助理主控与定时任务页都看不到；主人按联系人口径能看到。
    assert!(list(&runtime, &as_li, None).await.is_empty());
    assert!(
        runtime
            .get_schedule_as(
                &as_li,
                assistant_protocol::ScheduleTarget {
                    schedule_id: plan.schedule_id.clone()
                }
            )
            .await
            .is_err()
    );
    assert!(
        list(
            &runtime,
            &ScheduleCaller::Assistant(assistant_id.clone()),
            None
        )
        .await
        .is_empty()
    );
    assert!(
        list(&runtime, &ScheduleCaller::Client, None)
            .await
            .is_empty()
    );
    assert_eq!(
        list(&runtime, &ScheduleCaller::Client, Some(zhang_owner.clone()))
            .await
            .len(),
        1
    );

    // 只能是 Agent 型，不能另指定模型。
    assert!(
        runtime
            .create_schedule_as(
                &as_zhang,
                daily("脚本", json!({"type": "script", "command": "echo hi"}))
            )
            .await
            .is_err()
    );
    assert!(
        runtime
            .create_schedule_as(
                &as_zhang,
                daily(
                    "模型",
                    json!({"type": "agent", "instructions": "x", "approval_mode": "auto",
                           "model_selection": {"provider_instance_id": "p", "model_id": "m"}})
                )
            )
            .await
            .is_err()
    );

    // 每位联系人最多 10 个；李四不受张三的数量影响。
    for index in 1..10 {
        runtime
            .create_schedule_as(&as_zhang, agent(&format!("任务{index}")))
            .await
            .unwrap();
    }
    let full = runtime
        .create_schedule_as(&as_zhang, agent("第十一个"))
        .await
        .unwrap_err();
    assert!(full.to_protocol_info().message.contains("10"), "{full:?}");
    runtime
        .create_schedule_as(&as_li, agent("李四的"))
        .await
        .unwrap();

    // 主人不能改写内容，但能暂停与恢复。
    let mut settings = plan.settings.clone();
    settings.configuration.name = "主人改名".into();
    assert!(
        runtime
            .update_schedule(assistant_protocol::UpdateScheduleRequest {
                schedule_id: plan.schedule_id.clone(),
                settings,
                expected_settings: None,
            })
            .await
            .is_err()
    );
    let paused = runtime
        .set_schedule_enabled(assistant_protocol::SetScheduleEnabledRequest {
            schedule_id: plan.schedule_id.clone(),
            enabled: false,
        })
        .await
        .unwrap();
    assert!(!paused.settings.configuration.enabled);

    // 执行会话归属该联系人：能力按接待方式计算，没有记忆与提问工具；结果送回张三的接待会话后收尾。
    let delivered = execution(&runtime, &run_now(&runtime, &plan, "run-1").await, |e| {
        e.result_finalized
    })
    .await;
    assert_eq!(delivered.summary.status, ScheduleExecutionStatus::Succeeded);
    wait_for("report in reception", || {
        seen.lock()
            .unwrap()
            .iter()
            .any(|(tools, last)| {
                tools.iter().any(|t| t == "publish_message") && last.contains("定时任务「库存」")
            })
            .then_some(())
    })
    .await;
    // 联系人会话才会去掉记忆列表；助理自己的定时执行会话保留只读记忆工具。
    let scheduled_tools = wait_for("scheduled run", || {
        requests(&seen, is_scheduled)
            .first()
            .map(|(tools, _)| tools.clone())
    })
    .await;
    for hidden in [
        "pin_memory",
        "list_pinned_memories",
        "ask_user",
        "manage_schedules",
    ] {
        assert!(
            !scheduled_tools.iter().any(|t| t == hidden),
            "{scheduled_tools:?}"
        );
    }

    // 改为仅答复：计划标明原因，执行被跳过。
    runtime
        .update_channel_reception(
            channel_id.clone(),
            AssistantChannelReception {
                enabled: true,
                mode: AssistantReceptionMode::ReplyOnly,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let blocked = runtime
        .get_schedule(assistant_protocol::ScheduleTarget {
            schedule_id: plan.schedule_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        blocked.blocked_reason,
        Some(ScheduleExecutionReason::ReceptionUnavailable)
    );
    let skipped = execution(&runtime, &run_now(&runtime, &plan, "run-2").await, |e| {
        e.summary.status != ScheduleExecutionStatus::Running
    })
    .await;
    assert_eq!(skipped.summary.status, ScheduleExecutionStatus::Skipped);
    assert_eq!(
        skipped.agent_result.unwrap().reason,
        Some(ScheduleExecutionReason::ReceptionUnavailable)
    );

    // 删除助理一并删除其联系人的计划。
    let prepared = runtime
        .prepare_delete_assistant(assistant_protocol::PrepareDeleteAssistantRequest {
            assistant_id: assistant_id.clone(),
        })
        .await
        .unwrap();
    runtime
        .delete_assistant(assistant_protocol::DeleteAssistantRequest {
            assistant_id: assistant_id.clone(),
            confirmation_token: prepared.confirmation_token,
        })
        .await
        .unwrap();
    assert!(
        list(&runtime, &ScheduleCaller::Client, Some(zhang_owner))
            .await
            .is_empty()
    );
    runtime
        .shutdown(ShutdownRuntimeRequest::default())
        .await
        .unwrap();
}

async fn confirmations(
    runtime: &Arc<AssistantRuntime>,
    assistant_id: &AssistantId,
) -> Vec<AssistantConfirmationSnapshot> {
    runtime
        .list_assistant_confirmations(ListAssistantConfirmationsRequest {
            assistant_id: assistant_id.clone(),
        })
        .await
        .unwrap()
        .confirmations
}

async fn wait_confirmation(
    runtime: &Arc<AssistantRuntime>,
    assistant_id: &AssistantId,
    purpose: AssistantConfirmationPurpose,
) -> AssistantConfirmationSnapshot {
    wait_for_async(|| async {
        confirmations(runtime, assistant_id)
            .await
            .into_iter()
            .find(|c| c.purpose == Some(purpose))
    })
    .await
}

/// 委托办理开启两道确认：新建先等主人确认，修改后放行只替换每次要做的事；
/// 每次执行的结果先等主人确认，放行后才送回接待会话。
#[tokio::test]
async fn delegate_gates_hold_schedule_changes_and_results() {
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(|idx, tools, last| {
            if is_reception(tools) && last.contains(ASK) {
                return tool_call_events(
                    &format!("plan-{idx}"),
                    "manage_contact_schedules",
                    json!({"operation": "create", "name": "库存报表",
                           "rule": {"type": "daily", "time": "09:00"},
                           "instructions": PLAN_TEXT}),
                );
            }
            if is_scheduled(tools) && last.contains(EDITED) {
                return message_events(&assistant_text(&format!("report-{idx}"), REPORT));
            }
            no_reply_events(&format!("other-{idx}"))
        }),
    });
    let runtime = runtime_with_ttl(model, Duration::from_secs(60));
    runtime.start_schedules(Arc::new(NoScript)).await.unwrap();
    let (assistant_id, channel_id) = setup_assistant_and_channel(
        &runtime,
        AssistantChannelReception {
            enabled: true,
            mode: AssistantReceptionMode::Delegate,
            confirm_delegation: true,
            confirm_delivery: true,
            ..Default::default()
        },
    )
    .await;
    message_from(&runtime, &channel_id, "staff-zhang", "张三", ASK).await;
    let zhang = contact_named(&runtime, &assistant_id, "张三").await;
    let zhang_owner = ScheduleOwner::Contact {
        assistant_id: assistant_id.clone(),
        contact_id: zhang.clone(),
    };

    // 关卡一：新建先等确认，尚未写入。
    let change = wait_confirmation(
        &runtime,
        &assistant_id,
        AssistantConfirmationPurpose::Schedule,
    )
    .await;
    assert_eq!(change.kind, AssistantConfirmationKind::Delegation);
    assert!(change.message.contains("每天 09:00"), "{}", change.message);
    assert!(change.message.contains(PLAN_TEXT));
    assert!(
        list(&runtime, &ScheduleCaller::Client, Some(zhang_owner.clone()))
            .await
            .is_empty()
    );
    runtime
        .resolve_assistant_confirmation(ResolveAssistantConfirmationRequest {
            confirmation_id: change.confirmation_id.clone(),
            action: AssistantConfirmationAction::Send {
                text: Some(EDITED.into()),
            },
        })
        .await
        .unwrap();
    let plans = list(&runtime, &ScheduleCaller::Client, Some(zhang_owner)).await;
    assert_eq!(plans.len(), 1);
    assert!(matches!(
        &plans[0].settings.configuration.action,
        assistant_protocol::ScheduleAction::Agent { instructions, .. } if instructions == EDITED
    ));
    wait_for("approval receipt", || {
        requests(&seen, is_reception)
            .iter()
            .any(|(_, last)| last.contains("differs from what you submitted"))
            .then_some(())
    })
    .await;

    // 关卡二：执行结果先等确认，接待会话尚未收到。
    let id = run_now(&runtime, &plans[0], "run-1").await;
    let result = wait_confirmation(
        &runtime,
        &assistant_id,
        AssistantConfirmationPurpose::WorkResult,
    )
    .await;
    assert_eq!(result.kind, AssistantConfirmationKind::Delivery);
    assert!(result.message.contains(REPORT), "{}", result.message);
    // 委托办理的执行能力按助理设置；接待权限缺省禁止 Shell，只约束自行办理。
    assert!(
        requests(&seen, is_scheduled)
            .iter()
            .any(|(tools, _)| tools.iter().any(|t| t == "shell"))
    );
    assert!(
        !requests(&seen, is_reception)
            .iter()
            .any(|(_, last)| last.contains(REPORT))
    );
    let finished = execution(&runtime, &id, |e| e.result_finalized).await;
    assert_eq!(finished.summary.status, ScheduleExecutionStatus::Succeeded);
    runtime
        .resolve_assistant_confirmation(ResolveAssistantConfirmationRequest {
            confirmation_id: result.confirmation_id.clone(),
            action: AssistantConfirmationAction::Send { text: None },
        })
        .await
        .unwrap();
    wait_for("released report", || {
        requests(&seen, is_reception)
            .iter()
            .any(|(_, last)| last.contains(REPORT))
            .then_some(())
    })
    .await;
    runtime
        .shutdown(ShutdownRuntimeRequest::default())
        .await
        .unwrap();
}

/// 定时执行收到 BLOCK 时一直等待，直到被取消；其余交给内层模型。
pub(super) struct BlockingModel(pub(super) DynamicModel);

impl ModelService for BlockingModel {
    fn capabilities(&self) -> &ModelCapabilities {
        self.0.capabilities()
    }

    fn context_window_tokens(&self) -> u64 {
        self.0.context_window_tokens()
    }

    fn stream(&self, request: ModelRequest, context: ModelCallContext) -> ModelStreamFuture<'_> {
        let last = format!("{:?}", request.conversation.messages.last());
        let stream = self.0.stream(request, context);
        if last.contains("BLOCK") {
            return Box::pin(async {
                Ok(Box::pin(futures_util::stream::pending::<agent_model::ModelEvent>()) as _)
            });
        }
        stream
    }
}

/// 群的任务归属群，结果发到群里而不是建任务的人；主人收紧接待权限后下一次执行即受约束；
/// 关闭接待或停用渠道时跳过，恢复后照常执行；
/// 任务执行中删除助理，任务一并停止并删除。
#[tokio::test]
async fn group_schedules_follow_permissions_reception_and_deletion() {
    const GROUP_REPORT: &str = "GROUP-群库存已整理";
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(BlockingModel(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(|idx, tools, last| {
            if is_scheduled(tools) {
                return message_events(&assistant_text(&format!("report-{idx}"), GROUP_REPORT));
            }
            if is_reception(tools) && last.contains("定时任务「") {
                return tool_call_events(
                    &format!("publish-{idx}"),
                    "publish_message",
                    json!({"parts": [{"type": "text", "text": GROUP_REPORT}]}),
                );
            }
            no_reply_events(&format!("other-{idx}"))
        }),
    }));
    let runtime = runtime_with_ttl(model, Duration::from_secs(60));
    runtime.start_schedules(Arc::new(NoScript)).await.unwrap();
    let mut open = AssistantChannelReception {
        enabled: true,
        mode: AssistantReceptionMode::SelfService,
        ..Default::default()
    };
    open.permissions.deny_shell = false;
    let (assistant_id, channel_id) = setup_assistant_and_channel(&runtime, open.clone()).await;
    message_from(&runtime, &channel_id, "staff-zhang", "张三", "你好").await;
    let zhang = contact_named(&runtime, &assistant_id, "张三").await;
    let group = runtime
        .register_channel_group(&channel_id, "group-1", "仓库群")
        .await
        .unwrap()
        .contact_id;
    let set_group = async |reception: AssistantChannelReception| {
        runtime
            .update_group_reception(assistant_protocol::UpdateAssistantGroupReceptionRequest {
                contact_id: group.clone(),
                reception,
            })
            .await
            .unwrap();
    };
    set_group(open.clone()).await;
    runtime
        .accept_channel_message(crate::ChannelInbound {
            channel_id: channel_id.clone(),
            remote_message_id: "g-1".into(),
            sender_account: "staff-zhang".into(),
            sender_name: "张三".into(),
            group_account: Some("group-1".into()),
            parts: vec![AssistantChatInputPart::Text {
                text: "群里好".into(),
            }],
            quote: None,
        })
        .await
        .unwrap();
    assert_eq!(
        contact_named(&runtime, &assistant_id, "仓库群").await,
        group
    );
    let as_group = ScheduleCaller::Contact(assistant_id.clone(), group.clone());
    let as_zhang = ScheduleCaller::Contact(assistant_id.clone(), zhang.clone());
    let plan = runtime
        .create_schedule_as(&as_group, agent("群库存"))
        .await
        .unwrap();
    // 群里说话的张三，在自己的私聊里看不到群的任务。
    assert!(list(&runtime, &as_zhang, None).await.is_empty());

    let finished = |key: &'static str| {
        let runtime = runtime.clone();
        let plan = plan.clone();
        async move {
            let id = run_now(&runtime, &plan, key).await;
            execution(&runtime, &id, |e| e.result_finalized)
                .await
                .summary
                .status
        }
    };
    let last_tools = || requests(&seen, is_scheduled).last().unwrap().0.clone();
    let chat = async |contact: &AssistantContactId| {
        let chat = runtime
            .get_assistant_chat(assistant_protocol::GetAssistantChatRequest {
                assistant_id: assistant_id.clone(),
                contact_id: Some(contact.clone()),
                before_sequence: None,
                limit: None,
            })
            .await
            .unwrap();
        format!("{:?}", chat.messages)
    };

    // 群的结果发到群里，不发给张三的私聊。
    assert_eq!(
        finished("g-run-1").await,
        ScheduleExecutionStatus::Succeeded
    );
    wait_for_async(|| async { chat(&group).await.contains(GROUP_REPORT).then_some(()) }).await;
    assert!(!chat(&zhang).await.contains(GROUP_REPORT));
    assert!(
        last_tools().iter().any(|t| t == "shell"),
        "{:?}",
        last_tools()
    );

    // 收紧接待权限，下一次执行就没有 Shell。
    let mut tight = open.clone();
    tight.permissions.deny_shell = true;
    set_group(tight.clone()).await;
    assert_eq!(
        finished("g-run-2").await,
        ScheduleExecutionStatus::Succeeded
    );
    assert!(!last_tools().iter().any(|t| t == "shell"));

    // 关闭接待、停用渠道都跳过；恢复后照常执行，跳过的不补做。
    set_group(AssistantChannelReception {
        enabled: false,
        ..tight.clone()
    })
    .await;
    assert_eq!(finished("g-run-3").await, ScheduleExecutionStatus::Skipped);
    set_group(tight).await;
    runtime
        .stop_assistant_channel(channel_id.clone())
        .await
        .unwrap();
    assert_eq!(finished("g-run-4").await, ScheduleExecutionStatus::Skipped);
    runtime
        .resume_assistant_channel(channel_id.clone(), None)
        .await
        .unwrap();
    let before = requests(&seen, is_scheduled).len();
    assert_eq!(
        finished("g-run-5").await,
        ScheduleExecutionStatus::Succeeded
    );
    assert_eq!(requests(&seen, is_scheduled).len(), before + 1);

    // 执行中删除助理：影响数包含联系人的任务，执行被取消，任务一并删除。
    let blocked = runtime
        .create_schedule_as(
            &as_zhang,
            daily(
                "会阻塞",
                json!({"type": "agent", "instructions": "BLOCK", "approval_mode": "auto"}),
            ),
        )
        .await
        .unwrap();
    run_now(&runtime, &blocked, "z-run-1").await;
    wait_for("blocked run", || {
        requests(&seen, is_scheduled)
            .iter()
            .any(|(_, last)| last.contains("BLOCK"))
            .then_some(())
    })
    .await;
    let prepared = runtime
        .prepare_delete_assistant(assistant_protocol::PrepareDeleteAssistantRequest {
            assistant_id: assistant_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(prepared.impact.schedule_count, 2);
    assert!(prepared.impact.has_active_work);
    runtime
        .delete_assistant(assistant_protocol::DeleteAssistantRequest {
            assistant_id: assistant_id.clone(),
            confirmation_token: prepared.confirmation_token,
        })
        .await
        .unwrap();
    for plan in [plan, blocked] {
        assert!(
            runtime
                .get_schedule(assistant_protocol::ScheduleTarget {
                    schedule_id: plan.schedule_id,
                })
                .await
                .is_err()
        );
    }
    runtime
        .shutdown(ShutdownRuntimeRequest::default())
        .await
        .unwrap();
}
