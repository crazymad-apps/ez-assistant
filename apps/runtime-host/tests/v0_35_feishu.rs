//! v0.35.0 F03：飞书扫码或手动连接与配对（C1）、双向内容与引用（C2）、重复推送与响应丢失（C3）、
//! 与钉钉并存时的发布目的地与提醒（C4）、
//! 联系人接待与姓名（C5）；v0.36.0 F01：飞书群问答。正式 Host、本地假飞书／假钉钉与可编排的假模型。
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
use dingtalk::{FakeDingTalk, bot_message, group_message, text_body};
use feishu::{FakeFeishu, GROUP, group_event, message_event};
use serde_json::{Value, json};
use support::{Client, FakeProvider, HostProcess};

const APP: &str = "cli_fake";
const SECRET: &str = "fixture-feishu-secret";
const OWNER: &str = "on_owner";
const STRANGER: &str = "on_stranger";
const DING_OWNER: &str = "064907000000000001";
const DING_ZHANG: &str = "064907000000000002";
const WAIT: Duration = Duration::from_secs(30);
const PNG: &[u8] = include_bytes!("../../desktop/src-tauri/icons/32x32.png");

#[derive(Default)]
struct Script {
    /// 已开始回答的慢来信数。
    slow: usize,
    publishes: VecDeque<Value>,
    prompts: Vec<String>,
    /// 最近一次请求提供的工具名。
    tools: Vec<String>,
}

/// 每次新输入取出一组预置的发布参数，收到工具结果后以 NO_REPLY 结束。
fn model(script: Arc<Mutex<Script>>) -> FakeProvider {
    FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(request): Json<Value>| {
            let script = script.clone();
            async move {
                // 带标记的来信回答得慢，用来验证后来的提问是否会打断它。
                let last = request["messages"]
                    .as_array()
                    .unwrap()
                    .last()
                    .unwrap()
                    .clone();
                if last["role"] != "tool" && last.to_string().contains("[慢]") {
                    script.lock().unwrap().slow += 1;
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                let mut script = script.lock().unwrap();
                let messages = request["messages"].as_array().unwrap();
                let tool = messages.last().unwrap()["role"] == "tool";
                script.prompts.push(request["messages"].to_string());
                script.tools = request["tools"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_owned))
                    .collect();
                let n = script.prompts.len();
                // 确认回执只告知结果，不占用预置的发布参数。
                let next = if tool || last.to_string().contains("Internal confirmation receipt") {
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
    home: tempfile::TempDir,
    feishu: FakeFeishu,
    dingtalk: FakeDingTalk,
    script: Arc<Mutex<Script>>,
    _provider: FakeProvider,
    host: Option<HostProcess>,
    client: Client,
    assistant: Value,
}

fn start_host(
    home: &tempfile::TempDir,
    feishu: &FakeFeishu,
    dingtalk: &FakeDingTalk,
) -> HostProcess {
    HostProcess::start_with_env(
        home.path(),
        &[
            ("EZ_ASSISTANT_FEISHU_BASE_URL", feishu.base_url()),
            ("EZ_ASSISTANT_DINGTALK_BASE_URL", dingtalk.base_url()),
        ],
    )
}

impl Fixture {
    /// 强制结束 Host 后以同一数据目录重新启动。排队的来信启动后立即执行，答复须在启动前备好。
    fn restart(&mut self, reply: Value) {
        self.host.take().unwrap().kill();
        self.feishu.drop_connections();
        self.queue(reply);
        let host = start_host(&self.home, &self.feishu, &self.dingtalk);
        self.client = host.connect();
        self.host = Some(host);
        self.feishu.wait_connected();
    }

    fn start(prefix: &str) -> Self {
        let script = Arc::new(Mutex::new(Script::default()));
        let provider = model(script.clone());
        let feishu = FakeFeishu::start(APP, SECRET, &[(OWNER, "陈主人")]);
        let dingtalk = FakeDingTalk::start("ding-app", "ding-secret", &[DING_OWNER, DING_ZHANG]);
        let home = home(prefix);
        support::write_config(home.path(), provider.endpoint(), "offline");
        let host = start_host(&home, &feishu, &dingtalk);
        let mut client = host.connect();
        client.runtime("reload_config", json!({}));
        let assistant = client.runtime(
            "create_assistant",
            json!({"name": "采购", "idempotency_key": "create"}),
        )["assistant_id"]
            .clone();
        Self {
            home,
            feishu,
            dingtalk,
            script,
            _provider: provider,
            host: Some(host),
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

    /// 让成员在群里 @ 一次助理，使群出现；返回群标识与此时已发送的条数。
    fn open_group(&mut self, member: &str) -> (Value, usize) {
        let sent = self.feishu.wait_sent(1).len() + 1;
        self.queue(say("在"));
        self.feishu
            .push(&group_event(member, "om_g1", "@_user_1 在吗"), 1);
        self.feishu.wait_sent(sent);
        let listed = self.client.runtime(
            "list_assistant_contacts",
            json!({"assistant_id": self.assistant}),
        );
        let group = listed["contacts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|contact| contact["group_reception"].is_object())
            .unwrap();
        (group["contact_id"].clone(), sent)
    }

    fn set_group(&mut self, group: &Value, reception: &Value, enabled: bool) {
        let mut reception = reception.clone();
        reception["enabled"] = json!(enabled);
        channel(
            &mut self.client,
            "update_group_reception",
            json!({"contact_id": group, "reception": reception}),
        )
        .unwrap();
    }

    fn confirmations(&mut self) -> Vec<Value> {
        self.client.runtime(
            "list_assistant_confirmations",
            json!({"assistant_id": self.assistant}),
        )["confirmations"]
            .as_array()
            .unwrap()
            .clone()
    }

    /// 等待唯一的待确认事项，核对名称后放行。
    fn confirm(&mut self, name: &str, action: &str) {
        let item = wait_until(name, || self.confirmations().pop());
        assert_eq!(item["contact_name"], name);
        self.client.runtime(
            "resolve_assistant_confirmation",
            json!({"confirmation_id": item["confirmation_id"], "action": {"type": action}}),
        );
    }

    fn wait_text(&self, recipient: &str, text: &str) {
        wait_until(text, || {
            self.feishu
                .sent()
                .iter()
                .any(|s| s.recipient.as_deref() == Some(recipient) && s.content["text"] == text)
                .then_some(())
        });
    }

    fn wait_prompt(&self, text: &str) {
        wait_until(text, || {
            let script = self.script.lock().unwrap();
            script
                .prompts
                .iter()
                .any(|p| p.contains(text))
                .then_some(())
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

fn say(text: &str) -> Value {
    json!({"parts": [{"type": "text", "text": text}]})
}

#[test]
fn enabled_group_answers_mentions_in_order_and_quotes_the_question() {
    const ZHANG: &str = "on_zhang";
    const LI: &str = "on_li";
    let mut f = Fixture::start("v0360-feishu-group-");
    f.pair_feishu();
    f.feishu.set_name(ZHANG, Some("张三"));
    f.feishu.set_name(LI, Some("主人"));
    let paired = f.feishu.wait_sent(1).len();
    let contacts = |f: &mut Fixture| {
        f.client.runtime(
            "list_assistant_contacts",
            json!({"assistant_id": f.assistant}),
        )["contacts"]
            .as_array()
            .unwrap()
            .clone()
    };

    // 新群默认启用：第一次 @ 就得到回复，默认设置仍需主人确认。
    let (group, _) = f.open_group(ZHANG);
    let first = f.feishu.sent().pop().unwrap();
    assert_eq!(first.reply_to.as_deref(), Some("om_g1"));
    let listed = contacts(&mut f)
        .into_iter()
        .find(|contact| contact["contact_id"] == group)
        .unwrap();
    assert_eq!(listed["display_name"], "采购群");
    let mut reception = listed["group_reception"].clone();
    assert_eq!(reception["enabled"], true);
    assert_eq!(reception["confirm_delegation"], true);
    assert_eq!(reception["confirm_delivery"], true);

    // 没有 @ 助理、@ 所有人和组织外成员都不触发；重复推送只处理一次。
    let mut plain = group_event(ZHANG, "om_plain", "大家好");
    plain["event"]["message"]["mentions"] = json!([]);
    f.feishu.push(&plain, 1);
    let mut everyone = group_event(ZHANG, "om_all", "@_all 开会");
    everyone["event"]["message"]["mentions"] = json!([]);
    f.feishu.push(&everyone, 1);
    let mut outsider = group_event("on_out", "om_out", "@_user_1 你好");
    outsider["event"]["sender"]["tenant_key"] = json!("tenant-2");
    f.feishu.push(&outsider, 1);

    // 两人接连提问：先来的不被打断，各自的回复引用各自的提问。
    f.queue(say("答一"));
    f.queue(say("答二"));
    let first = group_event(ZHANG, "om_q1", "@_user_1 [慢] 报价多少");
    f.feishu.push(&first, 1);
    f.feishu.push(&first, 1);
    f.feishu
        .push(&group_event(LI, "om_q2", "@_user_1 交期多久"), 1);
    let sent = f.feishu.wait_sent(paired + 3);
    let replies: Vec<_> = sent[paired + 1..]
        .iter()
        .map(|s| (s.reply_to.as_deref(), s.content["text"].as_str().unwrap()))
        .collect();
    assert_eq!(replies, [(Some("om_q1"), "答一"), (Some("om_q2"), "答二")]);
    let prompts = f.script.lock().unwrap().prompts.join("\n");
    assert!(prompts.contains("发言人：群成员 张三（contact_id："));
    assert!(prompts.contains("发言人：群成员 主人（contact_id："));
    for ignored in ["大家好", "开会", "你好"] {
        assert!(!prompts.contains(ignored), "{ignored}");
    }

    // 引用没有 @ 过助理的文件：读取那一条；读取不到时说明。提问撤回后改为直接发到群里。
    f.feishu.register_resource("file_q", b"price\n");
    f.feishu.register_message(
        "om_unseen",
        "file",
        json!({"file_key": "file_q", "file_name": "报价.xlsx"}),
    );
    f.queue(say("看过了"));
    f.feishu.recall("om_q3");
    let mut quoting = group_event(OWNER, "om_q3", "@_user_1 看下这个");
    quoting["event"]["message"]["parent_id"] = json!("om_unseen");
    f.feishu.push(&quoting, 1);
    let sent = f.feishu.wait_sent(paired + 4);
    assert_eq!(sent[paired + 3].recipient.as_deref(), Some(GROUP));
    f.queue(say("看不到原文"));
    let mut missing = group_event(ZHANG, "om_q4", "@_user_1 这个呢");
    missing["event"]["message"]["parent_id"] = json!("om_gone");
    f.feishu.push(&missing, 1);
    f.feishu.wait_sent(paired + 5);

    let page = f.client.runtime(
        "get_assistant_chat",
        json!({"assistant_id": f.assistant, "contact_id": group}),
    );
    let message = |text: &str| {
        page["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["parts"].to_string().contains(text))
            .cloned()
            .unwrap()
    };
    let quoted = message("看下这个");
    assert_eq!(quoted["sender"], "contact");
    assert!(quoted["speaker"].is_null(), "the owner has no contact");
    assert_eq!(quoted["parts"][0]["text"], "「引用」");
    assert_eq!(quoted["parts"][1]["file"]["original_name"], "报价.xlsx");
    assert_eq!(quoted["parts"][2]["text"], "看下这个");
    assert_eq!(
        message("这个呢")["parts"][0]["text"],
        "「引用」[原文未能读取]"
    );
    let zhang = message("报价多少")["speaker"].clone();
    assert_eq!(zhang["display_name"], "张三");

    // 同一个人私聊时仍是同一个联系人；主人私聊里没有群消息。
    let id = f.snapshot("feishu")["channel_id"].clone();
    channel(
        &mut f.client,
        "update_reception",
        json!({"channel_id": id, "reception": {"enabled": true}}),
    )
    .unwrap();
    f.queue(say("私聊回复"));
    f.feishu.push(
        &message_event(ZHANG, "om_private", "text", json!({"text": "私聊问一句"})),
        1,
    );
    f.feishu.wait_sent(paired + 6);
    let private = contacts(&mut f)
        .into_iter()
        .find(|c| c["display_name"] == "张三")
        .unwrap();
    assert_eq!(private["contact_id"], zhang["contact_id"]);
    assert!(private["last_message_at_ms"].is_i64());
    assert!(f.chat().is_empty());

    // 停用后不再响应，记录保留。
    reception["enabled"] = json!(false);
    channel(
        &mut f.client,
        "update_group_reception",
        json!({"contact_id": group, "reception": reception}),
    )
    .unwrap();
    f.feishu
        .push(&group_event(ZHANG, "om_q5", "@_user_1 还在吗"), 1);
    f.text("om_after", "主人私聊");
    f.wait_chat("owner", 1);
    assert!(!f.script.lock().unwrap().prompts.join("").contains("还在吗"));
    assert_eq!(f.feishu.sent().len(), paired + 6);
}

#[test]
fn queued_group_questions_survive_a_restart_without_duplicate_replies() {
    let mut f = Fixture::start("v0360-feishu-group-restart-");
    f.pair_feishu();
    f.feishu.set_name("on_zhang", Some("张三"));
    let (group, sent_before) = f.open_group("on_zhang");
    // 第一条正在回答、第二条排队时重启；平台随后重推这两条。
    let first = group_event("on_zhang", "om_q1", "@_user_1 [慢] 报价多少");
    let second = group_event("on_zhang", "om_q2", "@_user_1 交期多久");
    f.feishu.push(&first, 1);
    f.feishu.push(&second, 1);
    wait_until("both questions saved and the first one running", || {
        let page = f.client.runtime(
            "get_assistant_chat",
            json!({"assistant_id": f.assistant, "contact_id": group}),
        );
        let saved = ["报价多少", "交期多久"]
            .iter()
            .all(|text| page.to_string().contains(text));
        (saved && f.script.lock().unwrap().slow == 1).then_some(())
    });
    assert_eq!(f.feishu.sent().len(), sent_before, "nothing answered yet");
    f.restart(say("答复"));
    f.feishu.push(&first, 1);
    f.feishu.push(&second, 1);
    f.feishu.wait_sent(sent_before + 1);

    // 新提问得到回复时，此前的提问都已处理完，没有重复发言。
    f.queue(say("新答复"));
    f.feishu
        .push(&group_event("on_zhang", "om_q3", "@_user_1 还有货吗"), 1);
    let sent = f.feishu.wait_sent(sent_before + 2);
    let replied: Vec<_> = sent[sent_before..]
        .iter()
        .map(|s| s.reply_to.as_deref())
        .collect();
    assert_eq!(replied, [Some("om_q2"), Some("om_q3")]);
}

fn call(tool: &str, arguments: Value) -> Value {
    json!({"tool": tool, "arguments": arguments})
}

#[test]
fn group_requests_are_confirmed_and_tasks_move_between_group_and_private_chat() {
    const ZHANG: &str = "on_zhang";
    const LI: &str = "on_li";
    let mut f = Fixture::start("v0360-feishu-group-work-");
    f.pair_feishu();
    f.feishu.set_name(ZHANG, Some("张三"));
    f.feishu.set_name(LI, Some("李四"));
    let (group, _) = f.open_group(ZHANG);
    let mention =
        |f: &Fixture, who: &str, id: &str| f.feishu.push(&group_event(who, id, "@_user_1 办事"), 1);
    let private = |f: &Fixture, who: &str, id: &str| {
        f.feishu.push(
            &message_event(who, id, "text", json!({"text": "私聊办事"})),
            1,
        );
    };

    // 委托与交付都按群的设置确认；主人在群里提出时也一样。
    f.queue(call(
        "delegate_to_owner_assistant",
        json!({"message": "查报价"}),
    ));
    f.queue(call(
        "deliver_to_contact",
        json!({"contact_id": group, "message": "报价一百"}),
    ));
    f.queue(say("报价一百"));
    mention(&f, ZHANG, "om_w1");
    f.confirm("采购群 · 张三", "approve");
    f.confirm("采购群 · 张三", "send");
    f.wait_text(GROUP, "报价一百");
    f.wait_prompt("This is a group chat, not a private chat");
    f.wait_prompt("(group chat, contact_id=");
    f.queue(call(
        "delegate_to_owner_assistant",
        json!({"message": "订会议室"}),
    ));
    mention(&f, OWNER, "om_w2");
    f.confirm("主人在采购群", "reject");

    // 渠道未开启接待联系人：不能转到私聊，也不能主动发给个人。
    f.queue(call("continue_in_chat", json!({"message": "转私聊"})));
    mention(&f, ZHANG, "om_h1");
    f.wait_prompt("Private chats with contacts are not available");
    let contacts = f.client.runtime(
        "list_assistant_contacts",
        json!({"assistant_id": f.assistant}),
    );
    let zhang = contacts["contacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["display_name"] == "张三")
        .unwrap()["contact_id"]
        .clone();
    f.queue(call(
        "deliver_to_contact",
        json!({"contact_id": zhang, "message": "通知"}),
    ));
    f.text("om_o1", "通知张三");
    f.wait_prompt("has not enabled contact reception");
    let id = f.snapshot("feishu")["channel_id"].clone();
    channel(
        &mut f.client,
        "update_reception",
        json!({"channel_id": id, "reception": {"enabled": true}}),
    )
    .unwrap();

    // 群转私聊：由发言人自己的私聊接着办，转交来的任务不能再自动转走。
    f.queue(call("continue_in_chat", json!({"message": "转私聊办报价"})));
    f.queue(say("这里继续"));
    mention(&f, ZHANG, "om_h2");
    f.wait_text(ZHANG, "这里继续");
    f.wait_prompt("Task handed over from the group");
    f.queue(call("continue_in_chat", json!({"message": "再转一次"})));
    f.queue(call(
        "continue_in_chat",
        json!({"message": "带回群里", "group_id": group}),
    ));
    mention(&f, ZHANG, "om_h3");
    f.wait_prompt("not_requested");

    // 群里任何人都可以让助理私聊其他联系人，找不到的人不猜。
    f.queue(call(
        "continue_in_chat",
        json!({"message": "两点开会", "contact": "李四"}),
    ));
    mention(&f, ZHANG, "om_n1");
    f.wait_prompt("Nobody with exactly this name");
    private(&f, LI, "om_n2");
    f.wait_prompt("联系人 李四");
    for (who, id, requester) in [(ZHANG, "om_n3", "张三"), (OWNER, "om_n4", "the owner")] {
        let text = format!("{requester} 通知你开会");
        f.queue(call(
            "continue_in_chat",
            json!({"message": "两点开会", "contact": "李四"}),
        ));
        f.queue(say(&text));
        mention(&f, who, id);
        f.wait_text(LI, &text);
    }
    f.wait_prompt("the owner asked to pass this on to this contact");

    // 私聊转群：只能选此人发过言的已启用群。
    f.queue(call("continue_in_chat", json!({"message": "转到群里"})));
    private(&f, ZHANG, "om_p1");
    f.wait_prompt("Choose one of this contact's groups");
    f.queue(call(
        "continue_in_chat",
        json!({"message": "转到群里", "group_id": group}),
    ));
    f.queue(say("群里继续"));
    private(&f, ZHANG, "om_p2");
    f.wait_text(GROUP, "群里继续");
    f.queue(call(
        "continue_in_chat",
        json!({"message": "没去过的群", "group_id": group}),
    ));
    private(&f, LI, "om_p3");
    f.wait_prompt("has not talked to you in any enabled group");
    f.queue(call("continue_in_chat", json!({"message": "主人转私聊"})));
    // 转告提示要求按目标发布；v0.37.0 起未指定目标的发布去托管渠道，不再跟随来信渠道。
    f.queue(json!({"target": "feishu", "parts": [{"type": "text", "text": "私聊告诉主人"}]}));
    mention(&f, OWNER, "om_h4");
    f.wait_text(OWNER, "私聊告诉主人");
    f.wait_prompt("asked to continue this in private");
    assert!(f.confirmations().is_empty(), "moving needs no confirmation");

    // 停用的群不能发通知。
    f.set_group(&group, &json!({}), false);
    f.queue(call(
        "deliver_to_contact",
        json!({"contact_id": group, "message": "明天停电"}),
    ));
    f.text("om_o2", "在采购群通知");
    f.wait_prompt("group_disabled");
}

#[test]
fn dingtalk_groups_work_like_feishu_groups() {
    let mut f = Fixture::start("v0360-dingtalk-group-");
    f.pair_dingtalk();
    let ask = |f: &Fixture, who: &str, id: &str, kind: &str, body: Value| {
        let nick = if who == DING_OWNER {
            "陈主人"
        } else {
            "张三"
        };
        let message = group_message("ding-app", who, nick, id, kind, body);
        f.dingtalk.push_bot_message(&message);
    };
    let contacts = |f: &mut Fixture| {
        f.client.runtime(
            "list_assistant_contacts",
            json!({"assistant_id": f.assistant}),
        )["contacts"]
            .as_array()
            .unwrap()
            .clone()
    };
    // 群里收到的文字，按发送顺序。
    let wait_group = |f: &Fixture, count: usize| {
        wait_until("group messages", || {
            let sent: Vec<_> = f
                .dingtalk
                .sent_messages()
                .into_iter()
                .filter(|s| s.group.as_deref() == Some(dingtalk::GROUP))
                .collect();
            (sent.len() >= count).then_some(sent)
        })
    };

    // 没有 @ 助理和组织外成员不触发；重复推送只处理一次；回复按顺序，并以摘要对应提问。
    let mut plain = group_message(
        "ding-app",
        DING_ZHANG,
        "张三",
        "p",
        "text",
        text_body("大家好"),
    );
    plain["atUsers"] = json!([]);
    f.dingtalk.push_bot_message(&plain);
    let mut outsider = group_message(
        "ding-app",
        "out",
        "外人",
        "o",
        "text",
        text_body("外部提问"),
    );
    outsider["senderCorpId"] = json!("other-corp");
    f.dingtalk.push_bot_message(&outsider);
    f.queue(say("答一"));
    f.queue(say("答二"));
    ask(&f, DING_ZHANG, "q1", "text", text_body(" [慢] 报价多少"));
    ask(&f, DING_ZHANG, "q1", "text", text_body(" [慢] 报价多少"));
    ask(&f, DING_OWNER, "q2", "text", text_body(" 交期多久"));
    let texts: Vec<_> = wait_group(&f, 2)
        .iter()
        .map(|s| s.msg_param["content"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(texts, ["「[慢] 报价多少」\n答一", "「交期多久」\n答二"]);
    let prompts = f.script.lock().unwrap().prompts.join("\n");
    assert!(prompts.contains("发言人：群成员 张三（contact_id："));
    assert!(!prompts.contains("大家好") && !prompts.contains("外部提问"));
    let listed = contacts(&mut f)
        .into_iter()
        .find(|contact| contact["group_reception"].is_object())
        .unwrap();
    let (group, reception) = (&listed["contact_id"], &listed["group_reception"]);
    assert_eq!(listed["display_name"], dingtalk::GROUP_NAME);

    // 引用没有 @ 过助理的文件：读取原文件，并能在群里发出。
    let code = f.dingtalk.register_download(b"price\n".to_vec());
    let quoting = |id: &str, content: Value| {
        json!({"text": {"content": " 看下这个", "isReplyMsg": true,
            "repliedMsg": {"msgId": id, "msgType": "file", "content": content}}})
    };
    ask(
        &f,
        DING_ZHANG,
        "q3",
        "text",
        quoting(
            "unseen",
            json!({"downloadCode": code, "fileName": "报价.xlsx"}),
        ),
    );
    let sheet = f.path("报价.xlsx");
    f.queue(json!({"parts": [{"type": "file", "path": sheet}]}));
    ask(&f, DING_ZHANG, "q4", "text", quoting("gone", json!({})));
    let file = wait_group(&f, 3).remove(2);
    assert_eq!(file.msg_key, "sampleFile");
    f.wait_prompt("「引用」[原文未能读取]");

    // 引用一段话且只 @ 助理：摘要显示那段话，不带引用标记。
    f.queue(say("好的"));
    let quote = json!({"text": {"content": " ", "isReplyMsg": true,
        "repliedMsg": {"msgId": "said", "msgType": "text", "content": {"text": "两点开会"}}}});
    ask(&f, DING_ZHANG, "q4b", "text", quote);
    assert_eq!(
        wait_group(&f, 4)[3].msg_param["content"],
        "「两点开会」\n好的"
    );

    // 带文件转到发言人自己的私聊，同一个人仍是同一个联系人。
    let id = f.snapshot("dingtalk")["channel_id"].clone();
    channel(
        &mut f.client,
        "update_reception",
        json!({"channel_id": id, "reception": {"enabled": true}}),
    )
    .unwrap();
    f.queue(call(
        "continue_in_chat",
        json!({"message": "核对报价", "files": [sheet]}),
    ));
    f.queue(say("私聊继续"));
    ask(&f, DING_ZHANG, "q5", "text", text_body(" 转私聊"));
    wait_until("private reply", || {
        f.dingtalk
            .sent_messages()
            .iter()
            .any(|s| s.user_ids == [DING_ZHANG] && s.msg_param["content"] == "私聊继续")
            .then_some(())
    });
    let handed = f.script.lock().unwrap().prompts.iter().any(|p| {
        p.split_once("Task handed over from the group")
            .is_some_and(|(_, task)| task.contains("报价.xlsx"))
    });
    assert!(handed, "the file arrives with the task");
    assert_eq!(contacts(&mut f).len(), 2, "one group and one person");

    // 主人让助理在群里发通知，经过交付确认。
    f.queue(call(
        "deliver_to_contact",
        json!({"contact_id": group, "message": "明天停电"}),
    ));
    f.queue(say("明天停电"));
    let notify = text_body("在销售群通知");
    f.dingtalk
        .push_bot_message(&bot_message("ding-app", DING_OWNER, "n1", "text", notify));
    let item = wait_until("notice to confirm", || f.confirmations().pop());
    let name = item["contact_name"].as_str().unwrap().to_owned();
    f.confirm(&name, "send");
    assert_eq!(wait_group(&f, 5)[4].msg_param["content"], "明天停电");

    // 三种接待方式在群里各自生效，下一次提问即使用新设置。
    for (mode, delegates, works) in [
        ("reply_only", false, false),
        ("self_service", false, true),
        ("delegate", true, true),
    ] {
        let mut changed = reception.clone();
        changed["mode"] = json!(mode);
        f.set_group(group, &changed, true);
        let text = format!("方式 {mode}");
        ask(&f, DING_ZHANG, mode, "text", text_body(&text));
        f.wait_prompt(&text);
        let tools = f.script.lock().unwrap().tools.clone();
        let has = |name: &str| tools.iter().any(|tool| tool == name);
        assert!(
            has("publish_message") && has("continue_in_chat"),
            "{tools:?}"
        );
        assert_eq!(has("delegate_to_owner_assistant"), delegates, "{tools:?}");
        assert_eq!(has("create_work_session"), works, "{mode}: {tools:?}");
    }

    f.set_group(group, reception, false);
    ask(&f, DING_ZHANG, "q9", "text", text_body(" 停用后提问"));
    let after = text_body("主人私聊");
    f.dingtalk
        .push_bot_message(&bot_message("ding-app", DING_OWNER, "n2", "text", after));
    f.wait_prompt("主人私聊");
    let prompts = f.script.lock().unwrap().prompts.join("\n");
    assert!(!prompts.contains("停用后提问"));
}
