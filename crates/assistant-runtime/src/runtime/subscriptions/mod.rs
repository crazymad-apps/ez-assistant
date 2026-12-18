//! 本机事件订阅（v0.37.2 F03）：定义管理、令牌与事件接收；合并与送达见 [`delivery`]。
//!
//! 定义变更、接收和送达由同一把订阅锁串行，锁顺序为
//! `operation_gate` 读锁 → 订阅锁 → 会话 `mutation`。

mod delivery;
pub(super) mod tool;

pub(super) use delivery::{SubscriptionBatchContent, batch_summary};

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};

use assistant_protocol::{
    AssistantContactId, AssistantId, CreateSubscriptionRequest, ListSubscriptionsRequest,
    ListSubscriptionsResult, RuntimeEvent, SecretValue, SetSubscriptionEnabledRequest,
    SubscriptionConfiguration, SubscriptionCredentials, SubscriptionId, SubscriptionSnapshot,
    SubscriptionStatus, SubscriptionTarget, UpdateSubscriptionRequest,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest as _, Sha256};
use tokio::sync::Notify;

use super::{AssistantRuntime, assistant::lookup_assistant, now_ms};
use crate::{
    AssistantLookup, NewSubscriptionEvent, RuntimeError, RuntimeResult, StoredSubscription,
    SubscriptionChange, SubscriptionEvent, SubscriptionEventAdmission, SubscriptionQuery,
    SubscriptionState,
};

/// 每个助理主控的订阅上限，暂停的也计入。
const MAX_CONTROLLER_SUBSCRIPTIONS: usize = 20;
/// 每位联系人（群）的订阅上限，暂停的也计入。
pub(super) const MAX_CONTACT_SUBSCRIPTIONS: usize = 5;
const MAX_NAME_CHARS: usize = 80;
const MAX_INSTRUCTION_BYTES: usize = 2 * 1024;
/// 最短送达间隔的允许范围（分钟），最长一天。
const INTERVAL_MINUTES: std::ops::RangeInclusive<u32> = 1..=24 * 60;

const MAX_EVENT_TEXT_BYTES: usize = 8 * 1024;
const MAX_EVENT_TITLE_CHARS: usize = 200;
const MAX_EVENT_URL_BYTES: usize = 2 * 1024;
const MAX_EVENT_ID_CHARS: usize = 128;

const TOKEN_PREFIX: &str = "ezs_";

/// 推送方提交的一个事件，发生时间已解析。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubscriptionPush {
    pub title: Option<String>,
    pub text: String,
    pub url: Option<String>,
    /// 缺省为收到的时间。
    pub occurred_at_ms: Option<i64>,
    pub event_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubscriptionPushOutcome {
    /// 事件已可靠保存。
    Accepted,
    Duplicate,
    /// 订阅不存在、已删除或令牌不符，不区分原因。
    Unauthorized,
    /// 已暂停，或联系人的接待当前不可用。
    Unavailable,
    /// 待送达事件已满。
    Full,
}

/// 订阅的进程内协调状态；定义与事件以 Store 为准。
#[derive(Default)]
pub(super) struct Subscriptions {
    gate: tokio::sync::Mutex<()>,
    wake: Arc<Notify>,
    started: AtomicBool,
    /// 有启用中的订阅时用户服务不因空闲回收。
    enabled: AtomicBool,
    /// 推送地址前缀，由 Host 按监听地址与用户域给出。
    endpoint: OnceLock<String>,
}

impl Subscriptions {
    pub(super) fn has_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    /// 接待设置或渠道状态变化后重新判断送达目标。
    pub(super) fn wake(&self) {
        self.wake.notify_one();
    }
}

impl AssistantRuntime {
    /// Host 在开放入口前设置推送地址前缀，完整地址为 `<前缀>/<订阅 ID>/events`。
    pub fn set_subscription_endpoint(&self, prefix: String) {
        let _ = self.subscriptions.endpoint.set(prefix);
    }

    pub async fn list_subscriptions(
        &self,
        request: ListSubscriptionsRequest,
    ) -> RuntimeResult<ListSubscriptionsResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let states = self
            .read_subscriptions(SubscriptionQuery::Owner {
                assistant_id: request.assistant_id,
                contact_id: request.contact_id,
            })
            .await?;
        let mut subscriptions = Vec::with_capacity(states.len());
        for state in states {
            subscriptions.push(self.subscription_snapshot(state).await?);
        }
        Ok(ListSubscriptionsResult { subscriptions })
    }

    /// 新建后立即启用；令牌只在返回值中出现这一次。
    pub async fn create_subscription(
        &self,
        request: CreateSubscriptionRequest,
    ) -> RuntimeResult<SubscriptionCredentials> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let configuration = validate_configuration(request.configuration)?;
        self.ensure_subscription_target(&request.assistant_id, request.contact_id.as_ref())
            .await?;
        let _gate = self.subscriptions.gate.lock().await;
        let (limit, reached) = if request.contact_id.is_some() {
            (MAX_CONTACT_SUBSCRIPTIONS, contact_limit_reached())
        } else {
            (
                MAX_CONTROLLER_SUBSCRIPTIONS,
                RuntimeError::InvalidRequest {
                    reason: "这个助理的订阅已达 20 个，请先删除不用的订阅",
                },
            )
        };
        let existing = self
            .read_subscriptions(SubscriptionQuery::Owner {
                assistant_id: request.assistant_id.clone(),
                contact_id: request.contact_id.clone(),
            })
            .await?;
        if existing.len() >= limit {
            return Err(reached);
        }
        let (token, token_digest) = issue_token()?;
        let subscription = StoredSubscription {
            subscription_id: new_subscription_id()?,
            assistant_id: request.assistant_id,
            contact_id: request.contact_id,
            name: configuration.name,
            instructions: configuration.instructions,
            interval_minutes: configuration.interval_minutes,
            enabled: true,
            token_digest,
            last_event_at_ms: None,
            last_delivered_at_ms: None,
            last_input_id: None,
            created_at_ms: now_ms()?,
        };
        let id = subscription.subscription_id.clone();
        if !self
            .write_subscription(SubscriptionChange::Create(Box::new(subscription)))
            .await?
        {
            return Err(RuntimeError::AssistantNotFound);
        }
        self.subscription_credentials(&id, token).await
    }

    pub async fn update_subscription(
        &self,
        request: UpdateSubscriptionRequest,
    ) -> RuntimeResult<SubscriptionSnapshot> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let configuration = validate_configuration(request.configuration)?;
        let _gate = self.subscriptions.gate.lock().await;
        self.change_subscription(
            &request.subscription_id,
            SubscriptionChange::Configure {
                subscription_id: request.subscription_id.clone(),
                name: configuration.name,
                instructions: configuration.instructions,
                interval_minutes: configuration.interval_minutes,
            },
        )
        .await
    }

    /// 暂停会丢弃未送达的事件，恢复后不补送。
    pub async fn set_subscription_enabled(
        &self,
        request: SetSubscriptionEnabledRequest,
    ) -> RuntimeResult<SubscriptionSnapshot> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let _gate = self.subscriptions.gate.lock().await;
        let snapshot = self
            .change_subscription(
                &request.subscription_id,
                SubscriptionChange::SetEnabled {
                    subscription_id: request.subscription_id.clone(),
                    enabled: request.enabled,
                },
            )
            .await?;
        if !request.enabled {
            self.withdraw_held_events(&request.subscription_id, &snapshot.assistant_id)?;
        }
        Ok(snapshot)
    }

    /// 签发新令牌；旧令牌自提交起失效。
    pub async fn reset_subscription_token(
        &self,
        request: SubscriptionTarget,
    ) -> RuntimeResult<SubscriptionCredentials> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let _gate = self.subscriptions.gate.lock().await;
        let (token, token_digest) = issue_token()?;
        let subscription = self
            .change_subscription(
                &request.subscription_id,
                SubscriptionChange::ReplaceToken {
                    subscription_id: request.subscription_id.clone(),
                    token_digest,
                },
            )
            .await?;
        Ok(SubscriptionCredentials {
            subscription,
            token: SecretValue::new(token),
        })
    }

    pub async fn delete_subscription(
        &self,
        request: SubscriptionTarget,
    ) -> RuntimeResult<SubscriptionTarget> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let _gate = self.subscriptions.gate.lock().await;
        let state = self.read_subscription(&request.subscription_id).await?;
        self.write_subscription(SubscriptionChange::Delete {
            subscription_id: request.subscription_id.clone(),
        })
        .await?;
        self.withdraw_held_events(&request.subscription_id, &state.subscription.assistant_id)?;
        self.publish(RuntimeEvent::SubscriptionsChanged {
            assistant_id: state.subscription.assistant_id,
        });
        Ok(request)
    }

    /// 只核对令牌，供推送接口在读取正文前拒绝无效请求；接收时会再次核对。
    pub async fn authorize_subscription_push(
        &self,
        id: &SubscriptionId,
        token: &str,
    ) -> RuntimeResult<bool> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        Ok(self.authorized_subscription(id, token).await?.is_some())
    }

    /// 接收一个事件。返回“已接收”时事件已经落库，送达由后台循环完成。
    ///
    /// # Errors
    /// 字段不合规时返回 `InvalidRequest`；Store 不可用或 Runtime 正在关闭时返回对应错误。
    pub async fn accept_subscription_event(
        &self,
        id: &SubscriptionId,
        token: &str,
        push: SubscriptionPush,
    ) -> RuntimeResult<SubscriptionPushOutcome> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let received_at_ms = now_ms()?;
        let event_id = push.event_id.clone();
        let event = validate_push(push, received_at_ms)?;
        let _gate = self.subscriptions.gate.lock().await;
        let Some(state) = self.authorized_subscription(id, token).await? else {
            return Ok(SubscriptionPushOutcome::Unauthorized);
        };
        if self.subscription_status(&state.subscription).await? != SubscriptionStatus::Enabled {
            return Ok(SubscriptionPushOutcome::Unavailable);
        }
        let admission = self
            .store
            .accept_subscription_event(NewSubscriptionEvent {
                subscription_id: id.clone(),
                event_id,
                event,
                received_at_ms,
            })
            .await
            .map_err(|e| RuntimeError::from_store("accept subscription event", e))?;
        Ok(match admission {
            SubscriptionEventAdmission::Accepted => {
                self.subscriptions.wake();
                self.publish(RuntimeEvent::SubscriptionsChanged {
                    assistant_id: state.subscription.assistant_id,
                });
                SubscriptionPushOutcome::Accepted
            }
            SubscriptionEventAdmission::Duplicate => SubscriptionPushOutcome::Duplicate,
            SubscriptionEventAdmission::Full => SubscriptionPushOutcome::Full,
            SubscriptionEventAdmission::Unavailable => SubscriptionPushOutcome::Unavailable,
        })
    }

    /// 重新读取是否还有启用中的订阅，变化时通知宿主重新判断空闲回收。
    pub(super) async fn refresh_enabled_subscriptions(&self) -> RuntimeResult<()> {
        let enabled = self
            .read_subscriptions(SubscriptionQuery::All)
            .await?
            .iter()
            .any(|state| state.subscription.enabled);
        if self.subscriptions.enabled.swap(enabled, Ordering::AcqRel) != enabled {
            self.tasks.notify_work_changed();
        }
        Ok(())
    }

    /// 重启提醒中关于订阅的部分；没有启用中的订阅，或联系人接待不可用时为空。
    pub(super) async fn restart_subscription_note(
        &self,
        assistant_id: &AssistantId,
        contact_id: Option<&AssistantContactId>,
    ) -> RuntimeResult<Option<String>> {
        let mut listed = Vec::new();
        for state in self
            .read_subscriptions(SubscriptionQuery::Owner {
                assistant_id: assistant_id.clone(),
                contact_id: contact_id.cloned(),
            })
            .await?
        {
            if self.subscription_status(&state.subscription).await? == SubscriptionStatus::Enabled {
                listed.push(serde_json::json!({
                    "subscription_id": state.subscription.subscription_id,
                    "name": state.subscription.name,
                    "last_event_at": state.subscription.last_event_at_ms.and_then(local_time),
                }));
            }
        }
        Ok((!listed.is_empty()).then(|| {
            format!(
                "You also have enabled subscriptions. Monitor scripts that work sessions kept running in the background stopped with the Host: for each subscription below whose script ran in one of your work sessions, ask that work session to check it and start it again if it is not running. Scripts the owner runs on their own are not affected.\n{}",
                serde_json::json!({ "subscriptions": listed })
            )
        }))
    }

    /// 撤下等待确认的事件并刷新待确认列表。调用方已持订阅锁。
    fn withdraw_held_events(
        &self,
        id: &SubscriptionId,
        assistant_id: &AssistantId,
    ) -> RuntimeResult<()> {
        if self
            .contact_confirmations
            .withdraw_subscription_events(id)?
        {
            self.publish(RuntimeEvent::AssistantConfirmationsChanged {
                assistant_id: assistant_id.clone(),
            });
        }
        Ok(())
    }

    /// 删除中的助理其订阅一律视为不存在。
    async fn authorized_subscription(
        &self,
        id: &SubscriptionId,
        token: &str,
    ) -> RuntimeResult<Option<SubscriptionState>> {
        let digest = token_digest(token);
        let Some(state) = self
            .read_subscriptions(SubscriptionQuery::Id(id.clone()))
            .await?
            .into_iter()
            .next()
            .filter(|state| state.subscription.token_digest == digest)
        else {
            return Ok(None);
        };
        let active = match lookup_assistant(
            self.store.as_ref(),
            AssistantLookup::Id(state.subscription.assistant_id.clone()),
        )
        .await
        {
            Ok(row) => row.is_some(),
            Err(RuntimeError::AssistantDeleting) => false,
            Err(error) => return Err(error),
        };
        Ok(active.then_some(state))
    }

    async fn ensure_subscription_target(
        &self,
        assistant_id: &AssistantId,
        contact_id: Option<&AssistantContactId>,
    ) -> RuntimeResult<()> {
        lookup_assistant(
            self.store.as_ref(),
            AssistantLookup::Id(assistant_id.clone()),
        )
        .await?
        .ok_or(RuntimeError::AssistantNotFound)?;
        let Some(contact_id) = contact_id else {
            return Ok(());
        };
        let known = self
            .store
            .assistant_contacts(assistant_id.clone())
            .await
            .map_err(|e| RuntimeError::from_store("read subscription contact", e))?
            .iter()
            .any(|contact| &contact.contact_id == contact_id);
        if known {
            Ok(())
        } else {
            Err(RuntimeError::InvalidRequest {
                reason: "联系人不存在",
            })
        }
    }

    /// 调用方已持订阅锁。
    async fn change_subscription(
        &self,
        id: &SubscriptionId,
        change: SubscriptionChange,
    ) -> RuntimeResult<SubscriptionSnapshot> {
        if !self.write_subscription(change).await? {
            return Err(missing_subscription());
        }
        let state = self.read_subscription(id).await?;
        self.publish(RuntimeEvent::SubscriptionsChanged {
            assistant_id: state.subscription.assistant_id.clone(),
        });
        self.subscription_snapshot(state).await
    }

    async fn subscription_credentials(
        &self,
        id: &SubscriptionId,
        token: String,
    ) -> RuntimeResult<SubscriptionCredentials> {
        let state = self.read_subscription(id).await?;
        self.publish(RuntimeEvent::SubscriptionsChanged {
            assistant_id: state.subscription.assistant_id.clone(),
        });
        Ok(SubscriptionCredentials {
            subscription: self.subscription_snapshot(state).await?,
            token: SecretValue::new(token),
        })
    }

    async fn write_subscription(&self, change: SubscriptionChange) -> RuntimeResult<bool> {
        let saved = self
            .store
            .save_subscription(change)
            .await
            .map_err(|e| RuntimeError::from_store("save subscription", e))?;
        self.refresh_enabled_subscriptions().await?;
        self.subscriptions.wake();
        Ok(saved)
    }

    async fn read_subscription(&self, id: &SubscriptionId) -> RuntimeResult<SubscriptionState> {
        self.read_subscriptions(SubscriptionQuery::Id(id.clone()))
            .await?
            .into_iter()
            .next()
            .ok_or_else(missing_subscription)
    }

    async fn read_subscriptions(
        &self,
        query: SubscriptionQuery,
    ) -> RuntimeResult<Vec<SubscriptionState>> {
        self.store
            .subscriptions(query)
            .await
            .map_err(|e| RuntimeError::from_store("read subscriptions", e))
    }

    async fn subscription_status(
        &self,
        subscription: &StoredSubscription,
    ) -> RuntimeResult<SubscriptionStatus> {
        if !subscription.enabled {
            return Ok(SubscriptionStatus::Paused);
        }
        let Some(contact_id) = &subscription.contact_id else {
            return Ok(SubscriptionStatus::Enabled);
        };
        let mode = self
            .contact_schedule_mode(&subscription.assistant_id, contact_id)
            .await?;
        Ok(if mode.is_some() {
            SubscriptionStatus::Enabled
        } else {
            SubscriptionStatus::ReceptionUnavailable
        })
    }

    async fn subscription_snapshot(
        &self,
        state: SubscriptionState,
    ) -> RuntimeResult<SubscriptionSnapshot> {
        let status = self.subscription_status(&state.subscription).await?;
        let subscription = state.subscription;
        let prefix = self
            .subscriptions
            .endpoint
            .get()
            .map(String::as_str)
            .unwrap_or_default();
        Ok(SubscriptionSnapshot {
            endpoint: format!("{prefix}/{}/events", subscription.subscription_id),
            subscription_id: subscription.subscription_id,
            assistant_id: subscription.assistant_id,
            contact_id: subscription.contact_id,
            configuration: SubscriptionConfiguration {
                name: subscription.name,
                instructions: subscription.instructions,
                interval_minutes: subscription.interval_minutes,
            },
            status,
            pending_count: state.pending_count,
            last_event_at_ms: subscription.last_event_at_ms,
            created_at_ms: subscription.created_at_ms,
        })
    }
}

pub(super) fn contact_limit_reached() -> RuntimeError {
    RuntimeError::InvalidRequest {
        reason: "这位联系人的订阅已达 5 个，请先删除不用的订阅",
    }
}

pub(super) fn valid_instructions(text: &str) -> bool {
    text.trim().len() <= MAX_INSTRUCTION_BYTES
}

/// 给助理看的本地时间。
pub(super) fn local_time(at_ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(at_ms).map(|time| {
        time.with_timezone(&chrono::Local)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
    })
}

fn missing_subscription() -> RuntimeError {
    RuntimeError::InvalidRequest {
        reason: "订阅不存在或已删除",
    }
}

pub(super) fn validate_configuration(
    mut configuration: SubscriptionConfiguration,
) -> RuntimeResult<SubscriptionConfiguration> {
    configuration.name = configuration.name.trim().to_owned();
    configuration.instructions = configuration
        .instructions
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    let name_chars = configuration.name.chars().count();
    let reason = if name_chars == 0 || name_chars > MAX_NAME_CHARS {
        "订阅名称需要 1 到 80 个字"
    } else if configuration
        .instructions
        .as_ref()
        .is_some_and(|text| !valid_instructions(text))
    {
        "处理说明不能超过 2 KB"
    } else if !INTERVAL_MINUTES.contains(&configuration.interval_minutes) {
        "最短送达间隔需在 1 到 1440 分钟之间"
    } else {
        return Ok(configuration);
    };
    Err(RuntimeError::InvalidRequest { reason })
}

fn validate_push(push: SubscriptionPush, received_at_ms: i64) -> RuntimeResult<SubscriptionEvent> {
    let reason = if push.text.trim().is_empty() || push.text.len() > MAX_EVENT_TEXT_BYTES {
        "text 不能为空，最多 8 KB"
    } else if push
        .title
        .as_ref()
        .is_some_and(|title| title.chars().count() > MAX_EVENT_TITLE_CHARS)
    {
        "title 最多 200 字"
    } else if push
        .url
        .as_ref()
        .is_some_and(|url| url.len() > MAX_EVENT_URL_BYTES)
    {
        "url 最多 2 KB"
    } else if push
        .event_id
        .as_ref()
        .is_some_and(|id| id.trim().is_empty() || id.chars().count() > MAX_EVENT_ID_CHARS)
    {
        "event_id 不能为空，最多 128 个字符"
    } else {
        return Ok(SubscriptionEvent {
            title: push.title.filter(|title| !title.trim().is_empty()),
            text: push.text,
            url: push.url.filter(|url| !url.trim().is_empty()),
            occurred_at_ms: push.occurred_at_ms.unwrap_or(received_at_ms),
        });
    };
    Err(RuntimeError::InvalidRequest { reason })
}

/// 返回明文令牌与只供保存的摘要。
fn issue_token() -> RuntimeResult<(String, String)> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| RuntimeError::InternalStateUnavailable {
        component: "subscription token random source",
    })?;
    let token = format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes));
    let digest = token_digest(&token);
    Ok((token, digest))
}

fn token_digest(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

fn new_subscription_id() -> RuntimeResult<SubscriptionId> {
    crate::id::generate("sub")
        .ok()
        .and_then(|id| SubscriptionId::new(id).ok())
        .ok_or(RuntimeError::InternalStateUnavailable {
            component: "subscription id",
        })
}
