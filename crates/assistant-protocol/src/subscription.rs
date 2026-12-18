//! 本机事件订阅的管理契约（v0.37.2 F03）。推送接口本身不经过应用命令。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{AssistantContactId, AssistantId, SecretValue, SubscriptionId};

/// 主人或助理可修改的订阅内容。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SubscriptionConfiguration {
    pub name: String,
    /// 送达时附带的处理说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub instructions: Option<String>,
    /// 两条消息之间的最短间隔，1 到 1440 分钟。
    pub interval_minutes: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "assistant-protocol.ts")]
pub enum SubscriptionStatus {
    Enabled,
    Paused,
    /// 已启用，但联系人的接待当前不可用，推送会被拒绝。
    ReceptionUnavailable,
}

/// 一个订阅。目标是助理主控，或 `contact_id` 指定的联系人（群）的分身。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SubscriptionSnapshot {
    pub subscription_id: SubscriptionId,
    pub assistant_id: AssistantId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub contact_id: Option<AssistantContactId>,
    #[serde(flatten)]
    pub configuration: SubscriptionConfiguration,
    pub status: SubscriptionStatus,
    /// 推送地址，不含令牌。
    pub endpoint: String,
    /// 已接收、尚未送达的事件数。
    pub pending_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_event_at_ms: Option<i64>,
    pub created_at_ms: i64,
}

/// 新建或重置令牌的结果。令牌只在这里出现一次，Host 只保存摘要。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SubscriptionCredentials {
    pub subscription: SubscriptionSnapshot,
    #[ts(type = "string")]
    pub token: SecretValue,
}

/// 列出目标为助理主控的订阅；给出 `contact_id` 时只列该联系人的订阅。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListSubscriptionsRequest {
    pub assistant_id: AssistantId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub contact_id: Option<AssistantContactId>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct ListSubscriptionsResult {
    pub subscriptions: Vec<SubscriptionSnapshot>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct CreateSubscriptionRequest {
    pub assistant_id: AssistantId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub contact_id: Option<AssistantContactId>,
    #[serde(flatten)]
    pub configuration: SubscriptionConfiguration,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct UpdateSubscriptionRequest {
    pub subscription_id: SubscriptionId,
    #[serde(flatten)]
    pub configuration: SubscriptionConfiguration,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SetSubscriptionEnabledRequest {
    pub subscription_id: SubscriptionId,
    pub enabled: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[ts(export_to = "assistant-protocol.ts")]
pub struct SubscriptionTarget {
    pub subscription_id: SubscriptionId,
}
