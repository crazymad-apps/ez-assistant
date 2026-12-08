//! 测试专用的本地假钉钉服务，只在需要钉钉链路的集成测试中以 `#[path]` 引入。
//!
//! wire 形状来自 v0.35.0 F01 M0 对真实企业内部应用机器人的实测（2026-12-01），覆盖：
//! Stream 连接开放与一次性 ticket、WebSocket 推送／ACK／ping／disconnect、应用访问令牌、
//! 单聊批量发送与已读查询、`oapi` 媒体上传，以及机器人来信附件下载。
//!
//! 它不是产品 fake 模式：服务只绑定 loopback，生命周期属于持有 [`FakeDingTalk`] 的测试，
//! Drop 时停止服务并等待所属线程退出。测试通过同步方法注入来信与故障、读取记录；
//! 所有等待都有显式超时，不依赖 sleep 猜测顺序。

// 各测试只用到部分构造器与观察方法。
#![allow(dead_code)]

use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::TcpListener,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Multipart, Path, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

/// 钉钉 Stream 文档规定 ticket 的有效期。
const TICKET_TTL: Duration = Duration::from_secs(90);
/// M0 实测：`oapi` 媒体上传超过约 20MB 时由平台网关直接返回 413。
pub const UPLOAD_LIMIT_BYTES: usize = 20 * 1024 * 1024;
const BOT_TOPIC: &str = "/v1.0/im/bot/messages/get";

/// 下一次单聊发送要注入的故障，按注入顺序逐次消费。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SendFault {
    /// 成功响应，但账号出现在 `flowControlledStaffIdList` 中（平台限流的真实表现）。
    FlowControlled,
    /// 400 `staffId.notExisted`，对应主人已离开组织等明确拒绝。
    StaffNotExisted,
    /// 500，可重试的服务端错误。
    ServerError,
    /// 已记录为发出，但永不响应；用于模拟“请求已写出、结果未知”。
    Hang,
}

/// 测试读取到的一次发送记录。
#[derive(Clone, Debug)]
pub struct SentMessage {
    pub user_ids: Vec<String>,
    /// 发到群时的群标识；单聊为空。
    pub group: Option<String>,
    pub msg_key: String,
    /// 已解析的 `msgParam`；平台要求它是 JSON 字符串。
    pub msg_param: Value,
    pub process_query_key: Option<String>,
}

/// 一次媒体上传记录。
#[derive(Clone, Debug)]
pub struct UploadedMedia {
    pub media_id: String,
    pub media_type: String,
    pub file_name: String,
    pub bytes: Vec<u8>,
}

/// 假钉钉服务。服务线程与 Tokio runtime 由本值独占，Drop 时关闭。
pub struct FakeDingTalk {
    base_url: String,
    shared: Arc<Shared>,
    shutdown: Option<oneshot::Sender<()>>,
    owner: Option<thread::JoinHandle<()>>,
}

struct Shared {
    state: Mutex<FakeState>,
    /// 记录类状态（连接、ACK、发送、上传）变化时通知同步等待者。
    changed: Condvar,
}

/// 服务内的全部可变状态；只在短临界区内访问，不跨 `.await` 持锁。
struct FakeState {
    base_url: String,
    client_id: String,
    client_secret: String,
    staff: HashSet<String>,
    tickets: HashMap<String, Instant>,
    tokens: HashSet<String>,
    connections: Vec<Connection>,
    responses: Vec<Value>,
    sent: Vec<SentMessage>,
    uploads: Vec<UploadedMedia>,
    downloads: HashMap<String, Vec<u8>>,
    send_faults: VecDeque<SendFault>,
    open_requests: usize,
    token_requests: usize,
    next_id: u64,
}

struct Connection {
    id: u64,
    frames: mpsc::UnboundedSender<ServerFrame>,
}

enum ServerFrame {
    Text(String),
    Close,
}

impl FakeDingTalk {
    /// 以给定应用凭据启动；`staff` 是可接收单聊的本组织用户 ID。
    pub fn start(client_id: &str, client_secret: &str, staff: &[&str]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake DingTalk");
        listener
            .set_nonblocking(true)
            .expect("nonblocking fake DingTalk");
        let base_url = format!(
            "http://{}",
            listener.local_addr().expect("fake DingTalk address")
        );
        let shared = Arc::new(Shared {
            state: Mutex::new(FakeState {
                base_url: base_url.clone(),
                client_id: client_id.to_owned(),
                client_secret: client_secret.to_owned(),
                staff: staff.iter().map(|s| (*s).to_owned()).collect(),
                tickets: HashMap::new(),
                tokens: HashSet::new(),
                connections: Vec::new(),
                responses: Vec::new(),
                sent: Vec::new(),
                uploads: Vec::new(),
                downloads: HashMap::new(),
                send_faults: VecDeque::new(),
                open_requests: 0,
                token_requests: 0,
                next_id: 1,
            }),
            changed: Condvar::new(),
        });
        let app = Router::new()
            .route("/v1.0/oauth2/accessToken", post(access_token))
            .route("/v1.0/gateway/connections/open", post(open_connection))
            .route("/connect", get(connect))
            .route("/v1.0/robot/oToMessages/batchSend", post(batch_send))
            .route("/v1.0/robot/groupMessages/send", post(batch_send))
            .route("/v1.0/robot/oToMessages/readStatus", get(read_status))
            .route("/v1.0/robot/messageFiles/download", post(download_url))
            .route("/files/{code}", get(download_file))
            .route("/media/upload", post(upload_media))
            // 允许超过平台上限的请求体进入处理函数，由它按真实平台返回 413。
            .layer(DefaultBodyLimit::max(4 * UPLOAD_LIMIT_BYTES))
            .with_state(shared.clone());
        let (shutdown, shutdown_receiver) = oneshot::channel();
        let owner = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("fake DingTalk runtime");
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener)
                    .expect("fake DingTalk Tokio listener");
                tokio::select! {
                    result = axum::serve(listener, app) => result.expect("serve fake DingTalk"),
                    _ = shutdown_receiver => {}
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

    /// `api.dingtalk.com` 与 `oapi.dingtalk.com` 在测试中共用这一个地址。
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// 等待至少 `count` 条 Stream 连接已建立。
    pub fn wait_connections(&self, count: usize, timeout: Duration) {
        drop(self.wait_until(timeout, "Stream connections", |s| {
            s.connections.len() >= count
        }));
    }

    pub fn connection_count(&self) -> usize {
        self.lock().connections.len()
    }

    /// 向一条已建立的连接推送机器人单聊来信，返回帧的 `messageId`。
    ///
    /// 平台对同一应用的多条连接随机选一条推送；这里固定推给最早的连接，保持测试可复现。
    pub fn push_bot_message(&self, data: &Value) -> String {
        let mut state = self.lock();
        let message_id = format!("stream-{}", state.allocate());
        let frame = json!({
            "specVersion": "1.0",
            "type": "CALLBACK",
            "headers": {
                "appId": state.client_id,
                "contentType": "application/json",
                "messageId": message_id,
                "time": now_ms().to_string(),
                "topic": BOT_TOPIC,
            },
            "data": data.to_string(),
        });
        state.send_first(frame);
        message_id
    }

    /// 发送平台心跳，返回帧的 `messageId`；客户端须原样回显 `opaque`。
    pub fn ping(&self) -> String {
        let mut state = self.lock();
        let message_id = format!("ping-{}", state.allocate());
        let frame = json!({
            "specVersion": "1.0",
            "type": "SYSTEM",
            "headers": {
                "contentType": "application/json",
                "messageId": message_id,
                "time": now_ms().to_string(),
                "topic": "ping",
            },
            "data": json!({"opaque": message_id}).to_string(),
        });
        state.send_first(frame);
        message_id
    }

    /// 平台主动下线全部连接：先发 `disconnect` 系统帧，再关闭 WebSocket。
    ///
    /// 真实平台约 10 秒后断开；测试只关心客户端能识别并重连，因此立即关闭。
    pub fn disconnect_all(&self, reason: &str) {
        let mut state = self.lock();
        let frame = json!({
            "specVersion": "1.0",
            "type": "SYSTEM",
            "headers": {"contentType": "application/json", "topic": "disconnect"},
            "data": json!({"reason": reason}).to_string(),
        })
        .to_string();
        for connection in state.connections.drain(..) {
            let _ = connection.frames.send(ServerFrame::Text(frame.clone()));
            let _ = connection.frames.send(ServerFrame::Close);
        }
        self.shared.changed.notify_all();
    }

    /// 不发任何系统帧直接断开，模拟网络中断。
    pub fn drop_all_connections(&self) {
        let mut state = self.lock();
        for connection in state.connections.drain(..) {
            let _ = connection.frames.send(ServerFrame::Close);
        }
        self.shared.changed.notify_all();
    }

    /// 等待客户端对指定帧的应答并返回应答 JSON。
    pub fn wait_response(&self, message_id: &str, timeout: Duration) -> Value {
        let state = self.wait_until(timeout, "Stream response", |s| {
            s.responses
                .iter()
                .any(|r| r["headers"]["messageId"] == message_id)
        });
        state
            .responses
            .iter()
            .find(|r| r["headers"]["messageId"] == message_id)
            .cloned()
            .expect("response present after wait")
    }

    /// 让已签发的令牌全部失效，下一次 OpenAPI 调用会得到令牌无效错误。
    pub fn expire_tokens(&self) {
        self.lock().tokens.clear();
    }

    /// 修改平台侧的应用 Secret，模拟主人在开放平台重置凭据。
    pub fn rotate_secret(&self, secret: &str) {
        self.lock().client_secret = secret.to_owned();
    }

    /// 换成另一个应用，模拟主人改用新机器人。
    pub fn switch_app(&self, client_id: &str, secret: &str) {
        let mut state = self.lock();
        state.client_id = client_id.to_owned();
        state.client_secret = secret.to_owned();
        state.tokens.clear();
    }

    pub fn inject_send_fault(&self, fault: SendFault) {
        self.lock().send_faults.push_back(fault);
    }

    /// 登记一个来信附件，返回可放进来信 `downloadCode` 的值。
    pub fn register_download(&self, bytes: Vec<u8>) -> String {
        let mut state = self.lock();
        let code = format!("download-{}", state.allocate());
        state.downloads.insert(code.clone(), bytes);
        code
    }

    pub fn sent_messages(&self) -> Vec<SentMessage> {
        self.lock().sent.clone()
    }

    /// 等待累计发送记录达到 `count` 条后返回全部记录。
    pub fn wait_sent(&self, count: usize, timeout: Duration) -> Vec<SentMessage> {
        self.wait_until(timeout, "sent messages", |s| s.sent.len() >= count)
            .sent
            .clone()
    }

    pub fn uploads(&self) -> Vec<UploadedMedia> {
        self.lock().uploads.clone()
    }

    pub fn open_requests(&self) -> usize {
        self.lock().open_requests
    }

    pub fn token_requests(&self) -> usize {
        self.lock().token_requests
    }

    fn lock(&self) -> MutexGuard<'_, FakeState> {
        self.shared
            .state
            .lock()
            .expect("fake DingTalk state poisoned")
    }

    fn wait_until(
        &self,
        timeout: Duration,
        what: &str,
        ready: impl Fn(&FakeState) -> bool,
    ) -> MutexGuard<'_, FakeState> {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock();
        while !ready(&state) {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .unwrap_or_else(|| panic!("timed out waiting for fake DingTalk {what}"));
            state = self
                .shared
                .changed
                .wait_timeout(state, remaining)
                .expect("fake DingTalk state poisoned")
                .0;
        }
        state
    }
}

impl Drop for FakeDingTalk {
    fn drop(&mut self) {
        self.drop_all_connections();
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(owner) = self.owner.take() {
            let _ = owner.join();
        }
    }
}

impl FakeState {
    fn allocate(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn send_first(&mut self, frame: Value) {
        let connection = self
            .connections
            .first()
            .expect("push requires an established Stream connection");
        connection
            .frames
            .send(ServerFrame::Text(frame.to_string()))
            .expect("Stream connection task alive");
    }

    fn authorized(&self, headers: &HeaderMap) -> bool {
        headers
            .get("x-acs-dingtalk-access-token")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|token| self.tokens.contains(token))
    }
}

/// 真实 OpenAPI 的错误体形状：`{"requestid","code","message"}`。
fn api_error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({"requestid": "fake-request", "code": code, "message": message})),
    )
        .into_response()
}

fn invalid_token() -> Response {
    api_error(
        StatusCode::BAD_REQUEST,
        "InvalidAuthentication",
        "不合法的access_token",
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TokenRequest {
    app_key: String,
    app_secret: String,
}

async fn access_token(
    State(shared): State<Arc<Shared>>,
    Json(request): Json<TokenRequest>,
) -> Response {
    let mut state = shared.state.lock().expect("fake DingTalk state poisoned");
    state.token_requests += 1;
    if request.app_key != state.client_id || request.app_secret != state.client_secret {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalidClientIdOrSecret",
            "无效的clientId或者clientSecret",
        );
    }
    let token = format!("token-{}", state.allocate());
    state.tokens.insert(token.clone());
    Json(json!({"accessToken": token, "expireIn": 7200})).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenRequest {
    client_id: String,
    client_secret: String,
    subscriptions: Vec<Subscription>,
}

#[derive(Deserialize)]
struct Subscription {
    #[serde(rename = "type")]
    kind: String,
    topic: String,
}

async fn open_connection(
    State(shared): State<Arc<Shared>>,
    Json(request): Json<OpenRequest>,
) -> Response {
    let mut state = shared.state.lock().expect("fake DingTalk state poisoned");
    state.open_requests += 1;
    if request.client_id != state.client_id || request.client_secret != state.client_secret {
        return api_error(StatusCode::UNAUTHORIZED, "authFailed", "鉴权失败");
    }
    if !request
        .subscriptions
        .iter()
        .any(|s| s.kind == "CALLBACK" && s.topic == BOT_TOPIC)
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalidParameter",
            "未订阅机器人消息",
        );
    }
    let ticket = format!("ticket-{}", state.allocate());
    state.tickets.insert(ticket.clone(), Instant::now());
    let endpoint = format!("{}/connect", state.base_url.replacen("http", "ws", 1));
    Json(json!({"endpoint": endpoint, "ticket": ticket})).into_response()
}

#[derive(Deserialize)]
struct ConnectQuery {
    ticket: String,
}

async fn connect(
    State(shared): State<Arc<Shared>>,
    Query(query): Query<ConnectQuery>,
    upgrade: WebSocketUpgrade,
) -> Response {
    // ticket 一次性且 90 秒内有效；校验与移除在同一临界区完成。
    let valid = {
        let mut state = shared.state.lock().expect("fake DingTalk state poisoned");
        state
            .tickets
            .remove(&query.ticket)
            .is_some_and(|issued| issued.elapsed() <= TICKET_TTL)
    };
    if !valid {
        return api_error(StatusCode::UNAUTHORIZED, "invalidTicket", "ticket 无效");
    }
    upgrade.on_upgrade(move |socket| serve_connection(shared, socket))
}

/// 每条 WebSocket 连接一个任务：把测试注入的帧写出，并收集客户端应答。
///
/// 任务属于该连接；连接关闭或服务关闭（runtime 结束）时退出，并从连接表中移除自身。
async fn serve_connection(shared: Arc<Shared>, mut socket: WebSocket) {
    let (frames, mut outgoing) = mpsc::unbounded_channel();
    let id = {
        let mut state = shared.state.lock().expect("fake DingTalk state poisoned");
        let id = state.allocate();
        state.connections.push(Connection { id, frames });
        id
    };
    shared.changed.notify_all();
    loop {
        tokio::select! {
            frame = outgoing.recv() => match frame {
                Some(ServerFrame::Text(text)) => {
                    if socket.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                Some(ServerFrame::Close) | None => {
                    let _ = socket.send(Message::Close(None)).await;
                    break;
                }
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(response) = serde_json::from_str::<Value>(&text) {
                        shared
                            .state
                            .lock()
                            .expect("fake DingTalk state poisoned")
                            .responses
                            .push(response);
                        shared.changed.notify_all();
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            },
        }
    }
    shared
        .state
        .lock()
        .expect("fake DingTalk state poisoned")
        .connections
        .retain(|c| c.id != id);
    shared.changed.notify_all();
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BatchSendRequest {
    robot_code: String,
    #[serde(default)]
    user_ids: Vec<String>,
    #[serde(default)]
    open_conversation_id: Option<String>,
    msg_key: String,
    msg_param: String,
}

const MSG_KEYS: [&str; 4] = [
    "sampleText",
    "sampleImageMsg",
    "sampleMarkdown",
    "sampleFile",
];

/// 单聊与群的发送接口，请求只有收件人字段不同。
async fn batch_send(
    State(shared): State<Arc<Shared>>,
    uri: Uri,
    headers: HeaderMap,
    Json(request): Json<BatchSendRequest>,
) -> Response {
    let to_group = uri.path().contains("groupMessages");
    if to_group != request.open_conversation_id.is_some() || to_group != request.user_ids.is_empty()
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalidParameter",
            "收件人与接口不符",
        );
    }
    let fault = {
        let mut state = shared.state.lock().expect("fake DingTalk state poisoned");
        if !state.authorized(&headers) {
            return invalid_token();
        }
        if request.robot_code != state.client_id {
            return api_error(
                StatusCode::BAD_REQUEST,
                "invalidParameter.robotCode",
                "robotCode 无效",
            );
        }
        if !MSG_KEYS.contains(&request.msg_key.as_str()) {
            return api_error(
                StatusCode::BAD_REQUEST,
                "invalidParameter.msgKey.invalid",
                "不支持的消息类型",
            );
        }
        let Ok(msg_param) = serde_json::from_str::<Value>(&request.msg_param) else {
            return api_error(
                StatusCode::BAD_REQUEST,
                "invalidParameter.msgParam",
                "msgParam 不是 JSON",
            );
        };
        if request.msg_key == "sampleFile"
            && msg_param["fileType"].as_str().is_none_or(str::is_empty)
        {
            return api_error(
                StatusCode::BAD_REQUEST,
                "miss.param.file",
                "参数 file --》fileType 缺失",
            );
        }
        let fault = state.send_faults.pop_front();
        if fault == Some(SendFault::StaffNotExisted)
            || request.user_ids.iter().any(|u| !state.staff.contains(u))
        {
            return api_error(
                StatusCode::BAD_REQUEST,
                "staffId.notExisted",
                "错误描述: staff 不存在",
            );
        }
        if fault == Some(SendFault::ServerError) {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "ServiceUnavailable",
                "服务暂不可用",
            );
        }
        let flow_controlled = fault == Some(SendFault::FlowControlled);
        let process_query_key = (!flow_controlled).then(|| format!("pqk-{}", state.allocate()));
        // 限流时平台不投递，因此不计入已发出记录；Hang 视为已发出但响应丢失。
        if !flow_controlled {
            state.sent.push(SentMessage {
                user_ids: request.user_ids.clone(),
                group: request.open_conversation_id.clone(),
                msg_key: request.msg_key.clone(),
                msg_param,
                process_query_key: process_query_key.clone(),
            });
            shared.changed.notify_all();
        }
        (fault, process_query_key)
    };
    match fault {
        (Some(SendFault::Hang), _) => std::future::pending::<Response>().await,
        (Some(SendFault::FlowControlled), _) => Json(json!({
            "flowControlledStaffIdList": request.user_ids,
            "invalidStaffIdList": [],
            "filteredStaffIdList": [],
        }))
        .into_response(),
        (_, key) => Json(json!({
            "flowControlledStaffIdList": [],
            "invalidStaffIdList": [],
            "filteredStaffIdList": [],
            "processQueryKey": key,
        }))
        .into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadStatusQuery {
    process_query_key: String,
}

async fn read_status(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(query): Query<ReadStatusQuery>,
) -> Response {
    let state = shared.state.lock().expect("fake DingTalk state poisoned");
    if !state.authorized(&headers) {
        return invalid_token();
    }
    match state
        .sent
        .iter()
        .find(|s| s.process_query_key.as_deref() == Some(&query.process_query_key))
    {
        Some(sent) => Json(json!({
            "sendStatus": "SUCCESS",
            "messageReadInfoList": sent.user_ids.iter()
                .map(|u| json!({"userId": u, "readStatus": "UNREAD"}))
                .collect::<Vec<_>>(),
        }))
        .into_response(),
        None => api_error(
            StatusCode::BAD_REQUEST,
            "invalid.processQueryKey",
            "参数 processQueryKey 非法",
        ),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DownloadRequest {
    robot_code: String,
    download_code: String,
}

async fn download_url(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(request): Json<DownloadRequest>,
) -> Response {
    let state = shared.state.lock().expect("fake DingTalk state poisoned");
    if !state.authorized(&headers) {
        return invalid_token();
    }
    if request.robot_code != state.client_id
        || !state.downloads.contains_key(&request.download_code)
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalidParameter.robotCode.downloadCode",
            "下载码有误或者已经过期",
        );
    }
    Json(json!({
        "downloadUrl": format!("{}/files/{}", state.base_url, request.download_code),
    }))
    .into_response()
}

async fn download_file(State(shared): State<Arc<Shared>>, Path(code): Path<String>) -> Response {
    let state = shared.state.lock().expect("fake DingTalk state poisoned");
    match state.downloads.get(&code) {
        Some(bytes) => (
            [("content-type", "application/octet-stream")],
            bytes.clone(),
        )
            .into_response(),
        None => StatusCode::FORBIDDEN.into_response(),
    }
}

#[derive(Deserialize)]
struct UploadQuery {
    access_token: String,
    #[serde(rename = "type")]
    media_type: String,
}

/// `oapi` 旧接口：错误以 HTTP 200 加非零 `errcode` 返回，超限由网关返回 413。
async fn upload_media(
    State(shared): State<Arc<Shared>>,
    Query(query): Query<UploadQuery>,
    mut multipart: Multipart,
) -> Response {
    let authorized = shared
        .state
        .lock()
        .expect("fake DingTalk state poisoned")
        .tokens
        .contains(&query.access_token);
    if !authorized {
        return Json(json!({"errcode": 40014, "errmsg": "不合法的access_token"})).into_response();
    }
    let mut media = None;
    while let Ok(Some(field)) = multipart.next_field().await {
        if field.name() == Some("media") {
            let file_name = field.file_name().unwrap_or_default().to_owned();
            let Ok(bytes) = field.bytes().await else {
                return StatusCode::PAYLOAD_TOO_LARGE.into_response();
            };
            media = Some((file_name, bytes.to_vec()));
        }
    }
    let Some((file_name, bytes)) = media else {
        return Json(json!({"errcode": 40004, "errmsg": "缺少 media"})).into_response();
    };
    if bytes.len() > UPLOAD_LIMIT_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            "413 Request Entity Too Large",
        )
            .into_response();
    }
    let mut state = shared.state.lock().expect("fake DingTalk state poisoned");
    let media_id = format!("@media-{}", state.allocate());
    state.uploads.push(UploadedMedia {
        media_id: media_id.clone(),
        media_type: query.media_type.clone(),
        file_name,
        bytes,
    });
    shared.changed.notify_all();
    Json(json!({
        "errcode": 0,
        "errmsg": "ok",
        "media_id": media_id,
        "created_at": now_ms(),
        "type": query.media_type,
    }))
    .into_response()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

/// 测试群的标识与群名。
pub const GROUP: &str = "cid-fake-group";
pub const GROUP_NAME: &str = "销售群";

/// 按真实群记录构造 @ 了机器人的群来信。
pub fn group_message(
    robot_code: &str,
    staff_id: &str,
    nick: &str,
    msg_id: &str,
    msgtype: &str,
    body: Value,
) -> Value {
    let mut data = bot_message(robot_code, staff_id, msg_id, msgtype, body);
    data["conversationType"] = json!("2");
    data["conversationId"] = json!(GROUP);
    data["conversationTitle"] = json!(GROUP_NAME);
    data["senderNick"] = json!(nick);
    data["isInAtList"] = json!(true);
    data["atUsers"] = json!([{"dingtalkId": data["chatbotUserId"]}]);
    data
}

/// 按 M0 实测记录构造单聊来信的 `data`。字段集合与真实推送一致，测试只替换关心的字段。
pub fn bot_message(
    robot_code: &str,
    staff_id: &str,
    msg_id: &str,
    msgtype: &str,
    body: Value,
) -> Value {
    let mut data = json!({
        "conversationId": "cid-fake-single",
        "chatbotCorpId": "ding-fake-corp",
        "chatbotUserId": "$:LWCP_v1:$fake-bot",
        "msgId": msg_id,
        "senderNick": "主人",
        "isAdmin": true,
        "senderStaffId": staff_id,
        "sessionWebhookExpiredTime": now_ms() + 3_600_000,
        "createAt": now_ms(),
        "senderCorpId": "ding-fake-corp",
        "conversationType": "1",
        "senderId": format!("$:LWCP_v1:${staff_id}"),
        "robotCode": robot_code,
        "msgtype": msgtype,
    });
    let object = data.as_object_mut().expect("bot message object");
    for (key, value) in body.as_object().expect("message body object") {
        object.insert(key.clone(), value.clone());
    }
    data
}

pub fn text_body(text: &str) -> Value {
    json!({"text": {"content": text}})
}

pub fn picture_body(download_code: &str) -> Value {
    json!({"content": {"pictureDownloadCode": format!("pic-{download_code}"), "downloadCode": download_code}})
}

pub fn file_body(download_code: &str, file_name: &str) -> Value {
    json!({"content": {"spaceId": "space-fake", "fileName": file_name, "downloadCode": download_code, "fileId": "file-fake"}})
}

/// 富文本按真实形状：图片项带 `type: picture`，文字项只有 `text`。
pub fn rich_text_body(items: Vec<Value>) -> Value {
    json!({"content": {"richText": items}})
}

/// 回复某条消息时，平台把被引用消息放在 `text.repliedMsg`，并在顶层带 `originalMsgId`。
pub fn reply_body(text: &str, replied_msg_id: &str, replied_text: &str, from_bot: bool) -> Value {
    let sender = if from_bot {
        "$:LWCP_v1:$fake-bot"
    } else {
        "$:LWCP_v1:$owner"
    };
    json!({
        "originalMsgId": replied_msg_id,
        "text": {
            "isReplyMsg": true,
            "repliedMsg": {
                "createdAt": now_ms(),
                "senderId": sender,
                "msgType": "text",
                "msgId": replied_msg_id,
                "content": {"text": replied_text},
            },
            "content": text,
        },
    })
}
