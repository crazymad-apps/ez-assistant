//! v0.35.0 F02 M4：自行办理（B12、B13）。
//!
//! 使用正式 Runtime Host 进程 + 本地假钉钉服务 + 可编排的假模型，在 `.runtime-test/` 隔离目录中验证：
//! - B12：自行办理按“助理 ∩ 接待权限”计算有效能力（Shell、文件、独立 Skill 等），未列出工具、
//!   委托主控、助理间通信、定时计划、MCP 管理、提问与主人全局记忆工具全部缺席；助理收紧能力与
//!   切换接待方式在下一轮立刻生效。
//! - B13：自行办理接待会话创建与管理归属本联系人的工作会话（忽略主人工作区参数，只用私有目录）；
//!   工作会话沿用同一有效能力、发问由本联系人接待会话答复、结算报告与交付文件回传本联系人并经
//!   `publish_message` 送达；主人主控与其他联系人互不可见且不能操作对方工作会话；工作会话 100
//!   配额按 `(assistant_id, contact_id)` 独立计算；Host 重启只向存在未结束工作会话的主控（含接待会话）
//!   发送重启内插。
#[path = "support/dingtalk.rs"]
mod dingtalk;
mod support;

use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{Json, Router, routing::post};
use dingtalk::{FakeDingTalk, bot_message, text_body};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use support::{Client, FakeProvider, HostProcess};

const CLIENT_ID: &str = "ding-m4-app";
const SECRET: &str = "fixture-m4-secret";
const OWNER: &str = "064907000000000201";
const ZHANG: &str = "064907000000000202";
const LI: &str = "064907000000000203";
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

fn home_sibling(prefix: &str) -> tempfile::TempDir {
    home(prefix)
}

fn db_path(home: &Path) -> std::path::PathBuf {
    home.join("users/_personal/data/runtime.sqlite3")
}

fn read_db(home: &Path) -> Connection {
    Connection::open_with_flags(db_path(home), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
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

fn send_dingtalk_text(fake: &FakeDingTalk, staff: &str, nick: &str, msg_id: &str, content: &str) {
    let mut data = bot_message(CLIENT_ID, staff, msg_id, "text", text_body(content));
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

fn contacts(client: &mut Client, assistant: &Value) -> Vec<Value> {
    client.runtime(
        "list_assistant_contacts",
        json!({"assistant_id": assistant}),
    )["contacts"]
        .as_array()
        .unwrap()
        .clone()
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

fn last_message(request: &Value) -> Value {
    request["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone()
}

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

#[test]
fn self_service_effective_capabilities_intersection_and_mode_switch() {
    #[derive(Default)]
    struct State {
        requests: Vec<Value>,
        skill_results: Vec<(String, String)>,
    }
    let state = Arc::new(Mutex::new(State::default()));
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post({
            let state = state.clone();
            move |Json(request): Json<Value>| {
                let state = state.clone();
                async move {
                    let mut guard = state.lock().unwrap();
                    let seq = guard.requests.len();
                    guard.requests.push(request.clone());
                    let last = last_message(&request);
                    let last_text = message_text(&last);
                    let last_tool = last_tool_name(&request);
                    let messages = request["messages"].as_array().unwrap();
                    // `load_skill` 成功时，Runtime 会在 tool 结果之后紧跟一条注入的 Skill 说明书 user 消息。
                    let just_loaded_skill = if last_tool.as_deref() == Some("load_skill") {
                        Some(last_text.clone())
                    } else if last["role"] == "user" && messages.len() >= 2 {
                        let prev = &messages[messages.len() - 2];
                        prev["tool_call_id"]
                            .as_str()
                            .filter(|call_id| {
                                messages.iter().any(|m| {
                                    m["tool_calls"].as_array().is_some_and(|calls| {
                                        calls.iter().any(|c| {
                                            c["id"].as_str() == Some(*call_id)
                                                && c["function"]["name"].as_str()
                                                    == Some("load_skill")
                                        })
                                    })
                                })
                            })
                            .map(|_| message_text(prev))
                    } else {
                        None
                    };
                    let body = if let Some(skill_tool_result) = just_loaded_skill {
                        let all = all_messages_text(&request);
                        let tag = if all.contains("SKILL-ALLOWED") {
                            "SKILL-ALLOWED"
                        } else {
                            "SKILL-DENIED"
                        };
                        guard.skill_results.push((tag.into(), skill_tool_result));
                        support::named_tool_response(
                            &format!("pub-after-skill-{seq}"),
                            &format!("call-pub-{seq}"),
                            "publish_message",
                            json!({"parts": [{"type": "text", "text": format!("skill-checked-{tag}")}]}),
                        )
                    } else if last_tool.as_deref() == Some("publish_message") {
                        support::chat_text_response(&format!("done-{seq}"), "NO_REPLY")
                    } else if last_text.contains("SKILL-DENIED") || last_text.contains("SKILL-ALLOWED")
                    {
                        support::named_tool_response(
                            &format!("load-skill-{seq}"),
                            &format!("call-skill-{seq}"),
                            "load_skill",
                            json!({"name": "skill-creator"}),
                        )
                    } else {
                        support::named_tool_response(
                            &format!("pub-{seq}"),
                            &format!("call-pub-{seq}"),
                            "publish_message",
                            json!({"parts": [{"type": "text", "text": format!("reply-{seq}")}]}),
                        )
                    };
                    ([("content-type", "text/event-stream")], body)
                }
            }
        }),
    ));

    let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER, ZHANG]);
    let home = home("v0350-m4-b12-");
    support::write_config(home.path(), provider.endpoint(), "fixture-key");
    let host = HostProcess::start_with_env(
        home.path(),
        &[("EZ_ASSISTANT_DINGTALK_BASE_URL", fake.base_url())],
    );
    let mut client = host.connect();
    client.runtime("reload_config", json!({}));

    let assistant = client.runtime(
        "create_assistant",
        json!({
            "name": "B12助理",
            "idempotency_key": "m4-b12-asst",
            "capabilities": {
                "deny_shell": false,
                "deny_file_access": false,
                "mcp_allowlist": [],
                "skill_allowlist": ["skill-creator"],
                "plugin_allowlist": []
            }
        }),
    )["assistant_id"]
        .clone();

    // 1. 自行办理：助理允许 Shell/文件/skill-creator，接待禁止 Shell、允许文件、不放行 skill-creator。
    let channel_id = connect_and_pair(
        &mut client,
        &fake,
        &assistant,
        json!({
            "enabled": true,
            "mode": "self_service",
            "confirm_delegation": true,
            "confirm_delivery": true,
            "permissions": {
                "deny_shell": true,
                "deny_file_access": false,
                "mcp_allowlist": [],
                "skill_allowlist": [],
                "plugin_allowlist": []
            }
        }),
    );

    send_dingtalk_text(&fake, ZHANG, "张三", "b12-m1", "检查交集 SKILL-DENIED");
    wait_until("reply for SKILL-DENIED", || {
        sent_to(&fake, ZHANG)
            .into_iter()
            .find(|text| text.contains("skill-checked-SKILL-DENIED"))
    });
    let (m1_tools, denied_result) = {
        let guard = state.lock().unwrap();
        let req = guard
            .requests
            .iter()
            .find(|r| message_text(&last_message(r)).contains("SKILL-DENIED"))
            .unwrap();
        let res = guard
            .skill_results
            .iter()
            .find(|(tag, _)| tag == "SKILL-DENIED")
            .unwrap()
            .1
            .clone();
        (tool_names(req), res)
    };
    assert!(m1_tools.iter().any(|t| t == "write_file"));
    assert!(m1_tools.iter().any(|t| t == "create_work_session"));
    // 分身随时会被新消息打断，不在本轮内委派子任务（v0.37.1 F02）。
    assert!(!m1_tools.iter().any(|t| t == "delegate_task"));
    assert!(m1_tools.iter().any(|t| t == "publish_message"));
    // v0.37.2 F01：自行办理的分身维护分身记忆，并可申请修改助理记忆。
    for expected in [
        "list_pinned_memories",
        "pin_memory",
        "update_pinned_memory",
        "unpin_memory",
        "request_assistant_memory_change",
    ] {
        assert!(
            m1_tools.iter().any(|t| t == expected),
            "{expected} missing in self_service: {m1_tools:?}"
        );
    }
    for forbidden in [
        "shell",
        "delegate_to_owner_assistant",
        "deliver_to_contact",
        "list_assistant_contacts",
        "list_assistants",
        "send_to_assistant",
        "manage_schedules",
        "get_mcp_configuration",
        "configure_mcp",
        "refresh_mcp",
        "ask_user",
        "speak",
        "recall_memory",
        "submit_feedback",
    ] {
        assert!(
            !m1_tools.iter().any(|t| t == forbidden),
            "forbidden tool {forbidden} must not appear in self_service: {m1_tools:?}"
        );
    }
    assert!(
        denied_result.contains("\"status\":\"not_found\"") || denied_result.contains("not_found"),
        "skill outside intersection must fail to load: {denied_result}"
    );

    // 2. 接待权限放行 skill-creator（与助理交集非空）→ 下一轮加载成功。
    channel(
        &mut client,
        "update_reception",
        json!({
            "channel_id": channel_id,
            "reception": {
                "enabled": true,
                "mode": "self_service",
                "confirm_delegation": true,
                "confirm_delivery": true,
                "permissions": {
                    "deny_shell": true,
                    "deny_file_access": false,
                    "mcp_allowlist": [],
                    "skill_allowlist": ["skill-creator"],
                    "plugin_allowlist": []
                }
            }
        }),
    );
    send_dingtalk_text(&fake, ZHANG, "张三", "b12-m2", "再次检查 SKILL-ALLOWED");
    wait_until("reply for SKILL-ALLOWED", || {
        sent_to(&fake, ZHANG)
            .into_iter()
            .find(|text| text.contains("skill-checked-SKILL-ALLOWED"))
    });
    let allowed_result = state
        .lock()
        .unwrap()
        .skill_results
        .iter()
        .find(|(tag, _)| tag == "SKILL-ALLOWED")
        .unwrap()
        .1
        .clone();
    assert!(
        allowed_result.contains("skill-creator") && !allowed_result.contains("not_found"),
        "skill inside intersection must load cleanly: {allowed_result}"
    );

    // 3. 助理自身收紧 deny_file_access=true（接待仍为 false）→ 下一轮立刻生效，write_file 消失。
    client.runtime(
        "update_assistant",
        json!({
            "assistant_id": assistant,
            "capabilities": {
                "deny_shell": false,
                "deny_file_access": true,
                "mcp_allowlist": [],
                "skill_allowlist": ["skill-creator"],
                "plugin_allowlist": []
            }
        }),
    );
    send_dingtalk_text(&fake, ZHANG, "张三", "b12-m3", "收紧后测试 TIGHTENED-RUN");
    wait_until("tightened run observed", || {
        state
            .lock()
            .unwrap()
            .requests
            .iter()
            .find(|r| message_text(&last_message(r)).contains("TIGHTENED-RUN"))
            .map(tool_names)
    });
    let tightened_tools = {
        let guard = state.lock().unwrap();
        let req = guard
            .requests
            .iter()
            .find(|r| message_text(&last_message(r)).contains("TIGHTENED-RUN"))
            .unwrap();
        tool_names(req)
    };
    assert!(!tightened_tools.iter().any(|t| t == "write_file"));
    assert!(!tightened_tools.iter().any(|t| t == "list_directory"));
    assert!(tightened_tools.iter().any(|t| t == "read_file"));

    // 4. 切换接待方式为转交主控 → 下轮只剩 delegate 白名单。
    channel(
        &mut client,
        "update_reception",
        json!({
            "channel_id": channel_id,
            "reception": {
                "enabled": true,
                "mode": "delegate",
                "confirm_delegation": true,
                "confirm_delivery": true,
                "permissions": {
                    "deny_shell": false,
                    "deny_file_access": false,
                    "mcp_allowlist": [],
                    "skill_allowlist": ["skill-creator"],
                    "plugin_allowlist": []
                }
            }
        }),
    );
    send_dingtalk_text(&fake, ZHANG, "张三", "b12-m4", "切转交 MODE-DELEGATE");
    let delegate_tools = wait_until("delegate mode observed", || {
        state
            .lock()
            .unwrap()
            .requests
            .iter()
            .find(|r| message_text(&last_message(r)).contains("MODE-DELEGATE"))
            .map(tool_names)
    });
    assert_eq!(
        delegate_tools,
        vec![
            "answer_work_session_question".to_owned(),
            "archive_work_session".to_owned(),
            "continue_in_chat".to_owned(),
            "create_work_session".to_owned(),
            "delegate_to_owner_assistant".to_owned(),
            "list_matters".to_owned(),
            "list_pinned_memories".to_owned(),
            "list_work_sessions".to_owned(),
            "manage_contact_schedules".to_owned(),
            "manage_subscriptions".to_owned(),
            "pin_memory".to_owned(),
            "publish_message".to_owned(),
            "read_file".to_owned(),
            "record_matter".to_owned(),
            "request_assistant_memory_change".to_owned(),
            "send_to_work_session".to_owned(),
            "unpin_memory".to_owned(),
            "update_pinned_memory".to_owned(),
        ]
    );

    // 5. 再切换为仅答复 → 下轮只剩 reply_only 白名单。
    channel(
        &mut client,
        "update_reception",
        json!({
            "channel_id": channel_id,
            "reception": {
                "enabled": true,
                "mode": "reply_only",
                "confirm_delegation": true,
                "confirm_delivery": true,
                "permissions": {
                    "deny_shell": false,
                    "deny_file_access": false,
                    "mcp_allowlist": [],
                    "skill_allowlist": [],
                    "plugin_allowlist": []
                }
            }
        }),
    );
    send_dingtalk_text(&fake, ZHANG, "张三", "b12-m5", "切仅答复 MODE-REPLY");
    let reply_tools = wait_until("reply_only mode observed", || {
        state
            .lock()
            .unwrap()
            .requests
            .iter()
            .find(|r| message_text(&last_message(r)).contains("MODE-REPLY"))
            .map(tool_names)
    });
    assert_eq!(
        reply_tools,
        vec![
            "continue_in_chat".to_owned(),
            "list_matters".to_owned(),
            "publish_message".to_owned(),
            "read_file".to_owned(),
            "record_matter".to_owned(),
        ]
    );

    drop(client);
    host.kill();
}

#[test]
fn self_service_work_session_lifecycle_isolation_quota_and_restart() {
    /// 工作会话交付结果与文件。
    fn report(seq: usize, message: &str, files: &[&str]) -> String {
        support::named_tool_response(
            &format!("report-{seq}"),
            &format!("tc-report-{seq}"),
            "report_to_controller",
            json!({"message": message, "files": files}),
        )
    }

    fn finish_goal(seq: usize) -> String {
        support::named_tool_response(
            &format!("w-goal-{seq}"),
            &format!("tc-goal-{seq}"),
            "update_goal",
            json!({"status": "complete", "summary": "done"}),
        )
    }

    #[derive(Default)]
    struct State {
        owner_workspace_id: String,
        zhang_work_id: Option<String>,
        work_tools: Vec<String>,
        owner_list_result: Option<String>,
        owner_cross_archive_result: Option<String>,
        owner_own_work_reported: bool,
        li_list_result: Option<String>,
        li_cross_archive_result: Option<String>,
        zhang_quota_result: Option<String>,
        li_after_quota_result: Option<String>,
        owner_after_quota_result: Option<String>,
        restart_callers: Vec<String>,
        restart_list_result: Option<String>,
    }
    let state = Arc::new(Mutex::new(State::default()));
    let seq_counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let provider = FakeProvider::with_router(Router::new().route(
        "/v1/chat/completions",
        post({
            let state = state.clone();
            let seq_counter = seq_counter.clone();
            move |Json(request): Json<Value>| {
                let state = state.clone();
                let seq = seq_counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                async move {
                    let tools = tool_names(&request);
                    let system = message_text(&request["messages"][0]);
                    let all = all_messages_text(&request);
                    let last = last_message(&request);
                    let last_text = message_text(&last);
                    let last_tool = last_tool_name(&request);
                    let is_work = tools.iter().any(|t| t == "ask_user")
                        && !tools.iter().any(|t| t == "publish_message");
                    let is_zhang = system.contains("\"张三\"");
                    let is_li = system.contains("\"李四\"");
                    let is_owner = !is_work && !is_zhang && !is_li;

                    let mut guard = state.lock().unwrap();
                    let body = if is_work {
                        // 工作会话逻辑（张三的 zhang-draft 或主人的 owner-job）。
                        if all.contains("ZHANG-WORK-TASK") {
                            if guard.work_tools.is_empty() {
                                guard.work_tools = tools.clone();
                            }
                            // 回答恢复同一 Goal 时上下文会带上原任务，以答复内容区分。
                            if last_tool.is_none()
                                && last_text.contains("ZHANG-WORK-TASK")
                                && !last_text.contains("含税")
                            {
                                support::named_tool_response(
                                    &format!("w-write-{seq}"),
                                    &format!("tc-write-{seq}"),
                                    "write_file",
                                    json!({"path": "quote.txt", "content": "zhang-quote-9900"}),
                                )
                            } else if last_tool.as_deref() == Some("write_file") {
                                support::named_tool_response(
                                    &format!("w-ask-{seq}"),
                                    &format!("tc-ask-{seq}"),
                                    "ask_user",
                                    json!({
                                        "mode": "end_turn",
                                        "questions": [{
                                            "question": "报价需要含税吗？",
                                            "options": [{"label": "含税"}, {"label": "不含税"}]
                                        }]
                                    }),
                                )
                            } else if last_tool.as_deref() == Some("ask_user") {
                                support::chat_text_response(
                                    &format!("w-wait-{seq}"),
                                    "等待确认税率口径。",
                                )
                            } else if last_tool.as_deref() == Some("update_goal") {
                                // 最终回复只留在工作会话里。
                                support::chat_text_response(&format!("w-done-{seq}"), "done")
                            } else if last_tool.as_deref() == Some("report_to_controller") {
                                finish_goal(seq)
                            } else if last_text.contains("含税") {
                                // 派给工作会话的任务按 Goal 执行：先交付结果与文件，再完成 Goal。
                                report(seq, "ZHANG-WORK-FINISHED 报价 9900 元含税", &["quote.txt"])
                            } else {
                                support::chat_text_response(&format!("w-other-{seq}"), "ok")
                            }
                        } else {
                            // 主人工作会话：交付结果后完成 Goal。
                            if last_tool.as_deref() == Some("update_goal") {
                                support::chat_text_response(&format!("owner-w-done-{seq}"), "done")
                            } else if last_tool.as_deref() == Some("report_to_controller") {
                                finish_goal(seq)
                            } else {
                                report(seq, "OWNER-WORK-FINISHED", &[])
                            }
                        }
                    } else if last_text.contains("The Runtime Host has restarted") {
                        let caller = if is_zhang {
                            "zhang"
                        } else if is_li {
                            "li"
                        } else {
                            "owner"
                        };
                        guard.restart_callers.push(caller.to_owned());
                        support::named_tool_response(
                            &format!("rst-list-{seq}"),
                            &format!("tc-rst-{seq}"),
                            "list_work_sessions",
                            json!({}),
                        )
                    } else if is_zhang {
                        // 张三接待会话：派工 → 答复工作提问 → 收到完成报告并 publish_message。
                        if last_tool.as_deref() == Some("list_work_sessions")
                            && all.contains("The Runtime Host has restarted")
                        {
                            guard.restart_list_result = Some(last_text.clone());
                            support::chat_text_response(&format!("z-rst-done-{seq}"), "NO_REPLY")
                        } else if last_tool.as_deref() == Some("create_work_session") {
                            if all.contains("ZHANG-QUOTA-CHECK") {
                                guard.zhang_quota_result = Some(last_text.clone());
                                support::named_tool_response(
                                    &format!("z-q-pub-{seq}"),
                                    &format!("tc-zqpub-{seq}"),
                                    "publish_message",
                                    json!({"parts": [{"type": "text", "text": "quota-checked"}]}),
                                )
                            } else {
                                let parsed: Value = serde_json::from_str(&last_text).unwrap();
                                let wid = parsed
                                    .as_str()
                                    .unwrap_or_else(|| panic!("expected work session id string, got: {last_text}"))
                                    .to_owned();
                                guard.zhang_work_id = Some(wid.clone());
                                support::named_tool_response(
                                    &format!("z-send-{seq}"),
                                    &format!("tc-zsend-{seq}"),
                                    "send_to_work_session",
                                    json!({"session_id": wid, "message": "ZHANG-WORK-TASK 生成报价草稿"}),
                                )
                            }
                        } else if last_tool.as_deref() == Some("send_to_work_session") {
                            support::named_tool_response(
                                &format!("z-ack-{seq}"),
                                &format!("tc-zack-{seq}"),
                                "publish_message",
                                json!({"parts": [{"type": "text", "text": "已安排后台生成报价单"}]}),
                            )
                        } else if last_tool.as_deref() == Some("list_work_sessions") {
                            let parsed: Value = serde_json::from_str(&last_text).unwrap();
                            let first = &parsed["sessions"][0];
                            let wid = first["session_id"]
                                .as_str()
                                .unwrap_or_else(|| panic!("expected list_work_sessions array, got: {last_text}"))
                                .to_owned();
                            let req_id = first["pending_questions"][0]["request_id"]
                                .as_str()
                                .unwrap_or_else(|| panic!("expected pending question in {last_text}"))
                                .to_owned();
                            support::named_tool_response(
                                &format!("z-ans-{seq}"),
                                &format!("tc-zans-{seq}"),
                                "answer_work_session_question",
                                json!({
                                    "session_id": wid,
                                    "request_id": req_id,
                                    "answers": [{"selected_options": [0], "text": "含税"}]
                                }),
                            )
                        } else if last_tool.as_deref() == Some("answer_work_session_question")
                            || last_tool.as_deref() == Some("publish_message")
                        {
                            support::chat_text_response(&format!("z-done-{seq}"), "NO_REPLY")
                        } else if last_text.contains("ZHANG-START-WORK") {
                            // 故意传入主人工作区 ID，验证服务端忽略工作区参数。
                            let ws = guard.owner_workspace_id.clone();
                            support::named_tool_response(
                                &format!("z-create-{seq}"),
                                &format!("tc-zcreate-{seq}"),
                                "create_work_session",
                                json!({"title": "zhang-draft", "workspace_id": ws}),
                            )
                        } else if last_text.contains("ZHANG-QUOTA-CHECK") {
                            support::named_tool_response(
                                &format!("z-qcreate-{seq}"),
                                &format!("tc-zqcreate-{seq}"),
                                "create_work_session",
                                json!({"title": "zhang-101"}),
                            )
                        } else if last_text.contains("Pending work question")
                            || last_text.contains("A work session is waiting for your answer")
                        {
                            support::named_tool_response(
                                &format!("z-listq-{seq}"),
                                &format!("tc-zlistq-{seq}"),
                                "list_work_sessions",
                                json!({}),
                            )
                        } else if last_text.contains("ZHANG-WORK-FINISHED") {
                            // 提取工作汇报中随附的交付文件路径（quote.txt），一并发布给张三。
                            let file_path = request["messages"]
                                .as_array()
                                .and_then(|msgs| msgs.last())
                                .and_then(|m| m["content"].as_str())
                                .and_then(|s| {
                                    s.lines()
                                        .find(|l| l.contains("quote.txt"))
                                        .and_then(|l| l.split_whitespace().find(|tok| tok.contains("quote.txt")))
                                        .map(|tok| tok.trim_matches(|c| c == '(' || c == ')' || c == '`' || c == '"' || c == ',' || c == ':'))
                                        .map(str::to_owned)
                                });
                            let mut parts = vec![json!({
                                "type": "text",
                                "text": "张三你好，报价已完成：9900元含税"
                            })];
                            if let Some(path) = file_path {
                                parts.push(json!({"type": "file", "path": path}));
                            }
                            support::named_tool_response(
                                &format!("z-pubfinal-{seq}"),
                                &format!("tc-zpubfinal-{seq}"),
                                "publish_message",
                                json!({"parts": parts}),
                            )
                        } else {
                            support::chat_text_response(&format!("z-idle-{seq}"), "NO_REPLY")
                        }
                    } else if is_li {
                        // 李四接待会话：隔离检查 + 独立配额检查。
                        if last_tool.as_deref() == Some("list_work_sessions") {
                            guard.li_list_result = Some(last_text.clone());
                            let target = guard.zhang_work_id.clone().unwrap();
                            support::named_tool_response(
                                &format!("li-arch-{seq}"),
                                &format!("tc-liarch-{seq}"),
                                "archive_work_session",
                                json!({"session_id": target}),
                            )
                        } else if last_tool.as_deref() == Some("archive_work_session") {
                            guard.li_cross_archive_result = Some(last_text.clone());
                            support::named_tool_response(
                                &format!("li-pub-{seq}"),
                                &format!("tc-lipub-{seq}"),
                                "publish_message",
                                json!({"parts": [{"type": "text", "text": "li-isolated-done"}]}),
                            )
                        } else if last_tool.as_deref() == Some("create_work_session") {
                            guard.li_after_quota_result = Some(last_text.clone());
                            support::named_tool_response(
                                &format!("li-qpub-{seq}"),
                                &format!("tc-liqpub-{seq}"),
                                "publish_message",
                                json!({"parts": [{"type": "text", "text": "li-quota-ok"}]}),
                            )
                        } else if last_tool.as_deref() == Some("publish_message") {
                            support::chat_text_response(&format!("li-done-{seq}"), "NO_REPLY")
                        } else if last_text.contains("LI-ISOLATION-CHECK") {
                            support::named_tool_response(
                                &format!("li-list-{seq}"),
                                &format!("tc-lilist-{seq}"),
                                "list_work_sessions",
                                json!({}),
                            )
                        } else if last_text.contains("LI-QUOTA-CHECK") {
                            support::named_tool_response(
                                &format!("li-qcreate-{seq}"),
                                &format!("tc-liqcreate-{seq}"),
                                "create_work_session",
                                json!({"title": "li-job"}),
                            )
                        } else {
                            support::chat_text_response(&format!("li-idle-{seq}"), "NO_REPLY")
                        }
                    } else if is_owner {
                        // 主人主控：隔离检查、自己派工、独立配额检查。
                        if last_tool.as_deref() == Some("list_work_sessions") {
                            guard.owner_list_result = Some(last_text.clone());
                            let target = guard.zhang_work_id.clone().unwrap();
                            support::named_tool_response(
                                &format!("o-arch-{seq}"),
                                &format!("tc-oarch-{seq}"),
                                "archive_work_session",
                                json!({"session_id": target}),
                            )
                        } else if last_tool.as_deref() == Some("archive_work_session") {
                            guard.owner_cross_archive_result = Some(last_text.clone());
                            support::named_tool_response(
                                &format!("o-create-{seq}"),
                                &format!("tc-ocreate-{seq}"),
                                "create_work_session",
                                json!({"title": "owner-job"}),
                            )
                        } else if last_tool.as_deref() == Some("create_work_session") {
                            if all.contains("OWNER-QUOTA-CHECK") {
                                guard.owner_after_quota_result = Some(last_text.clone());
                                support::named_tool_response(
                                    &format!("o-qpub-{seq}"),
                                    &format!("tc-oqpub-{seq}"),
                                    "publish_message",
                                    json!({"parts": [{"type": "text", "text": "owner-quota-ok"}]}),
                                )
                            } else {
                                let parsed: Value = serde_json::from_str(&last_text).unwrap();
                                let wid = parsed
                                    .as_str()
                                    .unwrap_or_else(|| panic!("expected owner work session id string, got: {last_text}"))
                                    .to_owned();
                                support::named_tool_response(
                                    &format!("o-send-{seq}"),
                                    &format!("tc-osend-{seq}"),
                                    "send_to_work_session",
                                    json!({"session_id": wid, "message": "OWNER-WORK-TASK"}),
                                )
                            }
                        } else if last_tool.as_deref() == Some("send_to_work_session")
                            || last_tool.as_deref() == Some("publish_message")
                        {
                            support::chat_text_response(&format!("o-done-{seq}"), "NO_REPLY")
                        } else if last_text.contains("OWNER-ISOLATION-CHECK") {
                            support::named_tool_response(
                                &format!("o-list-{seq}"),
                                &format!("tc-olist-{seq}"),
                                "list_work_sessions",
                                json!({}),
                            )
                        } else if last_text.contains("OWNER-WORK-FINISHED") {
                            guard.owner_own_work_reported = true;
                            support::named_tool_response(
                                &format!("o-pub-{seq}"),
                                &format!("tc-opub-{seq}"),
                                "publish_message",
                                json!({"parts": [{"type": "text", "text": "主人任务已完成"}]}),
                            )
                        } else if last_text.contains("OWNER-QUOTA-CHECK") {
                            support::named_tool_response(
                                &format!("o-qcreate-{seq}"),
                                &format!("tc-oqcreate-{seq}"),
                                "create_work_session",
                                json!({"title": "owner-job-2"}),
                            )
                        } else {
                            support::chat_text_response(&format!("o-idle-{seq}"), "NO_REPLY")
                        }
                    } else {
                        support::chat_text_response(&format!("fallback-{seq}"), "NO_REPLY")
                    };
                    ([("content-type", "text/event-stream")], body)
                }
            }
        }),
    ));

    let fake = FakeDingTalk::start(CLIENT_ID, SECRET, &[OWNER, ZHANG, LI]);
    let home = home("v0350-m4-b13-");
    let owner_ws_dir = home_sibling("v0350-m4-b13-ws-");
    support::write_config(home.path(), provider.endpoint(), "fixture-key");
    std::fs::write(owner_ws_dir.path().join("owner-secret.txt"), "top-secret").unwrap();

    let host = HostProcess::start_with_env(
        home.path(),
        &[("EZ_ASSISTANT_DINGTALK_BASE_URL", fake.base_url())],
    );
    let mut client = host.connect();
    client.runtime("reload_config", json!({}));

    let workspace_id = client.runtime(
        "register_workspace",
        json!({
            "label": "主人项目",
            "primary_directory": owner_ws_dir.path().to_string_lossy(),
            "additional_directories": []
        }),
    )["workspace"]["workspace_id"]
        .as_str()
        .unwrap()
        .to_owned();
    state.lock().unwrap().owner_workspace_id = workspace_id;

    let assistant = client.runtime(
        "create_assistant",
        json!({
            "name": "B13助理",
            "idempotency_key": "m4-b13-asst",
            "capabilities": {
                "deny_shell": false,
                "deny_file_access": false,
                "mcp_allowlist": [],
                "skill_allowlist": [],
                "plugin_allowlist": []
            }
        }),
    )["assistant_id"]
        .clone();

    connect_and_pair(
        &mut client,
        &fake,
        &assistant,
        json!({
            "enabled": true,
            "mode": "self_service",
            "confirm_delegation": true,
            "confirm_delivery": true,
            "permissions": {
                "deny_shell": true,
                "deny_file_access": false,
                "mcp_allowlist": [],
                "skill_allowlist": [],
                "plugin_allowlist": []
            }
        }),
    );

    // 1. 张三在自行办理模式下触发工作会话：创建（忽略工作区）、写文件+声明交付+ask_user → 张三接待答复 → 完成汇报+发布给张三。
    send_dingtalk_text(&fake, ZHANG, "张三", "b13-z1", "ZHANG-START-WORK");
    wait_until("zhang final reply delivered", || {
        sent_to(&fake, ZHANG)
            .into_iter()
            .find(|text| text.contains("9900元含税"))
    });

    // 验证工作会话工具继承交集能力（无 shell、无管理/计划/记忆工具、有 write_file 和 ask_user）。
    let (zhang_work_id, work_tools) = {
        let guard = state.lock().unwrap();
        (
            guard.zhang_work_id.clone().expect("zhang work session id"),
            guard.work_tools.clone(),
        )
    };
    assert!(work_tools.iter().any(|t| t == "write_file"));
    assert!(work_tools.iter().any(|t| t == "report_to_controller"));
    assert!(!work_tools.iter().any(|t| t == "declare_artifact"));
    assert!(work_tools.iter().any(|t| t == "ask_user"));
    for forbidden in [
        "shell",
        "list_background_runs",
        "get_mcp_configuration",
        "configure_mcp",
        "refresh_mcp",
        "manage_schedules",
        "list_pinned_memories",
        "pin_memory",
        "recall_memory",
        "submit_feedback",
    ] {
        assert!(
            !work_tools.iter().any(|t| t == forbidden),
            "work session must not expose {forbidden}: {work_tools:?}"
        );
    }

    // 验证工作会话归属张三且忽略主人工作区参数（workspace_id IS NULL）。
    let zhang_contact_id = contacts(&mut client, &assistant)
        .into_iter()
        .find(|c| c["display_name"] == "张三")
        .unwrap()["contact_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let db = read_db(home.path());
    let (db_contact, db_ws): (Option<String>, Option<String>) = db
        .query_row(
            "SELECT s.contact_id, r.workspace_id
             FROM sessions s JOIN session_resources r USING(session_id)
             WHERE s.session_id = ?1",
            [&zhang_work_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(db_contact.as_deref(), Some(zhang_contact_id.as_str()));
    assert_eq!(
        db_ws, None,
        "contact work session must ignore owner workspace_id and use private directory only"
    );

    // 2. 主人主控看不到、也无法归档张三的工作会话；但主人自己建工作会话与汇报完全正常。
    client.runtime(
        "send_assistant_message",
        json!({
            "assistant_id": assistant,
            "idempotency_key": "owner-iso-1",
            "parts": [{"type": "text", "text": "OWNER-ISOLATION-CHECK"}]
        }),
    );
    wait_until("owner isolation and own work report", || {
        let guard = state.lock().unwrap();
        guard.owner_own_work_reported.then_some(())
    });
    {
        let guard = state.lock().unwrap();
        let owner_list = guard.owner_list_result.as_deref().unwrap();
        assert!(
            !owner_list.contains(&zhang_work_id),
            "owner list_work_sessions must not see Zhang's work session: {owner_list}"
        );
        let owner_arch = guard.owner_cross_archive_result.as_deref().unwrap();
        assert!(
            !owner_arch.contains("\"archived\":true"),
            "owner must not archive Zhang's work session: {owner_arch}"
        );
    }

    // 3. 李四接待会话也看不到、也无法归档张三的工作会话。
    send_dingtalk_text(&fake, LI, "李四", "b13-l1", "LI-ISOLATION-CHECK");
    wait_until("li isolation done", || {
        sent_to(&fake, LI)
            .into_iter()
            .find(|text| text.contains("li-isolated-done"))
    });
    {
        let guard = state.lock().unwrap();
        let li_list = guard.li_list_result.as_deref().unwrap();
        assert!(
            !li_list.contains(&zhang_work_id),
            "Li list_work_sessions must not see Zhang's work session: {li_list}"
        );
        let li_arch = guard.li_cross_archive_result.as_deref().unwrap();
        assert!(
            !li_arch.contains("\"archived\":true"),
            "Li must not archive Zhang's work session: {li_arch}"
        );
    }
    drop(db);

    // 4. 配额独立：在隔离库里把张三的活动工作会话补满到 100 个，验证张三第 101 个受限，
    //    而李四与主人主控不受影响仍可创建工作会话。
    {
        let rw = Connection::open(db_path(home.path())).unwrap();
        for index in 0..99 {
            let sid = format!("work_quota_{index:03}");
            rw.execute(
                "INSERT INTO sessions (
                    session_id, title, model_id, reasoning_effort, system_prompt_json,
                    skill_catalog_json, current_variant, approval_mode, role, lifecycle,
                    body_generation, message_count, created_at_ms, updated_at_ms, archived_at_ms,
                    is_pinned, title_origin, materialization_key, automatic_title_pending,
                    model_provider_instance_id, agent_shell_kind, agent_shell_environment_json,
                    model_source, assistant_id, custom_agent_json, contact_id
                 )
                 SELECT ?1, 'quota-fill', model_id, reasoning_effort, system_prompt_json,
                        skill_catalog_json, current_variant, approval_mode, role, 'active',
                        1, 0, created_at_ms, updated_at_ms, NULL,
                        0, title_origin, NULL, 0,
                        model_provider_instance_id, agent_shell_kind, agent_shell_environment_json,
                        model_source, assistant_id, custom_agent_json, contact_id
                 FROM sessions WHERE session_id = ?2",
                [&sid, &zhang_work_id],
            )
            .unwrap();
        }
    }
    send_dingtalk_text(&fake, ZHANG, "张三", "b13-zq", "ZHANG-QUOTA-CHECK");
    wait_until("zhang quota checked", || {
        state.lock().unwrap().zhang_quota_result.clone()
    });
    assert!(
        state
            .lock()
            .unwrap()
            .zhang_quota_result
            .as_deref()
            .unwrap()
            .contains("100"),
        "Zhang must hit 100-work-session quota: {:?}",
        state.lock().unwrap().zhang_quota_result
    );

    send_dingtalk_text(&fake, LI, "李四", "b13-lq", "LI-QUOTA-CHECK");
    let li_q = wait_until("li quota independent", || {
        state.lock().unwrap().li_after_quota_result.clone()
    });
    assert!(
        li_q.contains("work_"),
        "Li must still create work sessions when Zhang is at quota: {li_q}"
    );

    client.runtime(
        "send_assistant_message",
        json!({
            "assistant_id": assistant,
            "idempotency_key": "owner-quota-1",
            "parts": [{"type": "text", "text": "OWNER-QUOTA-CHECK"}]
        }),
    );
    let owner_q = wait_until("owner quota independent", || {
        state.lock().unwrap().owner_after_quota_result.clone()
    });
    assert!(
        owner_q.contains("work_"),
        "owner must still create work sessions when Zhang is at quota: {owner_q}"
    );

    // 5. Host 重启内插：只留张三的 zhang-draft 为活动工作会话（其余归档），重启 Host 后验证
    //    只有张三的接待会话收到重启内插，且其 list_work_sessions 看到 zhang-draft；
    //    没有未结束工作会话的主人主控和李四接待会话不收重启内插。
    drop(client);
    host.kill();
    fake.drop_all_connections();
    {
        let rw = Connection::open(db_path(home.path())).unwrap();
        rw.execute(
            "UPDATE sessions SET lifecycle='archived', archived_at_ms=9999
             WHERE role='standard' AND session_id <> ?1",
            [&zhang_work_id],
        )
        .unwrap();
    }
    let host2 = HostProcess::start_with_env(
        home.path(),
        &[("EZ_ASSISTANT_DINGTALK_BASE_URL", fake.base_url())],
    );
    let _client2 = host2.connect();
    let restart_list = wait_until("zhang restart reminder list_work_sessions", || {
        state.lock().unwrap().restart_list_result.clone()
    });
    assert!(
        restart_list.contains(&zhang_work_id),
        "Zhang restart list_work_sessions must include active work session: {restart_list}"
    );
    // 短暂等待确认没有多余的重启内插发给无未结束工作会话的主人主控或李四。
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        state.lock().unwrap().restart_callers,
        vec!["zhang".to_owned()],
        "only controllers with active work sessions should receive restart reminder"
    );

    drop(_client2);
    host2.kill();
}
