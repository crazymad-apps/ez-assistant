//! v0.35.0 F02 M3：委托、交付与两道关卡（B4–B8、B10、B14、B16）。
//!
//! 使用正式 Runtime Host 进程 + 本地假钉钉服务 + 可编排的假模型，在 `.runtime-test/` 隔离目录
//! 中验证两道关卡放行／补充说明／编辑正文／拒绝与隐私隔离、无回执直达、受限前台能力裁剪、
//! 24 小时到期（短 TTL 覆盖）、重复答复冲突、Host 重启清空且保留已送达记录与接待会话、
//! 钉钉提醒与失败容错、主人主动联系已登记联系人，以及附件预览／下载与改写拦截。
#[path = "support/dingtalk.rs"]
mod dingtalk;
mod support;

use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{Json, Router, routing::post};
use dingtalk::{FakeDingTalk, SendFault, bot_message, file_body, text_body};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use support::{Client, FakeProvider, HostProcess};

const CLIENT_ID: &str = "ding-m3-app";
const SECRET: &str = "fixture-m3-secret";
const OWNER: &str = "064907000000000101";
const ZHANG: &str = "064907000000000102";
const WAIT: Duration = Duration::from_secs(30);

fn home(prefix: &str) -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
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
        .try_request(json!({
            "scope": "assistant_channel",
            "payload": {"type": command_type, "payload": payload}
        }))
        .unwrap_or_else(|(status, body)| panic!("{command_type} failed ({status}): {body}"))
        ["payload"]["payload"]
        .clone()
}

fn try_runtime(
    client: &mut Client,
    command_type: &str,
    payload: Value,
) -> Result<Value, (reqwest::StatusCode, Value)> {
    client.try_request(json!({
        "scope": "runtime",
        "payload": {"type": command_type, "payload": payload}
    }))
}

fn send_dingtalk_text(fake: &FakeDingTalk, staff: &str, nick: &str, msg_id: &str, content: &str) {
    let mut data = bot_message(CLIENT_ID, staff, msg_id, "text", text_body(content));
    data["senderNick"] = json!(nick);
    fake.push_bot_message(&data);
}

fn send_dingtalk_file(
    fake: &FakeDingTalk,
    staff: &str,
    nick: &str,
    msg_id: &str,
    file_name: &str,
    bytes: Vec<u8>,
) {
    let code = fake.register_download(bytes);
    let mut data = bot_message(
        CLIENT_ID,
        staff,
        msg_id,
        "file",
        file_body(&code, file_name),
    );
    data["senderNick"] = json!(nick);
    fake.push_bot_message(&data);
}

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

fn confirmations(client: &mut Client, assistant: &Value) -> Vec<Value> {
    client.runtime(
        "list_assistant_confirmations",
        json!({"assistant_id": assistant}),
    )["confirmations"]
        .as_array()
        .unwrap()
        .clone()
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

fn last_message(request: &Value) -> Value {
    request["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone()
}

/// 提取 OpenAI Chat Completions 消息的非转义正文，兼容字符串与分段数组两种编码。
fn message_text(message: &Value) -> String {
    match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

fn all_messages_text(request: &Value) -> String {
    request["messages"]
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .map(message_text)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// OpenAI `role="tool"` 消息只带 `tool_call_id`，从前序 assistant `tool_calls` 反查工具名。
fn last_tool_name(request: &Value) -> Option<String> {
    let messages = request["messages"].as_array()?;
    let last = messages.last()?;
    let call_id = last["tool_call_id"].as_str()?;
    for msg in messages.iter().rev().skip(1) {
        if let Some(calls) = msg["tool_calls"].as_array() {
            for call in calls {
                if call["id"].as_str() == Some(call_id) {
                    return call["function"]["name"].as_str().map(str::to_owned);
                }
            }
        }
    }
    None
}

fn connect_and_pair(
    client: &mut Client,
    fake: &FakeDingTalk,
    assistant: &Value,
    reception: Value,
) -> Value {
    channel(
        client,
        "connect",
        json!({
            "assistant_id": assistant,
            "credentials": {
                "platform": "dingtalk",
                "client_id": CLIENT_ID,
                "client_secret": SECRET
            }
        }),
    );
    fake.wait_connections(1, WAIT);
    let listed = channel(client, "list", json!({"assistant_id": assistant}));
    let channel_id = listed["channels"][0]["channel_id"].clone();
    let code = channel(client, "start_pairing", json!({"channel_id": channel_id}))["code"]
        .as_str()
        .unwrap()
        .to_owned();
    send_dingtalk_text(fake, OWNER, "陈主人", "pair-owner", &code);
    fake.wait_sent(1, WAIT);
    channel(
        client,
        "update_reception",
        json!({"channel_id": channel_id, "reception": reception}),
    );
    channel_id
}

fn scripted_provider(
    handler: impl Fn(usize, &Value) -> String + Send + Sync + 'static,
) -> (FakeProvider, Arc<Mutex<Vec<Value>>>) {
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let logged = requests.clone();
    let handler = Arc::new(handler);
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(request): Json<Value>| {
            let logged = logged.clone();
            let handler = handler.clone();
            async move {
                let n = {
                    let mut guard = logged.lock().unwrap();
                    guard.push(request.clone());
                    guard.len()
                };
                let body = handler(n, &request);
                ([("content-type", "text/event-stream")], body)
            }
        }),
    ));
    (provider, requests)
}

fn extract_contact_id(text: &str) -> Option<String> {
    let marker = "\"contact_id\":\"";
    let start = text.find(marker)? + marker.len();
    let rest = &text[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

fn extract_attachment_path(text: &str) -> Option<String> {
    if let Some(start) = text.find("<path>") {
        let rest = &text[start + "<path>".len()..];
        if let Some(end) = rest.find("</path>") {
            return Some(rest[..end].to_owned());
        }
    }
    for token in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '"' | '\'' | '(' | ')' | '[' | ']' | ',' | '`' | '：' | '<' | '>'
            )
    }) {
        if token.ends_with("quote.txt") && token.contains('/') {
            return Some(token.to_owned());
        }
    }
    None
}

fn find_blob_with_content(root: &Path, needle: &[u8]) -> Option<std::path::PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file()
                && let Ok(bytes) = std::fs::read(&path)
                && bytes == needle
            {
                return Some(path);
            }
        }
    }
    None
}

fn http_get(host: &HostProcess, path: &str) -> (reqwest::StatusCode, Vec<u8>) {
    let http = reqwest::blocking::Client::builder()
        .no_proxy()
        .default_headers(support::compatibility_headers())
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let response = http
        .get(format!("{}{path}", host.base_url()))
        .bearer_auth(host.access_token())
        .send()
        .expect("send HTTP GET");
    let status = response.status();
    let bytes = response.bytes().expect("read response bytes").to_vec();
    (status, bytes)
}

#[test]
fn gates_delegation_delivery_reminders_and_proactive_contact() {
    let (provider, requests) = scripted_provider(|n, request| {
        let tools = tool_names(request);
        // 切换为 reply_only 后接待会话不再装配 delegate_to_owner_assistant，按不含主控工具识别接待会话。
        let is_reception = !tools.iter().any(|t| t == "deliver_to_contact");
        let is_owner = tools.iter().any(|t| t == "deliver_to_contact");
        let last = last_message(request);
        let last_role = last["role"].as_str().unwrap_or("");
        let last_text = message_text(&last);
        let history_text = all_messages_text(request);

        if last_role == "tool" {
            let tool_name = last_tool_name(request).unwrap_or_default();
            if is_reception && tool_name == "delegate_to_owner_assistant" {
                assert!(
                    last_text.contains("pending_owner_confirmation"),
                    "Gate 1 on should return pending_owner_confirmation: {last_text}"
                );
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "publish_message",
                    json!({"parts": [{"type": "text", "text": "已转交，等待处理"}]}),
                );
            }
            if is_owner && tool_name == "list_assistant_contacts" {
                // B14：先试一个未登记的 contact_id，必须被拒绝。
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "deliver_to_contact",
                    json!({"contact_id": "contact_unregistered_999", "message": "无效通知"}),
                );
            }
            if is_owner && tool_name == "deliver_to_contact" && last_text.contains("rejected") {
                // 查前面工具结果中的已登记联系人 ID，改用真实 ID 主动联系。
                let cid =
                    extract_contact_id(&history_text).expect("registered contact_id in history");
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "deliver_to_contact",
                    json!({"contact_id": cid, "message": "明天上午十点开会"}),
                );
            }
            if is_owner
                && tool_name == "deliver_to_contact"
                && last_text.contains("pending_owner_confirmation")
                && history_text.contains("请主动通知张三")
            {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "publish_message",
                    json!({"parts": [{"type": "text", "text": "已提交通知，待你确认"}]}),
                );
            }
            return support::chat_text_response(&format!("done-{n}"), "NO_REPLY");
        }

        if is_reception {
            if last_text.contains("帮我查华东区报价") {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "delegate_to_owner_assistant",
                    json!({"message": "张三询问华东区报价"}),
                );
            }
            if last_text.contains("申请特批折扣") {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "delegate_to_owner_assistant",
                    json!({"message": "张三申请特批折扣"}),
                );
            }
            if last_text.contains("Result or notice from your own work outside this chat")
                && last_text.contains("华东区最终报价 9000 元")
            {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "publish_message",
                    json!({"parts": [{"type": "text", "text": "报价已确认：华东区最终报价 9000 元"}]}),
                );
            }
            if last_text.contains("包含运费吗") {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "publish_message",
                    json!({"parts": [{"type": "text", "text": "不含运费"}]}),
                );
            }
            if last_text.contains("Internal confirmation receipt")
                && last_text.contains("\"outcome\":\"rejected\"")
            {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "publish_message",
                    json!({"parts": [{"type": "text", "text": "抱歉，这件事暂时无法处理"}]}),
                );
            }
            if last_text.contains("Result or notice from your own work outside this chat")
                && last_text.contains("明天上午十点开会")
            {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "publish_message",
                    json!({"parts": [{"type": "text", "text": "通知：明天上午十点开会"}]}),
                );
            }
            return support::chat_text_response(&format!("rec-idle-{n}"), "NO_REPLY");
        }

        if is_owner {
            if last_text.contains("张三询问华东区报价") {
                let cid = extract_contact_id(&last_text).expect("delegation contact_id");
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "deliver_to_contact",
                    json!({"contact_id": cid, "message": "华东区含税报价 9800 元"}),
                );
            }
            if last_text.contains("Internal confirmation receipt")
                && last_text.contains("不要写含税细节")
            {
                let cid = extract_contact_id(&last_text).expect("receipt contact_id");
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "deliver_to_contact",
                    json!({"contact_id": cid, "message": "华东区不含税报价 9200 元"}),
                );
            }
            if last_text.contains("请主动通知张三") {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "list_assistant_contacts",
                    json!({}),
                );
            }
        }

        support::chat_text_response(&format!("idle-{n}"), "NO_REPLY")
    });

    let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER, ZHANG]);
    let home = home("v0350-contact-gates-");
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start_with_env(
        home.path(),
        &[("EZ_ASSISTANT_DINGTALK_BASE_URL", fake.base_url())],
    );
    let mut client = host.connect();
    client.runtime("reload_config", json!({}));

    let assistant = client.runtime(
        "create_assistant",
        json!({"name": "采购", "idempotency_key": "create-m3-gates"}),
    )["assistant_id"]
        .clone();
    connect_and_pair(
        &mut client,
        &fake,
        &assistant,
        json!({
            "enabled": true,
            "mode": "delegate",
            "confirm_delegation": true,
            "confirm_delivery": true
        }),
    );

    // 1. B4 + B8：联系人来信触发委托，进入关卡一待确认，并向主人钉钉发送一条提醒（不入内置 IM）。
    send_dingtalk_text(&fake, ZHANG, "张三", "z-1", "帮我查华东区报价");
    wait_until("Zhang receives forwarded notice", || {
        sent_to(&fake, ZHANG)
            .iter()
            .any(|text| text.contains("已转交，等待处理"))
            .then_some(())
    });
    let gate1 = wait_until("Gate 1 pending confirmation", || {
        let list = confirmations(&mut client, &assistant);
        (list.len() == 1).then(|| list[0].clone())
    });
    assert_eq!(gate1["kind"], "delegation");
    assert_eq!(gate1["contact_name"], "张三");
    wait_until("Owner DingTalk delegation reminder", || {
        sent_to(&fake, OWNER)
            .iter()
            .any(|text| text.contains("采购有 1 项待确认：张三的委托，请在桌面端处理。"))
            .then_some(())
    });
    // 提醒不入内置 IM。
    assert!(chat(&mut client, &assistant, None).is_empty());

    // 删除影响统计包含联系人数与待确认数。
    let impact = client.runtime(
        "prepare_delete_assistant",
        json!({"assistant_id": assistant}),
    )["impact"]
        .clone();
    assert_eq!(impact["contact_count"], 1);
    assert_eq!(impact["confirmation_count"], 1);

    // 2. B4：主人补充说明后同意委托；主控收到委托与补充说明，随后触发关卡二交付待确认。
    let resolved = client.runtime(
        "resolve_assistant_confirmation",
        json!({
            "confirmation_id": gate1["confirmation_id"],
            "action": {"type": "approve", "note": "优先处理，预算上限5000"}
        }),
    );
    assert_eq!(resolved["outcome"], "forwarded");

    let gate2_first = wait_until("Gate 2 first delivery confirmation", || {
        let list = confirmations(&mut client, &assistant);
        list.into_iter().find(|item| item["kind"] == "delivery")
    });
    assert_eq!(gate2_first["message"], "华东区含税报价 9800 元");
    // 核对主控收到委托时包含补充说明与来源边界标注。
    {
        let log = requests.lock().unwrap();
        let owner_req = log
            .iter()
            .find(|r| all_messages_text(r).contains("张三询问华东区报价"))
            .expect("owner controller saw delegation");
        let text = all_messages_text(owner_req);
        assert!(text.contains("优先处理，预算上限5000"));
        assert!(text.contains("Request from your chat with contact"));
    }
    wait_until("Owner DingTalk delivery reminder", || {
        sent_to(&fake, OWNER)
            .iter()
            .any(|text| text.contains("采购有 1 项待确认：发给张三的交付，请在桌面端处理。"))
            .then_some(())
    });

    // 3. B5：主人拒绝交付并附原因 → 主控收到原因后重新交付 → 主人修改文字后发送 → 接待转达并答复追问。
    let rejected = client.runtime(
        "resolve_assistant_confirmation",
        json!({
            "confirmation_id": gate2_first["confirmation_id"],
            "action": {"type": "reject", "reason": "不要写含税细节，改为不含税"}
        }),
    );
    assert_eq!(rejected["outcome"], "rejected");

    let gate2_second = wait_until("Gate 2 revised delivery confirmation", || {
        let list = confirmations(&mut client, &assistant);
        list.into_iter().find(|item| {
            item["kind"] == "delivery" && item["message"] == "华东区不含税报价 9200 元"
        })
    });
    let sent_edited = client.runtime(
        "resolve_assistant_confirmation",
        json!({
            "confirmation_id": gate2_second["confirmation_id"],
            "action": {"type": "send", "text": "华东区最终报价 9000 元"}
        }),
    );
    assert_eq!(sent_edited["outcome"], "forwarded");
    wait_until("Zhang receives edited delivery", || {
        sent_to(&fake, ZHANG)
            .iter()
            .any(|text| text.contains("华东区最终报价 9000 元"))
            .then_some(())
    });

    // 联系人追问，接待会话直接答复，不再触发新待确认。
    send_dingtalk_text(&fake, ZHANG, "张三", "z-followup", "包含运费吗？");
    wait_until("Zhang receives follow-up reply", || {
        sent_to(&fake, ZHANG)
            .iter()
            .any(|text| text == "不含运费")
            .then_some(())
    });
    assert!(confirmations(&mut client, &assistant).is_empty());

    // 4. B4：关卡一拒绝时，主人私密拒绝原因不泄露给接待会话；接待告诉联系人暂时无法处理。
    send_dingtalk_text(&fake, ZHANG, "张三", "z-reject", "申请特批折扣");
    let gate1_reject = wait_until("Gate 1 rejectable confirmation", || {
        let list = confirmations(&mut client, &assistant);
        list.into_iter().find(|item| item["kind"] == "delegation")
    });
    let rejected_del = client.runtime(
        "resolve_assistant_confirmation",
        json!({
            "confirmation_id": gate1_reject["confirmation_id"],
            "action": {"type": "reject", "reason": "机密：财务正在审计"}
        }),
    );
    assert_eq!(rejected_del["outcome"], "rejected");
    wait_until("Zhang receives polite refusal", || {
        sent_to(&fake, ZHANG)
            .iter()
            .any(|text| text.contains("抱歉，这件事暂时无法处理"))
            .then_some(())
    });
    {
        let log = requests.lock().unwrap();
        let leaked = log.iter().any(|r| {
            tool_names(r)
                .iter()
                .any(|t| t == "delegate_to_owner_assistant")
                && r["messages"].to_string().contains("机密：财务正在审计")
        });
        assert!(
            !leaked,
            "owner rejection reason must never reach reception session"
        );
    }

    // 5. B14：主人主控主动联系（查联系人、拒绝未登记账号、经关卡二确认后由接待转达）。
    client.runtime(
        "send_assistant_message",
        json!({
            "assistant_id": assistant,
            "parts": [{"type": "text", "text": "请主动通知张三明天十点开会"}],
            "idempotency_key": "owner-proactive-1"
        }),
    );
    let proactive_gate2 = wait_until("Gate 2 proactive delivery confirmation", || {
        let list = confirmations(&mut client, &assistant);
        list.into_iter()
            .find(|item| item["kind"] == "delivery" && item["message"] == "明天上午十点开会")
    });
    client.runtime(
        "resolve_assistant_confirmation",
        json!({
            "confirmation_id": proactive_gate2["confirmation_id"],
            "action": {"type": "send"}
        }),
    );
    wait_until("Zhang receives proactive notice", || {
        sent_to(&fake, ZHANG)
            .iter()
            .any(|text| text.contains("通知：明天上午十点开会"))
            .then_some(())
    });
}

#[test]
fn gates_off_direct_delivery_and_restricted_front_desk() {
    let (provider, requests) = scripted_provider(|n, request| {
        let tools = tool_names(request);
        // 切换为 reply_only 后接待会话不再装配 delegate_to_owner_assistant，按不含主控工具识别接待会话。
        let is_reception = !tools.iter().any(|t| t == "deliver_to_contact");
        let is_owner = tools.iter().any(|t| t == "deliver_to_contact");
        let last = last_message(request);
        let last_role = last["role"].as_str().unwrap_or("");
        let last_text = message_text(&last);

        if last_role == "tool" {
            let tool_name = last_tool_name(request).unwrap_or_default();
            if tool_name == "delegate_to_owner_assistant" || tool_name == "deliver_to_contact" {
                assert!(
                    last_text.contains("\"status\":\"sent\""),
                    "gates off must return sent directly: {last_text}"
                );
                assert!(
                    !last_text.contains("pending_owner_confirmation"),
                    "gates off must not pend: {last_text}"
                );
            }
            return support::chat_text_response(&format!("done-{n}"), "NO_REPLY");
        }
        if is_reception {
            if last_text.contains("整理下会议要点") {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "delegate_to_owner_assistant",
                    json!({"message": "请整理会议要点"}),
                );
            }
            if last_text.contains("Result or notice from your own work outside this chat")
                && last_text.contains("会议要点已整理")
            {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "publish_message",
                    json!({"parts": [{"type": "text", "text": "会议要点已整理"}]}),
                );
            }
        }
        if is_owner && last_text.contains("请整理会议要点") {
            let cid = extract_contact_id(&last_text).expect("delegation contact_id");
            return support::named_tool_response(
                &format!("r-{n}"),
                &format!("c-{n}"),
                "deliver_to_contact",
                json!({"contact_id": cid, "message": "会议要点已整理"}),
            );
        }
        support::chat_text_response(&format!("idle-{n}"), "NO_REPLY")
    });

    let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER, ZHANG]);
    let home = home("v0350-contact-direct-");
    support::write_config(home.path(), provider.endpoint(), "offline");
    let host = HostProcess::start_with_env(
        home.path(),
        &[("EZ_ASSISTANT_DINGTALK_BASE_URL", fake.base_url())],
    );
    let mut client = host.connect();
    client.runtime("reload_config", json!({}));

    // B10：受限前台（关闭两道关卡 + 助理开启禁止项）。
    let assistant = client.runtime(
        "create_assistant",
        json!({
            "name": "前台",
            "capabilities": {
                "deny_shell": true,
                "deny_file_access": true,
                "mcp_allowlist": [],
                "skill_allowlist": [],
                "plugin_allowlist": []
            },
            "idempotency_key": "create-front-desk"
        }),
    )["assistant_id"]
        .clone();
    connect_and_pair(
        &mut client,
        &fake,
        &assistant,
        json!({
            "enabled": true,
            "mode": "delegate",
            "confirm_delegation": false,
            "confirm_delivery": false
        }),
    );
    let owner_sent_after_pair = sent_to(&fake, OWNER).len();

    send_dingtalk_text(&fake, ZHANG, "张三", "z-direct", "整理下会议要点");
    wait_until("Zhang receives direct result", || {
        sent_to(&fake, ZHANG)
            .iter()
            .any(|text| text == "会议要点已整理")
            .then_some(())
    });
    std::thread::sleep(Duration::from_millis(300));

    // B6：无待确认、无钉钉提醒、无确认回执。
    assert!(confirmations(&mut client, &assistant).is_empty());
    assert_eq!(sent_to(&fake, OWNER).len(), owner_sent_after_pair);
    {
        let log = requests.lock().unwrap();
        assert!(
            !log.iter()
                .any(|r| all_messages_text(r).contains("Internal confirmation receipt")),
            "direct delegation/delivery must not produce confirmation receipts"
        );
        // B10：主控链路无 shell 与写文件工具。
        let owner_req = log
            .iter()
            .find(|r| all_messages_text(r).contains("请整理会议要点"))
            .expect("owner request present");
        let owner_tools = tool_names(owner_req);
        assert!(owner_tools.iter().any(|t| t == "deliver_to_contact"));
        assert!(!owner_tools.iter().any(|t| t == "shell"));
        assert!(!owner_tools.iter().any(|t| t == "write_file"));
        assert!(!owner_tools.iter().any(|t| t == "edit_file"));
        assert!(!owner_tools.iter().any(|t| t == "delete_file"));
    }
}

#[test]
fn expiry_duplicate_restart_reminder_fault_and_tampered_attachment() {
    let (provider, requests) = scripted_provider(|n, request| {
        let tools = tool_names(request);
        // 切换为 reply_only 后接待会话不再装配 delegate_to_owner_assistant，按不含主控工具识别接待会话。
        let is_reception = !tools.iter().any(|t| t == "deliver_to_contact");
        let last = last_message(request);
        let last_role = last["role"].as_str().unwrap_or("");
        let last_text = message_text(&last);

        if last_role == "tool" {
            return support::chat_text_response(&format!("done-{n}"), "NO_REPLY");
        }
        if is_reception {
            if last_text.contains("会超时的委托") {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "delegate_to_owner_assistant",
                    json!({"message": "超时测试委托"}),
                );
            }
            if last_text.contains("Internal confirmation receipt")
                && last_text.contains("\"outcome\":\"expired\"")
            {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "publish_message",
                    json!({"parts": [{"type": "text", "text": "申请已超时，暂时无法处理"}]}),
                );
            }
            if last_text.contains("quote.txt")
                && !last_text.contains("Internal confirmation receipt")
                && let Some(path) = extract_attachment_path(&last_text)
            {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "delegate_to_owner_assistant",
                    json!({"message": "请审阅附件报价", "files": [path]}),
                );
            }
            if last_text.contains("Internal confirmation receipt")
                && last_text.contains("\"outcome\":\"attachment_changed\"")
            {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "publish_message",
                    json!({"parts": [{"type": "text", "text": "附件已变更，请重新发送"}]}),
                );
            }
            if last_text.contains("重启前的委托") {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "delegate_to_owner_assistant",
                    json!({"message": "重启前挂起委托"}),
                );
            }
            if last_text.contains("重启后的来信") {
                return support::named_tool_response(
                    &format!("r-{n}"),
                    &format!("c-{n}"),
                    "publish_message",
                    json!({"parts": [{"type": "text", "text": "重启后仍由原接待会话回复"}]}),
                );
            }
        }
        support::chat_text_response(&format!("idle-{n}"), "NO_REPLY")
    });

    let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER, ZHANG]);
    let home = home("v0350-contact-b7-b16-");
    support::write_config(home.path(), provider.endpoint(), "offline");

    // 阶段 1：短 TTL 验证 B7 到期 + B8 提醒发送失败容错。
    let (assistant, channel_id) = {
        let host = HostProcess::start_with_env(
            home.path(),
            &[
                ("EZ_ASSISTANT_DINGTALK_BASE_URL", fake.base_url()),
                ("EZ_ASSISTANT_CONTACT_CONFIRMATION_TTL_MS", "1500"),
            ],
        );
        let mut client = host.connect();
        client.runtime("reload_config", json!({}));
        let assistant = client.runtime(
            "create_assistant",
            json!({"name": "审批助理", "idempotency_key": "create-b7-b16"}),
        )["assistant_id"]
            .clone();
        let channel_id = connect_and_pair(
            &mut client,
            &fake,
            &assistant,
            json!({
                "enabled": true,
                "mode": "delegate",
                "confirm_delegation": true,
                "confirm_delivery": true
            }),
        );

        // B8：注入钉钉发送失败，待确认事项仍正常登记。
        fake.inject_send_fault(SendFault::ServerError);
        send_dingtalk_text(&fake, ZHANG, "张三", "z-exp", "会超时的委托");
        let pending = wait_until("pending confirmation despite reminder fault", || {
            let list = confirmations(&mut client, &assistant);
            (list.len() == 1).then(|| list[0].clone())
        });

        // B7：等待 1.5s 到期后自动发送 expired 回执并清空列表；对已到期项答复返回冲突。
        wait_until("Zhang receives expired notice", || {
            sent_to(&fake, ZHANG)
                .iter()
                .any(|text| text.contains("申请已超时"))
                .then_some(())
        });
        assert!(confirmations(&mut client, &assistant).is_empty());
        let expired_resolve = try_runtime(
            &mut client,
            "resolve_assistant_confirmation",
            json!({
                "confirmation_id": pending["confirmation_id"],
                "action": {"type": "approve"}
            }),
        );
        assert_eq!(
            expired_resolve.expect_err("expired item must fail").0,
            reqwest::StatusCode::CONFLICT
        );
        (assistant, channel_id)
    };

    // 阶段 2：正常 24h TTL 重启 Host，验证 B16（附件预览／下载、改设置不失效、改写拦截、重复答复冲突）。
    {
        fake.drop_all_connections();
        let host = HostProcess::start_with_env(
            home.path(),
            &[("EZ_ASSISTANT_DINGTALK_BASE_URL", fake.base_url())],
        );
        fake.wait_connections(1, WAIT);
        let mut client = host.connect();
        let asst_str = assistant.as_str().unwrap();

        let original_bytes = b"original-quote-v1".to_vec();
        send_dingtalk_file(
            &fake,
            ZHANG,
            "张三",
            "z-file-1",
            "quote.txt",
            original_bytes.clone(),
        );
        let pending_file = wait_until("pending delegation with attachment", || {
            let list = confirmations(&mut client, &assistant);
            list.into_iter().find(|item| {
                item["files"]
                    .as_array()
                    .is_some_and(|files| !files.is_empty())
            })
        });
        let cid = pending_file["confirmation_id"].as_str().unwrap();
        assert_eq!(pending_file["files"][0]["original_name"], "quote.txt");
        assert_eq!(
            pending_file["files"][0]["size_bytes"],
            original_bytes.len() as u64
        );

        // 未篡改时预览与下载 HTTP 路由均返回 200 及原始字节。
        let preview_path = format!("/assistants/{asst_str}/confirmations/{cid}/files/0/preview");
        let download_path = format!("/assistants/{asst_str}/confirmations/{cid}/files/0/download");
        let (status, body) = http_get(&host, &preview_path);
        assert_eq!(status, reqwest::StatusCode::OK);
        assert_eq!(body, original_bytes);
        let (status, body) = http_get(&host, &download_path);
        assert_eq!(status, reqwest::StatusCode::OK);
        assert_eq!(body, original_bytes);

        // B16：修改接待设置后，在途待确认事项照旧保留并可答复。
        channel(
            &mut client,
            "update_reception",
            json!({
                "channel_id": channel_id,
                "reception": {
                    "enabled": false,
                    "mode": "reply_only",
                    "confirm_delegation": false,
                    "confirm_delivery": false
                }
            }),
        );
        assert_eq!(confirmations(&mut client, &assistant).len(), 1);

        // B16：改写磁盘上的待确认附件，预览与下载被拒绝，放行返回 attachment_changed 且不送达主控。
        let blob_path =
            find_blob_with_content(&home.path().join("users/_personal/data"), &original_bytes)
                .expect("locate confirmation attachment blob on disk");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&blob_path).unwrap().permissions();
            perms.set_mode(0o600);
            std::fs::set_permissions(&blob_path, perms)
                .expect("make blob writable for tamper test");
        }
        #[cfg(not(unix))]
        {
            let mut perms = std::fs::metadata(&blob_path).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            std::fs::set_permissions(&blob_path, perms)
                .expect("make blob writable for tamper test");
        }
        std::fs::write(&blob_path, b"TAMPERED-quote-v2").expect("tamper blob");

        let (tampered_preview, _) = http_get(&host, &preview_path);
        assert!(tampered_preview.is_client_error() || tampered_preview.is_server_error());
        let (tampered_download, _) = http_get(&host, &download_path);
        assert!(tampered_download.is_client_error() || tampered_download.is_server_error());

        let result = client.runtime(
            "resolve_assistant_confirmation",
            json!({
                "confirmation_id": cid,
                "action": {"type": "approve"}
            }),
        );
        assert_eq!(result["outcome"], "attachment_changed");
        // 重复答复同一项返回 409 Conflict。
        let dup = try_runtime(
            &mut client,
            "resolve_assistant_confirmation",
            json!({
                "confirmation_id": cid,
                "action": {"type": "approve"}
            }),
        );
        assert_eq!(
            dup.expect_err("duplicate resolve must fail").0,
            reqwest::StatusCode::CONFLICT
        );
        // 接待会话收到 attachment_changed 回执，主人主控绝不能收到篡改后的委托。
        wait_until("Zhang receives attachment_changed notice", || {
            sent_to(&fake, ZHANG)
                .iter()
                .any(|text| text.contains("附件已变更"))
                .then_some(())
        });
        {
            let log = requests.lock().unwrap();
            let owner_saw_tampered = log.iter().any(|r| {
                tool_names(r).iter().any(|t| t == "deliver_to_contact")
                    && r["messages"].to_string().contains("请审阅附件报价")
            });
            assert!(
                !owner_saw_tampered,
                "tampered delegation must never reach owner controller"
            );
        }

        // 重新开启转交主控并挂起一项待确认，随后重启 Host 验证 B7 清空且不重复建接待会话。
        channel(
            &mut client,
            "update_reception",
            json!({
                "channel_id": channel_id,
                "reception": {
                    "enabled": true,
                    "mode": "delegate",
                    "confirm_delegation": true,
                    "confirm_delivery": true
                }
            }),
        );
        send_dingtalk_text(&fake, ZHANG, "张三", "z-before-restart", "重启前的委托");
        wait_until("pending confirmation before restart", || {
            (!confirmations(&mut client, &assistant).is_empty()).then_some(())
        });
    }

    // 阶段 3：重启 Host 后待确认清空、不补回执，且原联系人继续复用同一个接待会话。
    {
        let receipts_before_restart = requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| all_messages_text(r).contains("Internal confirmation receipt"))
            .count();

        fake.drop_all_connections();
        let host = HostProcess::start_with_env(
            home.path(),
            &[("EZ_ASSISTANT_DINGTALK_BASE_URL", fake.base_url())],
        );
        fake.wait_connections(1, WAIT);
        let mut client = host.connect();
        assert!(
            confirmations(&mut client, &assistant).is_empty(),
            "pending confirmations must be cleared on Host restart"
        );
        assert_eq!(contacts(&mut client, &assistant).len(), 1);
        std::thread::sleep(Duration::from_millis(300));
        let receipts_after_restart = requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| all_messages_text(r).contains("Internal confirmation receipt"))
            .count();
        assert_eq!(
            receipts_before_restart, receipts_after_restart,
            "Host restart must not send receipts for cleared confirmations"
        );

        send_dingtalk_text(&fake, ZHANG, "张三", "z-after-restart", "重启后的来信");
        wait_until("Zhang receives reply after restart", || {
            sent_to(&fake, ZHANG)
                .iter()
                .any(|text| text == "重启后仍由原接待会话回复")
                .then_some(())
        });

        let db = Connection::open_with_flags(
            home.path().join("users/_personal/data/runtime.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let reception_count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sessions WHERE assistant_id=?1 AND role='controller' AND contact_id IS NOT NULL",
                [assistant.as_str().unwrap()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            reception_count, 1,
            "contact must reuse the same reception session across Host restarts"
        );
    }
}

/// B11：排队中的委托在 Host 强杀后只执行一次、已送达的交付不重复；断开重连后联系人沿用原接待会话；
/// 删除助理清理联系人、接待会话及其工作会话、往来记录、附件与待确认，不影响其他助理。
#[test]
fn restart_reconnect_and_deletion_keep_or_clear_contact_data() {
    let owner_busy = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post({
            let (owner_busy, requests) = (owner_busy.clone(), requests.clone());
            move |Json(request): Json<Value>| {
                let (owner_busy, requests) = (owner_busy.clone(), requests.clone());
                async move {
                    let n = {
                        let mut log = requests.lock().unwrap();
                        log.push(request.clone());
                        log.len()
                    };
                    let is_owner = tool_names(&request)
                        .iter()
                        .any(|t| t == "deliver_to_contact");
                    let text = message_text(&last_message(&request));
                    let tool = last_tool_name(&request);
                    let call = |name: &str, args: Value| {
                        support::named_tool_response(
                            &format!("r-{n}"),
                            &format!("c-{n}"),
                            name,
                            args,
                        )
                    };
                    let say = |t: &str| {
                        call(
                            "publish_message",
                            json!({"parts": [{"type": "text", "text": t}]}),
                        )
                    };
                    let body = if is_owner && tool.is_none() && text.contains("主人的长任务")
                    {
                        // 主控停在这一步，直到 Host 被强杀。
                        while owner_busy.load(std::sync::atomic::Ordering::SeqCst) {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                        support::chat_text_response(&format!("long-{n}"), "NO_REPLY")
                    } else if is_owner && tool.is_none() && text.contains("委托") {
                        let contact = extract_contact_id(&text).expect("contact id");
                        let reply = if text.contains("委托甲") {
                            "交付甲"
                        } else {
                            "交付乙"
                        };
                        call(
                            "deliver_to_contact",
                            json!({"contact_id": contact, "message": reply}),
                        )
                    } else if tool.as_deref() == Some("create_work_session") {
                        say("已建工作会话")
                    } else if tool.is_some() || is_owner {
                        support::chat_text_response(&format!("end-{n}"), "NO_REPLY")
                    } else if text.contains("交付甲") {
                        say("甲办好了")
                    } else if text.contains("交付乙") {
                        say("乙办好了")
                    } else if text.contains("请建工作会话") {
                        call("create_work_session", json!({"title": "张三的事"}))
                    } else if let Some(item) = ["甲", "乙", "丙"]
                        .into_iter()
                        .find(|i| text.contains(&format!("请办{i}")))
                    {
                        call(
                            "delegate_to_owner_assistant",
                            json!({"message": format!("委托{item}")}),
                        )
                    } else if text.contains("重连后的问候") {
                        say("重连后收到")
                    } else {
                        support::chat_text_response(&format!("idle-{n}"), "NO_REPLY")
                    };
                    ([("content-type", "text/event-stream")], body)
                }
            }
        }),
    ));

    let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER, ZHANG]);
    let home = home("v0350-contact-lifecycle-");
    support::write_config(home.path(), provider.endpoint(), "offline");
    let start = || {
        HostProcess::start_with_env(
            home.path(),
            &[("EZ_ASSISTANT_DINGTALK_BASE_URL", fake.base_url())],
        )
    };
    let replies = |text: &str| sent_to(&fake, ZHANG).iter().filter(|t| *t == text).count();
    let reception = |mode: &str, confirm: bool| json!({"enabled": true, "mode": mode, "confirm_delegation": confirm, "confirm_delivery": confirm});
    let host = start();
    let mut client = host.connect();
    client.runtime("reload_config", json!({}));
    client.runtime(
        "create_assistant",
        json!({"name": "旁观助理", "idempotency_key": "bystander"}),
    );
    let assistant = client.runtime(
        "create_assistant",
        json!({"name": "采购", "idempotency_key": "lifecycle"}),
    )["assistant_id"]
        .clone();
    let channel_id = connect_and_pair(
        &mut client,
        &fake,
        &assistant,
        reception("self_service", false),
    );
    send_dingtalk_text(&fake, ZHANG, "张三", "l-work", "请建工作会话");
    wait_until("work session created", || {
        (replies("已建工作会话") == 1).then_some(())
    });
    let secret_file = b"contact-attachment-to-be-removed".to_vec();
    send_dingtalk_file(
        &fake,
        ZHANG,
        "张三",
        "l-file",
        "quote.txt",
        secret_file.clone(),
    );
    wait_until("contact attachment stored", || {
        find_blob_with_content(home.path(), &secret_file)
    });

    channel(
        &mut client,
        "update_reception",
        json!({"channel_id": channel_id, "reception": reception("delegate", false)}),
    );
    send_dingtalk_text(&fake, ZHANG, "张三", "l-a", "请办甲");
    wait_until("first delivery", || {
        (replies("甲办好了") == 1).then_some(())
    });

    // 主控忙碌时委托已送达并排队，随后强杀 Host。
    owner_busy.store(true, std::sync::atomic::Ordering::SeqCst);
    client.runtime(
        "send_assistant_message",
        json!({"assistant_id": assistant, "idempotency_key": "long",
            "parts": [{"type": "text", "text": "主人的长任务"}]}),
    );
    let seen = |marker: &str| {
        requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| message_text(&last_message(r)).contains(marker))
    };
    wait_until("owner controller busy", || {
        seen("主人的长任务").then_some(())
    });
    send_dingtalk_text(&fake, ZHANG, "张三", "l-b", "请办乙");
    wait_until("delegation accepted", || {
        requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| {
                last_tool_name(r).as_deref() == Some("delegate_to_owner_assistant")
                    && all_messages_text(r).contains("请办乙")
            })
            .then_some(())
    });
    assert_eq!(replies("乙办好了"), 0);
    drop(client);
    host.kill();
    fake.drop_all_connections();
    owner_busy.store(false, std::sync::atomic::Ordering::SeqCst);

    let host = start();
    fake.wait_connections(1, WAIT);
    let mut client = host.connect();
    wait_until("queued delegation handled after restart", || {
        (replies("乙办好了") == 1).then_some(())
    });
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!((replies("甲办好了"), replies("乙办好了")), (1, 1));

    // 断开保留联系人，重新连接后沿用同一联系人与接待会话。
    let before = contacts(&mut client, &assistant);
    channel(&mut client, "disconnect", json!({"channel_id": channel_id}));
    wait_until("platform disconnected", || {
        (fake.connection_count() == 0).then_some(())
    });
    assert_eq!(contacts(&mut client, &assistant).len(), 1);
    channel(&mut client, "reconnect", json!({"channel_id": channel_id}));
    fake.wait_connections(1, WAIT);
    send_dingtalk_text(&fake, ZHANG, "张三", "l-re", "重连后的问候");
    wait_until("reply after reconnect", || {
        (replies("重连后收到") == 1).then_some(())
    });
    assert_eq!(
        contacts(&mut client, &assistant)[0]["contact_id"],
        before[0]["contact_id"]
    );

    let db = Connection::open_with_flags(
        home.path().join("users/_personal/data/runtime.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let count = |sql: &str| -> i64 { db.query_row(sql, [], |row| row.get(0)).unwrap() };
    let owned = "SELECT COUNT(*) FROM sessions WHERE contact_id IS NOT NULL";
    assert_eq!(
        count(owned),
        2,
        "one reception session and one work session"
    );

    // 留下一项待确认后删除助理。
    channel(
        &mut client,
        "update_reception",
        json!({"channel_id": channel_id, "reception": reception("delegate", true)}),
    );
    send_dingtalk_text(&fake, ZHANG, "张三", "l-c", "请办丙");
    let pending = wait_until("pending confirmation", || {
        confirmations(&mut client, &assistant).into_iter().next()
    });
    let prepared = client.runtime(
        "prepare_delete_assistant",
        json!({"assistant_id": assistant}),
    );
    client.runtime(
        "delete_assistant",
        json!({"assistant_id": assistant, "confirmation_token": prepared["confirmation_token"]}),
    );
    wait_until("assistant removed", || {
        (count("SELECT COUNT(*) FROM assistants") == 1).then_some(())
    });
    for table in [
        "assistant_contacts",
        "assistant_channels",
        "assistant_chat_messages",
        "assistant_chat_deliveries",
        "assistant_chat_files",
    ] {
        assert_eq!(
            count(&format!("SELECT COUNT(*) FROM {table}")),
            0,
            "{table}"
        );
    }
    assert_eq!(count(owned), 0);
    assert_eq!(count("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
    wait_until("contact attachment removed", || {
        find_blob_with_content(home.path(), &secret_file)
            .is_none()
            .then_some(())
    });
    wait_until("platform connection closed", || {
        (fake.connection_count() == 0).then_some(())
    });
    assert!(
        try_runtime(
            &mut client,
            "resolve_assistant_confirmation",
            json!({"confirmation_id": pending["confirmation_id"], "action": {"type": "approve"}}),
        )
        .is_err()
    );
}
