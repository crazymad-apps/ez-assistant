//! 本机程序向订阅推送事件的独立入口（v0.37.2 F03）。
//!
//! 不经过登录、版本声明和跨设备代理：只接受本机来源，拒绝任何网页来源，凭据是单个订阅的令牌。
//! 只使用已加载的用户服务，推送不会触发用户数据加载。

use assistant_protocol::SubscriptionId;
use assistant_runtime::{RuntimeError, SubscriptionPush, SubscriptionPushOutcome};
use axum::{
    Json,
    body::Body,
    extract::{Path, Request, State},
    http::{
        HeaderMap, StatusCode,
        header::{AUTHORIZATION, RETRY_AFTER},
    },
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;

use super::{HttpState, auth};

/// 整个请求正文的上限。
const MAX_EVENT_REQUEST_BYTES: usize = 32 * 1024;
const RETRY_SECONDS: &str = "30";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EventBody {
    text: String,
    title: Option<String>,
    url: Option<String>,
    occurred_at: Option<String>,
    event_id: Option<String>,
}

impl EventBody {
    fn parse(bytes: &[u8]) -> Result<SubscriptionPush, String> {
        let body: Self = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        let occurred_at_ms = body
            .occurred_at
            .map(|value| {
                time::OffsetDateTime::parse(&value, &time::format_description::well_known::Rfc3339)
                    .ok()
                    .and_then(|time| i64::try_from(time.unix_timestamp_nanos() / 1_000_000).ok())
                    .ok_or_else(|| "occurred_at 需要 RFC 3339 格式".to_owned())
            })
            .transpose()?;
        Ok(SubscriptionPush {
            title: body.title,
            text: body.text,
            url: body.url,
            occurred_at_ms,
            event_id: body.event_id,
        })
    }
}

pub(super) async fn push(
    State(state): State<HttpState>,
    Path((domain, subscription_id)): Path<(String, String)>,
    mut request: Request,
) -> Response {
    if let Err(error) = auth::require_local_program(&state, &mut request) {
        return error.into_response();
    }
    let Some(services) = state.loaded_services(&domain) else {
        return unavailable();
    };
    let (Some(token), Ok(id)) = (
        bearer(request.headers()).map(str::to_owned),
        SubscriptionId::new(subscription_id),
    ) else {
        return unauthorized();
    };
    // 令牌无效时不读取正文。
    match services
        .runtime
        .authorize_subscription_push(&id, &token)
        .await
    {
        Ok(true) => {}
        Ok(false) => return unauthorized(),
        Err(error) => return failed(&id, &error),
    }
    let body = std::mem::replace(request.body_mut(), Body::empty());
    let Ok(bytes) = axum::body::to_bytes(body, MAX_EVENT_REQUEST_BYTES).await else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "请求正文不完整或超过 32 KB。",
        );
    };
    let push = match EventBody::parse(&bytes) {
        Ok(push) => push,
        Err(reason) => return refuse(StatusCode::BAD_REQUEST, "invalid_request", &reason),
    };
    let outcome = match services
        .runtime
        .accept_subscription_event(&id, &token, push)
        .await
    {
        Ok(outcome) => outcome,
        Err(RuntimeError::InvalidRequest { reason }) => {
            return refuse(StatusCode::BAD_REQUEST, "invalid_request", reason);
        }
        Err(error) => return failed(&id, &error),
    };
    // 只记录订阅、结果与大小，不记录正文与令牌。
    eprintln!(
        "event=subscription_push subscription_id={id} outcome={outcome:?} bytes={}",
        bytes.len()
    );
    match outcome {
        SubscriptionPushOutcome::Accepted => {
            (StatusCode::ACCEPTED, Json(json!({"status": "accepted"}))).into_response()
        }
        SubscriptionPushOutcome::Duplicate => {
            (StatusCode::OK, Json(json!({"status": "duplicate"}))).into_response()
        }
        SubscriptionPushOutcome::Unauthorized => unauthorized(),
        SubscriptionPushOutcome::Unavailable => refuse(
            StatusCode::CONFLICT,
            "subscription_unavailable",
            "订阅已暂停，或联系人的接待当前不可用。",
        ),
        SubscriptionPushOutcome::Full => retry_later(refuse(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_pending_events",
            "待送达的事件已满，请稍后重试。",
        )),
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(AUTHORIZATION).iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    value.strip_prefix("Bearer ").map(str::trim)
}

fn failed(id: &SubscriptionId, error: &RuntimeError) -> Response {
    eprintln!("event=subscription_push_failed subscription_id={id} error={error}");
    unavailable()
}

fn unavailable() -> Response {
    retry_later(refuse(
        StatusCode::SERVICE_UNAVAILABLE,
        "runtime_unavailable",
        "Host 正在启动，或该用户尚未登录，请稍后重试；如果持续出现，请检查推送地址。",
    ))
}

fn unauthorized() -> Response {
    refuse(
        StatusCode::UNAUTHORIZED,
        "authentication_required",
        "令牌无效，或订阅不存在。",
    )
}

fn retry_later(mut response: Response) -> Response {
    response.headers_mut().insert(
        RETRY_AFTER,
        RETRY_SECONDS.parse().expect("static retry delay"),
    );
    response
}

fn refuse(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({"error": {"code": code, "message": message}})),
    )
        .into_response()
}
