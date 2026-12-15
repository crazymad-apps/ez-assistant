//! 测试专用的本地假飞书服务，只在需要飞书链路的集成测试中以 `#[path]` 引入。
//!
//! 来信与接口形状取自 v0.35.0 F03 M0 对真实自建应用的实测和官方 SDK。覆盖长连接（二进制帧、
//! 确认、分包）、应用令牌、发送与原生回复（含幂等标识）、上传、来信附件和姓名查询。
//! 服务只绑定 loopback，线程由 [`FakeFeishu`] 独占，Drop 时关闭。

#![allow(dead_code)]

use std::{
    collections::HashMap,
    net::TcpListener,
    sync::{Arc, Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Multipart, Path, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use prost::Message as _;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

pub const TENANT: &str = "tenant-1";

#[derive(Clone, PartialEq, prost::Message)]
struct Header {
    #[prost(string, required, tag = "1")]
    key: String,
    #[prost(string, required, tag = "2")]
    value: String,
}

#[derive(Clone, PartialEq, prost::Message)]
struct Frame {
    #[prost(uint64, required, tag = "1")]
    seq_id: u64,
    #[prost(uint64, required, tag = "2")]
    log_id: u64,
    #[prost(int32, required, tag = "3")]
    service: i32,
    #[prost(int32, required, tag = "4")]
    method: i32,
    #[prost(message, repeated, tag = "5")]
    headers: Vec<Header>,
    #[prost(bytes = "vec", optional, tag = "8")]
    payload: Option<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct Sent {
    pub message_id: String,
    pub recipient: Option<String>,
    pub reply_to: Option<String>,
    pub msg_type: String,
    pub content: Value,
}

#[derive(Default)]
struct FakeState {
    base_url: String,
    app_id: String,
    secret: String,
    names: HashMap<String, String>,
    /// 可以按标识读取的群消息。
    messages: HashMap<String, Value>,
    connections: Vec<mpsc::UnboundedSender<Option<Frame>>>,
    acks: usize,
    pings: usize,
    sent: Vec<Sent>,
    uuids: HashMap<String, String>,
    /// 接下来若干次发送已被接纳但不返回响应。
    lost_responses: usize,
    recalled: Vec<String>,
    uploads: HashMap<String, (String, usize)>,
    resources: HashMap<String, Vec<u8>>,
    next_id: u64,
    /// 扫码进度依次返回的结果；最后一项重复返回。
    registration: Vec<Value>,
}

type Shared = Arc<Mutex<FakeState>>;

pub struct FakeFeishu {
    base_url: String,
    shared: Shared,
    shutdown: Option<oneshot::Sender<()>>,
    owner: Option<thread::JoinHandle<()>>,
}

impl FakeFeishu {
    pub fn start(app_id: &str, secret: &str, names: &[(&str, &str)]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake Feishu");
        listener.set_nonblocking(true).expect("nonblocking");
        let base_url = format!("http://{}", listener.local_addr().expect("address"));
        let shared = Arc::new(Mutex::new(FakeState {
            base_url: base_url.clone(),
            app_id: app_id.to_owned(),
            secret: secret.to_owned(),
            names: names
                .iter()
                .map(|(id, name)| ((*id).to_owned(), (*name).to_owned()))
                .collect(),
            ..FakeState::default()
        }));
        let app = Router::new()
            .route("/callback/ws/endpoint", post(endpoint))
            .route("/oauth/v1/app/registration", post(registration))
            .route("/ws", get(connect))
            .route(
                "/open-apis/auth/v3/tenant_access_token/internal",
                post(token),
            )
            .route("/open-apis/im/v1/messages", post(create))
            .route("/open-apis/im/v1/messages/{id}", get(message))
            .route("/open-apis/im/v1/messages/{id}/reply", post(reply))
            .route("/open-apis/im/v1/chats/{id}", get(chat))
            .route("/open-apis/bot/v3/info", get(bot))
            .route(
                "/open-apis/im/v1/messages/{id}/resources/{key}",
                get(resource),
            )
            .route("/open-apis/im/v1/images", post(upload_image))
            .route("/open-apis/im/v1/files", post(upload_file))
            .route("/open-apis/contact/v3/users/{id}", get(user))
            .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
            .with_state(shared.clone());
        let (shutdown, stopped) = oneshot::channel();
        let owner = thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("fake Feishu runtime")
                .block_on(async move {
                    let listener =
                        tokio::net::TcpListener::from_std(listener).expect("Tokio listener");
                    tokio::select! {
                        result = axum::serve(listener, app) => result.expect("serve fake Feishu"),
                        _ = stopped => {}
                    }
                });
        });
        Self {
            base_url,
            shared,
            shutdown: Some(shutdown),
            owner: Some(owner),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn lock(&self) -> MutexGuard<'_, FakeState> {
        self.shared.lock().expect("fake Feishu state")
    }

    fn wait(&self, what: &str, ready: impl Fn(&FakeState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !ready(&self.lock()) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn wait_connected(&self) {
        self.wait("Feishu connection and ping", |s| {
            !s.connections.is_empty() && s.pings > 0
        });
    }

    pub fn drop_connections(&self) {
        let mut state = self.lock();
        state.pings = 0;
        for connection in state.connections.drain(..) {
            let _ = connection.send(None);
        }
    }

    /// 推送一条单聊来信并等待确认；内容按 `parts` 拆成多个分包。
    pub fn push(&self, event: &Value, parts: usize) {
        let bytes = event.to_string().into_bytes();
        let expected = self.lock().acks + 1;
        let size = bytes.len().div_ceil(parts);
        let id = event["header"]["event_id"].as_str().unwrap_or("event");
        let header = |key: &str, value: String| Header {
            key: key.to_owned(),
            value,
        };
        {
            let state = self.lock();
            let connection = state.connections.first().expect("established connection");
            for (index, chunk) in bytes.chunks(size).enumerate() {
                let frame = Frame {
                    method: 1,
                    headers: vec![
                        header("type", "event".to_owned()),
                        header("message_id", id.to_owned()),
                        header("sum", parts.to_string()),
                        header("seq", index.to_string()),
                    ],
                    payload: Some(chunk.to_vec()),
                    ..Frame::default()
                };
                connection.send(Some(frame)).expect("connection alive");
            }
        }
        self.wait("event acknowledgement", |s| s.acks >= expected);
    }

    /// 登记一条没有推送给机器人、但可以按标识读取的群消息。
    pub fn register_message(&self, id: &str, kind: &str, content: Value) {
        self.lock().messages.insert(
            id.to_owned(),
            json!({"message_id": id, "msg_type": kind, "body": {"content": content.to_string()}}),
        );
    }

    pub fn register_resource(&self, key: &str, bytes: &[u8]) {
        self.lock().resources.insert(key.to_owned(), bytes.to_vec());
    }

    /// 换成同一组织的另一个应用。
    pub fn switch_app(&self, app_id: &str, secret: &str) {
        let mut state = self.lock();
        state.app_id = app_id.to_owned();
        state.secret = secret.to_owned();
        state.pings = 0;
    }

    /// 设置扫码后依次返回的进度。
    pub fn script_registration(&self, steps: Vec<Value>) {
        self.lock().registration = steps;
    }

    /// 主人确认后返回的应用凭据。
    pub fn created_app(&self, owner: &str) -> Value {
        let state = self.lock();
        json!({"client_id": state.app_id, "client_secret": state.secret,
            "user_info": {"open_id": owner.replacen("on_", "ou_", 1), "tenant_brand": "feishu"}})
    }

    pub fn set_name(&self, open_id: &str, name: Option<&str>) {
        let mut state = self.lock();
        match name {
            Some(name) => state.names.insert(open_id.to_owned(), name.to_owned()),
            None => state.names.remove(open_id),
        };
    }

    pub fn lose_responses(&self, count: usize) {
        self.lock().lost_responses = count;
    }

    /// 撤回一条消息，之后对它的回复会被拒绝。
    pub fn recall(&self, message_id: &str) {
        self.lock().recalled.push(message_id.to_owned());
    }

    pub fn sent(&self) -> Vec<Sent> {
        self.lock().sent.clone()
    }

    pub fn wait_sent(&self, count: usize) -> Vec<Sent> {
        self.wait("sent messages", |s| s.sent.len() >= count);
        self.sent()
    }

    /// 上传资源的文件类型与大小。
    pub fn upload(&self, key: &str) -> (String, usize) {
        self.lock().uploads[key].clone()
    }
}

impl Drop for FakeFeishu {
    fn drop(&mut self) {
        self.drop_connections();
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(owner) = self.owner.take() {
            let _ = owner.join();
        }
    }
}

/// 一条来自本组织用户的单聊事件。
pub fn message_event(sender: &str, message_id: &str, kind: &str, content: Value) -> Value {
    json!({
        "schema": "2.0",
        "header": {"event_id": format!("event-{message_id}"), "event_type": "im.message.receive_v1", "tenant_key": TENANT},
        "event": {
            "sender": {"sender_id": {"open_id": sender.replacen("on_", "ou_", 1), "union_id": sender}, "sender_type": "user", "tenant_key": TENANT},
            "message": {"message_id": message_id, "chat_id": "oc_1", "chat_type": "p2p",
                "message_type": kind, "content": content.to_string()},
        },
    })
}

pub const GROUP: &str = "oc_group";
const BOT: &str = "ou_bot";

/// 一条 @ 了机器人的群文字消息；`text` 中用 `@_user_1` 表示机器人。
pub fn group_event(sender: &str, message_id: &str, text: &str) -> Value {
    let mut event = message_event(sender, message_id, "text", json!({"text": text}));
    event["event"]["message"]["chat_type"] = json!("group");
    event["event"]["message"]["chat_id"] = json!(GROUP);
    event["event"]["message"]["mentions"] = json!([
        {"key": "@_user_1", "id": {"open_id": BOT}, "mentioned_type": "bot", "name": "采购助理"}]);
    event
}

async fn bot(headers: HeaderMap) -> Response {
    if !authorized(&headers) {
        return failure(99_991_663);
    }
    Json(json!({"code": 0, "bot": {"open_id": BOT}})).into_response()
}

async fn chat(Path(id): Path<String>) -> Response {
    assert_eq!(id, GROUP);
    Json(json!({"code": 0, "data": {"name": "采购群"}})).into_response()
}

async fn message(State(shared): State<Shared>, Path(id): Path<String>) -> Response {
    match shared.lock().unwrap().messages.get(&id) {
        Some(message) => Json(json!({"code": 0, "data": {"items": [message]}})).into_response(),
        None => failure(230_002),
    }
}

fn failure(code: i64) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"code": code, "msg": "fake error"})),
    )
        .into_response()
}

fn authorized(headers: &HeaderMap) -> bool {
    headers
        .get("authorization")
        .is_some_and(|value| value == "Bearer fake-token")
}

async fn endpoint(State(shared): State<Shared>, Json(body): Json<Value>) -> Json<Value> {
    let state = shared.lock().unwrap();
    if body["AppID"] != state.app_id || body["AppSecret"] != state.secret {
        return Json(json!({"code": 1_000_040_345, "msg": "app_id or app_secret is invalid"}));
    }
    let url = state.base_url.replacen("http", "ws", 1) + "/ws?device_id=1&service_id=7";
    Json(json!({"code": 0, "data": {"URL": url, "ClientConfig": {"PingInterval": 90}}}))
}

async fn registration(
    State(shared): State<Shared>,
    axum::extract::Form(form): axum::extract::Form<HashMap<String, String>>,
) -> Json<Value> {
    let mut state = shared.lock().unwrap();
    if form["action"] == "begin" {
        return Json(
            json!({"device_code": "device-secret", "interval": 1, "expires_in": 600,
            "verification_uri_complete": format!("{}/page/launcher?user_code=AB", state.base_url)}),
        );
    }
    assert_eq!(form["device_code"], "device-secret");
    Json(if state.registration.len() > 1 {
        state.registration.remove(0)
    } else {
        state.registration[0].clone()
    })
}

async fn connect(State(shared): State<Shared>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| serve(shared, socket))
}

async fn serve(shared: Shared, mut socket: WebSocket) {
    let (frames, mut outgoing) = mpsc::unbounded_channel();
    shared.lock().unwrap().connections.push(frames);
    loop {
        tokio::select! {
            frame = outgoing.recv() => match frame {
                Some(Some(frame)) => {
                    if socket.send(Message::Binary(frame.encode_to_vec().into())).await.is_err() {
                        return;
                    }
                }
                _ => {
                    let _ = socket.send(Message::Close(None)).await;
                    return;
                }
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Binary(bytes))) => {
                    let frame = Frame::decode(bytes).expect("client frame");
                    let mut state = shared.lock().unwrap();
                    if frame.method == 0 {
                        assert_eq!(frame.service, 7, "ping carries the assigned service");
                        state.pings += 1;
                    } else {
                        assert_eq!(frame.payload.as_deref(), Some(br#"{"code":200}"#.as_slice()));
                        state.acks += 1;
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                Some(Ok(_)) => {}
            },
        }
    }
}

async fn token(State(shared): State<Shared>, Json(body): Json<Value>) -> Json<Value> {
    let state = shared.lock().unwrap();
    if body["app_secret"] != state.secret {
        return Json(json!({"code": 10014, "msg": "app secret invalid"}));
    }
    Json(json!({"code": 0, "tenant_access_token": "fake-token", "expire": 7200}))
}

async fn create(
    State(shared): State<Shared>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let is_group = body["receive_id"].as_str().unwrap().starts_with("oc_");
    let expected = if is_group { "chat_id" } else { "union_id" };
    assert_eq!(query["receive_id_type"], expected);
    record(shared, headers, None, body).await
}

async fn reply(
    State(shared): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    record(shared, headers, Some(id), body).await
}

async fn record(
    shared: Shared,
    headers: HeaderMap,
    reply_to: Option<String>,
    body: Value,
) -> Response {
    if !authorized(&headers) {
        return failure(99_991_663);
    }
    let (id, lost) = {
        let mut state = shared.lock().unwrap();
        if reply_to
            .as_ref()
            .is_some_and(|id| state.recalled.contains(id))
        {
            return failure(230_011);
        }
        let uuid = body["uuid"].as_str().expect("uuid").to_owned();
        assert!(uuid.len() <= 50);
        // 同一幂等标识只投递一次，重复请求返回首次的消息 ID。
        let id = match state.uuids.get(&uuid) {
            Some(id) => id.clone(),
            None => {
                state.next_id += 1;
                let id = format!("om_bot_{}", state.next_id);
                state.uuids.insert(uuid, id.clone());
                state.sent.push(Sent {
                    message_id: id.clone(),
                    recipient: body["receive_id"].as_str().map(str::to_owned),
                    reply_to,
                    msg_type: body["msg_type"].as_str().unwrap().to_owned(),
                    content: serde_json::from_str(body["content"].as_str().unwrap()).unwrap(),
                });
                id
            }
        };
        let lost = state.lost_responses > 0;
        state.lost_responses = state.lost_responses.saturating_sub(1);
        (id, lost)
    };
    if lost {
        // 网关错误与响应丢失对客户端是同一种情况：不知道是否已发出。
        return StatusCode::BAD_GATEWAY.into_response();
    }
    Json(json!({"code": 0, "data": {"message_id": id}})).into_response()
}

async fn upload_image(state: State<Shared>, headers: HeaderMap, form: Multipart) -> Response {
    upload(state, headers, form, "image_key").await
}

async fn upload_file(state: State<Shared>, headers: HeaderMap, form: Multipart) -> Response {
    upload(state, headers, form, "file_key").await
}

async fn upload(
    State(shared): State<Shared>,
    headers: HeaderMap,
    mut form: Multipart,
    key_name: &str,
) -> Response {
    if !authorized(&headers) {
        return failure(99_991_663);
    }
    let (mut kind, mut size) = (String::new(), 0);
    while let Some(field) = form.next_field().await.expect("multipart") {
        match field.name() {
            Some("file_type" | "image_type") => kind = field.text().await.unwrap(),
            Some("file" | "image") => size = field.bytes().await.unwrap().len(),
            _ => {}
        }
    }
    let mut state = shared.lock().unwrap();
    state.next_id += 1;
    let key = format!("{key_name}_{}", state.next_id);
    state.uploads.insert(key.clone(), (kind, size));
    Json(json!({"code": 0, "data": {key_name: key}})).into_response()
}

async fn resource(
    State(shared): State<Shared>,
    Path((_, key)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let expected = if key.starts_with("img") {
        "image"
    } else {
        "file"
    };
    if !authorized(&headers) || query.get("type").is_none_or(|kind| kind != expected) {
        return failure(234_001);
    }
    match shared.lock().unwrap().resources.get(&key) {
        Some(bytes) => bytes.clone().into_response(),
        None => failure(234_003),
    }
}

async fn user(
    State(shared): State<Shared>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    // 两种标识指向同一个人：应用内的 `ou_x` 与跨应用的 `on_x`。
    let prefix = if query["user_id_type"] == "open_id" {
        "ou_"
    } else {
        "on_"
    };
    let Some(person) = id.strip_prefix(prefix) else {
        return failure(99_992_351);
    };
    let union_id = format!("on_{person}");
    match shared.lock().unwrap().names.get(&union_id) {
        Some(name) => {
            Json(json!({"code": 0, "data": {"user": {"name": name, "union_id": union_id}}}))
                .into_response()
        }
        None => failure(41_050),
    }
}
