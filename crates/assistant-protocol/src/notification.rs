//! Agent / 插件主动通知协议类型（推送、更新与撤回顶栏通知中心条目）。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{AssistantId, SessionId};

/// 主动通知动作：推送/更新通知，或按 `tag` 撤回已发出的通知。
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AgentNotificationAction {
    #[default]
    Notify,
    Dismiss,
}

/// 通知打扰级别：
/// - `quiet`：仅静默写入通知列表，不唤醒 Moki 奔跑也不弹系统通知；
/// - `normal`：点亮顶栏 Ghost 图标并触发 Moki 奔跑提醒（遵循助理免打扰设置）；
/// - `important`：重要提醒，点亮图标、触发 Moki 奔跑并同步发出系统通知。
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AgentNotificationLevel {
    Quiet,
    #[default]
    Normal,
    Important,
}

/// 通知归属模式，决定点击通知后的跳转目标。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(rename_all = "snake_case")]
pub enum AgentNotificationMode {
    Collaboration,
    Assistant,
}

/// 通过命令或受控插件桥主动发布/撤回一条 Agent 通知的请求。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
#[serde(deny_unknown_fields)]
pub struct PublishAgentNotificationRequest {
    #[serde(default)]
    pub action: AgentNotificationAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mode: Option<AgentNotificationMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_id: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub assistant_id: Option<AssistantId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    #[serde(default)]
    pub level: AgentNotificationLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tag: Option<String>,
}

/// 主动通知命令或插件桥调用的返回结果。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct PublishAgentNotificationResult {
    pub status: String,
    pub dedup_key: String,
}
