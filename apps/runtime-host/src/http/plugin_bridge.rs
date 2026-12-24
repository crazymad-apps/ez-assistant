//! 受控插件本机回调桥（`/plugin-bridge/v1`）。
//!
//! 仅供 Host 自己拉起的已启用插件本地 stdio MCP 子进程通过本机回环连接调用：
//! - 子进程启动时由 `HostMcpConnectionFactory` 签发绑定 `(plugin_name, Weak<AssistantRuntime>, CancellationToken)`
//!   的 256-bit 一次性内存令牌，并注入 `EZ_ASSISTANT_PLUGIN_BRIDGE_URL` 与 `EZ_ASSISTANT_PLUGIN_BRIDGE_TOKEN`；
//! - 请求端必须来自 TCP loopback（`127.0.0.1` / `::1`）并携带有效 Bearer 令牌；
//! - 子进程关闭、插件停用或用户域退出时令牌自动失效。

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex, RwLock, Weak},
};

use assistant_protocol::{PublishAgentNotificationRequest, PublishAgentNotificationResult};
use assistant_runtime::{
    AssistantRuntime, PluginReceptionReply, PluginReceptionRequest, PluginReceptionTargets,
};
use axum::{
    Json, Router,
    extract::{ConnectInfo, DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    routing::{get, post},
};
use tokio_util::sync::CancellationToken;

use super::{HttpState, error::HttpError};

const MAX_BRIDGE_BODY_BYTES: usize = 512 * 1024;

#[derive(Clone)]
struct BridgeGrant {
    plugin_name: String,
    runtime: Weak<AssistantRuntime>,
    cancellation: CancellationToken,
}

#[derive(Default)]
struct RegistryInner {
    base_url: RwLock<Option<String>>,
    grants: Mutex<HashMap<String, BridgeGrant>>,
}

#[derive(Clone, Default)]
pub(crate) struct PluginBridgeRegistry(Arc<RegistryInner>);

impl PluginBridgeRegistry {
    pub(crate) fn with_base_url(base_url: String) -> Self {
        let registry = Self::default();
        registry.set_base_url(base_url);
        registry
    }

    pub(crate) fn set_base_url(&self, base_url: String) {
        if let Ok(mut slot) = self.0.base_url.write() {
            *slot = Some(base_url);
        }
    }

    /// 为插件本地 MCP 子进程签发绑定生命周期的内存态令牌。
    pub(crate) fn issue_token(
        &self,
        plugin_name: &str,
        runtime: Weak<AssistantRuntime>,
        cancellation: CancellationToken,
    ) -> Option<(String, String)> {
        let base_url = self.0.base_url.read().ok()?.clone()?;
        let mut raw = [0_u8; 32];
        getrandom::fill(&mut raw).ok()?;
        let mut token = String::with_capacity(64);
        for byte in raw {
            use std::fmt::Write as _;
            let _ = write!(&mut token, "{byte:02x}");
        }
        let mut grants = self
            .0
            .grants
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        grants.retain(|_, grant| {
            !grant.cancellation.is_cancelled() && grant.runtime.strong_count() > 0
        });
        grants.insert(
            token.clone(),
            BridgeGrant {
                plugin_name: plugin_name.to_owned(),
                runtime,
                cancellation,
            },
        );
        Some((base_url, token))
    }

    fn authenticate(
        &self,
        peer: SocketAddr,
        headers: &HeaderMap,
    ) -> Result<(String, Arc<AssistantRuntime>, CancellationToken), HttpError> {
        if !peer.ip().is_loopback() {
            return Err(HttpError::forbidden(
                "plugin bridge is restricted to local loopback connections",
            ));
        }
        let header = headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let Some(token) = header
            .strip_prefix("Bearer ")
            .or_else(|| header.strip_prefix("bearer "))
            .map(str::trim)
            .filter(|t| t.len() == 64)
        else {
            return Err(HttpError::unauthorized());
        };
        let mut grants = self
            .0
            .grants
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(grant) = grants.get(token).cloned() else {
            return Err(HttpError::unauthorized());
        };
        if grant.cancellation.is_cancelled() {
            grants.remove(token);
            return Err(HttpError::unauthorized());
        }
        let Some(runtime) = grant.runtime.upgrade() else {
            grants.remove(token);
            return Err(HttpError::unavailable());
        };
        Ok((grant.plugin_name, runtime, grant.cancellation))
    }
}

pub(super) fn router() -> Router<HttpState> {
    Router::new()
        .route("/plugin-bridge/v1/targets", get(list_targets))
        .route(
            "/plugin-bridge/v1/reply",
            post(execute_reply).layer(DefaultBodyLimit::max(MAX_BRIDGE_BODY_BYTES)),
        )
        .route(
            "/plugin-bridge/v1/notifications",
            post(publish_notification).layer(DefaultBodyLimit::max(MAX_BRIDGE_BODY_BYTES)),
        )
}

async fn list_targets(
    State(state): State<HttpState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<PluginReceptionTargets>, HttpError> {
    let (plugin_name, runtime, _) = state.plugin_bridge.authenticate(peer, &headers)?;
    let targets = runtime
        .list_plugin_reception_targets(&plugin_name)
        .await
        .map_err(|error| HttpError::invalid_request(error.to_string()))?;
    Ok(Json(targets))
}

async fn execute_reply(
    State(state): State<HttpState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<PluginReceptionRequest>,
) -> Result<(StatusCode, Json<PluginReceptionReply>), HttpError> {
    let (plugin_name, runtime, cancellation) = state.plugin_bridge.authenticate(peer, &headers)?;
    let reply = runtime
        .execute_plugin_reception(&plugin_name, request, cancellation.child_token())
        .await
        .map_err(|error| HttpError::invalid_request(error.to_string()))?;
    Ok((StatusCode::OK, Json(reply)))
}

async fn publish_notification(
    State(state): State<HttpState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<PublishAgentNotificationRequest>,
) -> Result<(StatusCode, Json<PublishAgentNotificationResult>), HttpError> {
    let (_plugin_name, runtime, _) = state.plugin_bridge.authenticate(peer, &headers)?;
    let result = runtime
        .publish_agent_notification(request)
        .await
        .map_err(|error| HttpError::invalid_request(error.to_string()))?;
    Ok((StatusCode::OK, Json(result)))
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn rejects_non_loopback_and_expired_grants() {
        let registry =
            PluginBridgeRegistry::with_base_url("http://127.0.0.1:7240/plugin-bridge/v1".into());
        let cancel = CancellationToken::new();
        let (_, token) = registry
            .issue_token("hello-whatsapp", Weak::new(), cancel.clone())
            .expect("issued token");
        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
        );

        let lan_peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 8)), 54321);
        assert!(registry.authenticate(lan_peer, &headers).is_err());

        cancel.cancel();
        let lo_peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 54321);
        assert!(registry.authenticate(lo_peer, &headers).is_err());
    }
}
