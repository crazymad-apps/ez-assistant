//! 本机事件订阅：令牌、接收、合并送达、范围、确认与重启提醒（v0.37.2 F03）。
//! 送达时间由显式的 `now` 给出，不等待真实时间；后台循环由 Host 测试覆盖。
use super::super::subscriptions::{
    SubscriptionPush, SubscriptionPushOutcome as Outcome, tool::SubscriptionScope,
};
use super::contact_confirmations::{
    DynamicModel, SeenModelRequests, no_reply_events, runtime_with_ttl,
    setup_assistant_and_channel, tool_call_events, wait_for,
};
use super::contact_schedules::{BlockingModel, contact_named, message_from};
use super::*;
use assistant_protocol::{
    AssistantChannelReception, AssistantConfirmationAction, AssistantConfirmationKind,
    AssistantConfirmationPurpose, AssistantConfirmationSnapshot, AssistantContactId, AssistantId,
    AssistantReceptionMode, CreateSubscriptionRequest, ListSubscriptionsRequest,
    SetSubscriptionEnabledRequest, SubscriptionConfiguration, SubscriptionId, SubscriptionSnapshot,
    SubscriptionStatus, SubscriptionTarget, UpdateSubscriptionRequest,
};

/// 超过收集等待时间，未到任何送达间隔。
const GATHERED: i64 = 6_000;
const MINUTE: i64 = 60_000;

const ASK: &str = "帮我盯着库存";
const MAKE_ONE: &str = "MAKE-ONE";

fn fixture() -> (Arc<AssistantRuntime>, SeenModelRequests) {
    fixture_with_ttl(Duration::from_secs(60))
}

/// 分身收到 ASK、主控收到 MAKE_ONE 时各新建一个订阅，其余安静结束。
fn fixture_with_ttl(ttl: Duration) -> (Arc<AssistantRuntime>, SeenModelRequests) {
    let seen: SeenModelRequests = Arc::new(Mutex::new(Vec::new()));
    let model = BlockingModel(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(|idx, tools, last| {
            let wanted = if is_reception(tools) { ASK } else { MAKE_ONE };
            if last.contains(wanted) && tools.iter().any(|tool| tool == "manage_subscriptions") {
                return tool_call_events(
                    &format!("subscribe-{idx}"),
                    "manage_subscriptions",
                    json!({"operation": "create", "name": "库存", "instructions": "低于十件就说",
                           "interval_minutes": 1}),
                );
            }
            no_reply_events(&format!("quiet-{idx}"))
        }),
    });
    let runtime = runtime_with_ttl(Arc::new(model), ttl);
    runtime.set_subscription_endpoint("http://127.0.0.1:1/subscriptions/personal".into());
    (runtime, seen)
}

fn is_reception(tools: &[String]) -> bool {
    tools.iter().any(|tool| tool == "manage_contact_schedules")
}

fn self_service() -> AssistantChannelReception {
    AssistantChannelReception {
        enabled: true,
        mode: AssistantReceptionMode::SelfService,
        ..Default::default()
    }
}

fn configuration(name: &str) -> SubscriptionConfiguration {
    SubscriptionConfiguration {
        name: name.into(),
        instructions: Some("只说异动".into()),
        interval_minutes: 1,
    }
}

async fn create(
    runtime: &AssistantRuntime,
    assistant_id: &AssistantId,
    contact_id: Option<&AssistantContactId>,
) -> RuntimeResult<(SubscriptionId, String)> {
    runtime
        .create_subscription(CreateSubscriptionRequest {
            assistant_id: assistant_id.clone(),
            contact_id: contact_id.cloned(),
            configuration: configuration("盯盘"),
        })
        .await
        .map(|created| {
            (
                created.subscription.subscription_id,
                created.token.expose().to_owned(),
            )
        })
}

fn event(text: &str, event_id: Option<&str>) -> SubscriptionPush {
    SubscriptionPush {
        title: None,
        text: text.into(),
        url: None,
        occurred_at_ms: None,
        event_id: event_id.map(Into::into),
    }
}

async fn push(
    runtime: &AssistantRuntime,
    (id, token): &(SubscriptionId, String),
    text: &str,
) -> Outcome {
    runtime
        .accept_subscription_event(id, token, event(text, None))
        .await
        .unwrap()
}

async fn snapshot(
    runtime: &AssistantRuntime,
    assistant_id: &AssistantId,
    contact_id: Option<&AssistantContactId>,
) -> SubscriptionSnapshot {
    runtime
        .list_subscriptions(ListSubscriptionsRequest {
            assistant_id: assistant_id.clone(),
            contact_id: contact_id.cloned(),
        })
        .await
        .unwrap()
        .subscriptions
        .remove(0)
}

async fn seen_text(seen: &SeenModelRequests, text: &str) {
    wait_for(text, || {
        seen.lock()
            .unwrap()
            .iter()
            .any(|(_, last)| last.contains(text))
            .then_some(())
    })
    .await
}

/// 等这条订阅的上一条消息处理完。
async fn settled(runtime: &AssistantRuntime, id: &SubscriptionId) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while runtime
            .store
            .subscriptions(crate::SubscriptionQuery::Id(id.clone()))
            .await
            .unwrap()[0]
            .last_input_active
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("subscription input did not settle");
}

/// 令牌只认当前这一份；重复事件 ID 不再接收；同批事件合成一条送达，之后按间隔送达；
/// 清除助理会话不影响订阅。
#[tokio::test]
async fn events_are_authorized_deduplicated_and_delivered_on_the_interval() {
    let (runtime, seen) = fixture();
    let (assistant, _) = setup_assistant_and_channel(&runtime, self_service()).await;
    assert!(!runtime.has_background_work());
    let (id, old_token) = create(&runtime, &assistant, None).await.unwrap();
    assert!(runtime.has_background_work());
    assert!(old_token.starts_with("ezs_"));
    assert_eq!(
        snapshot(&runtime, &assistant, None).await.endpoint,
        format!("http://127.0.0.1:1/subscriptions/personal/{id}/events")
    );
    let reset = runtime
        .reset_subscription_token(SubscriptionTarget {
            subscription_id: id.clone(),
        })
        .await
        .unwrap();
    let subscription = (id.clone(), reset.token.expose().to_owned());
    assert_eq!(
        push(&runtime, &(id.clone(), old_token), "x").await,
        Outcome::Unauthorized
    );

    let start = super::super::now_ms().unwrap();
    for (expected, text, event_id) in [
        (Outcome::Accepted, "FIRST", Some("e1")),
        (Outcome::Duplicate, "FIRST-AGAIN", Some("e1")),
        (Outcome::Accepted, "SECOND", None),
    ] {
        let outcome = runtime
            .accept_subscription_event(&id, &subscription.1, event(text, event_id))
            .await
            .unwrap();
        assert_eq!(outcome, expected, "{text}");
    }
    runtime.deliver_due_subscriptions(start).await.unwrap();
    assert_eq!(snapshot(&runtime, &assistant, None).await.pending_count, 2);

    let first = start + GATHERED;
    runtime.deliver_due_subscriptions(first).await.unwrap();
    assert_eq!(snapshot(&runtime, &assistant, None).await.pending_count, 0);
    seen_text(&seen, "SECOND").await;
    {
        let seen = seen.lock().unwrap();
        let (_, message) = seen
            .iter()
            .find(|(_, last)| last.contains("SECOND"))
            .unwrap();
        assert!(message.contains("FIRST") && !message.contains("FIRST-AGAIN"));
        assert!(message.contains("只说异动"));
    }
    settled(&runtime, &id).await;

    // 送达后 ID 仍用于去重；下一条要等满间隔。
    let again = runtime
        .accept_subscription_event(&id, &subscription.1, event("FIRST", Some("e1")))
        .await
        .unwrap();
    assert_eq!(again, Outcome::Duplicate);
    let controller = runtime
        .store
        .subscriptions(crate::SubscriptionQuery::Id(id.clone()))
        .await
        .unwrap()[0]
        .subscription
        .last_input_id
        .clone();
    assert!(controller.is_some());
    assert_eq!(
        push(&runtime, &subscription, "THIRD").await,
        Outcome::Accepted
    );
    runtime
        .deliver_due_subscriptions(first + MINUTE - 1)
        .await
        .unwrap();
    assert_eq!(snapshot(&runtime, &assistant, None).await.pending_count, 1);

    let session = super::super::assistant::lookup_assistant(
        runtime.store.as_ref(),
        crate::AssistantLookup::Id(assistant.clone()),
    )
    .await
    .unwrap()
    .unwrap()
    .controller_session_id;
    runtime
        .clear_session(assistant_protocol::ClearSessionRequest {
            session_id: session,
            operation_id: assistant_protocol::IdempotencyKey::new("clear-controller").unwrap(),
            expected_generation: 1,
        })
        .await
        .unwrap();
    runtime
        .deliver_due_subscriptions(first + MINUTE)
        .await
        .unwrap();
    assert_eq!(snapshot(&runtime, &assistant, None).await.pending_count, 0);
    seen_text(&seen, "THIRD").await;
}

/// 单条消息有大小上限，其余留到下一条；上一条仍在处理时继续攒；待送达满额后拒绝新事件。
#[tokio::test]
async fn batches_are_bounded_and_wait_for_the_previous_message() {
    let (runtime, seen) = fixture();
    let (assistant, _) = setup_assistant_and_channel(&runtime, self_service()).await;
    let subscription = create(&runtime, &assistant, None).await.unwrap();
    let start = super::super::now_ms().unwrap();
    let large = "a".repeat(8_000);
    for _ in 0..5 {
        assert_eq!(
            push(&runtime, &subscription, &large).await,
            Outcome::Accepted
        );
    }
    let first = start + GATHERED;
    runtime.deliver_due_subscriptions(first).await.unwrap();
    assert_eq!(snapshot(&runtime, &assistant, None).await.pending_count, 1);
    settled(&runtime, &subscription.0).await;

    assert_eq!(
        push(&runtime, &subscription, "BLOCK").await,
        Outcome::Accepted
    );
    runtime
        .deliver_due_subscriptions(first + MINUTE)
        .await
        .unwrap();
    assert_eq!(snapshot(&runtime, &assistant, None).await.pending_count, 0);
    seen_text(&seen, "BLOCK").await;
    for _ in 0..crate::MAX_PENDING_SUBSCRIPTION_EVENTS {
        assert_eq!(
            push(&runtime, &subscription, "more").await,
            Outcome::Accepted
        );
    }
    assert_eq!(push(&runtime, &subscription, "more").await, Outcome::Full);
    let next = runtime
        .deliver_due_subscriptions(first + 10 * MINUTE)
        .await
        .unwrap();
    assert_eq!(next, Some(Duration::from_secs(2)));
    assert_eq!(
        snapshot(&runtime, &assistant, None).await.pending_count,
        100
    );
}

/// 暂停即丢弃未送达事件，恢复后不补送；删除后令牌失效；配置与事件字段按上限校验。
#[tokio::test]
async fn pausing_discards_events_and_invalid_values_are_refused() {
    let (runtime, _) = fixture();
    let (assistant, _) = setup_assistant_and_channel(&runtime, self_service()).await;
    let subscription = create(&runtime, &assistant, None).await.unwrap();
    let id = subscription.0.clone();
    assert_eq!(push(&runtime, &subscription, "x").await, Outcome::Accepted);
    let enable = |enabled| {
        runtime.set_subscription_enabled(SetSubscriptionEnabledRequest {
            subscription_id: id.clone(),
            enabled,
        })
    };
    let paused = enable(false).await.unwrap();
    assert_eq!(
        (paused.status, paused.pending_count),
        (SubscriptionStatus::Paused, 0)
    );
    assert!(!runtime.has_background_work());
    assert_eq!(
        push(&runtime, &subscription, "x").await,
        Outcome::Unavailable
    );
    assert_eq!(enable(true).await.unwrap().pending_count, 0);
    // 恢复后的新事件照常送达；单条消息最多 50 个，其余留到下一条。
    let start = super::super::now_ms().unwrap();
    for _ in 0..51 {
        assert_eq!(push(&runtime, &subscription, "y").await, Outcome::Accepted);
    }
    runtime
        .deliver_due_subscriptions(start + GATHERED)
        .await
        .unwrap();
    assert_eq!(snapshot(&runtime, &assistant, None).await.pending_count, 1);

    for interval_minutes in [7, 1_440] {
        runtime
            .update_subscription(UpdateSubscriptionRequest {
                subscription_id: id.clone(),
                configuration: SubscriptionConfiguration {
                    interval_minutes,
                    ..configuration("a")
                },
            })
            .await
            .unwrap();
    }
    for invalid in [
        SubscriptionConfiguration {
            name: "  ".into(),
            ..configuration("")
        },
        SubscriptionConfiguration {
            interval_minutes: 0,
            ..configuration("a")
        },
        SubscriptionConfiguration {
            interval_minutes: 1_441,
            ..configuration("a")
        },
        SubscriptionConfiguration {
            instructions: Some("a".repeat(2_049)),
            ..configuration("a")
        },
    ] {
        assert!(
            runtime
                .update_subscription(UpdateSubscriptionRequest {
                    subscription_id: id.clone(),
                    configuration: invalid,
                })
                .await
                .is_err()
        );
    }
    for invalid in [
        event(" ", None),
        event(&"a".repeat(8_193), None),
        event("a", Some("")),
        event("a", Some(&"a".repeat(129))),
        SubscriptionPush {
            title: Some("题".repeat(201)),
            ..event("a", None)
        },
        SubscriptionPush {
            url: Some("u".repeat(2_049)),
            ..event("a", None)
        },
    ] {
        assert!(
            runtime
                .accept_subscription_event(&id, &subscription.1, invalid)
                .await
                .is_err()
        );
    }
    runtime
        .delete_subscription(SubscriptionTarget {
            subscription_id: id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        push(&runtime, &subscription, "x").await,
        Outcome::Unauthorized
    );
}

/// 联系人的订阅只送给本联系人的分身；接待不可用时拒收并丢弃未送达事件，恢复后可继续使用；
/// 需要主人确认交付时事件保持待送达。数量按归属计算；删除助理后订阅一并清除。
#[tokio::test]
async fn contact_subscriptions_follow_the_reception_and_the_assistant() {
    let (runtime, seen) = fixture();
    let (assistant, channel) = setup_assistant_and_channel(&runtime, self_service()).await;
    message_from(&runtime, &channel, "staff-zhang", "张三", "你好").await;
    let contact = contact_named(&runtime, &assistant, "张三").await;
    let subscription = create(&runtime, &assistant, Some(&contact)).await.unwrap();
    assert!(
        create(
            &runtime,
            &assistant,
            Some(&AssistantContactId::new("someone-else").unwrap())
        )
        .await
        .is_err()
    );
    let start = super::super::now_ms().unwrap();
    assert_eq!(
        push(&runtime, &subscription, "FOR-ZHANG").await,
        Outcome::Accepted
    );
    runtime
        .deliver_due_subscriptions(start + GATHERED)
        .await
        .unwrap();
    seen_text(&seen, "FOR-ZHANG").await;
    settled(&runtime, &subscription.0).await;
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(_, last)| last.contains("FOR-ZHANG"))
            .all(|(tools, _)| tools.iter().any(|tool| tool == "manage_contact_schedules")),
        "events must only reach the contact's reception session"
    );

    let reception = |reception| runtime.update_channel_reception(channel.clone(), reception);
    assert_eq!(
        push(&runtime, &subscription, "DROPPED").await,
        Outcome::Accepted
    );
    reception(AssistantChannelReception {
        enabled: false,
        ..self_service()
    })
    .await
    .unwrap();
    assert_eq!(
        push(&runtime, &subscription, "x").await,
        Outcome::Unavailable
    );
    runtime.deliver_due_subscriptions(start).await.unwrap();
    let current = snapshot(&runtime, &assistant, Some(&contact)).await;
    assert_eq!(
        (current.status, current.pending_count),
        (SubscriptionStatus::ReceptionUnavailable, 0)
    );

    reception(AssistantChannelReception {
        mode: AssistantReceptionMode::Delegate,
        confirm_delivery: true,
        ..self_service()
    })
    .await
    .unwrap();
    assert_eq!(
        push(&runtime, &subscription, "HELD").await,
        Outcome::Accepted
    );
    runtime
        .deliver_due_subscriptions(start + 10 * MINUTE)
        .await
        .unwrap();
    assert_eq!(
        snapshot(&runtime, &assistant, Some(&contact))
            .await
            .pending_count,
        1
    );

    for _ in 1..5 {
        create(&runtime, &assistant, Some(&contact)).await.unwrap();
    }
    assert!(create(&runtime, &assistant, Some(&contact)).await.is_err());
    for _ in 0..20 {
        create(&runtime, &assistant, None).await.unwrap();
    }
    assert!(create(&runtime, &assistant, None).await.is_err());

    let prepared = runtime
        .prepare_delete_assistant(assistant_protocol::PrepareDeleteAssistantRequest {
            assistant_id: assistant.clone(),
        })
        .await
        .unwrap();
    runtime
        .delete_assistant(assistant_protocol::DeleteAssistantRequest {
            assistant_id: assistant.clone(),
            confirmation_token: prepared.confirmation_token,
        })
        .await
        .unwrap();
    assert_eq!(
        push(&runtime, &subscription, "x").await,
        Outcome::Unauthorized
    );
    assert!(
        runtime
            .store
            .subscriptions(crate::SubscriptionQuery::All)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(!runtime.has_background_work());
}

fn gated() -> AssistantChannelReception {
    AssistantChannelReception {
        mode: AssistantReceptionMode::Delegate,
        confirm_delegation: true,
        confirm_delivery: true,
        ..self_service()
    }
}

async fn confirmations(
    runtime: &AssistantRuntime,
    assistant_id: &AssistantId,
) -> Vec<AssistantConfirmationSnapshot> {
    runtime
        .list_assistant_confirmations(assistant_protocol::ListAssistantConfirmationsRequest {
            assistant_id: assistant_id.clone(),
        })
        .await
        .unwrap()
        .confirmations
}

/// 唯一一项待确认，且属于订阅。
async fn only_confirmation(
    runtime: &AssistantRuntime,
    assistant_id: &AssistantId,
    kind: AssistantConfirmationKind,
) -> AssistantConfirmationSnapshot {
    let mut items = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let items = confirmations(runtime, assistant_id).await;
            if !items.is_empty() {
                return items;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("no confirmation");
    assert_eq!(items.len(), 1);
    let item = items.remove(0);
    assert_eq!(
        item.purpose,
        Some(AssistantConfirmationPurpose::Subscription)
    );
    assert_eq!(item.kind, kind);
    item
}

async fn resolve(
    runtime: &Arc<AssistantRuntime>,
    item: &AssistantConfirmationSnapshot,
    action: AssistantConfirmationAction,
) -> RuntimeResult<assistant_protocol::ResolveAssistantConfirmationResult> {
    runtime
        .resolve_assistant_confirmation(assistant_protocol::ResolveAssistantConfirmationRequest {
            confirmation_id: item.confirmation_id.clone(),
            action,
        })
        .await
}

fn send(text: Option<&str>) -> AssistantConfirmationAction {
    AssistantConfirmationAction::Send {
        text: text.map(Into::into),
    }
}

fn saw(seen: &SeenModelRequests, text: &str) -> bool {
    seen.lock()
        .unwrap()
        .iter()
        .any(|(_, last)| last.contains(text))
}

/// 委托办理开启两道确认：建立先等主人，令牌只出现在给分身的回执里；事件在主人处理前保持待送达，
/// 放行、改写后送达，驳回后删除并可用同一 ID 重推，暂停时撤下，登记丢失后重新登记。
#[tokio::test]
async fn delegate_gates_hold_subscription_changes_and_events() {
    let (runtime, seen) = fixture();
    let (assistant, channel) = setup_assistant_and_channel(&runtime, gated()).await;
    message_from(&runtime, &channel, "staff-zhang", "张三", ASK).await;
    let change =
        only_confirmation(&runtime, &assistant, AssistantConfirmationKind::Delegation).await;
    assert!(
        change.message.contains("处理说明：\n低于十件就说"),
        "{}",
        change.message
    );
    let contact = contact_named(&runtime, &assistant, "张三").await;
    let listed = || {
        runtime.list_subscriptions(ListSubscriptionsRequest {
            assistant_id: assistant.clone(),
            contact_id: Some(contact.clone()),
        })
    };
    assert!(listed().await.unwrap().subscriptions.is_empty());
    // 过长的处理说明被拒绝，且不消耗这一项。
    assert!(
        resolve(&runtime, &change, send(Some(&"a".repeat(2_049))))
            .await
            .is_err()
    );
    resolve(&runtime, &change, send(Some("低于五件才说")))
        .await
        .unwrap();
    let created = snapshot(&runtime, &assistant, Some(&contact)).await;
    assert_eq!(
        created.configuration.instructions.as_deref(),
        Some("低于五件才说")
    );
    seen_text(&seen, "ezs_").await;
    let id = created.subscription_id.clone();
    let token = runtime
        .reset_subscription_token(SubscriptionTarget {
            subscription_id: id.clone(),
        })
        .await
        .unwrap()
        .token
        .expose()
        .to_owned();
    let subscription = (id.clone(), token);
    let start = super::super::now_ms().unwrap() + GATHERED;
    let pending = || async {
        snapshot(&runtime, &assistant, Some(&contact))
            .await
            .pending_count
    };

    // 放行：登记期间不送达、不重复登记；登记丢失（等同 Host 重启）后重新登记。
    push(&runtime, &subscription, "EVENT-A").await;
    runtime.deliver_due_subscriptions(start).await.unwrap();
    only_confirmation(&runtime, &assistant, AssistantConfirmationKind::Delivery).await;
    push(&runtime, &subscription, "EVENT-B").await;
    runtime.deliver_due_subscriptions(start).await.unwrap();
    let held = only_confirmation(&runtime, &assistant, AssistantConfirmationKind::Delivery).await;
    assert!(held.message.contains("EVENT-A") && !held.message.contains("EVENT-B"));
    runtime
        .contact_confirmations
        .withdraw_subscription_events(&id)
        .unwrap();
    runtime.deliver_due_subscriptions(start).await.unwrap();
    let held = only_confirmation(&runtime, &assistant, AssistantConfirmationKind::Delivery).await;
    assert!(held.message.contains("EVENT-A") && held.message.contains("EVENT-B"));
    assert_eq!(pending().await, 2);
    assert!(!saw(&seen, "EVENT-A"));
    resolve(&runtime, &held, send(None)).await.unwrap();
    assert_eq!(pending().await, 0);
    seen_text(&seen, "EVENT-B").await;
    settled(&runtime, &id).await;

    // 改写：只送主人改写后的内容。
    push(&runtime, &subscription, "EVENT-C").await;
    let next = start + 10 * MINUTE;
    runtime.deliver_due_subscriptions(next).await.unwrap();
    let held = only_confirmation(&runtime, &assistant, AssistantConfirmationKind::Delivery).await;
    resolve(&runtime, &held, send(Some("OWNER-TEXT")))
        .await
        .unwrap();
    seen_text(&seen, "OWNER-TEXT").await;
    assert!(!saw(&seen, "EVENT-C"));
    settled(&runtime, &id).await;

    // 驳回：删除事件，同一 ID 可重新推送。
    let again = || runtime.accept_subscription_event(&id, &subscription.1, event("D", Some("d")));
    assert_eq!(again().await.unwrap(), Outcome::Accepted);
    runtime.deliver_due_subscriptions(next).await.unwrap();
    let held = only_confirmation(&runtime, &assistant, AssistantConfirmationKind::Delivery).await;
    resolve(
        &runtime,
        &held,
        AssistantConfirmationAction::Reject { reason: None },
    )
    .await
    .unwrap();
    assert_eq!(pending().await, 0);
    seen_text(&seen, "did not approve a batch of subscription events").await;
    assert_eq!(again().await.unwrap(), Outcome::Accepted);

    // 暂停：待确认的事件一并撤下。
    runtime.deliver_due_subscriptions(next).await.unwrap();
    only_confirmation(&runtime, &assistant, AssistantConfirmationKind::Delivery).await;
    runtime
        .set_subscription_enabled(SetSubscriptionEnabledRequest {
            subscription_id: id.clone(),
            enabled: false,
        })
        .await
        .unwrap();
    assert!(confirmations(&runtime, &assistant).await.is_empty());
}

/// 等待主人确认的事件到期后删除，分身得知结果。
#[tokio::test]
async fn held_events_are_dropped_when_the_confirmation_expires() {
    let (runtime, seen) = fixture_with_ttl(Duration::from_millis(150));
    let (assistant, channel) = setup_assistant_and_channel(&runtime, gated()).await;
    message_from(&runtime, &channel, "staff-zhang", "张三", "你好").await;
    let contact = contact_named(&runtime, &assistant, "张三").await;
    let subscription = create(&runtime, &assistant, Some(&contact)).await.unwrap();
    push(&runtime, &subscription, "LATE").await;
    runtime
        .deliver_due_subscriptions(super::super::now_ms().unwrap() + GATHERED)
        .await
        .unwrap();
    seen_text(&seen, "events expired while waiting for the owner").await;
    assert_eq!(
        snapshot(&runtime, &assistant, Some(&contact))
            .await
            .pending_count,
        0
    );
    assert!(!saw(&seen, "LATE"));
}

/// 自行办理直接建立；仅答复没有订阅工具；主控与各联系人只能操作自己范围内的订阅。
#[tokio::test]
async fn subscription_tools_are_scoped_to_their_chat() {
    let (runtime, seen) = fixture();
    let (assistant, channel) = setup_assistant_and_channel(&runtime, self_service()).await;
    message_from(&runtime, &channel, "staff-zhang", "张三", ASK).await;
    seen_text(&seen, "ezs_").await;
    let zhang = contact_named(&runtime, &assistant, "张三").await;
    message_from(&runtime, &channel, "staff-li", "李四", "你好").await;
    let li = contact_named(&runtime, &assistant, "李四").await;
    assert!(confirmations(&runtime, &assistant).await.is_empty());
    let owned_by_zhang = snapshot(&runtime, &assistant, Some(&zhang))
        .await
        .subscription_id;

    let controller = create(&runtime, &assistant, None).await.unwrap();
    push(&runtime, &controller, MAKE_ONE).await;
    runtime
        .deliver_due_subscriptions(super::super::now_ms().unwrap() + GATHERED)
        .await
        .unwrap();
    seen_text(&seen, MAKE_ONE).await;
    settled(&runtime, &controller.0).await;
    let own = runtime
        .list_subscriptions(ListSubscriptionsRequest {
            assistant_id: assistant.clone(),
            contact_id: None,
        })
        .await
        .unwrap()
        .subscriptions;
    assert_eq!(own.len(), 2, "the assistant created its own subscription");
    for (contact_id, visible) in [(Some(zhang), true), (Some(li), false), (None, false)] {
        let scope = SubscriptionScope {
            assistant_id: assistant.clone(),
            contact_id,
        };
        assert_eq!(
            runtime
                .scoped_subscription(&scope, &owned_by_zhang)
                .await
                .is_ok(),
            visible
        );
    }

    runtime
        .update_channel_reception(
            channel.clone(),
            AssistantChannelReception {
                mode: AssistantReceptionMode::ReplyOnly,
                ..self_service()
            },
        )
        .await
        .unwrap();
    message_from(&runtime, &channel, "staff-li", "李四", "现在只能问答").await;
    seen_text(&seen, "现在只能问答").await;
    let seen = seen.lock().unwrap();
    let (tools, _) = seen
        .iter()
        .find(|(_, last)| last.contains("现在只能问答"))
        .unwrap();
    assert!(!tools.iter().any(|tool| tool == "manage_subscriptions"));
}

/// 没有工作会话时，重启提醒也会发给有启用中订阅的主控与接待会话；暂停或接待不可用时不发。
#[tokio::test]
async fn restart_reminds_chats_with_enabled_subscriptions() {
    let (runtime, seen) = fixture();
    let (assistant, channel) = setup_assistant_and_channel(&runtime, self_service()).await;
    message_from(&runtime, &channel, "staff-zhang", "张三", "你好").await;
    let contact = contact_named(&runtime, &assistant, "张三").await;
    let controller = create(&runtime, &assistant, None).await.unwrap();
    create(&runtime, &assistant, Some(&contact)).await.unwrap();
    let reminders = || {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(_, last)| last.contains("enabled subscriptions") && last.contains("盯盘"))
            .count()
    };
    let restart = |instance: &'static str| {
        runtime.notify_assistants_of_restart(instance, super::super::now_ms().unwrap())
    };
    restart("first").await.unwrap();
    wait_for("both reminders", || (reminders() == 2).then_some(())).await;

    runtime
        .set_subscription_enabled(SetSubscriptionEnabledRequest {
            subscription_id: controller.0.clone(),
            enabled: false,
        })
        .await
        .unwrap();
    runtime
        .update_channel_reception(
            channel,
            AssistantChannelReception {
                enabled: false,
                ..self_service()
            },
        )
        .await
        .unwrap();
    for contact in [None, Some(&contact)] {
        assert!(
            runtime
                .restart_subscription_note(&assistant, contact)
                .await
                .unwrap()
                .is_none()
        );
    }
    restart("second").await.unwrap();
    assert_eq!(reminders(), 2);
}
