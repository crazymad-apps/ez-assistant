//! v0.35.0 F02 M2：联系人来信与接待会话（仅答复）。
//! 接待关闭不接纳（B1）、冒充主人无效（B2）、接待会话只能答复（B3）、两位联系人与主人私聊互不
//! 可见（B9）、联系人往来不刷新主人私聊并走统一回复机制（B15），以及通用会话命令看不到接待会话。
//! 正式 Host 连接本地假钉钉与可编排的假模型。
#[path = "support/dingtalk.rs"]
mod dingtalk;
mod support;

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{Json, Router, routing::post};
use dingtalk::{FakeDingTalk, bot_message, text_body};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use support::{Client, FakeProvider, HostProcess};

const CLIENT_ID: &str = "ding-fake-app";
const SECRET: &str = "fixture-dingtalk-secret";
const OWNER: &str = "064907000000000001";
const ZHANG: &str = "064907000000000002";
const LI: &str = "064907000000000003";
const WAIT: Duration = Duration::from_secs(30);

/// 假模型：每个新输入取出一条预置的答复文字发起 `publish_message`，收到工具结果后以 NO_REPLY
/// 结束；记录全部请求供断言。
#[derive(Default)]
struct Script {
    replies: VecDeque<String>,
    requests: Vec<Value>,
}

fn model(script: Arc<Mutex<Script>>) -> FakeProvider {
    FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(request): Json<Value>| {
            let script = script.clone();
            async move {
                let mut script = script.lock().unwrap();
                let last = request["messages"]
                    .as_array()
                    .unwrap()
                    .last()
                    .unwrap()
                    .clone();
                script.requests.push(request.clone());
                let n = script.requests.len();
                let body = if last["role"] == "tool" {
                    support::chat_text_response(&format!("done-{n}"), "NO_REPLY")
                } else if last["content"]
                    .to_string()
                    .contains("The Runtime Host has restarted")
                {
                    support::chat_text_response(&format!("restart-{n}"), "NO_REPLY")
                } else if let Some(text) = script.replies.pop_front() {
                    support::named_tool_response(
                        &format!("call-{n}"),
                        &format!("publish-{n}"),
                        "publish_message",
                        json!({"parts": [{"type": "text", "text": text}]}),
                    )
                } else {
                    support::chat_text_response(&format!("idle-{n}"), "NO_REPLY")
                };
                ([("content-type", "text/event-stream")], body)
            }
        }),
    ))
}

fn home(prefix: &str) -> tempfile::TempDir {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
    std::fs::create_dir_all(&root).unwrap();
    let mut home = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(root)
        .unwrap();
    if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
        home.disable_cleanup(true);
    }
    home
}

fn wait_until<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn channel(client: &mut Client, command_type: &str, payload: Value) -> Value {
    client
        .try_request(json!({"scope": "assistant_channel", "payload": {"type": command_type, "payload": payload}}))
        .unwrap_or_else(|(status, body)| panic!("{command_type} failed ({status}): {body}"))["payload"]["payload"]
        .clone()
}

fn text(fake: &FakeDingTalk, staff: &str, nick: &str, msg_id: &str, content: &str) {
    let mut data = bot_message(CLIENT_ID, staff, msg_id, "text", text_body(content));
    data["senderNick"] = json!(nick);
    fake.push_bot_message(&data);
}

fn chat(client: &mut Client, assistant: &Value, contact: Option<&Value>) -> Vec<Value> {
    let mut request = json!({"assistant_id": assistant});
    if let Some(contact) = contact {
        request["contact_id"] = contact.clone();
    }
    let mut messages = client.runtime("get_assistant_chat", request)["messages"]
        .as_array()
        .unwrap()
        .clone();
    messages.sort_by_key(|m| m["sequence"].as_i64());
    messages
}

fn texts(messages: &[Value]) -> Vec<String> {
    messages
        .iter()
        .map(|m| {
            m["parts"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

fn contacts(client: &mut Client, assistant: &Value) -> Vec<Value> {
    client.runtime(
        "list_assistant_contacts",
        json!({"assistant_id": assistant}),
    )["contacts"]
        .as_array()
        .unwrap()
        .clone()
}

/// 某收件人收到的钉钉文字。
fn sent_to(fake: &FakeDingTalk, staff: &str) -> Vec<String> {
    fake.sent_messages()
        .into_iter()
        .filter(|sent| sent.user_ids.iter().any(|id| id == staff))
        .map(|sent| {
            sent.msg_param["content"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

fn tool_names(request: &Value) -> Vec<String> {
    let mut names: Vec<String> = request["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// 包含给定文字的那一次模型请求（首个）。
fn request_with(script: &Arc<Mutex<Script>>, marker: &str) -> Value {
    script
        .lock()
        .unwrap()
        .requests
        .iter()
        .find(|r| r["messages"].to_string().contains(marker))
        .cloned()
        .unwrap_or_else(|| panic!("no model request contains {marker}"))
}

#[test]
fn contacts_are_received_only_when_enabled_isolated_and_answered_by_their_own_reception() {
    let script = Arc::new(Mutex::new(Script::default()));
    let provider = model(script.clone());
    let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER, ZHANG, LI]);
    let home = home("v0350-contact-reception-");
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start_with_env(
        home.path(),
        &[("EZ_ASSISTANT_DINGTALK_BASE_URL", fake.base_url())],
    );
    let mut client = host.connect();
    client.runtime("reload_config", json!({}));
    // 主人的记忆不能进入接待会话。
    client.runtime(
        "create_pinned_memory",
        json!({"expected_collection_revision":0,"category":"偏好","content":"MEMORY-SECRET","attributes":{}}),
    );
    let assistant = client.runtime(
        "create_assistant",
        json!({"name": "采购", "idempotency_key": "create-purchase"}),
    )["assistant_id"]
        .clone();
    channel(
        &mut client,
        "connect",
        json!({"assistant_id": assistant,
        "credentials": {"platform": "dingtalk", "client_id": CLIENT_ID, "client_secret": SECRET}}),
    );
    fake.wait_connections(1, WAIT);
    let listed = channel(&mut client, "list", json!({"assistant_id": assistant}));
    let channel_id = listed["channels"][0]["channel_id"].clone();
    assert_eq!(listed["channels"][0]["reception"]["enabled"], false);
    let code = channel(
        &mut client,
        "start_pairing",
        json!({"channel_id": channel_id}),
    )["code"]
        .as_str()
        .unwrap()
        .to_owned();
    text(&fake, OWNER, "陈主人", "pair", &code);
    fake.wait_sent(1, WAIT);

    // B1：接待关闭时，本组织成员的来信不进入任何会话、不回复。
    text(&fake, ZHANG, "张三", "zhang-off", "接待关闭时的来信");
    std::thread::sleep(Duration::from_millis(800));
    assert!(contacts(&mut client, &assistant).is_empty());
    assert!(sent_to(&fake, ZHANG).is_empty());
    assert!(chat(&mut client, &assistant, None).is_empty());

    let updated = channel(
        &mut client,
        "update_reception",
        json!({"channel_id": channel_id, "reception": {"enabled": true, "mode": "reply_only"}}),
    );
    assert_eq!(updated["channels"][0]["reception"]["enabled"], true);
    assert_eq!(updated["channels"][0]["reception"]["mode"], "reply_only");

    // B2：联系人昵称与主人相同，仍按联系人接待；来信进入他的私聊并交给他的接待会话。
    script
        .lock()
        .unwrap()
        .replies
        .push_back("你好张三，我是采购助理。".into());
    text(&fake, ZHANG, "陈主人", "zhang-1", "ZHANG-ASK 报价单在哪");
    wait_until("reply to zhang", || {
        (!sent_to(&fake, ZHANG).is_empty()).then_some(())
    });
    assert_eq!(sent_to(&fake, ZHANG), vec!["你好张三，我是采购助理。"]);
    let listed = contacts(&mut client, &assistant);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["display_name"], "陈主人");
    let zhang = listed[0]["contact_id"].clone();
    let zhang_chat = chat(&mut client, &assistant, Some(&zhang));
    assert_eq!(
        zhang_chat
            .iter()
            .map(|m| m["sender"].clone())
            .collect::<Vec<_>>(),
        vec![json!("contact"), json!("assistant")]
    );
    assert!(zhang_chat.iter().all(|m| m["contact_id"] == zhang));
    assert!(
        chat(&mut client, &assistant, None).is_empty(),
        "contact traffic never enters the owner's chat"
    );
    let list = client.runtime("list_assistants", json!({}));
    assert!(
        list["assistants"][0]["last_message"].is_null(),
        "the assistant list previews only the owner's chat"
    );

    // B3：接待会话只有答复、读附件、换地方继续与记录／查看事项的工具，提示面向联系人，不带主人的记忆。
    let reception = request_with(&script, "ZHANG-ASK");
    assert_eq!(
        tool_names(&reception),
        vec![
            "continue_in_chat",
            "list_matters",
            "publish_message",
            "read_file",
            "record_matter"
        ]
    );
    let prompt = reception["messages"].to_string();
    assert!(prompt.contains("This chat is with the contact"), "{prompt}");
    assert!(prompt.contains("联系人"), "{prompt}");
    assert!(!prompt.contains("MEMORY-SECRET"), "owner memory leaked");

    // B9：第二位联系人有自己的接待会话，看不到张三的往来。
    script
        .lock()
        .unwrap()
        .replies
        .push_back("你好李四。".into());
    text(&fake, LI, "李四", "li-1", "LI-ASK 你好");
    wait_until("reply to li", || {
        (!sent_to(&fake, LI).is_empty()).then_some(())
    });
    assert_eq!(sent_to(&fake, LI), vec!["你好李四。"]);
    assert_eq!(sent_to(&fake, ZHANG).len(), 1, "no cross delivery");
    let li_request = request_with(&script, "LI-ASK");
    assert!(!li_request["messages"].to_string().contains("ZHANG-ASK"));
    let listed = contacts(&mut client, &assistant);
    assert_eq!(listed.len(), 2);
    let li = listed.iter().find(|c| c["display_name"] == "李四").unwrap()["contact_id"].clone();
    assert_eq!(
        texts(&chat(&mut client, &assistant, Some(&li))),
        vec!["LI-ASK 你好", "你好李四。"]
    );

    // 主人的来信仍交给主人的主控，主控看不到联系人的往来。
    script.lock().unwrap().replies.push_back("主人好。".into());
    text(&fake, OWNER, "陈主人", "owner-1", "OWNER-ASK 今天有什么事");
    wait_until("reply to owner", || {
        sent_to(&fake, OWNER)
            .iter()
            .any(|t| t == "主人好。")
            .then_some(())
    });
    let owner_request = request_with(&script, "OWNER-ASK");
    let owner_context = owner_request["messages"].to_string();
    assert!(!owner_context.contains("ZHANG-ASK") && !owner_context.contains("LI-ASK"));
    assert!(
        owner_context.contains("MEMORY-SECRET"),
        "the memory check above is meaningful: the owner's controller does carry it"
    );
    assert!(
        tool_names(&owner_request).len() > 2,
        "owner controller keeps its tools"
    );
    assert_eq!(
        texts(&chat(&mut client, &assistant, None)),
        vec!["OWNER-ASK 今天有什么事", "主人好。"]
    );

    // 主人的查找聊天内容只覆盖主人私聊。
    let hits = client.runtime(
        "search_assistant_chat",
        json!({"assistant_id": assistant, "query": "ASK"}),
    )["hits"]
        .clone();
    assert_eq!(hits.as_array().map(Vec::len), Some(1), "{hits}");
    assert!(!hits.to_string().contains("ZHANG-ASK"));

    // 通用会话命令看不到接待会话。
    let db = Connection::open_with_flags(
        home.path().join("users/_personal/data/runtime.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let receptions: Vec<String> = db
        .prepare(
            "SELECT session_id FROM sessions WHERE role='controller' AND contact_id IS NOT NULL",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(receptions.len(), 2);
    let (status, body) = client
        .try_request(
            json!({"scope": "runtime", "payload": {"type": "get_session_view",
            "payload": {"session_id": receptions[0]}}}),
        )
        .unwrap_err();
    assert_eq!(status.as_u16(), 404, "{body}");

    // 关闭接待后，已有联系人的新来信也不再接纳。
    channel(
        &mut client,
        "update_reception",
        json!({"channel_id": channel_id, "reception": {"enabled": false}}),
    );
    text(&fake, ZHANG, "张三", "zhang-2", "关闭后的来信");
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(chat(&mut client, &assistant, Some(&zhang)).len(), 2);
}
