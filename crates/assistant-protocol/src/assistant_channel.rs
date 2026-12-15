//! 助理外部渠道连接（v0.35.0）的 Host 级命令与快照。
//!
//! 连接配置与主人绑定由 Runtime 持久化；连接状态和最近断开／恢复时间是 Host 易失状态，
//! 只出现在快照中。应用 Secret 只在连接请求中进入，任何快照、事件和错误都不回传。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    AssistantChannelId, AssistantContactId, AssistantId, ListAssistantContactsResult, SecretValue,
};

/// 外部渠道平台。
///
/// `Device`（v0.37.0）是助理的语音终端：只用于消息标注与去向，不进入连接表，因此不在 `ALL` 中。
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AssistantChannelPlatform {
    #[serde(rename = "dingtalk")]
    DingTalk,
    Feishu,
    Device,
}

impl AssistantChannelPlatform {
    pub const ALL: [Self; 2] = [Self::DingTalk, Self::Feishu];

    /// 与序列化一致的稳定标识，用于持久化、发布目标和日志。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DingTalk => "dingtalk",
            Self::Feishu => "feishu",
            Self::Device => "device",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|platform| platform.as_str() == value)
    }

    /// 消息标注中的平台：可连接的平台加语音终端。
    pub fn parse_any(value: &str) -> Option<Self> {
        Self::parse(value).or((value == Self::Device.as_str()).then_some(Self::Device))
    }

    /// 面向用户的平台名。
    pub fn label(self) -> &'static str {
        match self {
            Self::DingTalk => "钉钉",
            Self::Feishu => "飞书",
            Self::Device => "语音终端",
        }
    }
}

/// Host 维护的连接状态。Host 重启后从 `Connecting` 开始。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AssistantChannelStatus {
    Connecting,
    Connected,
    /// 平台拒绝凭据；Host 停止重连，等待主人断开后重新连接。
    CredentialsInvalid,
    /// 网络或平台暂时不可用；Host 按退避自动重连。
    NetworkError,
    /// 主人已断开（停用）；连接、主人绑定与联系人数据保留，重新连接后恢复。
    Stopped,
}

/// 已绑定的主人账号的展示信息；账号标识本身不出 Host。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantChannelOwner {
    pub display_name: String,
    pub bound_at_ms: i64,
}

/// 接待方式（F02）：决定接待会话能做什么。
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AssistantReceptionMode {
    /// 只能答复与澄清，不能办事。
    ReplyOnly,
    /// 可把联系人的事委托给主人的主控，结果由主控交付回来；经两道关卡。
    #[default]
    Delegate,
    /// 按接待权限自行办理，可管理自己的工作会话；不能委托主控。
    SelfService,
}

/// 一条渠道连接上的接待设置；缺省为关闭接待。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(default)]
pub struct AssistantChannelReception {
    pub enabled: bool,
    pub mode: AssistantReceptionMode,
    /// 关卡一：委托前确认。
    pub confirm_delegation: bool,
    /// 关卡二：交付前确认。
    pub confirm_delivery: bool,
    /// 自行办理时的接待权限；不超过助理本身的能力设置。
    pub permissions: crate::AssistantCapabilities,
}

impl Default for AssistantChannelReception {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: AssistantReceptionMode::Delegate,
            confirm_delegation: true,
            confirm_delivery: true,
            permissions: crate::AssistantCapabilities {
                deny_shell: true,
                deny_file_access: true,
                ..Default::default()
            },
        }
    }
}

/// 一个助理在一个平台上的连接投影。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantChannelSnapshot {
    pub channel_id: AssistantChannelId,
    pub assistant_id: AssistantId,
    pub platform: AssistantChannelPlatform,
    /// 平台应用标识（钉钉 Client ID），可展示，不是凭据。
    pub client_id: String,
    pub status: AssistantChannelStatus,
    pub owner: Option<AssistantChannelOwner>,
    pub last_connected_at_ms: Option<i64>,
    pub last_disconnected_at_ms: Option<i64>,
    pub reception: AssistantChannelReception,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListAssistantChannelsRequest {
    pub assistant_id: AssistantId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListAssistantChannelsResult {
    pub channels: Vec<AssistantChannelSnapshot>,
}

/// 平台应用凭据，按平台区分字段。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "platform", rename_all = "snake_case")]
pub enum AssistantChannelCredentials {
    #[serde(rename = "dingtalk")]
    DingTalk {
        client_id: String,
        #[ts(type = "string")]
        client_secret: SecretValue,
    },
    /// 飞书的 App ID 与 App Secret。
    Feishu {
        client_id: String,
        #[ts(type = "string")]
        client_secret: SecretValue,
    },
}

/// 连接一个平台机器人。Host 先用凭据真实建立一次连接，成功后才保存。
/// 该助理已有同平台的已断开连接时，在原连接上更新凭据并恢复；换用其他钉钉应用后主人需要重新配对。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ConnectAssistantChannelRequest {
    pub assistant_id: AssistantId,
    pub credentials: AssistantChannelCredentials,
}

/// 断开（停用）一个连接：停止收发，连接、主人绑定、联系人与本地 IM 记录都保留。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct DisconnectAssistantChannelRequest {
    pub channel_id: AssistantChannelId,
}

/// 用已保存的凭据重新连接已断开的连接。轮换 Secret 用 `Connect` 提交同一 Client ID。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ReconnectAssistantChannelRequest {
    pub channel_id: AssistantChannelId,
}

/// 替换一条连接的接待设置；已在等待主人确认的事项不受影响。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct UpdateAssistantChannelReceptionRequest {
    pub channel_id: AssistantChannelId,
    pub reception: AssistantChannelReception,
}

/// 替换一个群的接待设置，`enabled` 表示是否启用该群；已在等待主人确认的事项不受影响。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct UpdateAssistantGroupReceptionRequest {
    pub contact_id: AssistantContactId,
    pub reception: AssistantChannelReception,
}

/// 生成主人配对码；配对码只在 Host 内存，有效期内用本人账号私聊机器人发送即完成绑定。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct StartAssistantChannelPairingRequest {
    pub channel_id: AssistantChannelId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct StartAssistantChannelPairingResult {
    /// 6 位数字配对码。只在本次命令结果中出现，不进入事件或日志。
    pub code: String,
    pub expires_at_ms: i64,
}

/// 扫码创建飞书应用并连接到助理；开始与查询使用同一请求。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct AssistantChannelRegistrationRequest {
    pub assistant_id: AssistantId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct StartAssistantChannelRegistrationResult {
    /// 供主人扫码或在浏览器打开的授权链接，不含凭据。
    pub url: String,
    pub expires_at_ms: i64,
    /// 查询结果的间隔。
    pub interval_ms: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "state", content = "payload", rename_all = "snake_case")]
pub enum PollAssistantChannelRegistrationResult {
    Pending { interval_ms: i64 },
    Connected(ListAssistantChannelsResult),
}

/// 解除主人绑定；原账号立即失去主人身份。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ClearAssistantChannelOwnerRequest {
    pub channel_id: AssistantChannelId,
}

/// Desktop 发往 Host 的外部渠道管理命令。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum AssistantChannelCommand {
    List(ListAssistantChannelsRequest),
    Connect(ConnectAssistantChannelRequest),
    Disconnect(DisconnectAssistantChannelRequest),
    Reconnect(ReconnectAssistantChannelRequest),
    UpdateReception(UpdateAssistantChannelReceptionRequest),
    UpdateGroupReception(UpdateAssistantGroupReceptionRequest),
    StartPairing(StartAssistantChannelPairingRequest),
    StartRegistration(AssistantChannelRegistrationRequest),
    PollRegistration(AssistantChannelRegistrationRequest),
    ClearOwner(ClearAssistantChannelOwnerRequest),
}

/// 与 [`AssistantChannelCommand`] 一一对应的结果；写操作返回该助理的最新列表。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum AssistantChannelCommandResult {
    List(ListAssistantChannelsResult),
    Connect(ListAssistantChannelsResult),
    Disconnect(ListAssistantChannelsResult),
    Reconnect(ListAssistantChannelsResult),
    UpdateReception(ListAssistantChannelsResult),
    /// 返回该助理的最新联系人与群列表。
    UpdateGroupReception(ListAssistantContactsResult),
    StartPairing(StartAssistantChannelPairingResult),
    StartRegistration(StartAssistantChannelRegistrationResult),
    PollRegistration(PollAssistantChannelRegistrationResult),
    ClearOwner(ListAssistantChannelsResult),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_command_uses_stable_tags_and_redacts_secret_in_debug() {
        let command = AssistantChannelCommand::Connect(ConnectAssistantChannelRequest {
            assistant_id: AssistantId::new("assistant-1").expect("assistant id"),
            credentials: AssistantChannelCredentials::DingTalk {
                client_id: "ding-app".to_owned(),
                client_secret: SecretValue::new("s3cret".to_owned()),
            },
        });
        let value = serde_json::to_value(&command).expect("serialize");
        assert_eq!(value["type"], "connect");
        assert_eq!(value["payload"]["credentials"]["platform"], "dingtalk");
        assert_eq!(value["payload"]["credentials"]["client_secret"], "s3cret");
        assert!(!format!("{command:?}").contains("s3cret"));
        let decoded: AssistantChannelCommand = serde_json::from_value(value).expect("deserialize");
        assert_eq!(decoded, command);
    }

    #[test]
    fn snapshot_serializes_platform_and_status_in_snake_case() {
        let snapshot = AssistantChannelSnapshot {
            channel_id: AssistantChannelId::new("channel-1").expect("channel id"),
            assistant_id: AssistantId::new("assistant-1").expect("assistant id"),
            platform: AssistantChannelPlatform::DingTalk,
            client_id: "ding-app".to_owned(),
            status: AssistantChannelStatus::CredentialsInvalid,
            owner: None,
            last_connected_at_ms: None,
            last_disconnected_at_ms: Some(1),
            reception: AssistantChannelReception::default(),
        };
        let value = serde_json::to_value(&snapshot).expect("serialize");
        assert_eq!(value["platform"], "dingtalk");
        assert_eq!(value["status"], "credentials_invalid");
        // 接待缺省关闭、转交主控、两道关卡开启、接待权限全部禁止。
        assert_eq!(value["reception"]["enabled"], false);
        assert_eq!(value["reception"]["mode"], "delegate");
        assert_eq!(value["reception"]["permissions"]["deny_shell"], true);
        let partial: AssistantChannelReception =
            serde_json::from_value(serde_json::json!({"enabled": true})).expect("partial");
        assert!(partial.enabled && partial.confirm_delegation && partial.confirm_delivery);
    }
}
