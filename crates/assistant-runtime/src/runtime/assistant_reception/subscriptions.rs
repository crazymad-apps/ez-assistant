//! 分身订阅的两道确认（v0.37.2 F03 M2）。
//!
//! - 「委托前确认」：新建与修改先登记，主人放行后才写入；修改后放行只替换处理说明。
//!   新建的地址与令牌只写在给分身的回执里。
//! - 「交付前确认」：合并后的事件先登记，主人放行后才送给分身。事件在此期间保持待送达：
//!   驳回或到期时删除，Host 重启后登记丢失但事件仍在，由送达循环重新登记。

use std::sync::Arc;

use assistant_protocol::{
    AssistantConfirmationAction, AssistantConfirmationId, AssistantConfirmationKind,
    AssistantConfirmationOutcome, AssistantConfirmationPurpose, IdempotencyKey,
    ListSubscriptionsRequest, ResolveAssistantConfirmationResult, RuntimeEvent, SessionId,
    SubscriptionConfiguration, SubscriptionId, UpdateSubscriptionRequest,
};
use serde_json::Value;

use super::{
    ReceptionToolContext,
    confirmation::{PendingConfirmation, PendingRoute, confirmation_expiry, new_confirmation_id},
    work_gate::DelegateGates,
};
use crate::{
    RuntimeError, RuntimeResult, StoredSubscription,
    runtime::{
        AssistantRuntime,
        subscriptions::{
            MAX_CONTACT_SUBSCRIPTIONS, SubscriptionBatchContent, batch_summary,
            contact_limit_reached,
            tool::{SubscriptionScope, brief, push_guide},
            validate_configuration,
        },
    },
};

const RECEIPT_KIND: &str = "subscription";

/// 一项新建或修改；`subscription_id` 为空表示新建。
pub(in crate::runtime) struct HeldSubscriptionChange {
    pub(in crate::runtime) subscription_id: Option<SubscriptionId>,
    pub(in crate::runtime) configuration: SubscriptionConfiguration,
}

impl AssistantRuntime {
    /// 在给定范围内写入；新建返回地址、令牌与推送格式，修改返回摘要。
    pub(in crate::runtime) async fn apply_subscription_change(
        &self,
        scope: &SubscriptionScope,
        change: HeldSubscriptionChange,
    ) -> RuntimeResult<Value> {
        let Some(id) = change.subscription_id else {
            return self
                .create_subscription(assistant_protocol::CreateSubscriptionRequest {
                    assistant_id: scope.assistant_id.clone(),
                    contact_id: scope.contact_id.clone(),
                    configuration: change.configuration,
                })
                .await
                .map(|credentials| push_guide(&credentials));
        };
        self.scoped_subscription(scope, &id).await?;
        self.update_subscription(UpdateSubscriptionRequest {
            subscription_id: id,
            configuration: change.configuration,
        })
        .await
        .map(|snapshot| brief(&snapshot))
    }

    /// 关卡一：登记一项新建或修改；同一工具调用重试返回原确认 ID。
    pub(in crate::runtime) async fn hold_subscription_change(
        self: &Arc<Self>,
        context: &ReceptionToolContext,
        gates: DelegateGates,
        key: IdempotencyKey,
        change: HeldSubscriptionChange,
    ) -> RuntimeResult<AssistantConfirmationId> {
        if let Some(existing) = self.contact_confirmations.existing_by_receipt(
            AssistantConfirmationKind::Delegation,
            context.session.id(),
            &key,
        )? {
            return Ok(existing);
        }
        let configuration = validate_configuration(change.configuration)?;
        let scope = SubscriptionScope {
            assistant_id: context.assistant_id.clone(),
            contact_id: Some(gates.contact.contact_id.clone()),
        };
        let heading = match &change.subscription_id {
            None => {
                let existing = self
                    .list_subscriptions(ListSubscriptionsRequest {
                        assistant_id: scope.assistant_id.clone(),
                        contact_id: scope.contact_id.clone(),
                    })
                    .await?;
                if existing.subscriptions.len() >= MAX_CONTACT_SUBSCRIPTIONS {
                    return Err(contact_limit_reached());
                }
                "新建订阅".to_owned()
            }
            Some(id) => {
                let current = self.scoped_subscription(&scope, id).await?;
                format!("修改订阅「{}」", current.subscription.name)
            }
        };
        let message = format!(
            "{heading}\n名称：{}\n最短送达间隔：{} 分钟\n处理说明：\n{}",
            configuration.name,
            configuration.interval_minutes,
            configuration.instructions.as_deref().unwrap_or_default(),
        );
        let contact_name = super::tools::confirmation_name(context, self, &gates.contact).await?;
        self.register_subscription_confirmation(
            gates,
            contact_name,
            context.session.id().clone(),
            (AssistantConfirmationKind::Delegation, key),
            PendingRoute::SubscriptionChange {
                change: Box::new(HeldSubscriptionChange {
                    subscription_id: change.subscription_id,
                    configuration,
                }),
            },
            message,
        )
    }

    /// 关卡二：登记一批已到期的事件。调用方已持订阅锁，并确认本订阅没有其他待确认的事件。
    pub(in crate::runtime) fn hold_subscription_events(
        self: &Arc<Self>,
        subscription: &StoredSubscription,
        reception: SessionId,
        gates: DelegateGates,
        content: SubscriptionBatchContent,
    ) -> RuntimeResult<()> {
        let last_row = content.rows.last().copied().unwrap_or_default();
        let key = IdempotencyKey::new(format!(
            "subscription-events-{}-{last_row}",
            subscription.subscription_id
        ))
        .map_err(|_| RuntimeError::InternalStateUnavailable {
            component: "subscription confirmation key",
        })?;
        let contact_name = gates.contact.display_name.clone();
        self.register_subscription_confirmation(
            gates,
            contact_name,
            reception,
            (AssistantConfirmationKind::Delivery, key),
            PendingRoute::SubscriptionEvents {
                subscription_id: subscription.subscription_id.clone(),
                content: Box::new(content.clone()),
            },
            batch_summary(subscription, &content.events),
        )?;
        Ok(())
    }

    fn register_subscription_confirmation(
        self: &Arc<Self>,
        gates: DelegateGates,
        contact_name: String,
        reception: SessionId,
        (kind, tool_receipt): (AssistantConfirmationKind, IdempotencyKey),
        route: PendingRoute,
        message: String,
    ) -> RuntimeResult<AssistantConfirmationId> {
        let (created_at_ms, expires_at_ms, deadline) = confirmation_expiry(self)?;
        let assistant_id = gates.contact.assistant_id.clone();
        let (id, inserted) =
            self.contact_confirmations
                .insert_or_existing(PendingConfirmation {
                    confirmation_id: new_confirmation_id()?,
                    assistant_id: assistant_id.clone(),
                    kind,
                    purpose: AssistantConfirmationPurpose::Subscription,
                    route,
                    contact_id: gates.contact.contact_id,
                    contact_name,
                    platform: gates.platform,
                    source_session_id: reception.clone(),
                    target_session_id: reception,
                    tool_receipt,
                    message,
                    files: Vec::new(),
                    created_at_ms,
                    expires_at_ms,
                    deadline,
                })?;
        if inserted {
            self.ensure_confirmation_expiry_worker();
            self.publish(RuntimeEvent::AssistantConfirmationsChanged { assistant_id });
        }
        Ok(id)
    }

    /// 处理关卡一的订阅：先在本联系人范围内写入（写入自带门禁），再持门禁给接待会话回执。
    pub(super) async fn resolve_subscription_change(
        &self,
        entry: PendingConfirmation,
        action: AssistantConfirmationAction,
    ) -> RuntimeResult<ResolveAssistantConfirmationResult> {
        let PendingRoute::SubscriptionChange { change } = &entry.route else {
            return Err(RuntimeError::InternalStateUnavailable {
                component: "subscription confirmation route",
            });
        };
        let (outcome, status, guidance, detail) = match action {
            AssistantConfirmationAction::Reject { reason } => (
                AssistantConfirmationOutcome::Rejected,
                "rejected",
                CHANGE_REJECTED,
                reason
                    .filter(|text| !text.trim().is_empty())
                    .map(Value::String),
            ),
            AssistantConfirmationAction::Approve { .. }
            | AssistantConfirmationAction::Send { .. } => {
                let mut configuration = change.configuration.clone();
                let mut edited = false;
                if let AssistantConfirmationAction::Send { text: Some(text) } = &action {
                    let text = Some(text.trim().to_owned()).filter(|text| !text.is_empty());
                    edited = configuration.instructions != text;
                    configuration.instructions = text;
                }
                let scope = SubscriptionScope {
                    assistant_id: entry.assistant_id.clone(),
                    contact_id: Some(entry.contact_id.clone()),
                };
                let applied = self
                    .apply_subscription_change(
                        &scope,
                        HeldSubscriptionChange {
                            subscription_id: change.subscription_id.clone(),
                            configuration,
                        },
                    )
                    .await;
                match applied {
                    Ok(saved) => (
                        AssistantConfirmationOutcome::Forwarded,
                        "approved",
                        match (change.subscription_id.is_none(), edited) {
                            (true, false) => {
                                "The owner approved and the subscription is ready. The token is shown only this once: pass the address, token and push format to a work session to set up the monitor, never to the contact. Tell the contact briefly that it is approved."
                            }
                            (true, true) => {
                                "The owner changed the instructions, then approved; the subscription is ready as shown, which differs from what you submitted. The token is shown only this once: pass the address, token and push format to a work session to set up the monitor, never to the contact. Tell the contact briefly that it is approved and what was adjusted."
                            }
                            (false, false) => {
                                "The owner approved and the subscription is updated as shown. Tell the contact briefly."
                            }
                            (false, true) => {
                                "The owner changed the instructions, then approved; the subscription is updated as shown, which differs from what you submitted. Tell the contact briefly what was adjusted."
                            }
                        },
                        Some(saved),
                    ),
                    Err(error) => (
                        AssistantConfirmationOutcome::Forwarded,
                        "failed",
                        "The owner approved, but the subscription could not be saved. Tell the contact and follow the reason, for example by removing unused subscriptions first.",
                        Some(Value::String(error.to_protocol_info().message)),
                    ),
                }
            }
        };
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let _assistants = self.assistant_mutation_gate.lock().await;
        let _binding = self.model_binding_gate.read().await;
        self.confirmation_receipt_locked(&entry, RECEIPT_KIND, status, guidance, detail)
            .await?;
        self.publish(RuntimeEvent::AssistantConfirmationsChanged {
            assistant_id: entry.assistant_id.clone(),
        });
        Ok(ResolveAssistantConfirmationResult {
            confirmation_id: entry.confirmation_id,
            outcome,
        })
    }

    /// 拒绝或到期：事件类先删除这批事件，再告诉接待会话结果。调用方已持有外部门禁。
    pub(super) async fn decline_subscription_locked(
        &self,
        entry: &PendingConfirmation,
        expired: bool,
        reason: Option<String>,
    ) -> RuntimeResult<()> {
        let events = match &entry.route {
            PendingRoute::SubscriptionEvents {
                subscription_id,
                content,
            } => {
                self.discard_held_events(subscription_id, content.rows.clone())
                    .await?;
                true
            }
            _ => false,
        };
        let (status, guidance) = match (events, expired) {
            (true, false) => (
                "rejected",
                "The owner did not approve a batch of subscription events, so it was dropped and not passed to you. Do not mention it to the contact unless they ask; finish with NO_REPLY.",
            ),
            (true, true) => (
                "expired",
                "A batch of subscription events expired while waiting for the owner, so it was dropped and not passed to you. Finish with NO_REPLY unless the contact asks about it.",
            ),
            (false, false) => ("rejected", CHANGE_REJECTED),
            (false, true) => (
                "expired",
                "This subscription change expired while waiting for the owner, so nothing changed. Tell the contact politely and offer to submit it again.",
            ),
        };
        self.confirmation_receipt_locked(
            entry,
            RECEIPT_KIND,
            status,
            guidance,
            reason.map(Value::String),
        )
        .await
    }
}

const CHANGE_REJECTED: &str = "The owner did not approve this subscription, so nothing changed. Tell the contact politely; if the owner gave a reason, you may adjust it accordingly and submit it again.";
