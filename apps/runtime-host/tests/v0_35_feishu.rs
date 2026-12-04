//! v0.35.0 F03：飞书扫码或手动连接与配对（C1）、双向内容与引用（C2）、重复推送与响应丢失（C3）、
//! 与钉钉并存时的发布目的地与提醒（C4）、
//! 联系人接待与姓名（C5）。正式 Host、本地假飞书／假钉钉与可编排的假模型。
#[path = "support/dingtalk.rs"]
mod dingtalk;
#[path = "support/feishu.rs"]
mod feishu;
mod support;

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{Json, Router, routing::post};
use dingtalk::{FakeDingTalk, bot_message, text_body};
use feishu::{FakeFeishu, message_event};
use serde_json::{Value, json};
use support::{Client, FakeProvider, HostProcess};

const APP: &str = "cli_fake";
const SECRET: &str = "fixture-feishu-secret";
const OWNER: &str = "on_owner";
const STRANGER: &str = "on_stranger";
const DING_OWNER: &str = "064907000000000001";
const WAIT: Duration = Duration::from_secs(30);
const PNG: &[u8] = include_bytes!("../../desktop/src-tauri/icons/32x32.png");

#[derive(Default)]
struct Script {
    publishes: VecDeque<Value>,
    prompts: Vec<String>,
}

/// 每次新输入取出一组预置的发布参数，收到工具结果后以 NO_REPLY 结束。
fn model(script: Arc<Mutex<Script>>) -> FakeProvider {
    FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(request): Json<Value>| {
            let script = script.clone();
            async move {
                let mut script = script.lock().unwrap();
                let messages = request["messages"].as_array().unwrap();
                let tool = messages.last().unwrap()["role"] == "tool";
                script.prompts.push(request["messages"].to_string());
                let n = script.prompts.len();
                let next = if tool {
                    None
                } else {
                    script.publishes.pop_front()
                };
                let body = match next {
                    Some(arguments) => support::named_tool_response(
                        &format!("call-{n}"),
                        &format!("publish-{n}"),
                        arguments["tool"].as_str().unwrap_or("publish_message"),
                        arguments.get("arguments").unwrap_or(&arguments).clone(),
                    ),
                    None => support::chat_text_response(&format!("done-{n}"), "NO_REPLY"),
                };
                ([("content-type", "text/event-stream")], body)
            }
        }),
    ))
}

fn home(prefix: &str) -> tempfile::TempDir {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
    std::fs::create_dir_all(&root).unwrap();
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(root)
        .unwrap()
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

fn channel(client: &mut Client, kind: &str, payload: Value) -> Result<Value, (u16, Value)> {
    client
        .try_request(
            json!({"scope": "assistant_channel", "payload": {"type": kind, "payload": payload}}),
        )
        .map(|result| result["payload"]["payload"].clone())
        .map_err(|(status, body)| (status.into(), body))
}

struct Fixture {
    _home: tempfile::TempDir,
    feishu: FakeFeishu,
    dingtalk: FakeDingTalk,
    script: Arc<Mutex<Script>>,
    _provider: FakeProvider,
    _host: HostProcess,
    client: Client,
    assistant: Value,
}

impl Fixture {
    fn start(prefix: &str) -> Self {
        let script = Arc::new(Mutex::new(Script::default()));
        let provider = model(script.clone());
        let feishu = FakeFeishu::start(APP, SECRET, &[(OWNER, "陈主人")]);
        let dingtalk = FakeDingTalk::start("ding-app", "ding-secret", &[DING_OWNER]);
        let home = home(prefix);
        support::write_config(home.path(), provider.endpoint(), "offline");
        let host = HostProcess::start_with_env(
            home.path(),
            &[
                ("EZ_ASSISTANT_FEISHU_BASE_URL", feishu.base_url()),
                ("EZ_ASSISTANT_DINGTALK_BASE_URL", dingtalk.base_url()),
            ],
        );
        let mut client = host.connect();
        client.runtime("reload_config", json!({}));
        let assistant = client.runtime(
            "create_assistant",
            json!({"name": "采购", "idempotency_key": "create"}),
        )["assistant_id"]
            .clone();
        Self {
            _home: home,
            feishu,
            dingtalk,
            script,
            _provider: provider,
            _host: host,
            client,
            assistant,
        }
    }

    fn connect(&mut self, platform: &str, id: &str, secret: &str) -> Result<Value, (u16, Value)> {
        channel(
            &mut self.client,
            "connect",
            json!({"assistant_id": self.assistant,
                "credentials": {"platform": platform, "client_id": id, "client_secret": secret}}),
        )
    }

    fn snapshot(&mut self, platform: &str) -> Value {
        channel(
            &mut self.client,
            "list",
            json!({"assistant_id": self.assistant}),
        )
        .unwrap()["channels"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["platform"] == platform)
            .cloned()
            .unwrap_or_default()
    }

    /// 连接并以配对码绑定主人；返回配对码。
    fn pair_feishu(&mut self) -> String {
        self.connect("feishu", APP, SECRET).unwrap();
        self.feishu.wait_connected();
        let id = self.snapshot("feishu")["channel_id"].clone();
        let code =
            channel(&mut self.client, "start_pairing", json!({"channel_id": id})).unwrap()["code"]
                .as_str()
                .unwrap()
                .to_owned();
        self.text("om_pair", &code);
        wait_until("owner paired", || {
            self.snapshot("feishu")["owner"].is_object().then_some(())
        });
        code
    }

    fn pair_dingtalk(&mut self) {
        self.connect("dingtalk", "ding-app", "ding-secret").unwrap();
        self.dingtalk.wait_connections(1, WAIT);
        let id = self.snapshot("dingtalk")["channel_id"].clone();
        let code =
            channel(&mut self.client, "start_pairing", json!({"channel_id": id})).unwrap()["code"]
                .as_str()
                .unwrap()
                .to_owned();
        self.dingtalk.push_bot_message(&bot_message(
            "ding-app",
            DING_OWNER,
            "pair",
            "text",
            text_body(&code),
        ));
        // 等配对结果回复发出，之后的发送记录才稳定。
        self.dingtalk.wait_sent(1, WAIT);
        wait_until("DingTalk owner paired", || {
            self.snapshot("dingtalk")["owner"].is_object().then_some(())
        });
    }

    fn text(&self, id: &str, text: &str) {
        self.feishu
            .push(&message_event(OWNER, id, "text", json!({"text": text})), 1);
    }

    fn chat(&mut self) -> Vec<Value> {
        let page = self.client.runtime(
            "get_assistant_chat",
            json!({"assistant_id": self.assistant}),
        );
        let mut messages = page["messages"].as_array().unwrap().clone();
        messages.sort_by_key(|m| m["sequence"].as_i64());
        messages
    }

    fn wait_chat(&mut self, sender: &str, count: usize) -> Vec<Value> {
        wait_until("chat messages", || {
            let messages: Vec<_> = self
                .chat()
                .into_iter()
                .filter(|m| m["sender"] == sender)
                .collect();
            (messages.len() >= count
                && messages.iter().all(|m| m["delivery"]["state"] != "pending"))
            .then_some(messages)
        })
    }

    fn queue(&self, arguments: Value) {
        self.script.lock().unwrap().publishes.push_back(arguments);
    }

    fn path(&self, name: &str) -> String {
        wait_until("attachment path", || {
            self.script.lock().unwrap().prompts.iter().find_map(|text| {
                let rest = &text[text.find(&format!(" {name}："))?..];
                let path = rest.split_once('：')?.1;
                Some(path.split(['"', '\\']).next()?.to_owned())
            })
        })
    }
}

#[test]
fn manual_connection_pairs_by_code_and_never_exposes_the_secret() {
    let mut f = Fixture::start("v0350-feishu-connect-");
    let (_, error) = f.connect("feishu", APP, "wrong").unwrap_err();
    assert!(error.to_string().contains("飞书拒绝了这组凭据"), "{error}");
    assert!(f.snapshot("feishu").is_null());

    let code = f.pair_feishu();
    let snapshot = f.snapshot("feishu");
    assert_eq!(snapshot["owner"]["display_name"], "陈主人");
    assert_eq!(snapshot["status"], "connected");
    assert!(!snapshot.to_string().contains(SECRET));
    let sent = f.feishu.wait_sent(1);
    assert_eq!(sent[0].recipient.as_deref(), Some(OWNER));
    assert!(sent[0].content["text"].as_str().unwrap().contains("飞书"));

    // 断线后自动重连；配对码和陌生人、群聊来信都不进入对话。
    f.feishu.drop_connections();
    f.feishu.wait_connected();
    let mut group = message_event(OWNER, "om_group", "text", json!({"text": "群里的话"}));
    group["event"]["message"]["chat_type"] = json!("group");
    f.feishu.push(&group, 1);
    f.feishu.push(
        &message_event(STRANGER, "om_stranger", "text", json!({"text": "我是主人"})),
        1,
    );
    f.text("om_hello", "你好");
    let chat = f.wait_chat("owner", 1);
    assert_eq!(chat.len(), 1);
    assert_eq!(chat[0]["parts"][0]["text"], "你好");
    assert_eq!(chat[0]["channel"], "feishu");
    assert!(!chat[0].to_string().contains(&code));

    // 换用同一组织的另一个应用，主人不需要重新配对。
    let id = f.snapshot("feishu")["channel_id"].clone();
    channel(&mut f.client, "disconnect", json!({"channel_id": id})).unwrap();
    f.feishu.drop_connections();
    f.feishu.switch_app("cli_new", "new-secret");
    f.connect("feishu", "cli_new", "new-secret").unwrap();
    f.feishu.wait_connected();
    assert_eq!(f.snapshot("feishu")["owner"]["display_name"], "陈主人");
    f.text("om_after_switch", "换好了");
    assert_eq!(f.wait_chat("owner", 2)[1]["parts"][0]["text"], "换好了");
}

#[test]
fn content_and_quotes_work_both_ways_without_duplicates() {
    let mut f = Fixture::start("v0350-feishu-content-");
    f.pair_feishu();
    f.feishu.register_resource("img_1", PNG);
    f.feishu.register_resource("file_1", b"price\n");
    f.feishu.push(
        &message_event(
            OWNER,
            "om_post",
            "post",
            json!({"title": "", "content": [[{"tag": "text", "text": "趋势"}], [{"tag": "img", "image_key": "img_1"}]]}),
        ),
        3,
    );
    let file = message_event(
        OWNER,
        "om_file",
        "file",
        json!({"file_key": "file_1", "file_name": "报价.xlsx"}),
    );
    f.feishu.push(&file, 1);
    f.feishu.push(&file, 1);
    let owners = f.wait_chat("owner", 2);
    assert_eq!(owners.len(), 2, "repeated pushes are accepted once");
    assert_eq!(owners[0]["parts"][0]["text"], "趋势");
    assert_eq!(owners[0]["parts"][1]["type"], "image");
    assert_eq!(owners[1]["parts"][0]["file"]["original_name"], "报价.xlsx");

    // 引用主人的来信使用原生回复；响应丢失后以同一幂等标识重试，只发出一条。
    let (image, sheet) = (f.path("飞书图片.png"), f.path("报价.xlsx"));
    f.queue(
        json!({"reply_to_message_id": owners[1]["message_id"], "parts": [
        {"type": "text", "text": "核对完了"}, {"type": "image", "path": image},
        {"type": "file", "path": sheet}]}),
    );
    f.feishu.lose_responses(2);
    f.text("om_ask", "核对一下");
    let reply = f.wait_chat("assistant", 1).remove(0);
    assert_eq!(reply["channel"], "feishu");
    assert_eq!(reply["delivery"]["state"], "accepted", "{reply}");
    let sent = f.feishu.sent();
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert_eq!(sent[1].reply_to.as_deref(), Some("om_file"));
    assert_eq!(sent[1].msg_type, "post");
    let paragraphs = &sent[1].content["zh_cn"]["content"];
    assert_eq!(paragraphs[0][0]["text"], "核对完了");
    assert_eq!(paragraphs[1][0]["tag"], "img");
    assert_eq!(sent[2].msg_type, "file");
    let uploaded = f
        .feishu
        .upload(sent[2].content["file_key"].as_str().unwrap());
    assert_eq!(uploaded, ("xls".to_owned(), 6));

    // 主人引用助理的消息，对应到同一条本地消息。
    let mut quoted = message_event(OWNER, "om_quote", "text", json!({"text": "这张图呢"}));
    quoted["event"]["message"]["parent_id"] = json!(sent[1].message_id);
    f.feishu.push(&quoted, 1);
    let owners = f.wait_chat("owner", 4);
    assert_eq!(owners[3]["reply_to_message_id"], reply["message_id"]);

    // 等助理处理完这条来信，再预置下一次发布。
    wait_until("quoted message handled", || {
        let script = f.script.lock().unwrap();
        script
            .prompts
            .iter()
            .any(|p| p.contains("这张图呢"))
            .then_some(())
    });

    // 被引用的消息已撤回时仍然送达，只是不带引用。
    f.feishu.recall("om_quote");
    f.queue(json!({"reply_to_message_id": owners[3]["message_id"], "parts": [{"type": "text", "text": "见上图"}]}));
    f.text("om_again", "还在吗");
    let replies = f.wait_chat("assistant", 2);
    assert_eq!(replies[1]["delivery"]["state"], "accepted");
    let last = f.feishu.sent().pop().unwrap();
    assert_eq!(
        (last.reply_to, last.content["text"].as_str()),
        (None, Some("见上图"))
    );
}

#[test]
fn replies_go_to_the_right_platform_when_both_are_connected() {
    let mut f = Fixture::start("v0350-feishu-both-");
    f.pair_feishu();
    f.pair_dingtalk();
    let ding = |f: &Fixture, id: &str, text: &str| {
        f.dingtalk.push_bot_message(&bot_message(
            "ding-app",
            DING_OWNER,
            id,
            "text",
            text_body(text),
        ));
    };
    f.queue(json!({"parts": [{"type": "text", "text": "回钉钉"}]}));
    ding(&f, "m1", "钉钉提问");
    assert_eq!(f.wait_chat("assistant", 1)[0]["channel"], "dingtalk");
    f.queue(json!({"parts": [{"type": "text", "text": "回飞书"}]}));
    f.text("om_1", "飞书提问");
    assert_eq!(f.wait_chat("assistant", 2)[1]["channel"], "feishu");
    f.queue(json!({"target": "dingtalk", "parts": [{"type": "text", "text": "指定钉钉"}]}));
    f.text("om_2", "发到钉钉");
    assert_eq!(f.wait_chat("assistant", 3)[2]["channel"], "dingtalk");
    assert!(
        f.script
            .lock()
            .unwrap()
            .prompts
            .iter()
            .any(|p| { p.contains("DingTalk and Feishu") || p.contains("Feishu and DingTalk") })
    );

    // 断开飞书不影响钉钉。
    let id = f.snapshot("feishu")["channel_id"].clone();
    channel(&mut f.client, "disconnect", json!({"channel_id": id})).unwrap();
    assert_eq!(f.snapshot("feishu")["status"], "stopped");
    f.queue(json!({"parts": [{"type": "text", "text": "钉钉仍可用"}]}));
    ding(&f, "m2", "还在吗");
    let last = f.wait_chat("assistant", 4).pop().unwrap();
    assert_eq!(
        (last["channel"].as_str(), last["delivery"]["state"].as_str()),
        (Some("dingtalk"), Some("accepted"))
    );
}

#[test]
fn scanning_creates_the_app_and_makes_the_scanner_the_owner() {
    let mut f = Fixture::start("v0350-feishu-scan-");
    let request = json!({"assistant_id": f.assistant});
    let start =
        |f: &mut Fixture| channel(&mut f.client, "start_registration", request.clone()).unwrap();
    let poll = |f: &mut Fixture| channel(&mut f.client, "poll_registration", request.clone());

    // 取消后二维码失效，需要重新获取。
    f.feishu
        .script_registration(vec![json!({"error": "access_denied"})]);
    let started = start(&mut f);
    let url = started["url"].as_str().unwrap();
    assert!(
        url.contains("user_code=AB") && url.contains("addons="),
        "{url}"
    );
    assert!(!started.to_string().contains("device-secret"));
    let (_, error) = poll(&mut f).unwrap_err();
    assert!(error.to_string().contains("取消"), "{error}");
    assert!(poll(&mut f).unwrap_err().1.to_string().contains("已失效"));

    f.feishu.script_registration(vec![
        json!({"error": "authorization_pending"}),
        json!({"error": "slow_down"}),
        f.feishu.created_app(OWNER),
    ]);
    start(&mut f);
    assert_eq!(poll(&mut f).unwrap()["payload"]["interval_ms"], 1000);
    assert_eq!(poll(&mut f).unwrap()["payload"]["interval_ms"], 6000);
    let connected = poll(&mut f).unwrap();
    assert_eq!(connected["state"], "connected");
    let saved = &connected["payload"]["channels"][0];
    assert_eq!(saved["platform"], "feishu");
    assert_eq!(saved["owner"]["display_name"], "陈主人");
    assert!(!connected.to_string().contains(SECRET));
    assert_eq!(
        channel(&mut f.client, "start_registration", request.clone())
            .unwrap_err()
            .0,
        409
    );

    // 不需要配对码即可以主人身份私聊。
    f.feishu.wait_connected();
    f.queue(json!({"parts": [{"type": "text", "text": "在的"}]}));
    f.text("om_hi", "在吗");
    assert_eq!(f.wait_chat("assistant", 1)[0]["channel"], "feishu");
}

#[test]
fn contacts_are_received_by_name_and_reminders_follow_their_platform() {
    let mut f = Fixture::start("v0350-feishu-contacts-");
    f.pair_feishu();
    f.pair_dingtalk();
    let id = f.snapshot("feishu")["channel_id"].clone();
    let reception = json!({"channel_id": id, "reception": {"enabled": true, "mode": "delegate"}});
    channel(&mut f.client, "update_reception", reception).unwrap();
    let push = |f: &Fixture, id: &str, text: &str| {
        f.feishu.push(
            &message_event(STRANGER, id, "text", json!({"text": text})),
            1,
        );
    };
    let name = |f: &mut Fixture, expected: &str| {
        wait_until("contact name", || {
            let contacts = f.client.runtime(
                "list_assistant_contacts",
                json!({"assistant_id": f.assistant}),
            )["contacts"]
                .clone();
            (contacts[0]["display_name"] == expected).then_some(contacts)
        })
    };

    // 其他组织的账号不接待。
    let mut outsider = message_event("on_out", "om_out", "text", json!({"text": "你好"}));
    outsider["event"]["sender"]["tenant_key"] = json!("tenant-2");
    f.feishu.push(&outsider, 1);

    // 查不到姓名不影响接待；能查到后更新。
    f.queue(json!({"parts": [{"type": "text", "text": "你好，请讲"}]}));
    push(&f, "om_c1", "你好");
    name(&mut f, "飞书用户");
    wait_until("reply to contact", || {
        f.feishu
            .sent()
            .iter()
            .any(|s| s.recipient.as_deref() == Some(STRANGER))
            .then_some(())
    });
    assert!(
        f.script
            .lock()
            .unwrap()
            .prompts
            .iter()
            .any(|p| p.contains("in a private Feishu chat"))
    );
    f.feishu.set_name(STRANGER, Some("张三"));

    // 主人两边都已配对：提醒只发到联系人所在的飞书。
    let ding_before = f.dingtalk.sent_messages().len();
    let reminders = |f: &FakeFeishu| {
        f.sent()
            .iter()
            .filter(|s| s.recipient.as_deref() == Some(OWNER))
            .filter(|s| s.content.to_string().contains("张三的委托"))
            .count()
    };
    let delegate =
        json!({"tool": "delegate_to_owner_assistant", "arguments": {"message": "要报价"}});
    f.queue(delegate.clone());
    push(&f, "om_c2", "要一份报价");
    wait_until("Feishu reminder", || {
        (reminders(&f.feishu) == 1).then_some(())
    });
    assert_eq!(name(&mut f, "张三").as_array().unwrap().len(), 1);
    assert_eq!(f.dingtalk.sent_messages().len(), ding_before);

    // 主人在飞书上不可达时改发钉钉。
    channel(&mut f.client, "clear_owner", json!({"channel_id": id})).unwrap();
    f.queue(delegate);
    push(&f, "om_c3", "再要一份");
    wait_until("DingTalk reminder", || {
        f.dingtalk
            .sent_messages()
            .iter()
            .any(|s| s.msg_param.to_string().contains("张三的委托"))
            .then_some(())
    });
    assert_eq!(reminders(&f.feishu), 1);
}
