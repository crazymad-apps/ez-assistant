//! 一条平台长连接的生命周期：申请接入地址、WebSocket 接入、断线重连与退避。会话内的收发由平台实现。
//!
//! 任务由渠道服务按连接创建并持有取消令牌；只在取消或凭据被拒时结束。凭据被拒后不再重连，
//! 等待主人断开重连，避免用错误凭据持续请求平台。

use std::time::{Duration, Instant};

use assistant_protocol::AssistantChannelPlatform;
use tokio_util::sync::CancellationToken;

use super::{
    dingtalk, feishu,
    platform::{ApiError, PlatformApp, StreamEvent},
};

const BACKOFF_START: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// 连接持续超过这个时长后断开，视为偶发断线，重连退避从头开始。
const STABLE_CONNECTION: Duration = Duration::from_secs(60);

/// 已取得的接入地址；地址含一次性票据，不得进入日志。
enum Opened {
    DingTalk(String),
    Feishu(feishu::api::StreamEndpoint),
}

async fn open(app: &PlatformApp) -> Result<Opened, ApiError> {
    match app.platform {
        // 语音终端不是平台连接，连接请求只有钉钉与飞书两种凭据。
        AssistantChannelPlatform::Device => Err(ApiError::Unavailable),
        AssistantChannelPlatform::DingTalk => dingtalk::api::open_stream(
            &app.http,
            &app.endpoints.dingtalk,
            &app.app_id,
            &app.app_secret,
        )
        .await
        .map(Opened::DingTalk),
        AssistantChannelPlatform::Feishu => feishu::api::open_stream(
            &app.http,
            &app.endpoints.feishu,
            &app.app_id,
            &app.app_secret,
        )
        .await
        .map(Opened::Feishu),
    }
}

/// 运行连接直到取消。`report` 在每次状态变化时同步调用，不得阻塞。
pub(super) async fn run(
    app: PlatformApp,
    cancel: CancellationToken,
    report: impl Fn(StreamEvent) + Send + Sync,
    inbound: tokio::sync::mpsc::Sender<String>,
) {
    let platform = app.platform.as_str();
    let mut backoff = BACKOFF_START;
    loop {
        if cancel.is_cancelled() {
            return;
        }
        report(StreamEvent::Connecting);
        let opened = match open(&app).await {
            Ok(opened) => opened,
            Err(ApiError::Rejected { status, code }) => {
                eprintln!(
                    "event=channel_stream_rejected platform={platform} status={status} code={code}"
                );
                report(StreamEvent::CredentialsInvalid);
                cancel.cancelled().await;
                return;
            }
            Err(ApiError::Unavailable) => {
                report(StreamEvent::NetworkError);
                if !wait(&cancel, backoff).await {
                    return;
                }
                backoff = (backoff * 2).min(BACKOFF_MAX);
                continue;
            }
        };
        let url = match &opened {
            Opened::DingTalk(url) => url,
            Opened::Feishu(endpoint) => &endpoint.url,
        };
        let socket = tokio::select! {
            () = cancel.cancelled() => return,
            result = tokio_tungstenite::connect_async(url.as_str()) => result,
        };
        let Ok((socket, _)) = socket else {
            eprintln!("event=channel_stream_connect_failed platform={platform}");
            report(StreamEvent::NetworkError);
            if !wait(&cancel, backoff).await {
                return;
            }
            backoff = (backoff * 2).min(BACKOFF_MAX);
            continue;
        };
        report(StreamEvent::Connected);
        let connected_at = Instant::now();
        let reason = match &opened {
            Opened::DingTalk(_) => dingtalk::stream::session(socket, &cancel, &inbound).await,
            Opened::Feishu(endpoint) => {
                feishu::stream::session(socket, endpoint, &cancel, &inbound).await
            }
        };
        if cancel.is_cancelled() {
            return;
        }
        eprintln!("event=channel_stream_disconnected platform={platform} reason={reason}");
        report(StreamEvent::Disconnected);
        if connected_at.elapsed() >= STABLE_CONNECTION {
            backoff = BACKOFF_START;
        }
        if !wait(&cancel, backoff).await {
            return;
        }
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

/// 可取消的退避等待；被取消时返回 `false`。
async fn wait(cancel: &CancellationToken, duration: Duration) -> bool {
    tokio::select! {
        () = cancel.cancelled() => false,
        () = tokio::time::sleep(duration) => true,
    }
}
