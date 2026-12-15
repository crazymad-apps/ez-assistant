//! 扫码创建飞书应用：向飞书申请授权链接，主人确认后取回应用凭据与扫码人的账号。
//!
//! 流程与参数取自官方 SDK 的应用注册接口（设备授权）。凭据只返回一次，由渠道服务立即保存。

use std::io::Write as _;

use assistant_protocol::SecretValue;
use base64::Engine as _;
use serde_json::{Value, json};

use super::api::Endpoints;

/// M0 验证过的最小权限：收发单聊消息、消息中的资源，以及联系人姓名。
const SCOPES: [&str; 8] = [
    "im:message.p2p_msg:readonly",
    "im:message.group_at_msg:readonly",
    "im:chat:readonly",
    "im:message:readonly",
    "im:message:send_as_bot",
    "im:resource",
    "contact:contact.base:readonly",
    "contact:user.base:readonly",
];

pub(in crate::channels) struct Started {
    pub(in crate::channels) device_code: SecretValue,
    pub(in crate::channels) url: String,
    pub(in crate::channels) expires_in_ms: i64,
    pub(in crate::channels) interval_ms: i64,
}

pub(in crate::channels) struct Created {
    pub(in crate::channels) app_id: String,
    pub(in crate::channels) app_secret: SecretValue,
    /// 扫码人在新应用中的标识。
    pub(in crate::channels) open_id: Option<String>,
}

pub(in crate::channels) enum Progress {
    /// 主人还没有确认；`slow_down` 表示应延长查询间隔。
    Pending {
        slow_down: bool,
    },
    Created(Created),
    Denied,
    Expired,
    /// 国际版 Lark 账号，暂不支持。
    Unsupported,
}

async fn request(
    http: &reqwest::Client,
    endpoints: &Endpoints,
    form: &[(&str, &str)],
) -> Option<Value> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(form)
        .finish();
    http.post(format!("{}/oauth/v1/app/registration", endpoints.accounts))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()
}

/// 申请授权链接，预填应用名称、所需权限和来信事件。
pub(in crate::channels) async fn start(
    http: &reqwest::Client,
    endpoints: &Endpoints,
    app_name: &str,
) -> Option<Started> {
    let body = request(
        http,
        endpoints,
        &[
            ("action", "begin"),
            ("archetype", "PersonalAgent"),
            ("auth_method", "client_secret"),
            ("request_user_info", "open_id"),
        ],
    )
    .await?;
    let device_code = body["device_code"].as_str()?.to_owned();
    let mut url = url::Url::parse(body["verification_uri_complete"].as_str()?).ok()?;
    url.query_pairs_mut()
        .append_pair("from", "sdk")
        .append_pair("tp", "sdk")
        .append_pair("name", app_name)
        .append_pair("addons", &addons()?);
    Some(Started {
        device_code: SecretValue::new(device_code),
        url: url.into(),
        expires_in_ms: body["expires_in"].as_i64().unwrap_or(600) * 1000,
        interval_ms: body["interval"].as_i64().unwrap_or(5).max(1) * 1000,
    })
}

/// 不用平台默认模板，只申请声明的权限与事件；平台要求 gzip 后以 URL 安全的 Base64 传入。
fn addons() -> Option<String> {
    let addons = json!({
        "preset": false,
        "scopes": {"tenant": SCOPES},
        "events": {"items": {"tenant": ["im.message.receive_v1"]}},
    });
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(addons.to_string().as_bytes()).ok()?;
    Some(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(encoder.finish().ok()?))
}

/// 查询一次进度；网络失败按仍在等待处理。
pub(in crate::channels) async fn poll(
    http: &reqwest::Client,
    endpoints: &Endpoints,
    device_code: &SecretValue,
) -> Progress {
    let form = [("action", "poll"), ("device_code", device_code.expose())];
    let Some(body) = request(http, endpoints, &form).await else {
        return Progress::Pending { slow_down: false };
    };
    if body["user_info"]["tenant_brand"] == "lark" {
        return Progress::Unsupported;
    }
    if let (Some(app_id), Some(secret)) =
        (body["client_id"].as_str(), body["client_secret"].as_str())
        && !app_id.is_empty()
        && !secret.is_empty()
    {
        return Progress::Created(Created {
            app_id: app_id.to_owned(),
            app_secret: SecretValue::new(secret.to_owned()),
            open_id: body["user_info"]["open_id"].as_str().map(str::to_owned),
        });
    }
    match body["error"].as_str() {
        Some("access_denied") => Progress::Denied,
        Some("slow_down") => Progress::Pending { slow_down: true },
        None | Some("authorization_pending") => Progress::Pending { slow_down: false },
        Some(_) => Progress::Expired,
    }
}
