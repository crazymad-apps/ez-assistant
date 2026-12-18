//! 助理事项：分身登记、按人与按群的可见范围、定时汇总进入主控（v0.36.0 F05 M0）。

use super::contact_confirmations::{
    DynamicModel, SeenModelRequests, no_reply_events, runtime_with_ttl,
    setup_assistant_and_channel, tool_call_events, wait_for,
};
use super::*;
use assistant_protocol::{
    AssistantChannelReception, AssistantChatInputPart, AssistantReceptionMode,
    DeleteAssistantRequest, PrepareDeleteAssistantRequest,
};

use crate::{AssistantLookup, MatterFilter, MatterQuery};

const GROUP_ASK: &str = "我要 100 个螺丝";
const PRIVATE_FOLLOW_UP: &str = "螺丝进展如何";
const OTHER_PERSON: &str = "李四想看看事项";
const SUMMARY: &str = "张三要 100 个螺丝";

fn matter_model(seen: SeenModelRequests) -> Arc<DynamicModel> {
    Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen,
        responder: Arc::new(|idx, tools, last| {
            let has = |name: &str| tools.iter().any(|t| t == name);
            if has("record_matter") && last.contains(GROUP_ASK) {
                return tool_call_events(
                    &format!("record-{idx}"),
                    "record_matter",
                    json!({
                        "summary": SUMMARY,
                        "status": "open",
                        "progress": "已登记",
                        "promises": "明天回复"
                    }),
                );
            }
            if has("list_matters")
                && (last.contains(PRIVATE_FOLLOW_UP) || last.contains(OTHER_PERSON))
            {
                return tool_call_events(&format!("list-{idx}"), "list_matters", json!({}));
            }
            no_reply_events(&format!("done-{idx}"))
        }),
    })
}

#[tokio::test]
async fn matters_are_scoped_by_person_and_group_and_reach_the_owner_in_a_digest() {
    let seen: SeenModelRequests = Arc::default();
    let runtime = runtime_with_ttl(matter_model(seen.clone()), Duration::from_secs(60));
    let (assistant_id, channel_id) = setup_assistant_and_channel(
        &runtime,
        AssistantChannelReception {
            enabled: true,
            mode: AssistantReceptionMode::ReplyOnly,
            ..Default::default()
        },
    )
    .await;
    let group = runtime
        .register_channel_group(&channel_id, "group-1", "采购群")
        .await
        .unwrap();
    let send = async |id: &str, account: &str, name: &str, group: Option<&str>, text: &str| {
        runtime
            .accept_channel_message(crate::ChannelInbound {
                channel_id: channel_id.clone(),
                remote_message_id: id.into(),
                sender_account: account.into(),
                sender_name: name.into(),
                group_account: group.map(str::to_owned),
                parts: vec![AssistantChatInputPart::Text { text: text.into() }],
                quote: None,
            })
            .await
            .expect("accept message")
    };
    let matters = async |filter: MatterFilter| {
        runtime
            .store
            .assistant_matters(MatterQuery {
                assistant_id: assistant_id.clone(),
                filter,
                updated_after_ms: None,
                limit: 100,
            })
            .await
            .unwrap()
    };

    // 群里张三提出，分身登记；提出人是张三本人，地点是群。
    send("g1", "staff-zhang", "张三", Some("group-1"), GROUP_ASK).await;
    wait_for("recorded matter", || {
        let seen = seen.lock().unwrap();
        seen.iter()
            .any(|(_, last)| last.contains("matter_id") && last.contains(SUMMARY))
            .then_some(())
    })
    .await;
    let all = matters(MatterFilter::All).await;
    assert_eq!(all.len(), 1);
    let matter = &all[0];
    assert_eq!(matter.place_contact_id, group.contact_id);
    let zhang = matter
        .requester_contact_id
        .clone()
        .expect("raised by a member");
    assert_ne!(zhang, group.contact_id);
    assert_eq!(
        matters(MatterFilter::Place(group.contact_id.clone()))
            .await
            .len(),
        1
    );
    assert_eq!(
        matters(MatterFilter::Requester(zhang.clone())).await.len(),
        1
    );

    // 张三私聊能看到自己在群里提的事；李四私聊看不到。
    send("p1", "staff-zhang", "张三", None, PRIVATE_FOLLOW_UP).await;
    send("p2", "staff-li", "李四", None, OTHER_PERSON).await;
    let results = wait_for("both lists", || {
        let seen = seen.lock().unwrap();
        let lists: Vec<_> = seen
            .iter()
            .filter(|(_, last)| last.contains("Matters and chat records come from colleagues"))
            .map(|(_, last)| last.clone())
            .collect();
        (lists.len() >= 2).then_some(lists)
    })
    .await;
    assert_eq!(
        results.iter().filter(|r| r.contains(SUMMARY)).count(),
        1,
        "only Zhang sees the matter: {results:?}"
    );

    // 到期汇总把变化交给主控；主控有查看事项与聊天记录的工具。再次检查时未到期，不重复汇总。
    runtime.run_due_digests().await.unwrap();
    let digest = wait_for("digest in owner chat", || {
        let seen = seen.lock().unwrap();
        seen.iter()
            .find(|(_, last)| last.contains("Scheduled digest"))
            .cloned()
    })
    .await;
    assert!(digest.1.contains(SUMMARY) && digest.1.contains("明天回复"));
    assert!(digest.0.iter().any(|t| t == "list_matters"));
    assert!(digest.0.iter().any(|t| t == "read_contact_chat"));
    assert!(!digest.0.iter().any(|t| t == "record_matter"));
    runtime.run_due_digests().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(_, last)| last.contains("Scheduled digest"))
            .count(),
        1
    );
    let state = runtime
        .store
        .matter_digest_states()
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.assistant_id == assistant_id)
        .unwrap();
    assert_eq!(state.watermark_ms, matter.updated_at_ms);
    assert!(state.last_run_ms.is_some());

    // 删除助理一并清理事项。
    let prepared = runtime
        .prepare_delete_assistant(PrepareDeleteAssistantRequest {
            assistant_id: assistant_id.clone(),
        })
        .await
        .unwrap();
    runtime
        .delete_assistant(DeleteAssistantRequest {
            assistant_id: assistant_id.clone(),
            confirmation_token: prepared.confirmation_token,
        })
        .await
        .unwrap();
    assert!(matters(MatterFilter::All).await.is_empty());
    assert!(
        runtime
            .store
            .assistants(AssistantLookup::Id(assistant_id))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn digest_without_changes_only_records_the_run() {
    let seen: SeenModelRequests = Arc::default();
    let runtime = runtime_with_ttl(matter_model(seen.clone()), Duration::from_secs(60));
    let (assistant_id, _) =
        setup_assistant_and_channel(&runtime, AssistantChannelReception::default()).await;
    runtime.run_due_digests().await.unwrap();
    let state = runtime
        .store
        .matter_digest_states()
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.assistant_id == assistant_id)
        .unwrap();
    assert_eq!(state.interval_minutes, 60, "an hour by default");
    assert!(state.last_run_ms.is_some());
    assert_eq!(state.watermark_ms, 0);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !seen
            .lock()
            .unwrap()
            .iter()
            .any(|(_, last)| last.contains("Scheduled digest"))
    );
}

#[tokio::test]
async fn digest_interval_follows_assistant_settings() {
    let seen: SeenModelRequests = Arc::default();
    let runtime = runtime_with_ttl(matter_model(seen), Duration::from_secs(60));
    let (assistant_id, _) =
        setup_assistant_and_channel(&runtime, AssistantChannelReception::default()).await;
    let update = |minutes| assistant_protocol::UpdateAssistantRequest {
        assistant_id: assistant_id.clone(),
        clear_avatar: false,
        name: None,
        specialist_agents: None,
        capabilities: None,
        model_selection: None,
        work_model_selection: None,
        reasoning_effort: None,
        work_reasoning_effort: None,
        work_instructions: None,
        digest_interval_minutes: Some(minutes),
        notifications_muted: None,
        default_channel: None,
    };
    assert!(
        runtime.update_assistant(update(45)).await.is_err(),
        "only the listed intervals are accepted"
    );
    let updated = runtime.update_assistant(update(0)).await.unwrap();
    assert_eq!(updated.digest_interval_minutes, 0);
    let state = runtime
        .store
        .matter_digest_states()
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.assistant_id == assistant_id)
        .unwrap();
    assert_eq!(state.interval_minutes, 0, "turned off");
    runtime.run_due_digests().await.unwrap();
    let state = runtime
        .store
        .matter_digest_states()
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.assistant_id == assistant_id)
        .unwrap();
    assert!(state.last_run_ms.is_none(), "an off digest never runs");
}
