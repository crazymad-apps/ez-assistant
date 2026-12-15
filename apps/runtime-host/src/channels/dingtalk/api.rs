//! 钉钉 OpenAPI 的最小 HTTP 适配：应用令牌与 Stream 连接开放。
//!
//! 错误按“凭据被拒（需主人处理）”与“暂时不可用（自动重试）”两类归并；平台原始错误体只进入
//! 诊断日志的错误码，不进入协议或界面。

use std::time::Duration;

use assistant_protocol::SecretValue;
use assistant_runtime::ChannelRecipient;
use serde::Deserialize;
use serde_json::json;

use crate::channels::platform::{ApiError, DOWNLOAD_TIMEOUT, SendFailure};

/// 机器人消息的 Stream 订阅主题。
pub(super) const BOT_TOPIC: &str = "/v1.0/im/bot/messages/get";

/// 测试把两个平台域名指向本地假服务；生产使用钉钉正式域名。
const BASE_URL_OVERRIDE: &str = "EZ_ASSISTANT_DINGTALK_BASE_URL";

/// 钉钉 OpenAPI 入口。新接口在 `api.dingtalk.com`，媒体上传仍在旧的 `oapi.dingtalk.com`。
#[derive(Clone, Debug)]
pub(crate) struct Endpoints {
    pub(super) api: String,
    pub(super) oapi: String,
}

impl Endpoints {
    pub(crate) fn from_env() -> Self {
        match std::env::var(BASE_URL_OVERRIDE) {
            Ok(base) if !base.trim().is_empty() => {
                let base = base.trim().trim_end_matches('/').to_owned();
                eprintln!("event=dingtalk_endpoint_overridden");
                Self {
                    api: base.clone(),
                    oapi: base,
                }
            }
            _ => Self {
                api: "https://api.dingtalk.com".to_owned(),
                oapi: "https://oapi.dingtalk.com".to_owned(),
            },
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TokenBody {
    access_token: String,
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    code: String,
}

#[derive(Deserialize)]
struct OpenBody {
    endpoint: String,
    ticket: String,
}

async fn post_json<T: for<'de> Deserialize<'de>>(
    http: &reqwest::Client,
    url: String,
    body: serde_json::Value,
) -> Result<T, ApiError> {
    let response = http
        .post(url)
        .json(&body)
        .send()
        .await
        .map_err(|_| ApiError::Unavailable)?;
    let status = response.status();
    if status.is_success() {
        return response.json().await.map_err(|_| ApiError::Unavailable);
    }
    if status.is_client_error() && status.as_u16() != 429 {
        let code = response
            .json::<ErrorBody>()
            .await
            .map(|body| body.code)
            .unwrap_or_default();
        return Err(ApiError::Rejected {
            status: status.as_u16(),
            code,
        });
    }
    Err(ApiError::Unavailable)
}

/// 申请应用访问令牌（约 2 小时有效）。
pub(super) async fn access_token(
    http: &reqwest::Client,
    endpoints: &Endpoints,
    client_id: &str,
    client_secret: &SecretValue,
) -> Result<SecretValue, ApiError> {
    let body: TokenBody = post_json(
        http,
        format!("{}/v1.0/oauth2/accessToken", endpoints.api),
        json!({"appKey": client_id, "appSecret": client_secret.expose()}),
    )
    .await?;
    Ok(SecretValue::new(body.access_token))
}

/// 申请一次 Stream 接入地址，只订阅机器人单聊消息。票据一次性且约 90 秒有效，只用于紧接着的接入。
pub(in crate::channels) async fn open_stream(
    http: &reqwest::Client,
    endpoints: &Endpoints,
    client_id: &str,
    client_secret: &SecretValue,
) -> Result<String, ApiError> {
    let body: OpenBody = post_json(
        http,
        format!("{}/v1.0/gateway/connections/open", endpoints.api),
        json!({
            "clientId": client_id,
            "clientSecret": client_secret.expose(),
            "ua": concat!("ez-assistant/", env!("CARGO_PKG_VERSION")),
            "subscriptions": [{"type": "CALLBACK", "topic": BOT_TOPIC}],
        }),
    )
    .await?;
    Ok(format!(
        "{}?ticket={}",
        body.endpoint,
        super::stream::urlencode(&body.ticket)
    ))
}

/// 平台说明令牌失效的错误码；遇到时刷新令牌重试一次。
const INVALID_TOKEN: &str = "InvalidAuthentication";
/// 令牌约 2 小时有效，提前刷新留出余量。
const TOKEN_REFRESH_AFTER: Duration = Duration::from_secs(100 * 60);

/// 一条连接自己的应用令牌缓存，只由该连接的来信任务使用，因此不需要锁。
pub(crate) struct TokenCache {
    http: reqwest::Client,
    endpoints: Endpoints,
    client_id: String,
    client_secret: SecretValue,
    current: Option<(SecretValue, std::time::Instant)>,
}

impl TokenCache {
    pub(crate) fn new(
        http: reqwest::Client,
        endpoints: Endpoints,
        client_id: String,
        client_secret: SecretValue,
    ) -> Self {
        Self {
            http,
            endpoints,
            client_id,
            client_secret,
            current: None,
        }
    }

    /// 连接前的真实校验。取得的票据不使用，过期即失效；正式连接由连接任务重新申请。
    pub(crate) async fn verify(&mut self) -> Result<(), ApiError> {
        self.token(true).await?;
        open_stream(
            &self.http,
            &self.endpoints,
            &self.client_id,
            &self.client_secret,
        )
        .await?;
        Ok(())
    }

    async fn token(&mut self, refresh: bool) -> Result<SecretValue, ApiError> {
        if !refresh
            && let Some((token, issued)) = &self.current
            && issued.elapsed() < TOKEN_REFRESH_AFTER
        {
            return Ok(token.clone());
        }
        let token = access_token(
            &self.http,
            &self.endpoints,
            &self.client_id,
            &self.client_secret,
        )
        .await?;
        self.current = Some((token.clone(), std::time::Instant::now()));
        Ok(token)
    }

    /// 以令牌调用一次 OpenAPI；令牌失效时刷新并只重试一次。
    async fn call<T: for<'de> Deserialize<'de>>(
        &mut self,
        path: &str,
        body: serde_json::Value,
    ) -> Result<T, ApiError> {
        let mut refresh = false;
        loop {
            let token = self.token(refresh).await?;
            let response = self
                .http
                .post(format!("{}{path}", self.endpoints.api))
                .header("x-acs-dingtalk-access-token", token.expose())
                .json(&body)
                .send()
                .await
                .map_err(|_| ApiError::Unavailable)?;
            let status = response.status();
            if status.is_success() {
                return response.json().await.map_err(|_| ApiError::Unavailable);
            }
            if status.is_client_error() && status.as_u16() != 429 {
                let code = response
                    .json::<ErrorBody>()
                    .await
                    .map(|body| body.code)
                    .unwrap_or_default();
                if code == INVALID_TOKEN && !refresh {
                    refresh = true;
                    continue;
                }
                return Err(ApiError::Rejected {
                    status: status.as_u16(),
                    code,
                });
            }
            return Err(ApiError::Unavailable);
        }
    }

    /// 向个人或群发送一条消息，并按可安全重试与否归类失败。
    ///
    /// 连接未建立（请求未发出）、5xx、限流为可重试；4xx 为明确拒绝；请求已发出但没有拿到
    /// 响应为结果未知，调用方不得重发。
    pub(crate) async fn send_message(
        &mut self,
        recipient: &ChannelRecipient,
        msg_key: &str,
        msg_param: serde_json::Value,
    ) -> Result<Option<String>, SendFailure> {
        let mut body = json!({
            "robotCode": self.client_id,
            "msgKey": msg_key,
            "msgParam": msg_param.to_string(),
        });
        let path = match recipient {
            ChannelRecipient::User(account) => {
                body["userIds"] = json!([account]);
                "oToMessages/batchSend"
            }
            ChannelRecipient::Group(account) => {
                body["openConversationId"] = json!(account);
                "groupMessages/send"
            }
            ChannelRecipient::Device(_) => {
                return Err(SendFailure::Rejected("unsupported_recipient".to_owned()));
            }
        };
        let mut refresh = false;
        loop {
            let token = self.token(refresh).await.map_err(SendFailure::from_api)?;
            let response = self
                .http
                .post(format!("{}/v1.0/robot/{path}", self.endpoints.api))
                .header("x-acs-dingtalk-access-token", token.expose())
                .json(&body)
                .send()
                .await;
            let response = match response {
                Ok(response) => response,
                Err(error) if error.is_connect() => {
                    return Err(SendFailure::Retryable("network".to_owned()));
                }
                Err(_) => return Err(SendFailure::Unknown),
            };
            let status = response.status();
            if status.is_success() {
                let Ok(body) = response.json::<SendBody>().await else {
                    return Err(SendFailure::Unknown);
                };
                if !body.flow_controlled_staff_id_list.is_empty() {
                    return Err(SendFailure::Retryable("rate_limited".to_owned()));
                }
                if !body.invalid_staff_id_list.is_empty() || !body.filtered_staff_id_list.is_empty()
                {
                    return Err(SendFailure::Rejected("recipient_rejected".to_owned()));
                }
                return Ok(body.process_query_key);
            }
            if status.as_u16() == 429 || status.is_server_error() {
                return Err(SendFailure::Retryable(format!("http_{}", status.as_u16())));
            }
            let code = response
                .json::<ErrorBody>()
                .await
                .map(|body| body.code)
                .unwrap_or_default();
            if code == INVALID_TOKEN && !refresh {
                refresh = true;
                continue;
            }
            return Err(SendFailure::Rejected(if code.is_empty() {
                format!("http_{}", status.as_u16())
            } else {
                code
            }));
        }
    }

    /// 通过旧版 `oapi` 媒体接口上传图片或文件，返回 `media_id`。上传未成功时没有任何内容发出，
    /// 因此网络错误可以重试。
    pub(crate) async fn upload_media(
        &mut self,
        media_type: &str,
        bytes: Vec<u8>,
        file_name: &str,
    ) -> Result<String, SendFailure> {
        let mut refresh = false;
        loop {
            let token = self.token(refresh).await.map_err(SendFailure::from_api)?;
            let form = reqwest::multipart::Form::new().part(
                "media",
                reqwest::multipart::Part::bytes(bytes.clone()).file_name(file_name.to_owned()),
            );
            let response = self
                .http
                .post(format!(
                    "{}/media/upload?access_token={}&type={}",
                    self.endpoints.oapi,
                    super::stream::urlencode(token.expose()),
                    super::stream::urlencode(media_type),
                ))
                .multipart(form)
                .send()
                .await
                .map_err(|_| SendFailure::Retryable("upload_network".to_owned()))?;
            let status = response.status();
            if status.as_u16() == 413 {
                return Err(SendFailure::Rejected("file_too_large".to_owned()));
            }
            if !status.is_success() {
                return Err(if status.is_server_error() || status.as_u16() == 429 {
                    SendFailure::Retryable(format!("upload_http_{}", status.as_u16()))
                } else {
                    SendFailure::Rejected(format!("upload_http_{}", status.as_u16()))
                });
            }
            let body: UploadBody = response
                .json()
                .await
                .map_err(|_| SendFailure::Retryable("upload_response".to_owned()))?;
            match (body.errcode, body.media_id) {
                (0, Some(media_id)) => return Ok(media_id),
                (40014, _) if !refresh => refresh = true,
                (code, _) => return Err(SendFailure::Rejected(format!("upload_errcode_{code}"))),
            }
        }
    }

    /// 用来信中的 `downloadCode` 换取临时地址并开始下载。
    pub(crate) async fn download(
        &mut self,
        download_code: &str,
    ) -> Result<reqwest::Response, &'static str> {
        let url = self
            .download_url(download_code)
            .await
            .map_err(|_| "download_url")?;
        self.http
            .get(url)
            .timeout(DOWNLOAD_TIMEOUT)
            .send()
            .await
            .map_err(|_| "request")
    }

    /// 临时下载地址约 1 小时有效。
    async fn download_url(&mut self, download_code: &str) -> Result<String, ApiError> {
        let body: DownloadBody = self
            .call(
                "/v1.0/robot/messageFiles/download",
                json!({"downloadCode": download_code, "robotCode": self.client_id}),
            )
            .await?;
        Ok(body.download_url)
    }
}

#[derive(Deserialize)]
struct UploadBody {
    #[serde(default)]
    errcode: i64,
    media_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendBody {
    #[serde(default)]
    process_query_key: Option<String>,
    #[serde(default)]
    flow_controlled_staff_id_list: Vec<String>,
    #[serde(default)]
    invalid_staff_id_list: Vec<String>,
    #[serde(default)]
    filtered_staff_id_list: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DownloadBody {
    download_url: String,
}
