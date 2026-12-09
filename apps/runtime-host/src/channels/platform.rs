//! 各平台共用的连接、来信与发送类型，以及按平台分支的客户端。
//!
//! 平台由 Host 固定支持，因此用枚举选择实现；渠道服务、来信任务和投递端口只使用本模块的类型，
//! 不直接接触平台接口。

use assistant_protocol::{AssistantChannelPlatform, SecretValue};
use assistant_runtime::{
    ChannelRecipient, ChatFragmentKind, ChatPartKind, OutboundPart, OutboundQuote, PlannedFragment,
};

use super::{dingtalk, feishu};

/// 附件下载可能很大，单独放宽超时。
pub(super) const DOWNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30 * 60);

pub(super) fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// 连接任务向渠道服务报告的状态变化。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum StreamEvent {
    Connecting,
    Connected,
    /// 已建立的连接断开；随后进入重连。
    Disconnected,
    NetworkError,
    CredentialsInvalid,
}

/// 平台调用失败的两类处理方式。
#[derive(Debug, Eq, PartialEq)]
pub(super) enum ApiError {
    /// 凭据错误、应用未开通能力等，需要主人处理，不自动重试。
    Rejected { status: u16, code: String },
    /// 网络错误、超时、5xx 或限流：可按退避重试。
    Unavailable,
}

/// 一次投递调用失败的处理方式。
#[derive(Debug, Eq, PartialEq)]
pub(super) enum SendFailure {
    /// 未发出任何内容或平台暂时不可用，可以重试。
    Retryable(String),
    /// 平台明确拒绝，重试无益。
    Rejected(String),
    /// 请求已发出但结果未知。
    Unknown,
}

impl SendFailure {
    pub(super) fn from_api(error: ApiError) -> Self {
        match error {
            ApiError::Rejected { code, status } => Self::Rejected(if code.is_empty() {
                format!("http_{status}")
            } else {
                code
            }),
            ApiError::Unavailable => Self::Retryable("token_unavailable".to_owned()),
        }
    }
}

/// 解析后的一条来信。身份字段来自平台推送，是否为主人由 Runtime 判定。
#[derive(Debug, Eq, PartialEq)]
pub(super) struct Incoming {
    pub(super) message_id: String,
    /// 群来信所在的群；单聊为空。
    pub(super) group: Option<IncomingGroup>,
    /// 本组织成员的账号；组织外账号和机器人没有。
    pub(super) sender_account: Option<String>,
    /// 平台随来信提供的昵称；没有时为空。
    pub(super) sender_name: String,
    pub(super) items: Vec<Item>,
    /// 被引用消息的平台 ID 与平台给出的原文。
    pub(super) quote: Option<(String, String)>,
    /// 群来信自带的被引用内容；平台不提供时为空，另行读取。
    pub(super) quoted: Option<Vec<Item>>,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct IncomingGroup {
    pub(super) account: String,
    /// 平台随来信提供的群名；没有时为空。
    pub(super) name: String,
    /// 是否 @ 了本机器人；`@所有人` 不算。
    pub(super) mentioned: bool,
}

/// 来信中的一项内容，保持平台给出的顺序。`resource` 是平台自行解释的附件标识。
#[derive(Debug, Eq, PartialEq)]
pub(super) enum Item {
    Text(String),
    Image {
        resource: String,
    },
    File {
        resource: String,
        name: String,
    },
    /// 暂不支持的消息类型（如语音、视频），保留类型名用于提示。
    Unsupported(String),
}

impl Incoming {
    /// 正文恰好是一段纯文本时返回它，用于配对码匹配。
    pub(super) fn plain_text(&self) -> Option<&str> {
        match self.items.as_slice() {
            [Item::Text(text)] if self.quote.is_none() => Some(text),
            _ => None,
        }
    }
}

/// 平台入口地址；测试以环境变量改为本地假服务。
#[derive(Clone, Debug)]
pub(super) struct Endpoints {
    pub(super) dingtalk: dingtalk::api::Endpoints,
    pub(super) feishu: feishu::api::Endpoints,
}

impl Endpoints {
    pub(super) fn from_env() -> Self {
        Self {
            dingtalk: dingtalk::api::Endpoints::from_env(),
            feishu: feishu::api::Endpoints::from_env(),
        }
    }
}

/// 访问一个平台应用所需的全部信息。
#[derive(Clone)]
pub(super) struct PlatformApp {
    pub(super) platform: AssistantChannelPlatform,
    pub(super) http: reqwest::Client,
    pub(super) endpoints: Endpoints,
    pub(super) app_id: String,
    pub(super) app_secret: SecretValue,
}

/// 一个平台应用的客户端，持有自己的令牌缓存。
pub(super) enum PlatformClient {
    DingTalk(dingtalk::api::TokenCache),
    Feishu(feishu::api::Client),
}

impl PlatformClient {
    pub(super) fn new(app: PlatformApp) -> Self {
        match app.platform {
            AssistantChannelPlatform::DingTalk => Self::DingTalk(dingtalk::api::TokenCache::new(
                app.http,
                app.endpoints.dingtalk,
                app.app_id,
                app.app_secret,
            )),
            AssistantChannelPlatform::Feishu => Self::Feishu(feishu::api::Client::new(
                app.http,
                app.endpoints.feishu,
                app.app_id,
                app.app_secret,
            )),
            AssistantChannelPlatform::Device => {
                unreachable!("语音终端不是平台连接：连接请求只有钉钉与飞书两种凭据")
            }
        }
    }

    pub(super) fn platform(&self) -> AssistantChannelPlatform {
        match self {
            Self::DingTalk(_) => AssistantChannelPlatform::DingTalk,
            Self::Feishu(_) => AssistantChannelPlatform::Feishu,
        }
    }

    /// 连接前的真实校验：令牌与长连接地址都能取得才认为凭据可用。
    pub(super) async fn verify(&mut self) -> Result<(), ApiError> {
        match self {
            Self::DingTalk(client) => client.verify().await,
            Self::Feishu(client) => client.verify().await,
        }
    }

    pub(super) async fn parse(&mut self, data: &str) -> Option<Incoming> {
        match self {
            Self::DingTalk(_) => dingtalk::inbound::parse(data),
            Self::Feishu(client) => {
                let event = serde_json::from_str(data).ok()?;
                // 只有群来信需要识别是否 @ 了本机器人。
                let bot_id = if feishu::inbound::is_group(&event) {
                    client.bot_id().await
                } else {
                    None
                };
                feishu::inbound::parse(&event, bot_id.as_deref())
            }
        }
    }

    /// 发送一个分段，返回平台回执。
    pub(super) async fn send(
        &mut self,
        recipient: &ChannelRecipient,
        kind: ChatFragmentKind,
        content: Vec<OutboundPart>,
        quote: Option<OutboundQuote>,
    ) -> Result<Option<String>, SendFailure> {
        match self {
            Self::DingTalk(client) => {
                dingtalk::outbound::send(client, recipient, kind, content, quote).await
            }
            Self::Feishu(client) => {
                feishu::outbound::send(client, recipient, kind, content, quote).await
            }
        }
    }

    /// 发送一段不入 IM 的文本，如配对结果和待确认提醒。
    pub(super) async fn send_text(&mut self, account: &str, text: &str) -> Result<(), SendFailure> {
        self.send(
            &ChannelRecipient::User(account.to_owned()),
            ChatFragmentKind::Text,
            vec![OutboundPart::Text(text.to_owned())],
            None,
        )
        .await
        .map(drop)
    }

    /// 开始下载一个来信附件；失败只返回用于日志的阶段名。
    pub(super) async fn download(
        &mut self,
        message_id: &str,
        resource: &str,
        image: bool,
    ) -> Result<reqwest::Response, &'static str> {
        let response = match self {
            Self::DingTalk(client) => client.download(resource).await?,
            Self::Feishu(client) => client.download(message_id, resource, image).await?,
        };
        if response.status().is_success() {
            Ok(response)
        } else {
            Err("status")
        }
    }

    /// 扫码人在应用内的标识换成该平台用于识别来信的账号。
    pub(super) async fn scanned_account(&mut self, open_id: &str) -> Option<String> {
        match self {
            Self::DingTalk(_) => None,
            Self::Feishu(client) => client.union_id(open_id).await,
        }
    }

    /// 来信不带群名的平台按群标识查询；查不到时返回 `None`。
    pub(super) async fn group_name(&mut self, account: &str) -> Option<String> {
        match self {
            Self::DingTalk(_) => None,
            Self::Feishu(client) => client.group_name(account).await,
        }
    }

    /// 读取群里被引用的一条消息；读取不到时返回 `None`。
    pub(super) async fn quoted_items(&mut self, message_id: &str) -> Option<Vec<Item>> {
        match self {
            Self::DingTalk(_) => None,
            Self::Feishu(client) => {
                feishu::inbound::quoted_items(&client.message(message_id).await?)
            }
        }
    }

    /// 来信不带昵称的平台按账号查询姓名；查不到时返回 `None`。
    pub(super) async fn display_name(&mut self, account: &str) -> Option<String> {
        match self {
            Self::DingTalk(_) => None,
            Self::Feishu(client) => client.user_name(account).await,
        }
    }
}

/// 分段规则：文件各自一段；文件之间的文字与图片合成一段——只有文字发文本，只有一张图发图片，
/// 其余（图文穿插或多图）发平台的图文消息。
pub(super) fn plan(parts: &[ChatPartKind]) -> Vec<PlannedFragment> {
    let mut fragments = Vec::new();
    let mut start = 0;
    let flush = |fragments: &mut Vec<PlannedFragment>, start: usize, end: usize| {
        if start == end {
            return;
        }
        let group = &parts[start..end];
        let images = group.iter().filter(|k| **k == ChatPartKind::Image).count();
        let kind = match (images, group.len()) {
            (0, _) => ChatFragmentKind::Text,
            (1, 1) => ChatFragmentKind::Image,
            _ => ChatFragmentKind::Markdown,
        };
        fragments.push(PlannedFragment {
            part_start: start,
            part_end: end,
            kind,
        });
    };
    for (index, part) in parts.iter().enumerate() {
        if *part == ChatPartKind::File {
            flush(&mut fragments, start, index);
            fragments.push(PlannedFragment {
                part_start: index,
                part_end: index + 1,
                kind: ChatFragmentKind::File,
            });
            start = index + 1;
        }
    }
    flush(&mut fragments, start, parts.len());
    fragments
}

/// v0.37.0：语音终端的分段：连续文字合为一段，图片与文件各成一段（发送时拒绝）。
pub(super) fn plan_device(parts: &[ChatPartKind]) -> Vec<PlannedFragment> {
    let mut fragments: Vec<PlannedFragment> = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        let kind = match part {
            ChatPartKind::Text => ChatFragmentKind::Text,
            ChatPartKind::Image => ChatFragmentKind::Image,
            ChatPartKind::File => ChatFragmentKind::File,
        };
        match fragments.last_mut() {
            Some(last) if kind == ChatFragmentKind::Text && last.kind == kind => {
                last.part_end = index + 1;
            }
            _ => fragments.push(PlannedFragment {
                part_start: index,
                part_end: index + 1,
                kind,
            }),
        }
    }
    fragments
}

#[cfg(test)]
mod tests {
    use super::*;
    use ChatPartKind::{File, Image, Text};

    fn kinds(fragments: &[PlannedFragment]) -> Vec<(usize, usize, ChatFragmentKind)> {
        fragments
            .iter()
            .map(|f| (f.part_start, f.part_end, f.kind))
            .collect()
    }

    #[test]
    fn files_stand_alone_and_text_images_group_by_shape() {
        assert_eq!(kinds(&plan(&[Text])), [(0, 1, ChatFragmentKind::Text)]);
        assert_eq!(kinds(&plan(&[Image])), [(0, 1, ChatFragmentKind::Image)]);
        assert_eq!(
            kinds(&plan(&[Text, Image, File])),
            [
                (0, 2, ChatFragmentKind::Markdown),
                (2, 3, ChatFragmentKind::File)
            ]
        );
        assert_eq!(
            kinds(&plan(&[File, Text, Text, File, Image, Image])),
            [
                (0, 1, ChatFragmentKind::File),
                (1, 3, ChatFragmentKind::Text),
                (3, 4, ChatFragmentKind::File),
                (4, 6, ChatFragmentKind::Markdown),
            ]
        );
    }
}
