//! 飞书开放平台的最小 HTTP 适配：应用令牌、长连接地址、消息发送、附件与姓名查询。
//!
//! 平台以响应体的 `code` 表示结果，HTTP 状态只作补充；原始错误信息不进入协议或界面。

use std::time::{Duration, Instant};

use assistant_protocol::SecretValue;
use assistant_runtime::ChannelRecipient;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::channels::platform::{ApiError, DOWNLOAD_TIMEOUT, SendFailure};

/// 测试把飞书域名指向本地假服务。
const BASE_URL_OVERRIDE: &str = "EZ_ASSISTANT_FEISHU_BASE_URL";
/// 应用令牌失效；刷新后重试一次。
const INVALID_TOKEN: i64 = 99_991_663;
/// 换取长连接地址时表示凭据或权限有误的错误码；其余错误按暂时不可用自动重试。
const CREDENTIAL_ERRORS: [i64; 3] = [403, 514, 1_000_040_345];
/// 接口频率限制与单个用户的发送频率限制。
const RATE_LIMITED: [i64; 2] = [99_991_400, 230_020];
/// 发送没有响应时，以同一幂等标识尝试的总次数。
const SEND_ATTEMPTS: u32 = 3;
/// 查询机器人标识的总次数；查不到时只能忽略那条群来信。
const BOT_ID_ATTEMPTS: u32 = 3;
/// 单次发送等待响应的上限；超时后可凭幂等标识安全重试。
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub(in crate::channels) struct Endpoints {
    base: String,
    /// 扫码创建应用使用的账号域名。
    pub(super) accounts: String,
}

impl Endpoints {
    pub(in crate::channels) fn from_env() -> Self {
        match std::env::var(BASE_URL_OVERRIDE) {
            Ok(base) if !base.trim().is_empty() => {
                eprintln!("event=feishu_endpoint_overridden");
                let base = base.trim().trim_end_matches('/').to_owned();
                Self {
                    accounts: base.clone(),
                    base,
                }
            }
            _ => Self {
                base: "https://open.feishu.cn".to_owned(),
                accounts: "https://accounts.feishu.cn".to_owned(),
            },
        }
    }
}

/// 一次长连接的接入信息。`url` 含一次性票据，不得进入日志。
pub(in crate::channels) struct StreamEndpoint {
    pub(in crate::channels) url: String,
    pub(super) service_id: i32,
    pub(super) ping_interval: Duration,
}

#[derive(Deserialize)]
struct Envelope {
    code: i64,
    #[serde(default)]
    data: Value,
}

fn rejected(code: i64) -> ApiError {
    ApiError::Rejected {
        status: 200,
        code: code.to_string(),
    }
}

/// 申请一次长连接地址。
pub(in crate::channels) async fn open_stream(
    http: &reqwest::Client,
    endpoints: &Endpoints,
    app_id: &str,
    app_secret: &SecretValue,
) -> Result<StreamEndpoint, ApiError> {
    let body: Envelope = http
        .post(format!("{}/callback/ws/endpoint", endpoints.base))
        .header("locale", "zh")
        .json(&json!({"AppID": app_id, "AppSecret": app_secret.expose()}))
        .send()
        .await
        .map_err(|_| ApiError::Unavailable)?
        .json()
        .await
        .map_err(|_| ApiError::Unavailable)?;
    if CREDENTIAL_ERRORS.contains(&body.code) {
        return Err(rejected(body.code));
    }
    if body.code != 0 {
        eprintln!("event=feishu_stream_unavailable code={}", body.code);
        return Err(ApiError::Unavailable);
    }
    let url = body.data["URL"]
        .as_str()
        .ok_or(ApiError::Unavailable)?
        .to_owned();
    let service_id = url::Url::parse(&url)
        .ok()
        .and_then(|url| {
            url.query_pairs()
                .find(|(key, _)| key == "service_id")
                .and_then(|(_, value)| value.parse().ok())
        })
        .unwrap_or_default();
    let ping_interval = Duration::from_secs(
        body.data["ClientConfig"]["PingInterval"]
            .as_u64()
            .unwrap_or(120)
            .clamp(10, 600),
    );
    Ok(StreamEndpoint {
        url,
        service_id,
        ping_interval,
    })
}

/// 一个飞书应用的客户端，缓存自己的应用令牌。
pub(in crate::channels) struct Client {
    http: reqwest::Client,
    endpoints: Endpoints,
    app_id: String,
    app_secret: SecretValue,
    /// 令牌与应当刷新的时间。
    token: Option<(SecretValue, Instant)>,
    /// 机器人在本应用内的标识，用于识别群里的 @。
    bot_id: Option<String>,
}

impl Client {
    pub(in crate::channels) fn new(
        http: reqwest::Client,
        endpoints: Endpoints,
        app_id: String,
        app_secret: SecretValue,
    ) -> Self {
        Self {
            http,
            endpoints,
            app_id,
            app_secret,
            token: None,
            bot_id: None,
        }
    }

    pub(in crate::channels) async fn verify(&mut self) -> Result<(), ApiError> {
        open_stream(&self.http, &self.endpoints, &self.app_id, &self.app_secret).await?;
        self.token().await?;
        Ok(())
    }

    async fn token(&mut self) -> Result<SecretValue, ApiError> {
        if let Some((token, refresh_at)) = &self.token
            && Instant::now() < *refresh_at
        {
            return Ok(token.clone());
        }
        #[derive(Deserialize)]
        struct TokenBody {
            code: i64,
            #[serde(default)]
            tenant_access_token: String,
            #[serde(default)]
            expire: u64,
        }
        let body: TokenBody = self
            .http
            .post(self.url("/auth/v3/tenant_access_token/internal"))
            .json(&json!({"app_id": self.app_id, "app_secret": self.app_secret.expose()}))
            .send()
            .await
            .map_err(|_| ApiError::Unavailable)?
            .json()
            .await
            .map_err(|_| ApiError::Unavailable)?;
        if body.code != 0 {
            return Err(rejected(body.code));
        }
        let token = SecretValue::new(body.tenant_access_token);
        // 平台在令牌剩余时间较长时会返回同一个令牌，因此以返回的剩余有效期为准，提前 5 分钟刷新。
        let lifetime = Duration::from_secs(body.expire.saturating_sub(300));
        self.token = Some((token.clone(), Instant::now() + lifetime));
        Ok(token)
    }

    fn url(&self, path: &str) -> String {
        format!("{}/open-apis{path}", self.endpoints.base)
    }

    /// 发送或回复一条消息，返回平台消息 ID。
    ///
    /// 平台保证同一 `uuid` 在 1 小时内至多成功一次，因此没有拿到响应时可以重试；仍无响应才视为未知。
    pub(super) async fn send_message(
        &mut self,
        recipient: &ChannelRecipient,
        reply_to: Option<&str>,
        msg_type: &str,
        content: &Value,
    ) -> Result<Option<String>, SendFailure> {
        let uuid = idempotency_key()?;
        let mut body = json!({"msg_type": msg_type, "content": content.to_string(), "uuid": uuid});
        let url = match reply_to {
            Some(id) => self.url(&format!("/im/v1/messages/{id}/reply")),
            None => {
                let (id_type, id) = match recipient {
                    ChannelRecipient::User(id) => ("union_id", id),
                    ChannelRecipient::Group(id) => ("chat_id", id),
                    ChannelRecipient::Device(_) => {
                        return Err(SendFailure::Rejected("unsupported_recipient".to_owned()));
                    }
                };
                body["receive_id"] = json!(id);
                self.url(&format!("/im/v1/messages?receive_id_type={id_type}"))
            }
        };
        let mut refreshed = false;
        let mut attempts = 0;
        // 一旦有请求可能已被接纳，之后的失败都不能再按“未发出”处理。
        let mut uncertain = false;
        while attempts < SEND_ATTEMPTS {
            let token = match self.token().await {
                Ok(token) => token,
                Err(_) if uncertain => return Err(SendFailure::Unknown),
                Err(error) => return Err(SendFailure::from_api(error)),
            };
            attempts += 1;
            let response = self
                .http
                .post(&url)
                .bearer_auth(token.expose())
                .timeout(SEND_TIMEOUT)
                .json(&body)
                .send()
                .await;
            let response = match response {
                Ok(response) if !response.status().is_server_error() => response,
                Err(error) if error.is_connect() && !uncertain => {
                    return Err(SendFailure::Retryable("network".to_owned()));
                }
                _ => {
                    uncertain = true;
                    continue;
                }
            };
            let Ok(result) = response.json::<Envelope>().await else {
                uncertain = true;
                continue;
            };
            match result.code {
                0 => return Ok(result.data["message_id"].as_str().map(str::to_owned)),
                INVALID_TOKEN if !refreshed => {
                    refreshed = true;
                    attempts -= 1;
                    self.token = None;
                }
                _ if uncertain => return Err(SendFailure::Unknown),
                code if RATE_LIMITED.contains(&code) => {
                    return Err(SendFailure::Retryable("rate_limited".to_owned()));
                }
                code => return Err(SendFailure::Rejected(code.to_string())),
            }
        }
        Err(SendFailure::Unknown)
    }

    /// 上传图片或文件，返回平台资源标识。上传未成功时没有任何内容发出，因此网络错误可以重试。
    pub(super) async fn upload(
        &mut self,
        image: bool,
        bytes: Vec<u8>,
        name: &str,
    ) -> Result<String, SendFailure> {
        let mut refreshed = false;
        loop {
            let token = self.token().await.map_err(SendFailure::from_api)?;
            let part = reqwest::multipart::Part::bytes(bytes.clone()).file_name(name.to_owned());
            let (path, key, form) = if image {
                let form = reqwest::multipart::Form::new()
                    .text("image_type", "message")
                    .part("image", part);
                ("/im/v1/images", "image_key", form)
            } else {
                let form = reqwest::multipart::Form::new()
                    .text("file_type", file_type(name))
                    .text("file_name", name.to_owned())
                    .part("file", part);
                ("/im/v1/files", "file_key", form)
            };
            let response = self
                .http
                .post(self.url(path))
                .bearer_auth(token.expose())
                .multipart(form)
                .send()
                .await
                .map_err(|_| SendFailure::Retryable("upload_network".to_owned()))?;
            let status = response.status();
            if status.as_u16() == 413 {
                return Err(SendFailure::Rejected("file_too_large".to_owned()));
            }
            let body: Envelope = response
                .json()
                .await
                .map_err(|_| SendFailure::Retryable("upload_response".to_owned()))?;
            match (body.code, body.data[key].as_str()) {
                (0, Some(resource)) => return Ok(resource.to_owned()),
                (INVALID_TOKEN, _) if !refreshed => {
                    refreshed = true;
                    self.token = None;
                }
                (code, _) if status.is_server_error() || RATE_LIMITED.contains(&code) => {
                    return Err(SendFailure::Retryable(format!("upload_{code}")));
                }
                (code, _) => return Err(SendFailure::Rejected(format!("upload_{code}"))),
            }
        }
    }

    pub(in crate::channels) async fn download(
        &mut self,
        message_id: &str,
        resource: &str,
        image: bool,
    ) -> Result<reqwest::Response, &'static str> {
        let token = self.token().await.map_err(|_| "token")?;
        let kind = if image { "image" } else { "file" };
        let response = self
            .http
            .get(self.url(&format!(
                "/im/v1/messages/{message_id}/resources/{resource}?type={kind}"
            )))
            .bearer_auth(token.expose())
            .timeout(DOWNLOAD_TIMEOUT)
            .send()
            .await
            .map_err(|_| "request")?;
        // 失败原因可能是令牌失效；调用方会重试，届时重新申请。
        if !response.status().is_success() {
            self.token = None;
        }
        Ok(response)
    }

    /// 查询本组织成员的姓名；没有通讯录权限或查询失败时返回 `None`。
    pub(in crate::channels) async fn user_name(&mut self, union_id: &str) -> Option<String> {
        let user = self.user(union_id, "union_id").await?;
        user["name"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    }

    /// 扫码只返回应用内的 `open_id`，换成跨应用不变的 `union_id`。
    pub(in crate::channels) async fn union_id(&mut self, open_id: &str) -> Option<String> {
        let user = self.user(open_id, "open_id").await?;
        user["union_id"].as_str().map(str::to_owned)
    }

    async fn user(&mut self, id: &str, id_type: &str) -> Option<Value> {
        let mut body = self
            .get(&format!("/contact/v3/users/{id}?user_id_type={id_type}"))
            .await?;
        Some(body["data"]["user"].take())
    }

    pub(in crate::channels) async fn bot_id(&mut self) -> Option<String> {
        for _ in 0..BOT_ID_ATTEMPTS {
            if self.bot_id.is_some() {
                break;
            }
            self.bot_id = self
                .get("/bot/v3/info")
                .await
                .and_then(|body| body["bot"]["open_id"].as_str().map(str::to_owned));
        }
        self.bot_id.clone()
    }

    pub(in crate::channels) async fn group_name(&mut self, chat_id: &str) -> Option<String> {
        let body = self.get(&format!("/im/v1/chats/{chat_id}")).await?;
        body["data"]["name"].as_str().map(str::to_owned)
    }

    /// 读取一条消息；机器人所在群的单条消息不需要读取群历史的权限。
    pub(in crate::channels) async fn message(&mut self, message_id: &str) -> Option<Value> {
        let mut body = self.get(&format!("/im/v1/messages/{message_id}")).await?;
        Some(body["data"]["items"][0].take())
    }

    /// 查询接口的完整响应；失败只记录错误码。
    async fn get(&mut self, path: &str) -> Option<Value> {
        let token = self.token().await.ok()?;
        let body: Value = self
            .http
            .get(self.url(path))
            .bearer_auth(token.expose())
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        if body["code"] != 0 {
            eprintln!("event=feishu_read_failed code={}", body["code"]);
            if body["code"] == INVALID_TOKEN {
                self.token = None;
            }
            return None;
        }
        Some(body)
    }
}

fn idempotency_key() -> Result<String, SendFailure> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| SendFailure::Retryable("random".to_owned()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// 平台只为常见文档区分类型，其余按通用文件上传。
fn file_type(name: &str) -> &'static str {
    let extension = std::path::Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "pdf" => "pdf",
        "doc" | "docx" => "doc",
        "xls" | "xlsx" => "xls",
        "ppt" | "pptx" => "ppt",
        _ => "stream",
    }
}
