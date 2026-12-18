//! 内置群：建群、转交、回复去向、成员变化与解散（v0.36.0 F02 M0）。

use super::contact_confirmations::{
    DynamicModel, SeenModelRequests, no_reply_events, runtime_with_ttl, tool_call_events, wait_for,
};
use super::*;
use assistant_protocol::{
    AssistantChatInputPart, AssistantGroupSender, AssistantGroupTarget, AssistantId,
    AssistantOwnerStatus, CreateAssistantGroupRequest, CreateAssistantRequest,
    DeleteAssistantRequest, GetAssistantChatRequest, GetAssistantGroupChatRequest, IdempotencyKey,
    PrepareDeleteAssistantRequest, SendAssistantGroupMessageRequest, SendAssistantMessageRequest,
    UpdateAssistantGroupRequest,
};
use std::collections::BTreeMap;

const POST_TO_GROUP: &str = "把结论发到群里";

/// 来信都用 `publish_message` 回复；私聊里要求发到群时带上 `group_id`。工具结果后静默结束。
fn group_model(seen: SeenModelRequests, group: Arc<Mutex<String>>) -> Arc<DynamicModel> {
    Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen,
        responder: Arc::new(move |idx, _tools, last| {
            if !last.contains("来信：") {
                return no_reply_events(&format!("done-{idx}"));
            }
            let mut args = json!({"parts": [{"type": "text", "text": format!("回复-{idx}")}]});
            if last.contains(POST_TO_GROUP) {
                args["group_id"] = json!(group.lock().unwrap().clone());
            }
            tool_call_events(&format!("publish-{idx}"), "publish_message", args)
        }),
    })
}

async fn create(runtime: &Arc<AssistantRuntime>, name: &str) -> AssistantId {
    runtime
        .create_assistant(CreateAssistantRequest {
            work_model_selection: None,
            reasoning_effort: None,
            work_reasoning_effort: None,
            work_instructions: String::new(),
            digest_interval_minutes: None,
            name: name.into(),
            model_selection: None,
            specialist_agents: vec![],
            capabilities: Default::default(),
            idempotency_key: IdempotencyKey::new(format!("create-{name}")).unwrap(),
        })
        .await
        .expect("create assistant")
        .assistant_id
}

fn text(value: &str) -> Vec<AssistantChatInputPart> {
    vec![AssistantChatInputPart::Text { text: value.into() }]
}

#[tokio::test]
async fn owner_messages_reach_members_and_replies_return_to_the_group() {
    let seen: SeenModelRequests = Arc::default();
    let group_slot = Arc::new(Mutex::new(String::new()));
    let runtime = runtime_with_ttl(
        group_model(seen.clone(), group_slot.clone()),
        Duration::from_secs(60),
    );
    runtime.start_assistant_chat().await.expect("start chat");
    let jia = create(&runtime, "甲").await;
    let yi = create(&runtime, "乙").await;

    // 至少两个助理；群名缺省用成员名称；同一请求键重复创建返回同一个群。
    let request = |ids: Vec<AssistantId>, key: &str| CreateAssistantGroupRequest {
        name: None,
        assistant_ids: ids,
        idempotency_key: IdempotencyKey::new(key).unwrap(),
    };
    assert!(
        runtime
            .create_assistant_group(request(vec![jia.clone(), jia.clone()], "g-one"))
            .await
            .is_err()
    );
    let group = runtime
        .create_assistant_group(request(vec![jia.clone(), yi.clone()], "g-1"))
        .await
        .expect("create group");
    assert_eq!(group.name, "甲、乙");
    assert_eq!(
        runtime
            .create_assistant_group(request(vec![jia.clone(), yi.clone()], "g-1"))
            .await
            .unwrap()
            .group_id,
        group.group_id
    );
    *group_slot.lock().unwrap() = group.group_id.to_string();
    // 成员的工作规则列出所在的群，供 group_id 使用。
    let controller = runtime
        .store
        .assistants(crate::AssistantLookup::Id(jia.clone()))
        .await
        .unwrap()
        .remove(0)
        .controller_session_id;
    let session = runtime.session(&controller).await.unwrap();
    let prompt = runtime
        .prompt_sources()
        .rebuild(&session)
        .await
        .unwrap()
        .system_prompt
        .parts()
        .join("\n");
    assert!(prompt.contains(group.group_id.as_str()), "{prompt}");

    let chat = async || {
        runtime
            .get_assistant_group_chat(GetAssistantGroupChatRequest {
                group_id: group.group_id.clone(),
                before_sequence: None,
                limit: Some(100),
            })
            .await
            .expect("group chat")
            .messages
    };
    let replies = |messages: &[assistant_protocol::AssistantGroupMessage]| {
        messages
            .iter()
            .filter(|m| matches!(m.sender, AssistantGroupSender::Assistant { .. }))
            .count()
    };
    let send = async |key: &str, body: &str, mentions: Vec<AssistantId>| {
        runtime
            .send_assistant_group_message(SendAssistantGroupMessageRequest {
                group_id: group.group_id.clone(),
                parts: text(body),
                mentions,
                reply_to_message_id: None,
                idempotency_key: IdempotencyKey::new(key).unwrap(),
            })
            .await
            .expect("send group message")
    };
    let settle = async |count: usize| {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let messages = chat().await;
            if replies(&messages) >= count {
                return messages;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {count} replies"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };

    // 未 @：两个助理都收到并在群里回复，主人消息显示为已转交。
    let first = send("m1", "大家好", vec![]).await;
    let messages = settle(2).await;
    assert_eq!(replies(&messages), 2);
    let owner = messages
        .iter()
        .find(|m| m.message_id == first.message_id)
        .unwrap();
    assert_eq!(owner.owner_status, Some(AssistantOwnerStatus::Delivered));
    // 重复提交返回同一条消息，不重复转交。
    assert_eq!(
        send("m1", "大家好", vec![]).await.message_id,
        first.message_id
    );

    // @ 甲：只有甲回复，且带上它没读过的群消息（乙的回复）。
    let before = seen.lock().unwrap().len();
    send("m2", "甲来总结", vec![jia.clone()]).await;
    settle(3).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        replies(&chat().await),
        3,
        "only the mentioned assistant replies"
    );
    let handed = wait_for("mentioned handoff", || {
        seen.lock().unwrap()[before..]
            .iter()
            .find(|(_, last)| last.contains("甲来总结"))
            .map(|(_, last)| last.clone())
    })
    .await;
    assert!(handed.contains("主人 @ 了：你"), "{handed}");
    assert!(handed.contains("你上次之后的群消息"), "{handed}");
    assert!(handed.contains("助理 乙"), "{handed}");

    // 私聊来信的回复仍在私聊，不进群。
    runtime
        .send_assistant_message(SendAssistantMessageRequest {
            assistant_id: jia.clone(),
            idempotency_key: IdempotencyKey::new("p1").unwrap(),
            parts: text("私下问一下"),
            reply_to_message_id: None,
        })
        .await
        .expect("send private");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !runtime
        .get_assistant_chat(GetAssistantChatRequest {
            assistant_id: jia.clone(),
            before_sequence: None,
            limit: Some(10),
            contact_id: None,
        })
        .await
        .unwrap()
        .messages
        .iter()
        .any(|m| m.sender == assistant_protocol::AssistantChatSender::Assistant)
    {
        assert!(tokio::time::Instant::now() < deadline, "private reply");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(replies(&chat().await), 3);

    // 私聊里要求发到群：带 group_id 发进群。
    runtime
        .send_assistant_message(SendAssistantMessageRequest {
            assistant_id: yi.clone(),
            idempotency_key: IdempotencyKey::new("p2").unwrap(),
            parts: text(POST_TO_GROUP),
            reply_to_message_id: None,
        })
        .await
        .expect("send private");
    settle(4).await;

    // 移出乙：之后的消息只交给甲；乙再往群里发被拒绝。
    let updated = runtime
        .update_assistant_group(UpdateAssistantGroupRequest {
            group_id: group.group_id.clone(),
            name: Some("项目群".into()),
            add: vec![],
            remove: vec![yi.clone()],
        })
        .await
        .expect("remove member");
    assert_eq!(updated.members, vec![jia.clone()]);
    assert_eq!(updated.name, "项目群");
    send("m3", "继续", vec![]).await;
    settle(5).await;
    let before = seen.lock().unwrap().len();
    runtime
        .send_assistant_message(SendAssistantMessageRequest {
            assistant_id: yi.clone(),
            idempotency_key: IdempotencyKey::new("p3").unwrap(),
            parts: text(POST_TO_GROUP),
            reply_to_message_id: None,
        })
        .await
        .expect("send private");
    wait_for("rejected group post", || {
        seen.lock().unwrap()[before..]
            .iter()
            .any(|(_, last)| last.contains("no longer a member"))
            .then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(replies(&chat().await), 5);

    // 删除甲：移出所有群，发过的消息保留。
    let prepared = runtime
        .prepare_delete_assistant(PrepareDeleteAssistantRequest {
            assistant_id: jia.clone(),
        })
        .await
        .unwrap();
    runtime
        .delete_assistant(DeleteAssistantRequest {
            assistant_id: jia.clone(),
            confirmation_token: prepared.confirmation_token,
        })
        .await
        .unwrap();
    let listed = runtime.list_assistant_groups().await.unwrap().groups;
    assert!(listed[0].members.is_empty());
    assert_eq!(replies(&chat().await), 5);

    // 解散：群与消息一起删除。
    runtime
        .delete_assistant_group(AssistantGroupTarget {
            group_id: group.group_id.clone(),
        })
        .await
        .unwrap();
    assert!(
        runtime
            .list_assistant_groups()
            .await
            .unwrap()
            .groups
            .is_empty()
    );
    assert!(
        runtime
            .get_assistant_group_chat(GetAssistantGroupChatRequest {
                group_id: group.group_id.clone(),
                before_sequence: None,
                limit: None,
            })
            .await
            .is_err()
    );
}

/// 读取 Debug 文本中 `marker` 之后的路径（到转义换行或引号为止）。
fn path_after(last: &str, marker: &str) -> Option<String> {
    let rest = &last[last.find(marker)? + marker.len()..];
    let end = rest.find(['\\', '"']).unwrap_or(rest.len());
    Some(rest[..end].to_owned())
}

#[tokio::test]
async fn group_files_reach_members_and_assistants_mention_each_other_within_limits() {
    let seen: SeenModelRequests = Arc::default();
    let ids: Arc<Mutex<BTreeMap<String, String>>> = Arc::default();
    let names = ids.clone();
    let model = Arc::new(DynamicModel {
        capabilities: model_capabilities(true),
        seen: seen.clone(),
        responder: Arc::new(move |idx, _tools, last| {
            if !(last.contains("群「") && last.contains("来信：")) {
                return no_reply_events(&format!("done-{idx}"));
            }
            let id = |name: &str| names.lock().unwrap()[name].clone();
            let text = |t: &str| json!({"type": "text", "text": t});
            // 正文里也带着未读的群消息，先看这条消息由谁 @ 了自己。
            let args = if last.contains("助理 丙 @ 了：你") {
                json!({"parts": [text("收到")]})
            } else if last.contains("助理 甲 @ 了：你") {
                json!({"parts": [text("回复")], "mentions": [id("甲")]})
            } else if last.contains("助理 乙 @ 了：你") {
                json!({"parts": [text("回复")], "mentions": [id("乙")]})
            } else if last.contains("请找丙") {
                json!({"parts": [text("丙请帮忙")], "mentions": [id("丙")]})
            } else if last.contains("请找乙") {
                json!({"parts": [text("乙请帮忙")], "mentions": [id("乙")]})
            } else if last.contains("丙去找甲") {
                json!({"parts": [text("甲你好")], "mentions": [id("甲")]})
            } else if let Some(path) = path_after(last, "文件 report.md：") {
                json!({"parts": [text("转发"), {"type": "file", "path": path}]})
            } else {
                json!({"parts": [text("好的")]})
            };
            tool_call_events(&format!("publish-{idx}"), "publish_message", args)
        }),
    });
    let runtime = runtime_with_ttl(model, Duration::from_secs(60));
    runtime.start_assistant_chat().await.expect("start chat");
    let jia = create(&runtime, "甲").await;
    let yi = create(&runtime, "乙").await;
    let bing = runtime
        .create_assistant(CreateAssistantRequest {
            work_model_selection: None,
            reasoning_effort: None,
            work_reasoning_effort: None,
            work_instructions: String::new(),
            digest_interval_minutes: None,
            name: "丙".into(),
            model_selection: None,
            specialist_agents: vec![],
            capabilities: assistant_protocol::AssistantCapabilities {
                deny_shell: true,
                ..Default::default()
            },
            idempotency_key: IdempotencyKey::new("create-丙").unwrap(),
        })
        .await
        .unwrap()
        .assistant_id;
    for (name, id) in [("甲", &jia), ("乙", &yi), ("丙", &bing)] {
        ids.lock().unwrap().insert(name.into(), id.to_string());
    }
    let group = runtime
        .create_assistant_group(CreateAssistantGroupRequest {
            name: Some("项目".into()),
            assistant_ids: vec![jia.clone(), yi.clone(), bing.clone()],
            idempotency_key: IdempotencyKey::new("g-files").unwrap(),
        })
        .await
        .unwrap();
    let send = async |key: &str, parts: Vec<AssistantChatInputPart>, mentions: Vec<AssistantId>| {
        runtime
            .send_assistant_group_message(SendAssistantGroupMessageRequest {
                group_id: group.group_id.clone(),
                parts,
                mentions,
                reply_to_message_id: None,
                idempotency_key: IdempotencyKey::new(key).unwrap(),
            })
            .await
            .expect("send group message")
    };
    let chat = async || {
        runtime
            .get_assistant_group_chat(GetAssistantGroupChatRequest {
                group_id: group.group_id.clone(),
                before_sequence: None,
                limit: Some(100),
            })
            .await
            .unwrap()
            .messages
    };
    let wait_chat =
        async |what: &str, done: &dyn Fn(&[assistant_protocol::AssistantGroupMessage]) -> bool| {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            loop {
                if done(&chat().await) {
                    return;
                }
                assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };

    // 主人上传文件发到群里：每个成员都能按路径读取，并能把它作为文件发回群里。
    let file = runtime
        .upload_group_file(
            group.group_id.clone(),
            crate::StagedBlobUpload {
                original_name: "report.md".into(),
                staging_path: "/volatile/report.md".into(),
                blob_hash: "hash-report".into(),
                size_bytes: 3,
                media_type: Some("text/markdown".into()),
            },
        )
        .await
        .expect("upload group file");
    send(
        "files",
        vec![
            AssistantChatInputPart::Text {
                text: "看看这个".into(),
            },
            AssistantChatInputPart::File {
                file_id: file.file_id.clone(),
            },
        ],
        vec![],
    )
    .await;
    wait_chat("forwarded files", &|messages| {
        messages
            .iter()
            .filter(|m| {
                matches!(m.sender, AssistantGroupSender::Assistant { .. })
                    && m.parts.iter().any(|p| {
                        matches!(p, assistant_protocol::AssistantChatPart::File { file } if file.original_name == "report.md")
                    })
            })
            .count()
            == 3
    })
    .await;
    assert!(
        runtime
            .resolve_group_file(group.group_id.clone(), file.file_id.clone())
            .await
            .is_ok()
    );

    // 甲 @ 乙：乙收到并在群里回复，二人互相 @ 直到从主人这条消息算起的 10 条上限。
    let before = seen.lock().unwrap().len();
    send(
        "ask",
        vec![AssistantChatInputPart::Text {
            text: "甲，请找乙".into(),
        }],
        vec![jia.clone()],
    )
    .await;
    let reached = wait_for("mention reached", || {
        seen.lock().unwrap()[before..]
            .iter()
            .find(|(_, last)| last.contains("助理 甲 @ 了：你"))
            .map(|(_, last)| last.clone())
    })
    .await;
    assert!(reached.contains("乙请帮忙"), "{reached}");
    wait_for("mention limit", || {
        seen.lock().unwrap()[before..]
            .iter()
            .any(|(_, last)| last.contains("@ each other 10 times"))
            .then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let rounds = chat()
        .await
        .iter()
        .filter(|m| m.mentions.is_some() && !matches!(m.sender, AssistantGroupSender::Owner))
        .count();
    assert_eq!(rounds, 10, "both kept answering until the limit");

    // 受限的丙不能主动 @。
    let before = seen.lock().unwrap().len();
    send(
        "restricted",
        vec![AssistantChatInputPart::Text {
            text: "丙去找甲".into(),
        }],
        vec![bing.clone()],
    )
    .await;
    wait_for("restricted mention refused", || {
        seen.lock().unwrap()[before..]
            .iter()
            .any(|(_, last)| last.contains("restricted: you may only @"))
            .then_some(())
    })
    .await;

    // 受限的丙可以 @ 回 @ 了它的甲；主人的新消息让上限重新计数。
    send(
        "restricted-answer",
        vec![AssistantChatInputPart::Text {
            text: "甲，请找丙".into(),
        }],
        vec![jia.clone()],
    )
    .await;
    let jia_id = jia.clone();
    wait_chat("restricted answer", &move |messages| {
        messages.iter().any(|m| {
            matches!(&m.sender, AssistantGroupSender::Assistant { assistant_id } if assistant_id == &bing)
                && m.mentions.as_deref() == Some(std::slice::from_ref(&jia_id))
        })
    })
    .await;
}
