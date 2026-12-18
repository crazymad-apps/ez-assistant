//! 助理主控与分身的订阅工具（v0.37.2 F03 M2）。范围由所在会话决定，不作为参数。

use agent_tools::{Tool, ToolContext, ToolError, ToolExecuteFuture, ToolResolution};
use agent_types::ToolName;
use assistant_protocol::{
    AssistantContactId, AssistantId, ListSubscriptionsRequest, SetSubscriptionEnabledRequest,
    SubscriptionConfiguration, SubscriptionCredentials, SubscriptionId, SubscriptionSnapshot,
    SubscriptionTarget,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{local_time, missing_subscription};
use crate::{
    RuntimeError, RuntimeResult, SubscriptionState,
    runtime::{
        AssistantRuntime,
        assistant_reception::{HeldSubscriptionChange, ReceptionToolContext},
        controller::ControllerAuthorizationFacts,
    },
};

const TOOL_NAME: &str = "manage_subscriptions";
const DEFAULT_INTERVAL_MINUTES: u32 = 5;

/// 一个会话能看到和修改的订阅范围；联系人为空表示助理主控。
#[derive(Clone)]
pub(in crate::runtime) struct SubscriptionScope {
    pub(in crate::runtime) assistant_id: AssistantId,
    pub(in crate::runtime) contact_id: Option<AssistantContactId>,
}

pub(in crate::runtime) struct SubscriptionTool {
    pub(in crate::runtime) context: ReceptionToolContext,
    /// 接待会话为所属联系人，主控为空。
    pub(in crate::runtime) contact_id: Option<AssistantContactId>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::runtime) enum Input {
    List,
    Create {
        name: String,
        instructions: Option<String>,
        interval_minutes: Option<u32>,
    },
    Update {
        subscription_id: String,
        name: Option<String>,
        instructions: Option<String>,
        interval_minutes: Option<u32>,
    },
    SetEnabled {
        subscription_id: String,
        enabled: bool,
    },
    ResetToken {
        subscription_id: String,
    },
    Delete {
        subscription_id: String,
    },
}

fn subscription_id(raw: String) -> Result<SubscriptionId, ToolError> {
    SubscriptionId::new(raw).map_err(|_| ToolError::invalid_input("invalid subscription_id"))
}

fn tool_error(error: RuntimeError) -> ToolError {
    ToolError::execution(error.to_protocol_info().message)
}

impl Tool for SubscriptionTool {
    type Input = Input;
    type ResolvedInput = Input;
    type Output = Value;

    fn name(&self) -> ToolName {
        ToolName::new(TOOL_NAME).expect("static tool name")
    }

    fn description(&self) -> String {
        "Manage the event subscriptions (订阅) of this chat. A subscription gives a program on the owner's computer an address and a token; events it pushes are gathered and reach you here as one message. Use it for things to watch as they happen, such as a price or an account's new posts; for fixed times use scheduled tasks. Operations: list; create {name, instructions: which events are worth reporting and how, interval_minutes: shortest time between two messages, 1 to 1440, default 5}; update (omitted fields stay as they are, empty instructions clear them); set_enabled pauses or resumes, and pausing drops events not delivered yet; reset_token; delete. create and reset_token return the address, token and push format, and the token is shown only that once. Nothing arrives unless a program pushes: pass the address, token, push format and what to watch to a work session, have it write the monitor script, prove that a push is accepted, and keep the script running with the background shell. Pass the address and token only to that work session, never to a contact or in any message. If no work session can run the script here, say that the owner's help is needed and do not create the subscription. reset_token stops the old token at once, so hand the new one to the script. Deleting does not stop the script: have its work session stop it. Only act on a request from the person you are talking to.".into()
    }

    fn resolve(&self, input: Input) -> Result<ToolResolution<Input>, ToolError> {
        let semantic = serde_json::to_value(&input)
            .map_err(|_| ToolError::invalid_input("invalid subscription request"))?;
        Ok(ToolResolution::with_facts(
            input,
            ControllerAuthorizationFacts,
            semantic,
        ))
    }

    fn execute<'a>(&'a self, input: Input, context: ToolContext) -> ToolExecuteFuture<'a, Value> {
        Box::pin(async move {
            let key = self.context.receipt(&context, TOOL_NAME)?;
            let runtime = self.context.runtime().map_err(tool_error)?;
            let scope = SubscriptionScope {
                assistant_id: self.context.assistant_id.clone(),
                contact_id: self.contact_id.clone(),
            };
            let mut gates = None;
            if let Some(contact) = &scope.contact_id {
                if runtime
                    .contact_schedule_mode(&scope.assistant_id, contact)
                    .await
                    .map_err(tool_error)?
                    .is_none()
                {
                    return Err(ToolError::execution(
                        "subscriptions are not available in this chat now",
                    ));
                }
                gates = runtime
                    .delegate_gates(&scope.assistant_id, contact)
                    .await
                    .map_err(tool_error)?
                    .filter(|gates| gates.confirm_task);
            }
            let change = match input {
                Input::List => {
                    let listed = runtime
                        .list_subscriptions(ListSubscriptionsRequest {
                            assistant_id: scope.assistant_id,
                            contact_id: scope.contact_id,
                        })
                        .await
                        .map_err(tool_error)?;
                    return Ok(json!({
                        "subscriptions": listed.subscriptions.iter().map(brief).collect::<Vec<_>>(),
                    }));
                }
                Input::Create {
                    name,
                    instructions,
                    interval_minutes,
                } => HeldSubscriptionChange {
                    subscription_id: None,
                    configuration: SubscriptionConfiguration {
                        name,
                        instructions,
                        interval_minutes: interval_minutes.unwrap_or(DEFAULT_INTERVAL_MINUTES),
                    },
                },
                Input::Update {
                    subscription_id: id,
                    name,
                    instructions,
                    interval_minutes,
                } => {
                    let id = subscription_id(id)?;
                    let current = runtime
                        .scoped_subscription(&scope, &id)
                        .await
                        .map_err(tool_error)?
                        .subscription;
                    HeldSubscriptionChange {
                        subscription_id: Some(id),
                        configuration: SubscriptionConfiguration {
                            name: name.unwrap_or(current.name),
                            instructions: instructions.or(current.instructions),
                            interval_minutes: interval_minutes.unwrap_or(current.interval_minutes),
                        },
                    }
                }
                Input::SetEnabled {
                    subscription_id: id,
                    enabled,
                } => {
                    let id = subscription_id(id)?;
                    runtime
                        .scoped_subscription(&scope, &id)
                        .await
                        .map_err(tool_error)?;
                    return runtime
                        .set_subscription_enabled(SetSubscriptionEnabledRequest {
                            subscription_id: id,
                            enabled,
                        })
                        .await
                        .map(|snapshot| brief(&snapshot))
                        .map_err(tool_error);
                }
                Input::ResetToken {
                    subscription_id: id,
                } => {
                    let id = subscription_id(id)?;
                    runtime
                        .scoped_subscription(&scope, &id)
                        .await
                        .map_err(tool_error)?;
                    return runtime
                        .reset_subscription_token(SubscriptionTarget {
                            subscription_id: id,
                        })
                        .await
                        .map(|credentials| push_guide(&credentials))
                        .map_err(tool_error);
                }
                Input::Delete {
                    subscription_id: id,
                } => {
                    let id = subscription_id(id)?;
                    runtime
                        .scoped_subscription(&scope, &id)
                        .await
                        .map_err(tool_error)?;
                    runtime
                        .delete_subscription(SubscriptionTarget {
                            subscription_id: id.clone(),
                        })
                        .await
                        .map_err(tool_error)?;
                    return Ok(json!({ "subscription_id": id, "deleted": true }));
                }
            };
            match gates {
                Some(gates) => {
                    let id = runtime
                        .hold_subscription_change(&self.context, gates, key, change)
                        .await
                        .map_err(tool_error)?;
                    Ok(json!({
                        "status": "pending_owner_confirmation",
                        "confirmation_id": id,
                        "note": "Tell the contact it is waiting for confirmation. A receipt will tell you the outcome and, for a new subscription, its address and token.",
                    }))
                }
                None => runtime
                    .apply_subscription_change(&scope, change)
                    .await
                    .map_err(tool_error),
            }
        })
    }
}

impl AssistantRuntime {
    /// 读取范围内的订阅；范围外与不存在同样处理。
    pub(in crate::runtime) async fn scoped_subscription(
        &self,
        scope: &SubscriptionScope,
        id: &SubscriptionId,
    ) -> RuntimeResult<SubscriptionState> {
        let state = self.read_subscription(id).await?;
        if state.subscription.assistant_id != scope.assistant_id
            || state.subscription.contact_id != scope.contact_id
        {
            return Err(missing_subscription());
        }
        Ok(state)
    }
}

/// 给助理看的订阅摘要，不含令牌。
pub(in crate::runtime) fn brief(snapshot: &SubscriptionSnapshot) -> Value {
    json!({
        "subscription_id": snapshot.subscription_id,
        "name": snapshot.configuration.name,
        "instructions": snapshot.configuration.instructions,
        "interval_minutes": snapshot.configuration.interval_minutes,
        "status": snapshot.status,
        "pending_count": snapshot.pending_count,
        "last_event_at": snapshot.last_event_at_ms.and_then(local_time),
        "address": snapshot.endpoint,
    })
}

/// 新建与重置后交给工作会话的地址、令牌与推送格式。
pub(in crate::runtime) fn push_guide(credentials: &SubscriptionCredentials) -> Value {
    let endpoint = &credentials.subscription.endpoint;
    let mut value = brief(&credentials.subscription);
    value["token"] = json!(credentials.token.expose());
    value["push_format"] = json!({
        "request": "POST to the address from this computer, one event per request, at most 32 KB of JSON",
        "headers": {"Authorization": "Bearer <token>", "Content-Type": "application/json"},
        "body": {
            "text": "required, at most 8 KB",
            "title": "optional, at most 200 characters",
            "url": "optional, at most 2 KB",
            "occurred_at": "optional, RFC 3339; defaults to when it is received",
            "event_id": "optional, at most 128 characters; a repeated ID is ignored for 7 days",
        },
        "responses": "202 accepted; 200 repeated ID; 400 fix the body; 401 wrong address or token; 403 not a local program; 409 paused or chat unavailable, stop or try later; 429 and 503 retry after the Retry-After header",
        "example": format!(
            "curl -sS -X POST '{endpoint}' -H 'Authorization: Bearer <token>' -H 'Content-Type: application/json' -d '{{\"text\":\"...\",\"event_id\":\"...\"}}'"
        ),
    });
    value
}
