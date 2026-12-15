//! 助理外部渠道连接的权威持久事实（v0.35.0）。
//!
//! Runtime 只持有连接配置与主人绑定；平台长连接、令牌、在线状态和配对码属于 Host 易失资源，
//! 不进入本模块。连接表的唯一约束由 Store 执行：一个助理每个平台至多一条连接，同一平台应用
//! 在一个用户域内只能连接一个助理。

use assistant_protocol::{
    AssistantChannelId, AssistantChannelPlatform, AssistantChannelReception, AssistantId,
    SecretValue,
};

/// Store 中一条渠道连接。`app_secret` 只在 Host 建立平台连接时读取，不进入任何协议投影。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredAssistantChannel {
    pub channel_id: AssistantChannelId,
    pub assistant_id: AssistantId,
    pub platform: AssistantChannelPlatform,
    /// 平台应用标识，钉钉为 Client ID（M0 实测与 robotCode 相同）。
    pub app_id: String,
    pub app_secret: SecretValue,
    pub owner: Option<ChannelOwnerBinding>,
    /// 主人断开后的停用时间；停用的连接不收发，联系人与接待数据保留，重新连接后恢复。
    pub stopped_at_ms: Option<i64>,
    /// 接待设置；缺省为关闭接待。
    pub reception: AssistantChannelReception,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl StoredAssistantChannel {
    /// 连接在用且已配对主人，主人私聊才能发往该平台。
    pub fn reaches_owner(&self) -> bool {
        self.stopped_at_ms.is_none() && self.owner.is_some()
    }
}

/// 停用或恢复连接的写入意图；恢复时可顺带更新应用凭据，换用其他钉钉应用时清除主人绑定。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChannelActivation {
    pub channel_id: AssistantChannelId,
    pub stopped_at_ms: Option<i64>,
    /// 应用标识与密钥。
    pub credentials: Option<(String, SecretValue)>,
    pub updated_at_ms: i64,
}

/// 主人在平台上的账号绑定。`account` 是平台可信用户标识（钉钉 `senderStaffId`）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChannelOwnerBinding {
    pub account: String,
    pub display_name: String,
    pub bound_at_ms: i64,
}

/// 新建连接的写入意图；只有 Host 已用该凭据真实连通平台后才构造。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewAssistantChannel {
    pub channel_id: AssistantChannelId,
    pub assistant_id: AssistantId,
    pub platform: AssistantChannelPlatform,
    pub app_id: String,
    pub app_secret: SecretValue,
    pub created_at_ms: i64,
}

/// 助理在某个渠道连接上接待的一位联系人或一个群。`account` 是平台可信的用户或群标识，
/// 不出 Host 与 Runtime。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredAssistantContact {
    pub contact_id: assistant_protocol::AssistantContactId,
    pub channel_id: AssistantChannelId,
    pub assistant_id: AssistantId,
    pub account: String,
    pub display_name: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// 该联系人私聊的最近一条消息时间。
    pub last_message_at_ms: Option<i64>,
    /// 该联系人的接待会话（`role='controller' AND contact_id=?`）；尚未建立时为空。
    pub reception_session_id: Option<assistant_protocol::SessionId>,
    /// 有值表示这是一个群，内容是该群自己的接待设置。
    pub group_reception: Option<AssistantChannelReception>,
}

impl StoredAssistantContact {
    /// 生效的接待设置：群用自己的，个人联系人用渠道的。
    pub fn reception<'a>(
        &'a self,
        channel: &'a StoredAssistantChannel,
    ) -> &'a AssistantChannelReception {
        self.group_reception.as_ref().unwrap_or(&channel.reception)
    }
}

/// 联系人首次来信时登记；同一连接同一账号已存在时只更新展示名并返回原记录。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewAssistantContact {
    pub contact_id: assistant_protocol::AssistantContactId,
    pub channel_id: AssistantChannelId,
    pub account: String,
    pub display_name: String,
    pub at_ms: i64,
    /// 登记群时的初始接待设置；已存在的群保留原设置。
    pub group_reception: Option<AssistantChannelReception>,
}

/// Store 拒绝新建连接的唯一约束冲突。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChannelInsertConflict {
    /// 该助理已连接同一平台。
    PlatformAlreadyConnected,
    /// 该平台应用已连接本用户域的其他助理。
    AppInUse,
}

impl ChannelInsertConflict {
    /// Store 层以稳定消息区分两种冲突，Runtime 据此映射为可展示的错误。
    pub const PLATFORM_MESSAGE: &'static str = "assistant already has a channel for this platform";
    pub const APP_MESSAGE: &'static str = "platform app is connected to another assistant";

    pub fn from_store_message(message: &str) -> Option<Self> {
        match message {
            Self::PLATFORM_MESSAGE => Some(Self::PlatformAlreadyConnected),
            Self::APP_MESSAGE => Some(Self::AppInUse),
            _ => None,
        }
    }
}

/// Host 已验证来源（连接、平台消息 ID、发送者账号）并下载完附件后提交的一条来信。
///
/// `parts` 中的图片与文件已登记为本助理的 IM 文件；身份是否为主人由 Runtime 判定。
#[derive(Clone, Debug)]
pub struct ChannelInbound {
    pub channel_id: AssistantChannelId,
    pub sender_account: String,
    /// 平台给出的发送者昵称，只用于联系人展示名，不参与身份判定。
    pub sender_name: String,
    /// 群来信所属的平台群标识；单聊为空。
    pub group_account: Option<String>,
    pub remote_message_id: String,
    pub parts: Vec<assistant_protocol::AssistantChatInputPart>,
    pub quote: Option<ChannelQuote>,
}

/// 一个已登记的群。停用的群不保存来信。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChannelGroup {
    pub assistant_id: AssistantId,
    pub contact_id: assistant_protocol::AssistantContactId,
    pub display_name: String,
    /// 连接在用且主人没有停用该群。
    pub enabled: bool,
}

/// 平台提供的被引用消息：平台消息 ID 与平台给出的原文。
#[derive(Clone, Debug)]
pub struct ChannelQuote {
    pub remote_message_id: String,
    pub text: String,
}

/// 外部来信的接纳结果。不接纳的来信不落盘，由 Host 只记诊断日志。
#[derive(Clone, Debug)]
pub enum ChannelAcceptance {
    Accepted(Box<assistant_protocol::AssistantChatMessage>),
    /// 非主人，且该连接未开启接待（或已断开）；群来信则是该群未启用。
    NotOwner,
}

/// Host 下载附件前的预判：主人、可接待的联系人，或不接纳。Runtime 接纳时会再次判定。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChannelSenderClass {
    Owner(AssistantId),
    Contact(AssistantId),
    Ignored,
}
