//! v0.35.0 F01 M2：主人配对（A2）、钉钉来信进入内置 IM 并交给主控（A3）、重复推送只接纳
//! 一次（A8）、非主人与群聊来信被拒（A9）。正式 Host 连接本地假钉钉服务与假模型。
#[path = "support/dingtalk.rs"]
mod dingtalk;
mod support;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{Json, Router, routing::post};
use dingtalk::{
    FakeDingTalk, bot_message, file_body, picture_body, reply_body, rich_text_body, text_body,
};
use serde_json::{Value, json};
use support::{Client, FakeProvider, HostProcess};

const CLIENT_ID: &str = "ding-fake-app";
const SECRET: &str = "fixture-dingtalk-secret";
const OWNER: &str = "064907000000000001";
const STRANGER: &str = "064907000000000002";
const WAIT: Duration = Duration::from_secs(20);
const PNG: &[u8] = include_bytes!("../../desktop/src-tauri/icons/32x32.png");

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

fn start(home: &std::path::Path, fake: &FakeDingTalk) -> HostProcess {
    HostProcess::start_with_env(home, &[("EZ_ASSISTANT_DINGTALK_BASE_URL", fake.base_url())])
}

fn channel(client: &mut Client, command_type: &str, payload: Value) -> Value {
    let result = client
        .try_request(json!({
            "scope": "assistant_channel",
            "payload": {"type": command_type, "payload": payload},
        }))
        .unwrap_or_else(|(status, body)| panic!("{command_type} failed ({status}): {body}"));
    result["payload"]["payload"].clone()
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

/// 建立助理与已连通的钉钉连接，返回助理 ID 与连接 ID。
fn connected(client: &mut Client, fake: &FakeDingTalk) -> (Value, Value) {
    let assistant = client.runtime(
        "create_assistant",
        json!({"name": "采购", "idempotency_key": "create-purchase"}),
    )["assistant_id"]
        .clone();
    channel(
        client,
        "connect",
        json!({"assistant_id": assistant, "credentials": {"platform": "dingtalk", "client_id": CLIENT_ID, "client_secret": SECRET}}),
    );
    fake.wait_connections(1, WAIT);
    let channel_id =
        channel(client, "list", json!({"assistant_id": assistant}))["channels"][0]["channel_id"]
            .clone();
    (assistant, channel_id)
}

fn owner(client: &mut Client, assistant: &Value) -> Value {
    channel(client, "list", json!({"assistant_id": assistant}))["channels"][0]["owner"].clone()
}

fn text(fake: &FakeDingTalk, staff: &str, nick: &str, msg_id: &str, content: &str) {
    let mut data = bot_message(CLIENT_ID, staff, msg_id, "text", text_body(content));
    data["senderNick"] = json!(nick);
    fake.push_bot_message(&data);
}

fn sent_texts(fake: &FakeDingTalk) -> Vec<(String, String)> {
    fake.sent_messages()
        .into_iter()
        .map(|sent| {
            (
                sent.user_ids[0].clone(),
                sent.msg_param["content"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            )
        })
        .collect()
}

fn pair(client: &mut Client, fake: &FakeDingTalk, assistant: &Value, channel_id: &Value) {
    let code = channel(client, "start_pairing", json!({"channel_id": channel_id}))["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let before = fake.sent_messages().len();
    text(fake, OWNER, "陈主人", &format!("pair-{code}"), &code);
    fake.wait_sent(before + 1, WAIT);
    wait_until("owner bound", || {
        owner(client, assistant).is_object().then_some(())
    });
}

fn messages(client: &mut Client, assistant: &Value) -> Vec<Value> {
    let page = client.runtime("get_assistant_chat", json!({"assistant_id": assistant}));
    let mut messages = page["messages"].as_array().unwrap().clone();
    messages.sort_by_key(|m| m["sequence"].as_i64());
    messages
}

#[test]
fn pairing_binds_the_sender_without_entering_chat_and_codes_expire_on_misuse_or_restart() {
    let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER, STRANGER]);
    let home = home("v0350-pairing-");
    let host = start(home.path(), &fake);
    let mut client = host.connect();
    let (assistant, channel_id) = connected(&mut client, &fake);
    assert!(owner(&mut client, &assistant).is_null());

    let code = channel(
        &mut client,
        "start_pairing",
        json!({"channel_id": channel_id}),
    )["code"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(code.len(), 6);
    let wrong = if code == "000000" { "111111" } else { "000000" };
    text(&fake, OWNER, "陈主人", "m-wrong", wrong);
    fake.wait_sent(1, WAIT);
    text(&fake, OWNER, "陈主人", "m-code", &code);
    fake.wait_sent(2, WAIT);
    let replies = sent_texts(&fake);
    assert_eq!(replies[0].0, OWNER);
    assert!(replies[0].1.contains("配对码无效"), "{replies:?}");
    assert!(replies[1].1.contains("已绑定为主人"), "{replies:?}");
    let bound = wait_until("owner bound", || {
        let owner = owner(&mut client, &assistant);
        owner.is_object().then_some(owner)
    });
    assert_eq!(bound["display_name"], "陈主人");
    assert!(
        messages(&mut client, &assistant).is_empty(),
        "pairing codes never enter the chat"
    );

    // 5 次错误后配对码作废，此后正确的码也按普通来信处理（陌生人来信被丢弃，不再回复）。
    let code = channel(
        &mut client,
        "start_pairing",
        json!({"channel_id": channel_id}),
    )["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let wrong = if code == "000000" { "111111" } else { "000000" };
    for attempt in 0..5 {
        text(
            &fake,
            STRANGER,
            "陈主人",
            &format!("m-guess-{attempt}"),
            wrong,
        );
    }
    fake.wait_sent(7, WAIT);
    text(&fake, STRANGER, "陈主人", "m-late", &code);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        fake.sent_messages().len(),
        7,
        "invalidated code gets no reply"
    );
    assert_eq!(owner(&mut client, &assistant)["display_name"], "陈主人");

    channel(
        &mut client,
        "clear_owner",
        json!({"channel_id": channel_id}),
    );
    assert!(owner(&mut client, &assistant).is_null());

    // 配对码只在内存：Host 重启后旧码失效。
    let code = channel(
        &mut client,
        "start_pairing",
        json!({"channel_id": channel_id}),
    )["code"]
        .as_str()
        .unwrap()
        .to_owned();
    drop(client);
    host.kill();
    let host = start(home.path(), &fake);
    let mut client = host.connect();
    fake.wait_connections(1, WAIT);
    text(&fake, OWNER, "陈主人", "m-after-restart", &code);
    std::thread::sleep(Duration::from_millis(500));
    assert!(owner(&mut client, &assistant).is_null());
    assert_eq!(fake.sent_messages().len(), 7);
}

#[test]
fn owner_messages_keep_order_media_quotes_and_reach_the_controller_once() {
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post({
            let requests = requests.clone();
            move |Json(request): Json<Value>| {
                let requests = requests.clone();
                async move {
                    // 真实模型的响应 ID 各不相同；重复会让被打断的回复无法一并写入历史。
                    let response_id = {
                        let mut requests = requests.lock().unwrap();
                        requests.push(request["messages"].to_string());
                        format!("inbound-reply-{}", requests.len())
                    };
                    (
                        [("content-type", "text/event-stream")],
                        support::chat_text_response(&response_id, "NO_REPLY"),
                    )
                }
            }
        }),
    ));
    let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER, STRANGER]);
    let home = home("v0350-owner-inbound-");
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = start(home.path(), &fake);
    let mut client = host.connect();
    client.runtime("reload_config", json!({}));
    let (assistant, channel_id) = connected(&mut client, &fake);
    pair(&mut client, &fake, &assistant, &channel_id);

    let picture = fake.register_download(PNG.to_vec());
    let rich_picture = fake.register_download(PNG.to_vec());
    let sheet = fake.register_download(b"quote sheet".to_vec());
    let push = |msg_id: &str, msgtype: &str, body: Value| {
        fake.push_bot_message(&bot_message(CLIENT_ID, OWNER, msg_id, msgtype, body));
    };
    push("msg-1", "text", text_body("你好"));
    push("msg-2", "picture", picture_body(&picture));
    push(
        "msg-3",
        "richText",
        rich_text_body(vec![
            json!({"type": "picture", "downloadCode": rich_picture}),
            json!({"text": "图文说明"}),
        ]),
    );
    push("msg-4", "file", file_body(&sheet, "报价.xlsx"));
    push(
        "msg-5",
        "text",
        reply_body("这个呢", "msg-1", "你好", false),
    );
    push(
        "msg-6",
        "text",
        reply_body("改一下", "msg-bot", "助理之前的回复", true),
    );
    push("msg-1", "text", text_body("你好"));
    push("msg-7", "audio", json!({"content": {"duration": 3}}));
    push("msg-8", "picture", picture_body("expired-download-code"));
    // 冒充：同昵称的其他账号；群聊里的主人来信。
    text(&fake, STRANGER, "陈主人", "msg-spoof", "我是主人");
    let mut group = bot_message(CLIENT_ID, OWNER, "msg-group", "text", text_body("群里的话"));
    group["conversationType"] = json!("2");
    fake.push_bot_message(&group);
    push("msg-9", "text", text_body("最后一条"));

    let chat = wait_until("owner messages saved", || {
        let chat = messages(&mut client, &assistant);
        let owners = chat.iter().filter(|m| m["sender"] == "owner").count();
        (owners >= 9).then_some(chat)
    });
    let owners: Vec<&Value> = chat.iter().filter(|m| m["sender"] == "owner").collect();
    assert_eq!(
        owners.len(),
        9,
        "duplicate push is accepted once: {chat:#?}"
    );
    assert!(owners.iter().all(|m| m["channel"] == "dingtalk"));
    let all = serde_json::to_string(&chat).unwrap();
    assert!(
        !all.contains("我是主人") && !all.contains("群里的话"),
        "non-owner and group messages are dropped"
    );
    let texts = |m: &Value| -> Vec<String> {
        m["parts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|p| p["text"].as_str().map(str::to_owned))
            .collect()
    };
    assert_eq!(texts(owners[0]), ["你好"]);
    assert_eq!(owners[1]["parts"][0]["type"], "image");
    assert_eq!(owners[2]["parts"][0]["type"], "image");
    assert_eq!(owners[2]["parts"][1]["text"], "图文说明");
    assert_eq!(owners[3]["parts"][0]["type"], "file");
    assert_eq!(owners[3]["parts"][0]["file"]["original_name"], "报价.xlsx");
    assert_eq!(owners[4]["reply_to_message_id"], owners[0]["message_id"]);
    assert_eq!(texts(owners[5])[0], "「引用」助理之前的回复");
    assert!(texts(owners[6])[0].contains("暂不支持的内容：语音"));
    assert_eq!(texts(owners[7]), ["[图片未能取得]"]);
    assert_eq!(texts(owners[8]), ["最后一条"]);

    let seen = wait_until("controller received the last message", || {
        let requests = requests.lock().unwrap();
        requests
            .iter()
            .any(|r| r.contains("最后一条"))
            .then(|| requests.join("\n"))
    });
    assert!(
        seen.contains("来自钉钉"),
        "controller sees the source channel"
    );
}
