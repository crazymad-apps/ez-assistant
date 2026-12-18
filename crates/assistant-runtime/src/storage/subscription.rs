//! 本机事件订阅的存储 DTO（v0.37.2 F03）。
//!
//! 可见范围、数量上限和送达时机由 Runtime 判断；Store 负责去重、待送达上限，
//! 以及“写入消息”与“标记已送达”的同一事务。

use assistant_protocol::{AssistantContactId, AssistantId, InputId, SubscriptionId};
use serde::{Deserialize, Serialize};

use super::NewStoredInput;

/// 单个订阅攒着的待送达事件上限。
pub const MAX_PENDING_SUBSCRIPTION_EVENTS: usize = 100;
/// 已送达事件的 ID 保留时长，期间重复推送不再处理。
pub const SUBSCRIPTION_EVENT_ID_RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// 订阅定义与送达进度。`contact_id` 为空表示目标是助理主控。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredSubscription {
    pub subscription_id: SubscriptionId,
    pub assistant_id: AssistantId,
    pub contact_id: Option<AssistantContactId>,
    pub name: String,
    pub instructions: Option<String>,
    pub interval_minutes: u32,
    pub enabled: bool,
    /// 令牌的 SHA-256 十六进制摘要；明文不落库。
    pub token_digest: String,
    pub last_event_at_ms: Option<i64>,
    pub last_delivered_at_ms: Option<i64>,
    pub last_input_id: Option<InputId>,
    pub created_at_ms: i64,
}

/// 订阅与其当前待送达情况。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubscriptionState {
    pub subscription: StoredSubscription,
    pub pending_count: u32,
    pub oldest_pending_at_ms: Option<i64>,
    /// 上一条消息仍在排队，或其 Run 尚未结束。
    pub last_input_active: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SubscriptionQuery {
    /// 本用户的全部订阅。
    All,
    Id(SubscriptionId),
    /// 某助理主控（`contact_id` 为空）或某位联系人名下的订阅，按创建时间排列。
    Owner {
        assistant_id: AssistantId,
        contact_id: Option<AssistantContactId>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SubscriptionChange {
    Create(Box<StoredSubscription>),
    Configure {
        subscription_id: SubscriptionId,
        name: String,
        instructions: Option<String>,
        interval_minutes: u32,
    },
    /// 停用时一并丢弃未送达的事件。
    SetEnabled {
        subscription_id: SubscriptionId,
        enabled: bool,
    },
    ReplaceToken {
        subscription_id: SubscriptionId,
        token_digest: String,
    },
    /// 丢弃未送达的事件，连同其事件 ID，之后可用同一 ID 重新推送；`rows` 为空表示全部。
    DiscardPending {
        subscription_id: SubscriptionId,
        rows: Option<Vec<i64>>,
    },
    Delete {
        subscription_id: SubscriptionId,
    },
}

/// 推送内容。正文是外部资料，只随消息交给模型。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SubscriptionEvent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub occurred_at_ms: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewSubscriptionEvent {
    pub subscription_id: SubscriptionId,
    pub event_id: Option<String>,
    pub event: SubscriptionEvent,
    pub received_at_ms: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubscriptionEventAdmission {
    Accepted,
    Duplicate,
    /// 待送达事件已满。
    Full,
    /// 订阅不存在或已停用。
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingSubscriptionEvent {
    /// 收到的先后，也是送达提交时的行标识。
    pub row: i64,
    pub event: SubscriptionEvent,
}

/// 一条合并消息及其包含的事件。
#[derive(Clone, Debug)]
pub struct SubscriptionBatch {
    pub subscription_id: SubscriptionId,
    pub rows: Vec<i64>,
    pub input: Box<NewStoredInput>,
    pub delivered_at_ms: i64,
}
