//! v0.35.0 F01 M3：发布目的地（A4）、钉钉回复与静默留档（A3、A5）、图文文件与超限（A6）、
//! 发送中重启不重发（A7）、计划结果按目的地发布（A11）。正式 Host、本地假钉钉与可编排的假模型。
#[path = "support/dingtalk.rs"]
mod dingtalk;
mod support;

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{Json, Router, routing::post};
use dingtalk::{FakeDingTalk, SendFault, bot_message, file_body, picture_body, text_body};
use serde_json::{Value, json};
use support::{Client, FakeProvider, HostProcess};

const CLIENT_ID: &str = "ding-fake-app";
const SECRET: &str = "fixture-dingtalk-secret";
const OWNER: &str = "064907000000000001";
const WAIT: Duration = Duration::from_secs(30);
const PNG: &[u8] = include_bytes!("../../desktop/src-tauri/icons/32x32.png");

/// 假模型：每次收到新输入时取出一组预置的 `publish_message` 参数发起调用，
/// 收到工具结果后以 NO_REPLY 结束；记录全部请求供断言。
#[derive(Default)]
struct Script {
    publishes: VecDeque<Value>,
    requests: Vec<Value>,
    tool_results: Vec<String>,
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
                    script
                        .tool_results
                        .push(last["content"].as_str().unwrap_or_default().to_owned());
                    support::chat_text_response(&format!("done-{n}"), "NO_REPLY")
                } else if let Some(arguments) = script.publishes.pop_front() {
                    support::named_tool_response(
                        &format!("call-{n}"),
                        &format!("publish-{n}"),
                        "publish_message",
                        arguments,
                    )
                } else {
                    support::chat_text_response(&format!("idle-{n}"), "NO_REPLY")
                };
                ([("content-type", "text/event-stream")], body)
            }
        }),
    ))
}

struct Fixture {
    _home: tempfile::TempDir,
    fake: FakeDingTalk,
    script: Arc<Mutex<Script>>,
    _provider: FakeProvider,
    host: Option<HostProcess>,
    client: Client,
    assistant: Value,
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

impl Fixture {
    fn start(prefix: &str) -> Self {
        let script = Arc::new(Mutex::new(Script::default()));
        let provider = model(script.clone());
        let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER]);
        let home = home(prefix);
        support::write_config(home.path(), provider.endpoint(), "offline");
        let host = HostProcess::start_with_env(
            home.path(),
            &[("EZ_ASSISTANT_DINGTALK_BASE_URL", fake.base_url())],
        );
        let mut client = host.connect();
        client.runtime("reload_config", json!({}));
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
        let channel_id = channel(&mut client, "list", json!({"assistant_id": assistant}))["channels"][0]["channel_id"].clone();
        let code = channel(
            &mut client,
            "start_pairing",
            json!({"channel_id": channel_id}),
        )["code"]
            .as_str()
            .unwrap()
            .to_owned();
        fake.push_bot_message(&bot_message(
            CLIENT_ID,
            OWNER,
            "pair",
            "text",
            text_body(&code),
        ));
        fake.wait_sent(1, WAIT);
        let mut fixture = Self {
            _home: home,
            fake,
            script,
            _provider: provider,
            host: Some(host),
            client,
            assistant,
        };
        wait_until("owner paired", || {
            let assistant = fixture.assistant.clone();
            channel(
                &mut fixture.client,
                "list",
                json!({"assistant_id": assistant}),
            )["channels"][0]["owner"]
                .is_object()
                .then_some(())
        });
        fixture
    }

    fn queue(&self, arguments: Value) {
        self.script.lock().unwrap().publishes.push_back(arguments);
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

    /// 等待第 `count` 条助理消息出现且投递已结束（或在内置 IM 中）。
    fn assistant_message(&mut self, count: usize) -> Value {
        wait_until("assistant publication", || {
            let replies: Vec<Value> = self
                .chat()
                .into_iter()
                .filter(|m| m["sender"] == "assistant")
                .collect();
            replies
                .get(count - 1)
                .filter(|m| m["delivery"]["state"] != "pending")
                .cloned()
        })
    }

    fn owner_text_on_dingtalk(&self, msg_id: &str, text: &str) {
        self.fake.push_bot_message(&bot_message(
            CLIENT_ID,
            OWNER,
            msg_id,
            "text",
            text_body(text),
        ));
    }

    fn owner_text_builtin(&mut self, key: &str, text: &str) -> Value {
        self.client.runtime(
            "send_assistant_message",
            json!({"assistant_id": self.assistant, "idempotency_key": key, "parts": [{"type": "text", "text": text}]}),
        )
    }

    /// 模型在工具执行后才收到工具结果，因此等待第 `index` 个结果出现。
    fn tool_result(&self, index: usize) -> Value {
        let result = wait_until("tool result", || {
            self.script.lock().unwrap().tool_results.get(index).cloned()
        });
        // 工具结果以字符串交给模型；外部投递时该字符串本身是 JSON 汇总。
        match serde_json::from_str::<Value>(&result) {
            Ok(Value::String(inner)) => {
                serde_json::from_str(&inner).unwrap_or(Value::String(inner))
            }
            Ok(value) => value,
            Err(_) => json!(result),
        }
    }
}

fn texts_sent(fake: &FakeDingTalk) -> Vec<String> {
    fake.sent_messages()
        .iter()
        .filter(|s| s.msg_key == "sampleText")
        .map(|s| s.msg_param["content"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn replies_follow_the_owner_channel_and_explicit_targets_with_silent_builtin_copies() {
    let mut f = Fixture::start("v0350-outbound-routing-");
    // A3：钉钉来信的回复回到钉钉，并在内置 IM 静默留档。
    f.queue(json!({"parts": [{"type": "text", "text": "回复钉钉提问"}]}));
    f.owner_text_on_dingtalk("ask-1", "钉钉提问");
    let first = f.assistant_message(1);
    assert_eq!(first["channel"], "dingtalk");
    assert_eq!(first["delivery"]["state"], "accepted");
    assert!(texts_sent(&f.fake).iter().any(|t| t == "回复钉钉提问"));
    let result = f.tool_result(0);
    assert_eq!(result["delivery"], "accepted", "{result}");

    // A4：内置来信的回复留在内置 IM，钉钉不出现。
    let sent = f.fake.sent_messages().len();
    f.queue(json!({"parts": [{"type": "text", "text": "回复内置提问"}]}));
    f.owner_text_builtin("ask-2", "内置提问");
    let second = f.assistant_message(2);
    assert!(second.get("channel").is_none(), "{second}");
    assert_eq!(f.tool_result(1), json!(second["message_id"]));
    assert_eq!(f.fake.sent_messages().len(), sent);

    // 显式目标优先；引用同一钉钉聊天中的消息时附一行摘要。
    let dingtalk_question = f
        .chat()
        .into_iter()
        .find(|m| m["sender"] == "owner" && m["channel"] == "dingtalk")
        .unwrap();
    f.queue(
        json!({"parts": [{"type": "text", "text": "按要求发到钉钉"}], "target": "dingtalk",
        "reply_to_message_id": dingtalk_question["message_id"]}),
    );
    f.owner_text_builtin("ask-3", "把结论发到钉钉");
    let third = f.assistant_message(3);
    assert_eq!(third["channel"], "dingtalk");
    assert!(
        texts_sent(&f.fake)
            .iter()
            .any(|t| t == "「钉钉提问」\n按要求发到钉钉"),
        "{:?}",
        texts_sent(&f.fake)
    );

    // 只指定来源消息：回到该消息所在渠道，不呈现引用。
    f.queue(json!({"parts": [{"type": "text", "text": "回到来源渠道"}], "source_message_id": dingtalk_question["message_id"]}));
    f.owner_text_builtin("ask-4", "稍后回答之前的钉钉问题");
    assert_eq!(f.assistant_message(4)["channel"], "dingtalk");
    assert!(texts_sent(&f.fake).iter().any(|t| t == "回到来源渠道"));

    // 显式目标不可用：解除主人后指定钉钉被拒绝，消息不落盘。
    let channel_id = channel(&mut f.client, "list", json!({"assistant_id": f.assistant}))["channels"][0]["channel_id"].clone();
    channel(
        &mut f.client,
        "clear_owner",
        json!({"channel_id": channel_id}),
    );
    f.queue(json!({"parts": [{"type": "text", "text": "不该落盘"}], "target": "dingtalk"}));
    f.owner_text_builtin("ask-5", "再发一次钉钉");
    // 主人连续来信会介入同一轮，工具结果不一定逐条对应，按内容等待拒绝结果。
    wait_until("rejected publication", || {
        f.script
            .lock()
            .unwrap()
            .tool_results
            .iter()
            .any(|r| r.contains("target_unavailable"))
            .then_some(())
    });
    assert!(
        !serde_json::to_string(&f.chat())
            .unwrap()
            .contains("不该落盘")
    );
}

/// 来信附件在主控提示中以「图片／文件 名称：路径」出现，测试据此取得可发布的路径。
fn attachment_paths(script: &Arc<Mutex<Script>>) -> Vec<(String, String)> {
    let requests = script.lock().unwrap().requests.clone();
    let mut paths = Vec::new();
    for request in requests {
        let text = request["messages"].to_string();
        for line in text.split("\\n") {
            for prefix in ["图片 ", "文件 "] {
                if let Some(rest) = line.strip_prefix(prefix)
                    && let Some((name, path)) = rest.split_once('：')
                    && !paths.iter().any(|(n, _)| n == name)
                {
                    paths.push((
                        name.to_owned(),
                        path.split(['"', '\\']).next().unwrap_or(path).to_owned(),
                    ));
                }
            }
        }
    }
    paths
}

#[test]
fn mixed_content_files_and_oversize_parts_are_delivered_by_fragment() {
    let mut f = Fixture::start("v0350-outbound-content-");
    let picture = f.fake.register_download(PNG.to_vec());
    let sheet = f.fake.register_download(b"quote,price\n".to_vec());
    let notes = f.fake.register_download(b"# notes\n".to_vec());
    let huge = f.fake.register_download(vec![7; 21 * 1024 * 1024]);
    let push = |id: &str, msgtype: &str, body: Value| {
        f.fake
            .push_bot_message(&bot_message(CLIENT_ID, OWNER, id, msgtype, body))
    };
    push("in-1", "picture", picture_body(&picture));
    push("in-2", "file", file_body(&sheet, "报价.csv"));
    push("in-3", "file", file_body(&notes, "说明.md"));
    push("in-4", "file", file_body(&huge, "超大.bin"));
    let paths = wait_until("attachments reached the controller", || {
        let paths = attachment_paths(&f.script);
        (paths.len() >= 4).then_some(paths)
    });
    let path = |name: &str| {
        paths
            .iter()
            .find(|(n, _)| n.starts_with(name))
            .map(|(_, p)| p.clone())
            .unwrap()
    };
    f.queue(json!({"parts": [
        {"type": "text", "text": "趋势如下"},
        {"type": "image", "path": path("钉钉图片")},
        {"type": "text", "text": "明细见附件"},
        {"type": "file", "path": path("报价.csv")},
        {"type": "file", "path": path("说明.md")},
        {"type": "file", "path": path("超大.bin")},
    ]}));
    f.owner_text_on_dingtalk("in-5", "整理后发我");
    let message = f.assistant_message(1);
    assert_eq!(message["delivery"]["state"], "partial", "{message}");
    assert_eq!(
        message["delivery"]["issues"],
        json!([{"part_index": 5, "code": "file_too_large"}])
    );
    let sent = f.fake.sent_messages();
    let markdown = sent
        .iter()
        .find(|s| s.msg_key == "sampleMarkdown")
        .expect("markdown fragment");
    let text = markdown.msg_param["text"].as_str().unwrap();
    assert!(
        text.starts_with("趋势如下\n\n![图片](@media-") && text.ends_with("明细见附件"),
        "{text}"
    );
    let files: Vec<_> = sent
        .iter()
        .filter(|s| s.msg_key == "sampleFile")
        .map(|s| s.msg_param.clone())
        .collect();
    assert_eq!(files.len(), 2);
    assert_eq!(
        (files[0]["fileName"].as_str(), files[0]["fileType"].as_str()),
        (Some("报价.csv"), Some("csv"))
    );
    assert_eq!(
        (files[1]["fileName"].as_str(), files[1]["fileType"].as_str()),
        (Some("说明.md"), Some("md"))
    );
    assert_eq!(f.tool_result(0)["delivery"], "partial");
}

#[test]
fn retryable_failures_are_retried_and_an_attempt_interrupted_by_restart_is_never_resent() {
    let mut f = Fixture::start("v0350-outbound-recovery-");
    // 限流与 5xx 自动重试后送达。
    f.fake.inject_send_fault(SendFault::FlowControlled);
    f.fake.inject_send_fault(SendFault::ServerError);
    f.queue(json!({"parts": [{"type": "text", "text": "重试后送达"}]}));
    f.owner_text_on_dingtalk("r-1", "第一问");
    assert_eq!(f.assistant_message(1)["delivery"]["state"], "accepted");
    assert_eq!(
        texts_sent(&f.fake)
            .iter()
            .filter(|t| *t == "重试后送达")
            .count(),
        1
    );

    // 平台已收到请求但响应丢失期间 Host 退出：重启后该段为“未知”，不再发出。
    f.fake.inject_send_fault(SendFault::Hang);
    f.queue(json!({"parts": [{"type": "text", "text": "可能已送达"}]}));
    f.owner_text_on_dingtalk("r-2", "第二问");
    wait_until("hung send reached the platform", || {
        texts_sent(&f.fake)
            .iter()
            .any(|t| t == "可能已送达")
            .then_some(())
    });
    let host = f.host.take().unwrap();
    host.kill();
    let host = HostProcess::start_with_env(
        f._home.path(),
        &[("EZ_ASSISTANT_DINGTALK_BASE_URL", f.fake.base_url())],
    );
    f.client = host.connect();
    f.host = Some(host);
    let unknown = wait_until("unknown delivery after restart", || {
        f.chat()
            .into_iter()
            .find(|m| m["parts"][0]["text"] == "可能已送达" && m["delivery"]["state"] == "unknown")
    });
    assert_eq!(
        unknown["delivery"]["issues"],
        json!([{"part_index": 0, "code": "unknown"}])
    );
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(
        texts_sent(&f.fake)
            .iter()
            .filter(|t| *t == "可能已送达")
            .count(),
        1,
        "unknown parts are not resent"
    );
}

#[cfg(unix)]
#[test]
fn schedule_results_published_by_the_controller_go_to_the_managed_channel() {
    // v0.37.0 起，不是由主人来信触发的发布（定时任务等）直接去托管渠道，不再跟随最近来信渠道。
    let mut f = Fixture::start("v0350-outbound-schedule-");
    f.queue(json!({"parts": [{"type": "text", "text": "收到"}]}));
    f.owner_text_on_dingtalk("s-1", "以后的提醒发我钉钉");
    f.assistant_message(1);
    f.client.runtime(
        "update_assistant",
        json!({"assistant_id": f.assistant,
            "default_channel": {"kind": "platform", "platform": "dingtalk"}}),
    );
    let schedule = f.client.runtime(
        "create_schedule",
        json!({"name": "日报", "enabled": true, "report_target": {"kind": "assistant", "assistant_id": f.assistant},
            "rule": {"type": "daily", "time": "09:00"}, "action": {"type": "script", "command": "printf 'daily ok\\n'"}}),
    )["schedule_id"]
        .clone();
    f.queue(json!({"parts": [{"type": "text", "text": "今日日报：daily ok"}]}));
    f.client.runtime(
        "run_schedule_now",
        json!({"schedule_id": schedule, "idempotency_key": "run-daily"}),
    );
    let report = f.assistant_message(2);
    assert_eq!(report["channel"], "dingtalk", "{report}");
    assert!(
        texts_sent(&f.fake)
            .iter()
            .any(|t| t == "今日日报：daily ok")
    );
}

#[test]
fn disconnect_keeps_history_and_deleting_the_assistant_removes_channel_data() {
    let mut f = Fixture::start("v0350-outbound-cleanup-");
    f.queue(json!({"parts": [{"type": "text", "text": "断开前的回复"}]}));
    f.owner_text_on_dingtalk("c-1", "断开前提问");
    f.assistant_message(1);

    // A12：断开后不再收发，旧记录保留，指定钉钉的发布被拒绝。
    let channel_id = channel(&mut f.client, "list", json!({"assistant_id": f.assistant}))["channels"][0]["channel_id"].clone();
    channel(
        &mut f.client,
        "disconnect",
        json!({"channel_id": channel_id}),
    );
    wait_until("platform connection closed", || {
        (f.fake.connection_count() == 0).then_some(())
    });
    let history = serde_json::to_string(&f.chat()).unwrap();
    assert!(history.contains("断开前提问") && history.contains("断开前的回复"));
    f.queue(json!({"parts": [{"type": "text", "text": "断开后不该发出"}], "target": "dingtalk"}));
    f.owner_text_builtin("c-2", "发到钉钉");
    wait_until("rejected publication", || {
        f.script
            .lock()
            .unwrap()
            .tool_results
            .iter()
            .any(|r| r.contains("target_unavailable"))
            .then_some(())
    });
    assert!(!texts_sent(&f.fake).iter().any(|t| t == "断开后不该发出"));

    // 重新连接后删除助理：删除影响列出渠道，删除后连接停止、连接与投递记录清除。
    channel(
        &mut f.client,
        "connect",
        json!({"assistant_id": f.assistant,
        "credentials": {"platform": "dingtalk", "client_id": CLIENT_ID, "client_secret": SECRET}}),
    );
    f.fake.wait_connections(1, WAIT);
    let confirmation = f.client.runtime(
        "prepare_delete_assistant",
        json!({"assistant_id": f.assistant}),
    );
    assert_eq!(confirmation["impact"]["channels"], json!(["dingtalk"]));
    f.client.runtime(
        "delete_assistant",
        json!({"assistant_id": f.assistant, "confirmation_token": confirmation["confirmation_token"]}),
    );
    wait_until("connection stopped after deletion", || {
        (f.fake.connection_count() == 0).then_some(())
    });
    let db = rusqlite::Connection::open_with_flags(
        f._home.path().join("users/_personal/data/runtime.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let count = |table: &str| -> i64 {
        db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
    };
    wait_until("assistant rows removed", || {
        (count("assistants") == 0).then_some(())
    });
    assert_eq!(count("assistant_channels"), 0);
    assert_eq!(count("assistant_chat_deliveries"), 0);
}
