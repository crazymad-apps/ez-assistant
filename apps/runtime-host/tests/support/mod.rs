#![allow(dead_code)]

use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::Path,
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    response::IntoResponse,
    routing::{get, post},
};
use reqwest::blocking::Client as HttpClient;
use serde_json::{Value, json};
use tokio::sync::oneshot;

/// 显式隔离验收时保留夹具供逐表审计，日常测试仍自动清理。
pub fn test_directory() -> tempfile::TempDir {
    let mut directory = tempfile::tempdir().expect("create isolated fixture");
    if std::env::var_os("EZ_ASSISTANT_KEEP_TEST_FIXTURES").is_some() {
        directory.disable_cleanup(true);
        eprintln!("retained fixture: {}", directory.path().display());
    }
    directory
}

pub fn compatibility_headers() -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        assistant_protocol::CLIENT_VERSION_HEADER,
        reqwest::header::HeaderValue::from_static(assistant_protocol::SOFTWARE_VERSION),
    );
    headers.insert(
        assistant_protocol::MIN_COMPATIBLE_VERSION_HEADER,
        reqwest::header::HeaderValue::from_static(assistant_protocol::MIN_COMPATIBLE_VERSION),
    );
    headers
}

pub struct FakeProvider {
    endpoint: String,
    shutdown: Option<oneshot::Sender<()>>,
    owner: Option<thread::JoinHandle<()>>,
}

impl FakeProvider {
    pub fn start() -> Self {
        Self::with_router(
            Router::new()
                .route("/v1/chat/completions", post(provider_response))
                .route("/v1/responses", post(responses_provider_response)),
        )
    }

    /// 复用同一有界生命周期承载测试私有 wire fixture，不增加产品模型或 MCP 路由。
    pub fn with_router(app: Router) -> Self {
        let app = app.route(
            "/v1/models",
            get(|| async {
                let data = [
                    "offline-model",
                    "offline-alternate",
                    "offline-vllm",
                    "offline-responses",
                    "deepseek-v4-pro",
                    "qwen3.8-max",
                    "offline-text",
                    "offline-mcp",
                ]
                .map(|id| json!({"id":id,"object":"model","owned_by":"fixture"}));
                Json(json!({"object":"list","data":data}))
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake provider");
        listener
            .set_nonblocking(true)
            .expect("nonblocking fake provider");
        let address = listener.local_addr().expect("fake provider address");
        let (shutdown, shutdown_receiver) = oneshot::channel();
        let owner = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("fake Provider runtime");
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener)
                    .expect("fake Provider Tokio listener");
                tokio::select! {
                    result = axum::serve(listener, app) => result.expect("serve fake Provider"),
                    _ = shutdown_receiver => {}
                }
            });
        });
        Self {
            endpoint: format!("http://{address}/v1"),
            shutdown: Some(shutdown),
            owner: Some(owner),
        }
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
}

impl Drop for FakeProvider {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(owner) = self.owner.take() {
            owner.join().expect("join fake provider");
        }
    }
}

async fn provider_response(Json(body): Json<Value>) -> impl IntoResponse {
    let body_text = serde_json::to_string(&body).expect("serialize fake Provider request");
    let case = latest_case(&body_text);
    let current_turn_has_tool_result = current_turn_has_tool_result(&body);
    if matches!(case, "BLOCK_FOR_RESTART" | "CANCEL_CASE")
        || matches!(case, "GOAL_STOP_CASE" | "GOAL_RECOVERY_CASE")
            && !body_text.contains("GOAL_CONTINUATION_V1")
    {
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    let response = if case == "VLLM_REASONING_CASE" {
        vllm_reasoning_response()
    } else if body.get("model").and_then(Value::as_str) == Some("qwen3.8-max")
        && body
            .get("tools")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
    {
        let image_count = body_text.matches("data:image/").count();
        chat_text_response(
            "auxiliary-vision",
            if image_count == 2 {
                "LOCAL IMAGES VERIFIED"
            } else {
                "LOCAL IMAGES MISSING"
            },
        )
    } else if case == "DELEGATE_PARALLEL_CASE"
        && has_tool_definition(&body, "delegate_task")
        && !current_turn_has_tool_result
    {
        parallel_delegate_task_tool_response(tool_exchange_number(&body))
    } else if case == "DELEGATE_IMAGE_CASE"
        && has_tool_definition(&body, "delegate_task")
        && !has_tool_call_result(&body, "call-delegate-image")
    {
        let path = case_path(&body, "DELEGATE_IMAGE_CASE").expect("delegated image path");
        delegate_image_tool_response(path)
    } else if case == "DELEGATE_BLOCK_CASE"
        && has_tool_definition(&body, "delegate_task")
        && !current_turn_has_tool_result
    {
        blocking_delegate_task_tool_response(tool_exchange_number(&body))
    } else if case == "DELEGATE_CASE"
        && has_tool_definition(&body, "delegate_task")
        && !current_turn_has_tool_result
    {
        delegate_task_tool_response(tool_exchange_number(&body))
    } else if case == "DELEGATE_PROBE_CASE"
        && has_tool_definition(&body, "delegate_task")
        && !current_turn_has_tool_result
    {
        delegate_tool_response(
            tool_exchange_number(&body),
            &[("Child uses current approval", "TOOL_CASE")],
        )
    } else if case == "GOAL_LONG_CASE" {
        goal_long_response(&body, &body_text)
    } else if case == "GOAL_BLOCK_CASE" {
        goal_block_response(&body)
    } else if case == "GOAL_RECOVERY_CASE" && body_text.contains("GOAL_CONTINUATION_V1") {
        if current_turn_has_tool_result {
            chat_text_response("goal-recovery-final", "recovered Goal complete")
        } else {
            named_tool_response(
                "goal-recovery-complete",
                "call-goal-recovery-complete",
                "update_goal",
                json!({"status":"complete","summary":"recovered safely"}),
            )
        }
    } else if case == "SKILL_AGENT_CASE"
        && has_tool_definition(&body, "load_skill")
        && !has_tool_call_result(&body, "call-load-review-skill")
    {
        named_tool_response(
            "load-review-skill",
            "call-load-review-skill",
            "load_skill",
            json!({"name":"review"}),
        )
    } else if case == "TOOL_CASE" && !current_turn_has_tool_result {
        directory_list_tool_response(tool_exchange_number(&body))
    } else if case == "TOOL_TWICE_CASE" && current_turn_tool_result_count(&body) < 2 {
        directory_list_tool_response(current_turn_tool_result_count(&body) + 1)
    } else if case == "WRITE_CASE" && !current_turn_has_tool_result {
        file_write_tool_response(tool_exchange_number(&body))
    } else if case == "PRIVATE_SHELL_CASE" && !current_turn_has_tool_result {
        named_tool_response(
            "private-shell",
            "call-private-shell",
            "shell",
            json!({"command":"pwd > shell-cwd.txt"}),
        )
    } else if case == "FILE_REFERENCE_CASE" && !current_turn_has_tool_result {
        file_read_tool_response(
            attached_file_path(&body).expect("File References request contains a readable path"),
            tool_exchange_number(&body),
        )
    } else if case == "READ_IMAGE_CASE"
        && has_tool_definition(&body, "read_image")
        && !has_tool_call_result(&body, "call-read-image")
    {
        read_image_tool_response(case_path(&body, "READ_IMAGE_CASE").expect("read image path"))
    } else if case == "INSPECT_LOCAL_CASE"
        && has_tool_definition(&body, "inspect_images")
        && !has_tool_call_result(&body, "call-inspect-local")
    {
        inspect_images_tool_response(
            case_path(&body, "INSPECT_LOCAL_CASE")
                .expect("inspect image paths")
                .split('|')
                .map(str::trim)
                .collect(),
        )
    } else {
        let response_id = if matches!(
            case,
            "FILE_REFERENCE_CASE"
                | "TOOL_CASE"
                | "TOOL_TWICE_CASE"
                | "WRITE_CASE"
                | "PRIVATE_SHELL_CASE"
        ) {
            format!("text-{case}-{}", tool_exchange_number(&body))
        } else {
            format!("text-{case}")
        };
        let text = if case == "REPLACEMENT_CASE" {
            "replacement answer"
        } else if matches!(case, "TOOL_CASE" | "TOOL_TWICE_CASE" | "WRITE_CASE") {
            "tool answer"
        } else if case == "FILE_REFERENCE_CASE" && body_text.contains("attachment-tool-token-91") {
            "file tool verified"
        } else if case == "FILE_REFERENCE_CASE" {
            "file tool result missing"
        } else if case == "QUEUED_AFTER_RESTART" {
            "resumed answer"
        } else if case == "INSPECT_LOCAL_CASE" && body_text.contains("LOCAL IMAGES VERIFIED") {
            "local inspect answer"
        } else if case == "INSPECT_LOCAL_CASE" {
            "local inspect result missing"
        } else if case == "SKILL_AGENT_CASE"
            && has_tool_call_result(&body, "call-load-review-skill")
            && body_text.contains("Use the frozen review instructions.")
        {
            "agent skill applied"
        } else if case == "SKILL_AGENT_CASE" {
            "agent skill missing"
        } else {
            "offline answer"
        };
        format!(
            "data: {{\"id\":{response_id:?},\"model\":\"offline-model\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":{text:?}}},\"finish_reason\":null}}]}}\n\ndata: {{\"id\":{response_id:?},\"model\":\"offline-model\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":120,\"completion_tokens\":20,\"total_tokens\":140,\"prompt_tokens_details\":{{\"cached_tokens\":80}}}}}}\n\ndata: [DONE]\n\n"
        )
    };
    ([("content-type", "text/event-stream")], response)
}

pub fn chat_text_response(response_id: &str, text: &str) -> String {
    format!(
        "data: {{\"id\":{response_id:?},\"model\":\"offline-model\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":{text:?}}},\"finish_reason\":null}}]}}\n\ndata: {{\"id\":{response_id:?},\"model\":\"offline-model\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":20,\"completion_tokens\":4,\"total_tokens\":24}}}}\n\ndata: [DONE]\n\n"
    )
}

fn vllm_reasoning_response() -> String {
    concat!(
        "data: {\"id\":\"vllm-reasoning\",\"model\":\"offline-vllm\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":null},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"vllm-reasoning\",\"model\":\"offline-vllm\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning\":\"offline vLLM thought\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"vllm-reasoning\",\"model\":\"offline-vllm\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"offline vLLM answer\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"vllm-reasoning\",\"model\":\"offline-vllm\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":20,\"completion_tokens\":8,\"total_tokens\":28,\"completion_tokens_details\":{\"reasoning_tokens\":4}}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_owned()
}

fn goal_long_response(body: &Value, body_text: &str) -> String {
    if current_turn_has_tool_result(body) {
        let response_id = if has_tool_call_result(body, "call-goal-long-complete") {
            "goal-long-complete-final"
        } else {
            "goal-long-plan-final"
        };
        return chat_text_response(response_id, "Goal tool applied");
    }
    if !has_tool_call_result(body, "call-goal-plan") {
        return named_tool_response(
            "goal-plan",
            "call-goal-plan",
            "update_plan",
            json!({
                "objective":"complete the offline Goal lifecycle",
                "items":[{"text":"run continuations","status":"in_progress"}]
            }),
        );
    }
    let continuation_count = body_text.matches("GOAL_CONTINUATION_V1").count();
    if continuation_count >= 3 && !has_tool_call_result(body, "call-goal-long-complete") {
        named_tool_response(
            "goal-long-complete",
            "call-goal-long-complete",
            "update_goal",
            json!({"status":"complete","summary":"offline Goal completed"}),
        )
    } else {
        chat_text_response(
            &format!("goal-long-turn-{continuation_count}"),
            "continue the Goal",
        )
    }
}

fn goal_block_response(body: &Value) -> String {
    if current_turn_has_tool_result(body) {
        let response_id = if has_tool_call_result(body, "call-goal-block-resumed-complete") {
            "goal-block-complete-final"
        } else {
            "goal-block-paused-final"
        };
        return chat_text_response(response_id, "Goal state recorded");
    }
    if !has_tool_call_result(body, "call-goal-blocked") {
        named_tool_response(
            "goal-blocked",
            "call-goal-blocked",
            "update_goal",
            json!({"status":"blocked","summary":"need explicit user confirmation"}),
        )
    } else if !has_tool_call_result(body, "call-goal-block-resumed-complete") {
        named_tool_response(
            "goal-block-resumed-complete",
            "call-goal-block-resumed-complete",
            "update_goal",
            json!({"status":"complete","summary":"user resumed the Goal"}),
        )
    } else {
        chat_text_response("goal-block-complete-final", "resumed Goal complete")
    }
}

pub fn named_tool_response(
    response_id: &str,
    call_id: &str,
    tool_name: &str,
    arguments: Value,
) -> String {
    let arguments = serde_json::to_string(&arguments).expect("serialize fake tool arguments");
    let proposal = json!({
        "id": response_id,
        "model": "offline-model",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": call_id,
                    "type": "function",
                    "function": { "name": tool_name, "arguments": arguments }
                }]
            },
            "finish_reason": null
        }]
    });
    let finish = json!({
        "id": response_id,
        "model": "offline-model",
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }],
        "usage": {
            "prompt_tokens": 20,
            "completion_tokens": 4,
            "total_tokens": 24,
            "prompt_tokens_details": { "cached_tokens": 8 }
        }
    });
    format!("data: {proposal}\n\ndata: {finish}\n\ndata: [DONE]\n\n")
}

fn responses_function_call() -> String {
    [
        json!({
            "type":"response.created",
            "response":{"id":"resp-offline-tool","model":"offline-responses","status":"in_progress"}
        }),
        json!({
            "type":"response.output_item.added",
            "output_index":0,
            "item":{
                "id":"fc-offline","type":"function_call","call_id":"call-offline",
                "name":"list_pinned_memories","arguments":"","status":"in_progress"
            }
        }),
        json!({
            "type":"response.function_call_arguments.done",
            "item_id":"fc-offline","output_index":0,"name":"list_pinned_memories","arguments":"{}"
        }),
        json!({
            "type":"response.output_item.done",
            "output_index":0,
            "item":{
                "id":"fc-offline","type":"function_call","call_id":"call-offline",
                "name":"list_pinned_memories","arguments":"{}","status":"completed"
            }
        }),
        json!({
            "type":"response.completed",
            "response":{
                "id":"resp-offline-tool","model":"offline-responses","status":"completed",
                "usage":{"input_tokens":10,"output_tokens":3,"total_tokens":13}
            }
        }),
    ]
    .into_iter()
    .map(|event| format!("data: {event}\n\n"))
    .collect::<String>()
        + "data: [DONE]\n\n"
}

async fn responses_provider_response(Json(body): Json<Value>) -> impl IntoResponse {
    let body_text = serde_json::to_string(&body).expect("serialize Responses request");
    if body_text.contains("RESPONSES_OPAQUE_REPLAY_CASE") {
        let answer = if body_text.contains("opaque-ciphertext") {
            "responses opaque replayed"
        } else {
            "responses opaque missing"
        };
        return (
            [("content-type", "text/event-stream")],
            responses_text_answer("resp-opaque-replay", "deepseek-v4-pro", answer),
        );
    }
    if body_text.contains("RESPONSES_OPAQUE_CASE") {
        return (
            [("content-type", "text/event-stream")],
            responses_opaque_answer(),
        );
    }
    let is_tool_case = body_text.contains("RESPONSES_TOOL_CASE");
    let has_function_output = body
        .get("input")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|item| item.get("type").and_then(Value::as_str) == Some("function_call_output"));
    if is_tool_case && !has_function_output {
        return (
            [("content-type", "text/event-stream")],
            responses_function_call(),
        );
    }
    let answer = if is_tool_case {
        "responses tool answer"
    } else {
        "responses offline answer"
    };
    let response_id = if is_tool_case {
        "resp-offline-tool-answer"
    } else {
        "resp-offline"
    };
    let response = [
        json!({
            "type": "response.created",
            "response": {"id":response_id,"model":"offline-responses","status":"in_progress"}
        }),
        json!({
            "type": "response.output_item.added",
            "output_index": 0,
            "item": {"id":"msg-offline","type":"message","role":"assistant","content":[]}
        }),
        json!({
            "type": "response.output_text.done",
            "item_id": "msg-offline",
            "output_index": 0,
            "content_index": 0,
            "text": answer
        }),
        json!({
            "type": "response.output_item.done",
            "output_index": 0,
            "item": {
                "id":"msg-offline",
                "type":"message",
                "role":"assistant",
                "content":[{"type":"output_text","text":answer,"annotations":[]}]
            }
        }),
        json!({
            "type": "response.completed",
            "response": {
                "id":response_id,
                "model":"offline-responses",
                "status":"completed",
                "usage":{"input_tokens":10,"output_tokens":3,"total_tokens":13}
            }
        }),
    ]
    .into_iter()
    .map(|event| format!("data: {event}\n\n"))
    .collect::<String>()
        + "data: [DONE]\n\n";
    ([("content-type", "text/event-stream")], response)
}

fn responses_text_answer(response_id: &str, model: &str, answer: &str) -> String {
    [
        json!({
            "type": "response.created",
            "response": {"id":response_id,"model":model,"status":"in_progress"}
        }),
        json!({
            "type": "response.output_item.added",
            "output_index": 0,
            "item": {"id":format!("msg-{response_id}"),"type":"message","role":"assistant","content":[]}
        }),
        json!({
            "type": "response.output_text.done",
            "item_id": format!("msg-{response_id}"),
            "output_index": 0,
            "content_index": 0,
            "text": answer
        }),
        json!({
            "type": "response.output_item.done",
            "output_index": 0,
            "item": {
                "id":format!("msg-{response_id}"),
                "type":"message",
                "role":"assistant",
                "content":[{"type":"output_text","text":answer,"annotations":[]}]
            }
        }),
        json!({
            "type": "response.completed",
            "response": {
                "id":response_id,"model":model,"status":"completed",
                "usage":{"input_tokens":10,"output_tokens":3,"total_tokens":13}
            }
        }),
    ]
    .into_iter()
    .map(|event| format!("data: {event}\n\n"))
    .collect::<String>()
        + "data: [DONE]\n\n"
}

fn responses_opaque_answer() -> String {
    [
        json!({
            "type":"response.created",
            "response":{"id":"resp-opaque","model":"deepseek-v4-pro","status":"in_progress"}
        }),
        json!({
            "type":"response.output_item.added",
            "output_index":0,
            "item":{"id":"rs-opaque","type":"reasoning","summary":[],"content":[]}
        }),
        json!({
            "type":"response.output_item.done",
            "output_index":0,
            "item":{
                "id":"rs-opaque","type":"reasoning","status":"completed","summary":[],
                "content":[{"type":"reasoning_text","text":"opaque normalized reasoning"}],
                "encrypted_content":"opaque-ciphertext"
            }
        }),
        json!({
            "type":"response.output_item.added",
            "output_index":1,
            "item":{"id":"msg-opaque","type":"message","role":"assistant","content":[]}
        }),
        json!({
            "type":"response.output_text.done",
            "item_id":"msg-opaque","output_index":1,"content_index":0,
            "text":"responses opaque stored"
        }),
        json!({
            "type":"response.output_item.done",
            "output_index":1,
            "item":{
                "id":"msg-opaque","type":"message","role":"assistant",
                "content":[{"type":"output_text","text":"responses opaque stored","annotations":[]}]
            }
        }),
        json!({
            "type":"response.completed",
            "response":{
                "id":"resp-opaque","model":"deepseek-v4-pro","status":"completed",
                "usage":{"input_tokens":10,"output_tokens":3,"total_tokens":13}
            }
        }),
    ]
    .into_iter()
    .map(|event| format!("data: {event}\n\n"))
    .collect::<String>()
        + "data: [DONE]\n\n"
}

/// 只观察最近一条 User Message 之后的消息，避免历史 Tool Result 让新的 Run
/// 被 fake Provider 误判为已经完成当前工具调用。
fn current_turn_has_tool_result(body: &Value) -> bool {
    current_turn_tool_result_count(body) > 0
}

fn current_turn_tool_result_count(body: &Value) -> usize {
    let Some(messages) = body.get("messages").and_then(Value::as_array) else {
        return 0;
    };
    let Some(last_user) = messages
        .iter()
        .rposition(|message| message.get("role").and_then(Value::as_str) == Some("user"))
    else {
        return 0;
    };
    messages[last_user + 1..]
        .iter()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("tool"))
        .count()
}

fn tool_exchange_number(body: &Value) -> usize {
    body.get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("tool"))
        .count()
        + usize::from(!current_turn_has_tool_result(body))
}

fn has_tool_definition(body: &Value, expected_name: &str) -> bool {
    body.get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|tool| {
            tool.get("function")
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str)
                == Some(expected_name)
        })
}

fn has_tool_call_result(body: &Value, expected_call_id: &str) -> bool {
    body.get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|message| {
            message.get("role").and_then(Value::as_str) == Some("tool")
                && message.get("tool_call_id").and_then(Value::as_str) == Some(expected_call_id)
        })
}

fn case_path<'a>(body: &'a Value, marker: &str) -> Option<&'a str> {
    body.get("messages")?
        .as_array()?
        .iter()
        .rev()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .filter_map(|message| message.get("content"))
        .find_map(|content| {
            content
                .as_str()
                .into_iter()
                .chain(
                    content
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|part| part.get("text").and_then(Value::as_str)),
                )
                .find_map(|text| text.split_once(marker).map(|(_, path)| path.trim()))
        })
        .filter(|path| !path.is_empty())
}

fn delegate_task_tool_response(exchange_number: usize) -> String {
    let proposal = json!({
        "id": format!("delegate-{exchange_number}"),
        "model": "offline-model",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": format!("call-delegate-{exchange_number}"),
                    "type": "function",
                    "function": {
                        "name": "delegate_task",
                        "arguments": "{\"title\":\"Offline child\",\"task\":\"Return one final answer.\"}"
                    }
                }]
            },
            "finish_reason": null
        }]
    });
    let finish = json!({
        "id": format!("delegate-{exchange_number}"),
        "model": "offline-model",
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 10,
            "total_tokens": 110,
            "prompt_tokens_details": { "cached_tokens": 40 }
        }
    });
    format!("data: {proposal}\n\ndata: {finish}\n\ndata: [DONE]\n\n")
}

fn delegate_image_tool_response(path: &str) -> String {
    let arguments = serde_json::to_string(&json!({
        "title": "Offline image child",
        "task": format!("READ_IMAGE_CASE {path}"),
    }))
    .expect("serialize delegated image arguments");
    let proposal = json!({
        "id": "delegate-image",
        "model": "offline-model",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": "call-delegate-image",
                    "type": "function",
                    "function": { "name": "delegate_task", "arguments": arguments }
                }]
            },
            "finish_reason": null
        }]
    });
    let finish = json!({
        "id": "delegate-image",
        "model": "offline-model",
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 10,
            "total_tokens": 110,
            "prompt_tokens_details": { "cached_tokens": 40 }
        }
    });
    format!("data: {proposal}\n\ndata: {finish}\n\ndata: [DONE]\n\n")
}

fn parallel_delegate_task_tool_response(exchange_number: usize) -> String {
    delegate_tool_response(
        exchange_number,
        &[
            ("Offline child A", "Return child A result."),
            ("Offline child B", "Return child B result."),
        ],
    )
}

fn blocking_delegate_task_tool_response(exchange_number: usize) -> String {
    delegate_tool_response(
        exchange_number,
        &[("Interrupted child", "BLOCK_FOR_RESTART")],
    )
}

fn delegate_tool_response(exchange_number: usize, tasks: &[(&str, &str)]) -> String {
    let tool_calls = tasks
        .iter()
        .enumerate()
        .map(|(index, (title, task))| {
            json!({
                "index": index,
                "id": format!("call-delegate-{exchange_number}-{index}"),
                "type": "function",
                "function": {
                    "name": "delegate_task",
                    "arguments": serde_json::to_string(&json!({
                        "title": title,
                        "task": task,
                    })).expect("serialize delegate arguments")
                }
            })
        })
        .collect::<Vec<_>>();
    let proposal = json!({
        "id": format!("delegate-batch-{exchange_number}"),
        "model": "offline-model",
        "choices": [{
            "index": 0,
            "delta": { "role": "assistant", "tool_calls": tool_calls },
            "finish_reason": null
        }]
    });
    let finish = json!({
        "id": format!("delegate-batch-{exchange_number}"),
        "model": "offline-model",
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 10,
            "total_tokens": 110,
            "prompt_tokens_details": { "cached_tokens": 40 }
        }
    });
    format!("data: {proposal}\n\ndata: {finish}\n\ndata: [DONE]\n\n")
}

fn directory_list_tool_response(exchange_number: usize) -> String {
    let proposal = json!({
        "id": format!("tool-{exchange_number}"),
        "model": "offline-model",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": format!("call-list-directory-{exchange_number}"),
                    "type": "function",
                    "function": {
                        "name": "list_directory",
                        "arguments": "{\"path\":\".\"}"
                    }
                }]
            },
            "finish_reason": null
        }]
    });
    let finish = json!({
        "id": format!("tool-{exchange_number}"),
        "model": "offline-model",
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 10,
            "total_tokens": 110,
            "prompt_tokens_details": { "cached_tokens": 40 }
        }
    });
    format!("data: {proposal}\n\ndata: {finish}\n\ndata: [DONE]\n\n")
}

fn file_write_tool_response(exchange_number: usize) -> String {
    let proposal = json!({
        "id": format!("write-tool-{exchange_number}"),
        "model": "offline-model",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": format!("call-write-file-{exchange_number}"),
                    "type": "function",
                    "function": {
                        "name": "write_file",
                        "arguments": "{\"path\":\"default-permission-write.txt\",\"content\":\"written by default workspace permission\"}"
                    }
                }]
            },
            "finish_reason": null
        }]
    });
    let finish = json!({
        "id": format!("write-tool-{exchange_number}"),
        "model": "offline-model",
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 10,
            "total_tokens": 110,
            "prompt_tokens_details": { "cached_tokens": 40 }
        }
    });
    format!("data: {proposal}\n\ndata: {finish}\n\ndata: [DONE]\n\n")
}

fn latest_case(body: &str) -> &'static str {
    [
        "FIRST_CASE",
        "BLOCK_FOR_RESTART",
        "QUEUED_AFTER_RESTART",
        "TOOL_CASE",
        "TOOL_TWICE_CASE",
        "WRITE_CASE",
        "PRIVATE_SHELL_CASE",
        "CANCEL_CASE",
        "REPLACEMENT_CASE",
        "FILE_REFERENCE_CASE",
        "DELEGATE_CASE",
        "DELEGATE_PROBE_CASE",
        "DELEGATE_PARALLEL_CASE",
        "DELEGATE_BLOCK_CASE",
        "DELEGATE_IMAGE_CASE",
        "READ_IMAGE_CASE",
        "INSPECT_LOCAL_CASE",
        "GOAL_LONG_CASE",
        "GOAL_BLOCK_CASE",
        "GOAL_STOP_CASE",
        "GOAL_RECOVERY_CASE",
        "SKILL_AGENT_CASE",
        "VLLM_REASONING_CASE",
    ]
    .into_iter()
    .filter_map(|marker| body.rfind(marker).map(|position| (position, marker)))
    .max_by_key(|(position, _)| *position)
    .map_or("DEFAULT_CASE", |(_, marker)| marker)
}

fn attached_file_path(body: &Value) -> Option<&str> {
    body.get("messages")?
        .as_array()?
        .iter()
        .rev()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .filter_map(|message| message.get("content").and_then(Value::as_array))
        .flatten()
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .find_map(|text| {
            let start = text.find("<path>")? + "<path>".len();
            let end = text[start..].find("</path>")? + start;
            Some(&text[start..end])
        })
}

fn file_read_tool_response(path: &str, exchange_number: usize) -> String {
    let arguments =
        serde_json::to_string(&json!({ "path": path })).expect("serialize read_file arguments");
    let proposal = json!({
        "id": format!("file-tool-{exchange_number}"),
        "model": "offline-model",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": format!("call-read-file-{exchange_number}"),
                    "type": "function",
                    "function": { "name": "read_file", "arguments": arguments }
                }]
            },
            "finish_reason": null
        }]
    });
    let finish = json!({
        "id": format!("file-tool-{exchange_number}"),
        "model": "offline-model",
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 10,
            "total_tokens": 110,
            "prompt_tokens_details": { "cached_tokens": 40 }
        }
    });
    format!("data: {proposal}\n\ndata: {finish}\n\ndata: [DONE]\n\n")
}

fn read_image_tool_response(path: &str) -> String {
    let arguments =
        serde_json::to_string(&json!({ "path": path })).expect("serialize read_image arguments");
    let proposal = json!({
        "id": "read-image-tool",
        "model": "offline-model",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": "call-read-image",
                    "type": "function",
                    "function": { "name": "read_image", "arguments": arguments }
                }]
            },
            "finish_reason": null
        }]
    });
    let finish = json!({
        "id": "read-image-tool",
        "model": "offline-model",
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 10,
            "total_tokens": 110,
            "prompt_tokens_details": { "cached_tokens": 40 }
        }
    });
    format!("data: {proposal}\n\ndata: {finish}\n\ndata: [DONE]\n\n")
}

fn inspect_images_tool_response(paths: Vec<&str>) -> String {
    let arguments = serde_json::to_string(&json!({
        "image_paths": paths,
        "goal": "Verify that both local images are present."
    }))
    .expect("serialize inspect_images arguments");
    let proposal = json!({
        "id": "inspect-local-tool",
        "model": "offline-model",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": "call-inspect-local",
                    "type": "function",
                    "function": { "name": "inspect_images", "arguments": arguments }
                }]
            },
            "finish_reason": null
        }]
    });
    let finish = json!({
        "id": "inspect-local-tool",
        "model": "offline-model",
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 10,
            "total_tokens": 110,
            "prompt_tokens_details": { "cached_tokens": 40 }
        }
    });
    format!("data: {proposal}\n\ndata: {finish}\n\ndata: [DONE]\n\n")
}

/// 测试模型配置独立于产品 TOML；Host Ready 后通过正式模型管理命令安装一次。
pub fn write_model_fixture(runtime_home: &Path, providers: Vec<Value>) {
    fs::create_dir_all(runtime_home).unwrap();
    fs::write(runtime_home.join("config.toml"), "schema_version=1\n[runtime.model_transport]\nconnect_timeout_ms=1000\nrequest_timeout_ms=10000\n").unwrap();
    fs::write(
        runtime_home.join("fixture-model-setup.json"),
        serde_json::to_vec(&providers).unwrap(),
    )
    .unwrap();
}

pub fn model_parameters(image: bool, reasoning: bool, projection: &str) -> Value {
    json!({
        "context_window_tokens":{"state":"known","value":8192}, "max_output_tokens":{"state":"known","value":4096},
        "max_input_tokens":{"state":"unknown"}, "reasoning_max_input_tokens":{"state":"unknown"}, "reasoning_max_output_tokens":{"state":"unknown"},
        "streaming":"supported", "tool_calls":"supported", "image_input":if image {"supported"} else {"unsupported"},
        "tool_choice":{"auto":"supported","none":"supported","required":"supported","named":"supported"},
        "tool_image_projection":projection, "reasoning":if reasoning {"supported"} else {"unsupported"},
        "reasoning_mode":if reasoning {"optional"} else {"unsupported"}, "reasoning_efforts":{}, "default_reasoning_effort":null
    })
}

pub fn provider_fixture(
    endpoint: &str,
    api_key: &str,
    provider_type: &str,
    protocol: &str,
    models: Vec<Value>,
) -> Value {
    let provider: assistant_protocol::ProviderType =
        serde_json::from_value(json!(provider_type)).expect("fixture provider type");
    json!({"connection": {"display_name":"Fixture provider","provider_type":provider_type,"endpoint":endpoint,"protocol_preference":protocol,"models_path":"/v1/models","discovery_format":provider.discovery_format()}, "api_key":api_key, "models":models})
}

pub fn write_config(home: &Path, endpoint: &str, api_key: &str) {
    write_model_fixture(
        home,
        vec![provider_fixture(
            endpoint,
            api_key,
            "local",
            "chat_completions",
            vec![
                json!({"model_id":"offline-model","parameters":model_parameters(false,false,"unsupported"),"purpose":"default"}),
                json!({"model_id":"offline-alternate","parameters":model_parameters(false,false,"unsupported")}),
            ],
        )],
    );
}

pub fn write_vllm_config(home: &Path, endpoint: &str, api_key: &str) {
    write_model_fixture(
        home,
        vec![provider_fixture(
            endpoint,
            api_key,
            "vllm",
            "chat_completions",
            vec![
                json!({"model_id":"offline-vllm","parameters":model_parameters(false,true,"unsupported"),"purpose":"default"}),
            ],
        )],
    );
}

pub fn write_responses_config(home: &Path, endpoint: &str, api_key: &str) {
    write_model_fixture(
        home,
        vec![provider_fixture(
            endpoint,
            api_key,
            "openai",
            "responses",
            vec![
                json!({"model_id":"offline-responses","parameters":model_parameters(false,false,"unsupported"),"purpose":"default"}),
            ],
        )],
    );
}

pub fn write_deepseek_responses_config(home: &Path, endpoint: &str, api_key: &str) {
    write_model_fixture(
        home,
        vec![provider_fixture(
            endpoint,
            api_key,
            "deepseek",
            "responses",
            vec![
                json!({"model_id":"deepseek-v4-pro","parameters":model_parameters(false,false,"unsupported"),"purpose":"default"}),
            ],
        )],
    );
}

pub fn write_qwen_image_config(home: &Path, endpoint: &str, api_key: &str) {
    write_model_fixture(
        home,
        vec![provider_fixture(
            endpoint,
            api_key,
            "dashscope_plan",
            "chat_completions",
            vec![
                json!({"model_id":"qwen3.8-max","parameters":model_parameters(true,true,"follow_up_user_message"),"purpose":"default"}),
            ],
        )],
    );
}

pub fn write_auxiliary_vision_config(home: &Path, endpoint: &str, api_key: &str) {
    write_model_fixture(
        home,
        vec![
            provider_fixture(
                endpoint,
                api_key,
                "local",
                "chat_completions",
                vec![
                    json!({"model_id":"offline-text","parameters":model_parameters(false,false,"unsupported"),"purpose":"default"}),
                ],
            ),
            provider_fixture(
                endpoint,
                api_key,
                "dashscope_plan",
                "chat_completions",
                vec![
                    json!({"model_id":"qwen3.8-max","parameters":model_parameters(true,true,"follow_up_user_message"),"purpose":"vision"}),
                ],
            ),
        ],
    );
    let mut document = fs::read_to_string(home.join("config.toml")).unwrap();
    document.push_str("\n[agent.vision]\ntimeout_ms=10000\nmax_output_tokens=1024\n");
    fs::write(home.join("config.toml"), document).unwrap();
}

pub struct HostProcess {
    child: Option<Child>,
    base_url: String,
    access_token: String,
}

/// 使用默认动态端口区间之外的夹具端口，避免迁移期间被本进程的出站 HTTP 连接占用。
/// 只用于测试，逐个 bind 核验；调用方持有监听到 spawn 前，绝不修改系统动态端口配置。
fn reserve_fixture_port() -> TcpListener {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    const START: usize = 16_000;
    const COUNT: usize = 16_000;
    for _ in 0..COUNT {
        let offset = (std::process::id() as usize + NEXT.fetch_add(1, Ordering::Relaxed)) % COUNT;
        let port = (START + offset) as u16;
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(socket) => return socket,
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {}
            Err(error) => panic!("reserve isolated Host port: {error}"),
        }
    }
    panic!("no isolated Host fixture port available")
}

impl HostProcess {
    pub fn start(runtime_home: &Path) -> Self {
        Self::start_inner(runtime_home, None, None, false, None, &[])
    }

    /// 只为测试子进程追加环境变量（如把钉钉入口指向本地假服务），不改变当前测试进程环境。
    pub fn start_with_env(runtime_home: &Path, envs: &[(&str, &str)]) -> Self {
        Self::start_inner(runtime_home, None, None, false, None, envs)
    }

    pub fn start_with_password(runtime_home: &Path, password: &str) -> Self {
        Self::start_inner(runtime_home, Some(password), None, false, None, &[])
    }

    pub fn start_with_client(runtime_home: &Path, client: &HttpClient) -> Self {
        Self::start_inner(runtime_home, None, Some(client), false, None, &[])
    }

    pub fn start_with_request_diagnostics(runtime_home: &Path) -> Self {
        Self::start_inner(runtime_home, None, None, true, None, &[])
    }

    /// 用复制后的正式二进制验证资源可移植性，不再从源码工作目录启动。
    pub fn start_with_executable(runtime_home: &Path, executable: &Path) -> Self {
        Self::start_inner(runtime_home, None, None, false, Some(executable), &[])
    }

    /// 用指定的旧版二进制启动，供跨版本升级验收生成旧库。
    pub fn start_executable_with_env(
        runtime_home: &Path,
        executable: &Path,
        envs: &[(&str, &str)],
    ) -> Self {
        Self::start_inner(runtime_home, None, None, false, Some(executable), envs)
    }

    fn start_inner(
        runtime_home: &Path,
        password: Option<&str>,
        http: Option<&HttpClient>,
        diagnostics: bool,
        executable: Option<&Path>,
        envs: &[(&str, &str)],
    ) -> Self {
        // 产品默认固定 7240；每个隔离夹具显式配置自己的空闲端口，避免并行用例争用。
        let path = runtime_home.join(if runtime_home.join("host.toml").exists() {
            "host.toml"
        } else {
            "config.toml"
        });
        let mut document = fs::read_to_string(&path)
            .unwrap_or_else(|_| "schema_version = 1\n".into())
            .parse::<toml_edit::DocumentMut>()
            .unwrap();
        let mut reservation = None;
        if document.get("host_access").is_none() {
            let socket = reserve_fixture_port();
            let config = assistant_protocol::HostAccessConfiguration {
                port: socket.local_addr().unwrap().port(),
                ..Default::default()
            };
            let section = toml::to_string(&config)
                .unwrap()
                .parse::<toml_edit::DocumentMut>()
                .unwrap();
            document["host_access"] = toml_edit::Item::Table(section.as_table().clone());
            fs::write(path, document.to_string()).unwrap();
            reservation = Some(socket);
        }
        // Runtime Home 与用户 Home 是不同的扫描来源。只隔离数据库不足以隔离 Skill；
        // 仅为测试子进程指定私有 Home，不改当前进程环境或真实用户目录，重启沿用同一路径。
        let user_directory = runtime_home.join("fixture-user-home");
        fs::create_dir_all(&user_directory).expect("create isolated test user directory");
        let mut command = Command::new(
            executable.unwrap_or_else(|| Path::new(env!("CARGO_BIN_EXE_ez-assistant-runtime"))),
        );
        if executable.is_some() {
            command.current_dir(runtime_home);
        }
        command.env(
            "EZ_ASSISTANT_REQUEST_DIAGNOSTICS",
            if diagnostics { "1" } else { "0" },
        );
        command.envs(envs.iter().copied());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            command
                .env("USERPROFILE", &user_directory)
                .creation_flags(0x08000000);
        }
        command
            .env("HOME", &user_directory)
            .arg("serve")
            .arg("--runtime-home")
            .arg(runtime_home)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if password.is_some() {
            command.arg("--password-stdin").stdin(Stdio::piped());
        }
        // 配置与目录准备全部完成后再释放端口；产品仍自行绑定，不增加继承 socket 的测试接口。
        drop(reservation);
        let mut child = command.spawn().expect("spawn Runtime Host");
        if let Some(password) = password {
            child
                .stdin
                .take()
                .expect("password stdin")
                .write_all(password.as_bytes())
                .expect("initialize test password");
        }
        let (base_url, access_token) = wait_until_ready_with_client(runtime_home, &mut child, http);
        let host = Self {
            child: Some(child),
            base_url,
            access_token,
        };
        let fixture_path = runtime_home.join("fixture-model-setup.json");
        if fixture_path.exists() {
            let providers: Vec<Value> =
                serde_json::from_slice(&fs::read(&fixture_path).unwrap()).unwrap();
            let mut client = host.connect();
            for fixture in providers {
                client.install_provider_fixture(&fixture);
            }
            fs::remove_file(fixture_path).unwrap();
        }
        host
    }

    pub fn connect(&self) -> Client {
        Client::connect(self.base_url.clone(), self.access_token.clone())
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn access_token(&self) -> &str {
        &self.access_token
    }

    pub fn kill(mut self) -> Output {
        let mut child = self.child.take().expect("owned Runtime Host");
        child.kill().expect("kill Runtime Host");
        child.wait_with_output().expect("wait killed Host")
    }

    pub fn wait(mut self) -> Output {
        self.child
            .take()
            .expect("owned Runtime Host")
            .wait_with_output()
            .expect("wait Runtime Host")
    }
}

impl Drop for HostProcess {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub struct Client {
    http: HttpClient,
    base_url: String,
    access_token: String,
    next_request: u64,
}

impl Client {
    pub fn connect(base_url: String, access_token: String) -> Self {
        Self {
            // 夹具只访问 loopback，不能受本机系统代理影响。
            http: HttpClient::builder()
                .no_proxy()
                .default_headers(compatibility_headers())
                .connect_timeout(Duration::from_secs(3))
                .timeout(Duration::from_secs(12))
                .build()
                .expect("HTTP client"),
            base_url,
            access_token,
            next_request: 1,
        }
    }

    pub fn install_provider_fixture(&mut self, fixture: &Value) -> Value {
        let provider = self.runtime("create_provider", json!({"connection":fixture["connection"],"credential":{"mode":"replace","value":fixture["api_key"]}}));
        self.runtime(
            "refresh_provider_models",
            json!({"provider_instance_id":provider["provider_instance_id"]}),
        );
        for model in fixture["models"].as_array().unwrap() {
            let selection = json!({"provider_instance_id":provider["provider_instance_id"],"model_id":model["model_id"]});
            self.runtime(
                "save_model_fixed_config",
                json!({"selection":selection,"parameters":model["parameters"]}),
            );
            match model["purpose"].as_str() {
                Some("default") => {
                    self.runtime("set_default_model", json!({"selection":selection}));
                }
                Some("vision") => {
                    self.runtime("set_auxiliary_vision_model", json!({"selection":selection}));
                }
                None => {}
                _ => panic!("unknown fixture model purpose"),
            }
        }
        provider["provider_instance_id"].clone()
    }

    /// 执行用例显式等待实际领取；队列协议用例必须直接使用 runtime("submit_input", …)。
    pub fn submit_started_input(&mut self, payload: Value) -> Value {
        let session_id = payload["session_id"].as_str().unwrap().to_owned();
        let mut accepted = self.runtime("submit_input", payload);
        if accepted["run"].is_null() {
            accepted["run"] =
                self.wait_for_input_run(&session_id, accepted["input_id"].as_str().unwrap());
        }
        accepted
    }

    pub fn wait_for_input_run(&mut self, session_id: &str, input_id: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let list = self.runtime(
                "list_runs",
                json!({"session_id":session_id,"input_id":input_id,"page":{"limit":1}}),
            );
            if let Some(run) = list["runs"]
                .as_array()
                .unwrap()
                .iter()
                .find(|run| run["input_id"] == input_id)
            {
                return run.clone();
            }
            assert!(
                Instant::now() < deadline,
                "Input {input_id} was not claimed"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn runtime(&mut self, command_type: &str, payload: Value) -> Value {
        let command = json!({
            "scope": "runtime",
            "payload": {
                "type": command_type,
                "payload": payload
            }
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        let result = loop {
            match self.try_request(command.clone()) {
                Ok(result) => break result,
                Err((_status, body))
                    if body["error"]["code"] == "snapshot_busy" && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(20));
                }
                Err((status, body)) => {
                    panic!("Runtime command `{command_type}` failed ({status}): {body}");
                }
            }
        };
        assert_eq!(result["scope"], "runtime");
        assert_eq!(result["payload"]["type"], command_type);
        result["payload"]["payload"].clone()
    }

    pub fn conversation(&mut self, session_id: &str) -> Value {
        let mut cursor: Option<String> = None;
        let mut items = Vec::new();
        let mut metadata = None;

        loop {
            let result = self.runtime(
                "list_conversation_page",
                json!({
                    "owner": { "type": "main_session", "session_id": session_id },
                    "cursor": cursor,
                    "limit": 100
                }),
            );
            let page = &result["snapshot"]["value"];
            assert!(
                page["items"].is_array(),
                "list_conversation_page returned a non-product projection: {result}"
            );
            if metadata.is_none() {
                metadata = Some((page["owner"].clone(), page["generation"].clone()));
            }
            let mut older = page["items"]
                .as_array()
                .expect("Conversation page items")
                .clone();
            older.append(&mut items);
            items = older;

            if !page["has_more"].as_bool().unwrap_or(false) {
                break;
            }
            cursor = Some(
                page["previous_cursor"]
                    .as_str()
                    .expect("previous cursor when Conversation has more pages")
                    .to_owned(),
            );
        }
        let (owner, generation) = metadata.expect("at least one Conversation page");

        json!({
            "owner": owner,
            "generation": generation,
            "items": items,
            "previous_cursor": null,
            "has_more": false
        })
    }

    pub fn wait_for_status(
        &mut self,
        context: &str,
        session_id: &str,
        run_id: &str,
        expected: &[&str],
    ) -> Value {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let run = self.runtime(
                "get_run",
                json!({ "session_id": session_id, "run_id": run_id }),
            )["run"]
                .clone();
            if expected.contains(&run["status"].as_str().expect("run status")) {
                return run;
            }
            let status = run["status"].as_str().expect("run status");
            assert!(
                !matches!(status, "completed" | "failed" | "cancelled" | "interrupted"),
                "{context}: Run {run_id} reached unexpected terminal state: {run}"
            );
            assert!(
                Instant::now() < deadline,
                "{context}: Run {run_id} did not reach {expected:?}; last snapshot: {run}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn request(&mut self, command: Value) -> Value {
        match self.try_request(command) {
            Ok(result) => result,
            Err((status, body)) => panic!("Runtime command failed ({status}): {body}"),
        }
    }

    pub fn try_request(&mut self, command: Value) -> Result<Value, (reqwest::StatusCode, Value)> {
        let request_id = format!("request-{}", self.next_request);
        self.next_request += 1;
        let response = self
            .http
            .post(format!("{}/commands", self.base_url))
            .bearer_auth(&self.access_token)
            .json(&json!({
                "request_id": request_id,
                "command": command
            }))
            .send()
            .expect("send Runtime command");
        let status = response.status();
        let body: Value = response.json().expect("decode Runtime command response");
        if !status.is_success() {
            return Err((status, body));
        }
        assert_eq!(body["request_id"], request_id);
        Ok(body["result"].clone())
    }
}

fn wait_until_ready(runtime_home: &Path, child: &mut Child) -> (String, String) {
    wait_until_ready_with_client(runtime_home, child, None)
}
fn wait_until_ready_with_client(
    runtime_home: &Path,
    child: &mut Child,
    client: Option<&HttpClient>,
) -> (String, String) {
    // 对齐产品普通冷启动预算；合跑时大体积 debug 映像的身份摘要也在发布 discovery 前完成。
    let deadline = Instant::now() + Duration::from_secs(60);
    let discovery_path = runtime_home.join("run/runtime.json");
    // 与产品本机客户端一致，隔离就绪探测不经过用户的系统代理。
    let default_http = HttpClient::builder()
        .no_proxy()
        .connect_timeout(Duration::from_millis(200))
        .timeout(Duration::from_millis(500))
        .build()
        .expect("readiness client");
    let http = client.unwrap_or(&default_http);
    let mut last_probe = "discovery not yet published".to_owned();
    loop {
        if let Ok(bytes) = fs::read(&discovery_path)
            && let Ok(discovery) = serde_json::from_slice::<Value>(&bytes)
            && let (Some(base_url), Some(access_token)) = (
                discovery["address"].as_str(),
                discovery["access_token"].as_str(),
            )
        {
            match http
                .get(format!("{base_url}/health"))
                .bearer_auth(access_token)
                .send()
            {
                Ok(response) => {
                    let status = response.status();
                    match response.json::<Value>() {
                        Ok(health) => {
                            if status.is_success() && health["status"] == "ready" {
                                return (base_url.to_owned(), access_token.to_owned());
                            }
                            last_probe = format!("HTTP {status}: {health}");
                        }
                        Err(error) => last_probe = format!("HTTP {status}: {error}"),
                    }
                }
                Err(error) => last_probe = error.to_string(),
            }
        }
        let exited = child.try_wait().expect("poll Runtime Host");
        if exited.is_some() || Instant::now() >= deadline {
            // 夹具在构造 HostProcess 前也必须由 owner 回收，不能因断言留下后台 Host。
            let status = exited.unwrap_or_else(|| {
                let _ = child.kill();
                child.wait().expect("reap startup fixture")
            });
            let mut stdout = String::new();
            let mut stderr = String::new();
            if let Some(pipe) = child.stdout.take() {
                let _ = pipe.take(65536).read_to_string(&mut stdout);
            }
            if let Some(pipe) = child.stderr.take() {
                let _ = pipe.take(65536).read_to_string(&mut stderr);
            }
            panic!(
                "Runtime Host did not become ready ({status}); last probe: {last_probe}\nstdout:\n{stdout}\nstderr:\n{stderr}"
            );
        }
        thread::sleep(Duration::from_millis(10));
    }
}
