//! 助理外部渠道的 Host 适配（v0.35.0）。
//!
//! - 权威事实（连接配置、主人绑定）在 Runtime；本模块只持有易失的连接状态、平台长连接任务和
//!   跨用户域的应用占用登记。
//! - 每个用户域一个 [`ChannelService`]，由用户域监督任务运行；它启动时按 Runtime 的连接列表建立
//!   连接，之后按命令和 Runtime 事件（删除助理）对齐。每条连接一个任务，归服务的 `JoinSet` 所有，
//!   用户域关闭时统一取消并限时等待。
//! - 本模块只依赖 `assistant-runtime` 的公开接口，以及 Host 的无状态工具（附件哈希、文件类型识别），
//!   不引用其他 Host 服务，便于以后下沉为独立 crate。

mod dingtalk;
mod feishu;
mod inbound;
mod platform;
mod stream;

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use assistant_protocol::{
    AssistantChannelCommand, AssistantChannelCommandResult, AssistantChannelCredentials,
    AssistantChannelId, AssistantChannelOwner, AssistantChannelPlatform, AssistantChannelSnapshot,
    AssistantChannelStatus, AssistantConfirmationId, AssistantConfirmationKind, AssistantId,
    ListAssistantChannelsResult, ListAssistantConfirmationsRequest,
    PollAssistantChannelRegistrationResult, RuntimeErrorCode, RuntimeErrorInfo, RuntimeEvent,
    SecretValue, StartAssistantChannelRegistrationResult,
};
use assistant_runtime::{AssistantRuntime, StoredAssistantChannel};
use tokio::{sync::mpsc, task::JoinSet};
use tokio_util::sync::CancellationToken;

use feishu::registration;
use platform::{ApiError, Endpoints, PlatformApp, PlatformClient, SendFailure, StreamEvent};

/// 关闭时等待连接任务退出的上限；超时后中止。
const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);
/// 扫码创建应用后查询扫码人账号的次数。
const SCANNER_LOOKUP_ATTEMPTS: u32 = 3;
/// 命令通道容量：命令由 HTTP 请求逐条产生，满时等待即可。
const CONTROL_CAPACITY: usize = 32;
/// 每条连接待处理来信的上限；满时连接任务暂停读取，由平台侧积压。
const INBOUND_CAPACITY: usize = 64;

/// 同一 Host 进程内已加载用户域占用的平台应用，用于拒绝跨用户连接同一应用。
///
/// 只覆盖当前已加载的用户域；未加载用户的连接无法感知，这是技术方案接受的限制。
#[derive(Clone, Default)]
pub(crate) struct AppRegistry(Arc<Mutex<HashMap<(AssistantChannelPlatform, String), u64>>>);

impl AppRegistry {
    fn claim(&self, platform: AssistantChannelPlatform, app_id: &str, domain: u64) -> bool {
        let mut apps = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let owner = apps.entry((platform, app_id.to_owned())).or_insert(domain);
        *owner == domain
    }

    fn release(&self, platform: AssistantChannelPlatform, app_id: &str, domain: u64) {
        let mut apps = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if apps.get(&(platform, app_id.to_owned())) == Some(&domain) {
            apps.remove(&(platform, app_id.to_owned()));
        }
    }

    fn held_by_other(&self, platform: AssistantChannelPlatform, app_id: &str, domain: u64) -> bool {
        let apps = self.0.lock().unwrap_or_else(|p| p.into_inner());
        apps.get(&(platform, app_id.to_owned()))
            .is_some_and(|owner| *owner != domain)
    }
}

/// 一条连接的易失状态；Host 重启后从 `Connecting` 开始。
#[derive(Clone)]
struct Live {
    assistant_id: AssistantId,
    platform: AssistantChannelPlatform,
    app_id: String,
    status: AssistantChannelStatus,
    last_connected_at_ms: Option<i64>,
    last_disconnected_at_ms: Option<i64>,
}

struct Shared {
    runtime: Arc<AssistantRuntime>,
    http: reqwest::Client,
    endpoints: Endpoints,
    apps: AppRegistry,
    /// 本用户域在 [`AppRegistry`] 中的身份，进程内唯一。
    domain: u64,
    /// 连接 ID → 易失状态；短临界区内访问，不跨 `.await` 持锁。
    live: Mutex<HashMap<AssistantChannelId, Live>>,
    /// 连接 ID → 有效配对码；仅内存，Host 重启即失效。
    pairings: Mutex<HashMap<AssistantChannelId, inbound::Pairing>>,
    /// 来信附件的暂存目录，与内置 IM 上传相同。
    staging: std::path::PathBuf,
    /// 投递使用的平台客户端（含令牌缓存），按连接区分；同一连接的投递由 Runtime 的单个投递者串行调用，
    /// 异步锁只在发送期间持有，不与其他锁嵌套。
    send_clients: Mutex<HashMap<AssistantChannelId, Arc<tokio::sync::Mutex<PlatformClient>>>>,
    /// 进程内已发过提醒的待确认 ID；仅内存去重，失败不重试，桌面待确认区是权威来源。
    reminded_confirmations: Mutex<HashSet<AssistantConfirmationId>>,
    /// 等待主人扫码确认的飞书授权码；仅内存，同一助理重新开始时替换。
    registrations: Mutex<HashMap<AssistantId, Registration>>,
}

#[derive(Clone)]
struct Registration {
    device_code: SecretValue,
    interval_ms: i64,
}

enum Control {
    Start(Box<StoredAssistantChannel>),
    Stop(AssistantChannelId),
}

/// 用户域内的渠道服务；`run_until` 是连接任务的唯一所有者。
pub(crate) struct ChannelService {
    shared: Arc<Shared>,
    control: mpsc::Receiver<Control>,
}

/// 命令侧句柄，随 `ReadyServices` 共享。
#[derive(Clone)]
pub(crate) struct ChannelHandle {
    shared: Arc<Shared>,
    control: mpsc::Sender<Control>,
}

impl ChannelService {
    pub(crate) fn new(
        runtime: Arc<AssistantRuntime>,
        apps: AppRegistry,
        staging: std::path::PathBuf,
    ) -> (Self, ChannelHandle) {
        static NEXT_DOMAIN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let shared = Arc::new(Shared {
            runtime,
            http: platform::http_client(),
            endpoints: Endpoints::from_env(),
            apps,
            domain: NEXT_DOMAIN.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            live: Mutex::new(HashMap::new()),
            pairings: Mutex::new(HashMap::new()),
            staging,
            send_clients: Mutex::new(HashMap::new()),
            reminded_confirmations: Mutex::new(HashSet::new()),
            registrations: Mutex::new(HashMap::new()),
        });
        let (sender, control) = mpsc::channel(CONTROL_CAPACITY);
        (
            Self {
                shared: shared.clone(),
                control,
            },
            ChannelHandle {
                shared,
                control: sender,
            },
        )
    }

    /// 建立全部已保存连接并按命令与 Runtime 事件对齐，直到用户域关闭。
    ///
    /// 关闭顺序：取消全部连接 → 限时等待任务退出 → 超时中止 → 释放应用占用登记。
    pub(crate) async fn run_until(mut self, cancel: CancellationToken) -> std::io::Result<()> {
        let mut tasks: JoinSet<AssistantChannelId> = JoinSet::new();
        let mut reminder_tasks: JoinSet<()> = JoinSet::new();
        let mut cancels: HashMap<AssistantChannelId, CancellationToken> = HashMap::new();
        let mut events = self.shared.runtime.subscribe_events();
        match self.shared.runtime.assistant_channels(None).await {
            Ok(channels) => {
                // 已断开（停用）的连接保留在库中，但不建立平台连接。
                for channel in channels.into_iter().filter(|c| c.stopped_at_ms.is_none()) {
                    self.start(channel, &mut tasks, &mut cancels, &cancel);
                }
            }
            Err(error) => eprintln!("event=assistant_channels_load_failed error={error}"),
        }
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                control = self.control.recv() => match control {
                    Some(Control::Start(channel)) => {
                        self.start(*channel, &mut tasks, &mut cancels, &cancel);
                    }
                    Some(Control::Stop(id)) => self.stop(&id, &mut cancels),
                    None => break,
                },
                event = events.recv() => match event {
                    Ok(RuntimeEvent::AssistantDeleted { assistant_id }) => {
                        for id in self.shared.channels_of(&assistant_id) {
                            self.stop(&id, &mut cancels);
                        }
                    }
                    Ok(RuntimeEvent::AssistantConfirmationsChanged { assistant_id }) => {
                        let shared = self.shared.clone();
                        let reminder_cancel = cancel.child_token();
                        reminder_tasks.spawn(async move {
                            tokio::select! {
                                () = reminder_cancel.cancelled() => {}
                                () = shared.send_confirmation_reminders(assistant_id) => {}
                            }
                        });
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        self.reconcile(&mut cancels).await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                Some(finished) = tasks.join_next(), if !tasks.is_empty() => {
                    if let Err(error) = finished {
                        eprintln!("event=assistant_channel_task_failed error={error}");
                    }
                }
                Some(finished) = reminder_tasks.join_next(), if !reminder_tasks.is_empty() => {
                    if let Err(error) = finished {
                        eprintln!("event=contact_confirmation_reminder_task_failed error={error}");
                    }
                }
            }
        }
        for token in cancels.values() {
            token.cancel();
        }
        if tokio::time::timeout(SHUTDOWN_WAIT, async {
            while tasks.join_next().await.is_some() {}
            while reminder_tasks.join_next().await.is_some() {}
        })
        .await
        .is_err()
        {
            tasks.abort_all();
            reminder_tasks.abort_all();
            while tasks.join_next().await.is_some() {}
            while reminder_tasks.join_next().await.is_some() {}
        }
        let live = std::mem::take(&mut *self.shared.lock_live());
        for entry in live.values() {
            self.shared
                .apps
                .release(entry.platform, &entry.app_id, self.shared.domain);
        }
        Ok(())
    }

    fn start(
        &self,
        channel: StoredAssistantChannel,
        tasks: &mut JoinSet<AssistantChannelId>,
        cancels: &mut HashMap<AssistantChannelId, CancellationToken>,
        parent: &CancellationToken,
    ) {
        if cancels.contains_key(&channel.channel_id) {
            return;
        }
        if !self
            .shared
            .apps
            .claim(channel.platform, &channel.app_id, self.shared.domain)
        {
            eprintln!(
                "event=assistant_channel_app_claimed_elsewhere channel_id={}",
                channel.channel_id
            );
        }
        self.shared.lock_live().insert(
            channel.channel_id.clone(),
            Live {
                assistant_id: channel.assistant_id.clone(),
                platform: channel.platform,
                app_id: channel.app_id.clone(),
                status: AssistantChannelStatus::Connecting,
                last_connected_at_ms: None,
                last_disconnected_at_ms: None,
            },
        );
        let token = parent.child_token();
        cancels.insert(channel.channel_id.clone(), token.clone());
        let shared = self.shared.clone();
        let id = channel.channel_id.clone();
        tasks.spawn(async move {
            let app = shared.app(&channel);
            // 连接任务与来信任务同属这一个任务：连接结束时丢弃发送端，来信任务处理完已收到的
            // 来信后退出，二者一起结束。
            let (frames, received) = mpsc::channel(INBOUND_CAPACITY);
            let receiver = inbound::InboundTask {
                shared: shared.clone(),
                channel_id: id.clone(),
                client: PlatformClient::new(app.clone()),
                platform: channel.platform.label(),
                staging: shared.staging.clone(),
                names: HashMap::new(),
            };
            let reporter = shared.clone();
            let report_id = id.clone();
            tokio::join!(
                stream::run(
                    app,
                    token,
                    move |event| reporter.record(&report_id, event),
                    frames,
                ),
                receiver.run(received),
            );
            id
        });
    }

    fn stop(
        &self,
        id: &AssistantChannelId,
        cancels: &mut HashMap<AssistantChannelId, CancellationToken>,
    ) {
        if let Some(token) = cancels.remove(id) {
            token.cancel();
        }
        if let Some(entry) = self.shared.lock_live().remove(id) {
            self.shared
                .apps
                .release(entry.platform, &entry.app_id, self.shared.domain);
        }
    }

    /// 事件丢失时按 Runtime 权威列表停止已不存在或已停用的连接。
    async fn reconcile(&self, cancels: &mut HashMap<AssistantChannelId, CancellationToken>) {
        let Ok(channels) = self.shared.runtime.assistant_channels(None).await else {
            return;
        };
        let stale: Vec<_> = cancels
            .keys()
            .filter(|id| {
                !channels
                    .iter()
                    .any(|c| &c.channel_id == *id && c.stopped_at_ms.is_none())
            })
            .cloned()
            .collect();
        for id in stale {
            self.stop(&id, cancels);
        }
    }
}

impl Shared {
    fn lock_pairings(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<AssistantChannelId, inbound::Pairing>> {
        self.pairings.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn lock_live(&self) -> std::sync::MutexGuard<'_, HashMap<AssistantChannelId, Live>> {
        self.live.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn channels_of(&self, assistant_id: &AssistantId) -> Vec<AssistantChannelId> {
        self.lock_live()
            .iter()
            .filter(|(_, live)| &live.assistant_id == assistant_id)
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn app(&self, channel: &StoredAssistantChannel) -> PlatformApp {
        PlatformApp {
            platform: channel.platform,
            http: self.http.clone(),
            endpoints: self.endpoints.clone(),
            app_id: channel.app_id.clone(),
            app_secret: channel.app_secret.clone(),
        }
    }

    fn send_client(
        &self,
        channel: &StoredAssistantChannel,
    ) -> Arc<tokio::sync::Mutex<PlatformClient>> {
        self.send_clients
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(channel.channel_id.clone())
            .or_insert_with(|| {
                Arc::new(tokio::sync::Mutex::new(PlatformClient::new(
                    self.app(channel),
                )))
            })
            .clone()
    }

    /// 新的待确认事项出现时，向主人发一条提醒：优先发到联系人所在的平台，
    /// 主人在那里不可达时改发另一个平台。不入 IM，失败只记日志。
    async fn send_confirmation_reminders(&self, assistant_id: AssistantId) {
        let Ok(listed) = self
            .runtime
            .list_assistant_confirmations(ListAssistantConfirmationsRequest {
                assistant_id: assistant_id.clone(),
            })
            .await
        else {
            return;
        };
        let fresh: Vec<_> = {
            let mut seen = self
                .reminded_confirmations
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            listed
                .confirmations
                .into_iter()
                .filter(|item| seen.insert(item.confirmation_id.clone()))
                .collect()
        };
        if fresh.is_empty() {
            return;
        }
        let Ok(channels) = self.runtime.assistant_channels(Some(&assistant_id)).await else {
            return;
        };
        let channels: Vec<_> = channels
            .into_iter()
            .filter(StoredAssistantChannel::reaches_owner)
            .collect();
        let assistant_name = self.assistant_name(&assistant_id).await;
        for item in fresh {
            let Some((channel, owner)) = channels
                .iter()
                .find(|channel| channel.platform == item.platform)
                .or(channels.first())
                .and_then(|channel| channel.owner.as_ref().map(|owner| (channel, owner)))
            else {
                return;
            };
            let summary = match item.kind {
                AssistantConfirmationKind::Delegation => {
                    format!("{}的委托", item.contact_name)
                }
                AssistantConfirmationKind::Delivery => {
                    format!("发给{}的交付", item.contact_name)
                }
            };
            let text = format!("{assistant_name}有 1 项待确认：{summary}，请在桌面端处理。");
            let client = self.send_client(channel);
            let sent = client.lock().await.send_text(&owner.account, &text).await;
            if let Err(error) = sent {
                eprintln!(
                    "event=contact_confirmation_reminder_failed assistant_id={} confirmation_id={} error={error:?}",
                    assistant_id, item.confirmation_id
                );
            }
        }
    }

    async fn assistant_name(&self, id: &AssistantId) -> String {
        self.runtime
            .list_assistants()
            .await
            .ok()
            .and_then(|result| {
                result
                    .assistants
                    .into_iter()
                    .find(|item| &item.assistant.assistant_id == id)
                    .map(|item| item.assistant.name)
            })
            .unwrap_or_else(|| "助理".to_owned())
    }

    /// 记录连接任务报告的状态变化并通知客户端；状态未变时不发事件。
    fn record(&self, id: &AssistantChannelId, event: StreamEvent) {
        let now = now_ms();
        let assistant_id = {
            let mut live = self.lock_live();
            let Some(entry) = live.get_mut(id) else {
                return;
            };
            let before = (
                entry.status,
                entry.last_connected_at_ms,
                entry.last_disconnected_at_ms,
            );
            match event {
                StreamEvent::Connecting => {
                    if entry.status != AssistantChannelStatus::NetworkError {
                        entry.status = AssistantChannelStatus::Connecting;
                    }
                }
                StreamEvent::Connected => {
                    entry.status = AssistantChannelStatus::Connected;
                    entry.last_connected_at_ms = Some(now);
                }
                StreamEvent::Disconnected => {
                    entry.status = AssistantChannelStatus::Connecting;
                    entry.last_disconnected_at_ms = Some(now);
                }
                StreamEvent::NetworkError => {
                    if entry.status == AssistantChannelStatus::Connected {
                        entry.last_disconnected_at_ms = Some(now);
                    }
                    entry.status = AssistantChannelStatus::NetworkError;
                }
                StreamEvent::CredentialsInvalid => {
                    entry.status = AssistantChannelStatus::CredentialsInvalid;
                }
            }
            if before
                == (
                    entry.status,
                    entry.last_connected_at_ms,
                    entry.last_disconnected_at_ms,
                )
            {
                return;
            }
            entry.assistant_id.clone()
        };
        self.runtime.notify_assistant_channel_status(assistant_id);
    }

    fn snapshot(&self, channel: StoredAssistantChannel) -> AssistantChannelSnapshot {
        let live = self.lock_live().get(&channel.channel_id).cloned();
        AssistantChannelSnapshot {
            channel_id: channel.channel_id,
            assistant_id: channel.assistant_id,
            platform: channel.platform,
            client_id: channel.app_id,
            status: if channel.stopped_at_ms.is_some() {
                AssistantChannelStatus::Stopped
            } else {
                live.as_ref()
                    .map_or(AssistantChannelStatus::Connecting, |l| l.status)
            },
            owner: channel.owner.map(|owner| AssistantChannelOwner {
                display_name: owner.display_name,
                bound_at_ms: owner.bound_at_ms,
            }),
            last_connected_at_ms: live.as_ref().and_then(|l| l.last_connected_at_ms),
            last_disconnected_at_ms: live.as_ref().and_then(|l| l.last_disconnected_at_ms),
            reception: channel.reception,
        }
    }
}

/// Runtime 使用的外部投递端口；由 Host 渠道服务实现平台分段与发送。
pub(crate) struct ChannelPort {
    shared: Arc<Shared>,
    /// v0.37.0：发往语音终端的分段交给设备网关。
    devices: crate::device::DeviceGatewayHandle,
}

impl assistant_runtime::ChatChannelPort for ChannelPort {
    fn plan(
        &self,
        platform: AssistantChannelPlatform,
        parts: &[assistant_runtime::ChatPartKind],
    ) -> Vec<assistant_runtime::PlannedFragment> {
        match platform {
            AssistantChannelPlatform::Device => platform::plan_device(parts),
            _ => platform::plan(parts),
        }
    }

    fn send(
        &self,
        request: assistant_runtime::ChannelSendRequest,
    ) -> assistant_runtime::ChannelSendFuture {
        let shared = self.shared.clone();
        let devices = self.devices.clone();
        Box::pin(async move {
            if let assistant_runtime::ChannelRecipient::Device(device_id) = &request.recipient {
                return send_to_device(&devices, device_id, request.kind, request.content).await;
            }
            let Some(channel) = &request.channel else {
                return assistant_runtime::ChannelSendOutcome::Rejected {
                    code: "channel_removed".to_owned(),
                    retryable: false,
                };
            };
            let client = shared.send_client(channel);
            let result = client
                .lock()
                .await
                .send(
                    &request.recipient,
                    request.kind,
                    request.content,
                    request.quote,
                )
                .await;
            match result {
                Ok(receipt) => assistant_runtime::ChannelSendOutcome::Accepted { receipt },
                Err(SendFailure::Retryable(code)) => {
                    eprintln!(
                        "event=channel_send_retryable channel_id={} code={code}",
                        channel.channel_id
                    );
                    assistant_runtime::ChannelSendOutcome::Rejected {
                        code,
                        retryable: true,
                    }
                }
                Err(SendFailure::Rejected(code)) => {
                    eprintln!(
                        "event=channel_send_rejected channel_id={} code={code}",
                        channel.channel_id
                    );
                    assistant_runtime::ChannelSendOutcome::Rejected {
                        code,
                        retryable: false,
                    }
                }
                Err(SendFailure::Unknown) => {
                    eprintln!(
                        "event=channel_send_unknown channel_id={}",
                        channel.channel_id
                    );
                    assistant_runtime::ChannelSendOutcome::Unknown
                }
            }
        })
    }
}

/// 终端只接收文字：文字分段合并后交给网关，图片与文件明确拒绝（消息汇总为部分送达）。
async fn send_to_device(
    devices: &crate::device::DeviceGatewayHandle,
    device_id: &assistant_protocol::DeviceId,
    kind: assistant_runtime::ChatFragmentKind,
    content: Vec<assistant_runtime::OutboundPart>,
) -> assistant_runtime::ChannelSendOutcome {
    let text = content
        .into_iter()
        .filter_map(|part| match part {
            assistant_runtime::OutboundPart::Text(text) => Some(text),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    if kind != assistant_runtime::ChatFragmentKind::Text || text.trim().is_empty() {
        return assistant_runtime::ChannelSendOutcome::Rejected {
            code: "unsupported_on_device".to_owned(),
            retryable: false,
        };
    }
    let outcome = devices.deliver_chat(device_id, text).await;
    if let assistant_runtime::ChannelSendOutcome::Rejected { code, .. } = &outcome {
        eprintln!("event=device_chat_rejected code={code}");
    }
    outcome
}

impl ChannelHandle {
    /// 供 Runtime 接入的投递端口；发往终端的分段转交设备网关。
    pub(crate) fn port(
        &self,
        devices: crate::device::DeviceGatewayHandle,
    ) -> Arc<dyn assistant_runtime::ChatChannelPort> {
        Arc::new(ChannelPort {
            devices,
            shared: self.shared.clone(),
        })
    }

    pub(crate) async fn command(
        &self,
        command: AssistantChannelCommand,
    ) -> Result<AssistantChannelCommandResult, RuntimeErrorInfo> {
        Ok(match command {
            AssistantChannelCommand::List(request) => {
                AssistantChannelCommandResult::List(self.list(&request.assistant_id).await?)
            }
            AssistantChannelCommand::Connect(request) => AssistantChannelCommandResult::Connect(
                self.connect(request.assistant_id, request.credentials)
                    .await?,
            ),
            AssistantChannelCommand::Disconnect(request) => {
                AssistantChannelCommandResult::Disconnect(
                    self.disconnect(request.channel_id).await?,
                )
            }
            AssistantChannelCommand::Reconnect(request) => {
                AssistantChannelCommandResult::Reconnect(self.reconnect(request.channel_id).await?)
            }
            AssistantChannelCommand::UpdateReception(request) => {
                let channel = self
                    .shared
                    .runtime
                    .update_channel_reception(request.channel_id, request.reception)
                    .await
                    .map_err(|error| error.to_protocol_info())?;
                AssistantChannelCommandResult::UpdateReception(
                    self.list(&channel.assistant_id).await?,
                )
            }
            AssistantChannelCommand::UpdateGroupReception(request) => {
                AssistantChannelCommandResult::UpdateGroupReception(
                    self.shared
                        .runtime
                        .update_group_reception(request)
                        .await
                        .map_err(|error| error.to_protocol_info())?,
                )
            }
            AssistantChannelCommand::StartPairing(request) => {
                AssistantChannelCommandResult::StartPairing(
                    self.start_pairing(request.channel_id).await?,
                )
            }
            AssistantChannelCommand::StartRegistration(request) => {
                AssistantChannelCommandResult::StartRegistration(
                    self.start_registration(request.assistant_id).await?,
                )
            }
            AssistantChannelCommand::PollRegistration(request) => {
                // 飞书只返回一次应用凭据：查询与保存放在独立任务中，界面断开请求也会完成。
                let handle = self.clone();
                let polled =
                    tokio::spawn(
                        async move { handle.poll_registration(request.assistant_id).await },
                    );
                AssistantChannelCommandResult::PollRegistration(polled.await.map_err(|_| {
                    RuntimeErrorInfo::new(RuntimeErrorCode::Internal, "创建飞书应用时出现异常。")
                })??)
            }
            AssistantChannelCommand::ClearOwner(request) => {
                AssistantChannelCommandResult::ClearOwner(
                    self.clear_owner(request.channel_id).await?,
                )
            }
        })
    }

    /// 用户域仍有渠道连接时保持加载，使企业用户登出客户端后连接继续运行。
    pub(crate) fn has_channels(&self) -> bool {
        !self.shared.lock_live().is_empty()
    }

    async fn list(
        &self,
        assistant_id: &AssistantId,
    ) -> Result<ListAssistantChannelsResult, RuntimeErrorInfo> {
        let channels = self
            .shared
            .runtime
            .assistant_channels(Some(assistant_id))
            .await
            .map_err(|error| error.to_protocol_info())?;
        Ok(ListAssistantChannelsResult {
            channels: channels
                .into_iter()
                .map(|c| self.shared.snapshot(c))
                .collect(),
        })
    }

    /// 先用凭据真实连通平台，再落账并启动连接。校验失败不保存任何内容。
    async fn connect(
        &self,
        assistant_id: AssistantId,
        credentials: AssistantChannelCredentials,
    ) -> Result<ListAssistantChannelsResult, RuntimeErrorInfo> {
        let (platform, client_id, client_secret) = match credentials {
            AssistantChannelCredentials::DingTalk {
                client_id,
                client_secret,
            } => (AssistantChannelPlatform::DingTalk, client_id, client_secret),
            AssistantChannelCredentials::Feishu {
                client_id,
                client_secret,
            } => (AssistantChannelPlatform::Feishu, client_id, client_secret),
        };
        let client_id = client_id.trim().to_owned();
        if client_id.is_empty() || client_secret.expose().trim().is_empty() {
            return Err(RuntimeErrorInfo::new(
                RuntimeErrorCode::InvalidRequest,
                "请填写应用 ID 与应用密钥。",
            ));
        }
        // 已断开的同平台连接保留着联系人数据：在原连接上更新凭据，不另建一条。
        let stopped = self
            .shared
            .runtime
            .assistant_channels(Some(&assistant_id))
            .await
            .map_err(|error| error.to_protocol_info())?
            .into_iter()
            .find(|c| c.platform == platform && c.stopped_at_ms.is_some());
        self.verify(platform, &client_id, &client_secret).await?;
        let stored = match stopped {
            Some(channel) => self
                .shared
                .runtime
                .resume_assistant_channel(channel.channel_id, Some((client_id, client_secret)))
                .await
                .map_err(|error| error.to_protocol_info())?,
            None => self
                .shared
                .runtime
                .add_assistant_channel(assistant_id.clone(), platform, client_id, client_secret)
                .await
                .map_err(|error| error.to_protocol_info())?,
        };
        self.send(Control::Start(Box::new(stored))).await?;
        self.list(&assistant_id).await
    }

    /// 用已保存的凭据恢复已断开的连接；凭据先真实连通平台，失败时保持断开。
    async fn reconnect(
        &self,
        channel_id: AssistantChannelId,
    ) -> Result<ListAssistantChannelsResult, RuntimeErrorInfo> {
        let channel = self
            .shared
            .runtime
            .assistant_channels(None)
            .await
            .map_err(|error| error.to_protocol_info())?
            .into_iter()
            .find(|c| c.channel_id == channel_id)
            .ok_or_else(|| {
                assistant_runtime::RuntimeError::AssistantChannelNotFound.to_protocol_info()
            })?;
        if channel.stopped_at_ms.is_none() {
            return self.list(&channel.assistant_id).await;
        }
        self.verify(channel.platform, &channel.app_id, &channel.app_secret)
            .await?;
        let stored = self
            .shared
            .runtime
            .resume_assistant_channel(channel_id, None)
            .await
            .map_err(|error| error.to_protocol_info())?;
        let assistant_id = stored.assistant_id.clone();
        self.send(Control::Start(Box::new(stored))).await?;
        self.list(&assistant_id).await
    }

    /// 连接前用凭据真实连通平台一次；应用被其他用户域占用时拒绝。
    async fn verify(
        &self,
        platform: AssistantChannelPlatform,
        client_id: &str,
        client_secret: &assistant_protocol::SecretValue,
    ) -> Result<(), RuntimeErrorInfo> {
        if self
            .shared
            .apps
            .held_by_other(platform, client_id, self.shared.domain)
        {
            return Err(RuntimeErrorInfo::new(
                RuntimeErrorCode::Conflict,
                format!("这个{}应用已被其他用户使用。", platform.label()),
            ));
        }
        let mut client = PlatformClient::new(PlatformApp {
            platform,
            http: self.shared.http.clone(),
            endpoints: self.shared.endpoints.clone(),
            app_id: client_id.to_owned(),
            app_secret: client_secret.clone(),
        });
        match client.verify().await {
            Ok(()) => Ok(()),
            Err(ApiError::Rejected { status, code }) => {
                eprintln!(
                    "event=channel_verify_rejected platform={} status={status} code={code}",
                    platform.as_str()
                );
                Err(RuntimeErrorInfo::new(
                    RuntimeErrorCode::AssistantChannelCredentialsInvalid,
                    match platform {
                        AssistantChannelPlatform::DingTalk => {
                            "钉钉拒绝了这组凭据：请核对 Client ID、Client Secret，并确认应用已开启机器人与 Stream 模式。"
                        }
                        AssistantChannelPlatform::Feishu => {
                            "飞书拒绝了这组凭据：请核对 App ID 与 App Secret。"
                        }
                        AssistantChannelPlatform::Device => "语音终端不需要应用凭据。",
                    },
                ))
            }
            Err(ApiError::Unavailable) => Err(RuntimeErrorInfo::new(
                RuntimeErrorCode::AssistantChannelUnreachable,
                format!("暂时连不上{}，请检查网络后重试。", platform.label()),
            )),
        }
    }

    async fn disconnect(
        &self,
        channel_id: AssistantChannelId,
    ) -> Result<ListAssistantChannelsResult, RuntimeErrorInfo> {
        let removed = self
            .shared
            .runtime
            .stop_assistant_channel(channel_id.clone())
            .await
            .map_err(|error| error.to_protocol_info())?;
        self.shared.lock_pairings().remove(&channel_id);
        self.shared
            .send_clients
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&channel_id);
        self.send(Control::Stop(channel_id)).await?;
        self.list(&removed.assistant_id).await
    }

    /// 申请扫码创建飞书应用的授权链接；授权码只留在内存。
    async fn start_registration(
        &self,
        assistant_id: AssistantId,
    ) -> Result<StartAssistantChannelRegistrationResult, RuntimeErrorInfo> {
        self.ensure_no_feishu(&assistant_id).await?;
        let assistant = self
            .shared
            .runtime
            .list_assistants()
            .await
            .map_err(|error| error.to_protocol_info())?
            .assistants
            .into_iter()
            .find(|item| item.assistant.assistant_id == assistant_id)
            .ok_or_else(|| assistant_runtime::RuntimeError::AssistantNotFound.to_protocol_info())?;
        let started = registration::start(
            &self.shared.http,
            &self.shared.endpoints.feishu,
            &assistant.assistant.name,
        )
        .await
        .ok_or_else(|| {
            RuntimeErrorInfo::new(
                RuntimeErrorCode::AssistantChannelUnreachable,
                "暂时无法取得飞书二维码，请重试，或改为手动填写。",
            )
        })?;
        self.lock_registrations().insert(
            assistant_id,
            Registration {
                device_code: started.device_code,
                interval_ms: started.interval_ms,
            },
        );
        Ok(StartAssistantChannelRegistrationResult {
            url: started.url,
            expires_at_ms: now_ms() + started.expires_in_ms,
            interval_ms: started.interval_ms,
        })
    }

    /// 查询一次扫码结果；主人确认后保存连接、绑定扫码人为主人并启动长连接。
    async fn poll_registration(
        &self,
        assistant_id: AssistantId,
    ) -> Result<PollAssistantChannelRegistrationResult, RuntimeErrorInfo> {
        let failure = |message| {
            RuntimeErrorInfo::new(
                RuntimeErrorCode::AssistantChannelCredentialsInvalid,
                message,
            )
        };
        let Some(current) = self.lock_registrations().get(&assistant_id).cloned() else {
            return Err(failure("二维码已失效，请重新获取。"));
        };
        let progress = registration::poll(
            &self.shared.http,
            &self.shared.endpoints.feishu,
            &current.device_code,
        )
        .await;
        if let registration::Progress::Pending { slow_down } = progress {
            let mut interval_ms = current.interval_ms;
            if slow_down {
                interval_ms += 5_000;
                if let Some(entry) = self.lock_registrations().get_mut(&assistant_id) {
                    entry.interval_ms = interval_ms;
                }
            }
            return Ok(PollAssistantChannelRegistrationResult::Pending { interval_ms });
        }
        self.lock_registrations().remove(&assistant_id);
        let created = match progress {
            registration::Progress::Created(created) => created,
            registration::Progress::Denied => {
                return Err(failure("已在飞书中取消。"));
            }
            registration::Progress::Unsupported => {
                return Err(failure("暂不支持国际版 Lark。"));
            }
            registration::Progress::Expired | registration::Progress::Pending { .. } => {
                return Err(failure("二维码已失效，请重新获取。"));
            }
        };
        let mut stored = self
            .shared
            .runtime
            .add_assistant_channel(
                assistant_id.clone(),
                AssistantChannelPlatform::Feishu,
                created.app_id.clone(),
                created.app_secret,
            )
            .await
            .map_err(|error| {
                eprintln!("event=feishu_registration_save_failed error={error}");
                failure_with_app(&created.app_id)
            })?;
        // 应用刚创建时查询可能短暂失败；始终失败时连接照常可用，主人改用配对码绑定。
        let mut client = PlatformClient::new(self.shared.app(&stored));
        let mut account = None;
        if let Some(open_id) = &created.open_id {
            for _ in 0..SCANNER_LOOKUP_ATTEMPTS {
                account = client.scanned_account(open_id).await;
                if account.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
        if let Some(account) = account {
            let name = client
                .display_name(&account)
                .await
                .unwrap_or_else(|| format!("{}用户", stored.platform.label()));
            match self
                .shared
                .runtime
                .bind_channel_owner(stored.channel_id.clone(), account, name)
                .await
            {
                Ok(channel) => stored = channel,
                // 连接已保存，主人可以改用配对码绑定。
                Err(error) => eprintln!(
                    "event=feishu_registration_owner_failed channel_id={} error={error}",
                    stored.channel_id
                ),
            }
        }
        self.send(Control::Start(Box::new(stored))).await?;
        Ok(PollAssistantChannelRegistrationResult::Connected(
            self.list(&assistant_id).await?,
        ))
    }

    /// 扫码总会创建新应用，因此已有飞书连接（含已断开）的助理不能再扫码。
    async fn ensure_no_feishu(&self, assistant_id: &AssistantId) -> Result<(), RuntimeErrorInfo> {
        let connected = self
            .shared
            .runtime
            .assistant_channels(Some(assistant_id))
            .await
            .map_err(|error| error.to_protocol_info())?
            .iter()
            .any(|channel| channel.platform == AssistantChannelPlatform::Feishu);
        if connected {
            return Err(RuntimeErrorInfo::new(
                RuntimeErrorCode::Conflict,
                "这个助理已有飞书连接。",
            ));
        }
        Ok(())
    }

    fn lock_registrations(&self) -> std::sync::MutexGuard<'_, HashMap<AssistantId, Registration>> {
        self.shared
            .registrations
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// 生成新的配对码，替换该连接原有的配对码。只保存在内存，不进入事件或日志。
    async fn start_pairing(
        &self,
        channel_id: AssistantChannelId,
    ) -> Result<assistant_protocol::StartAssistantChannelPairingResult, RuntimeErrorInfo> {
        let exists = self
            .shared
            .runtime
            .assistant_channels(None)
            .await
            .map_err(|error| error.to_protocol_info())?
            .iter()
            .any(|channel| channel.channel_id == channel_id && channel.stopped_at_ms.is_none());
        if !exists {
            return Err(
                assistant_runtime::RuntimeError::AssistantChannelNotFound.to_protocol_info()
            );
        }
        let mut bytes = [0_u8; 4];
        getrandom::fill(&mut bytes)
            .map_err(|_| RuntimeErrorInfo::new(RuntimeErrorCode::Internal, "无法生成配对码。"))?;
        let code = format!("{:06}", u32::from_le_bytes(bytes) % 1_000_000);
        let expires_at_ms =
            now_ms() + i64::try_from(inbound::PAIRING_TTL.as_millis()).unwrap_or(i64::MAX);
        self.shared.lock_pairings().insert(
            channel_id,
            inbound::Pairing {
                code: code.clone(),
                expires_at: std::time::Instant::now() + inbound::PAIRING_TTL,
                failures: 0,
            },
        );
        Ok(assistant_protocol::StartAssistantChannelPairingResult {
            code,
            expires_at_ms,
        })
    }

    async fn clear_owner(
        &self,
        channel_id: AssistantChannelId,
    ) -> Result<ListAssistantChannelsResult, RuntimeErrorInfo> {
        let channel = self
            .shared
            .runtime
            .clear_channel_owner(channel_id)
            .await
            .map_err(|error| error.to_protocol_info())?;
        self.list(&channel.assistant_id).await
    }

    async fn send(&self, control: Control) -> Result<(), RuntimeErrorInfo> {
        self.control.send(control).await.map_err(|_| {
            RuntimeErrorInfo::new(RuntimeErrorCode::RuntimeShuttingDown, "渠道服务正在关闭。")
        })
    }
}

/// 应用已在飞书创建但本地没有保存时，告诉主人用哪个应用手动连接，避免重复创建。
fn failure_with_app(app_id: &str) -> RuntimeErrorInfo {
    RuntimeErrorInfo::new(
        RuntimeErrorCode::Internal,
        format!("飞书应用已创建但没有保存成功，请改为手动填写，App ID 为 {app_id}。"),
    )
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}
