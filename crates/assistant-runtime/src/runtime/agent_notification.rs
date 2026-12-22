//! Agent 与受控插件桥主动通知工具（`notify_user`）及 Runtime 命令入口。
//!
//! 职责边界：
//! - 允许助理模式（主控/工作会话）与协作模式 Agent 主动推送、原地更新或按 `tag` 撤回顶栏通知；
//! - 外部联系人接待会话严格不装配该工具，防止外部来信反向骚扰主人通知栏；
//! - 支持 `quiet` / `normal` / `important` 三档打扰级别，使订阅巡检、长任务汇报与异常告警可由 Agent 自主决策。

use std::sync::Arc;

use agent_tools::{Tool, ToolContext, ToolError, ToolExecuteFuture, ToolResolution};
use assistant_protocol::{
    AgentNotificationAction, AgentNotificationLevel, AgentNotificationMode, AssistantId,
    PublishAgentNotificationRequest, PublishAgentNotificationResult, RuntimeEvent, SessionId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::AssistantRuntime;
use crate::{
    AssistantLookup, RuntimeError, RuntimeResult, observation::ObservationCoordinator,
    session::SessionController,
};

const MAX_TITLE_CHARS: usize = 120;
const MAX_SUMMARY_CHARS: usize = 300;
const MAX_TAG_CHARS: usize = 96;

/// `notify_user` 仅向本机前端发送非破坏性界面提醒事件，不触及 OS、文件或网络，自动放行免弹窗。
pub(crate) struct AgentNotificationAuthorizationFacts;

fn trim_non_empty(value: Option<String>, max_chars: usize, field: &'static str) -> Result<Option<String>, String> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > max_chars {
        return Err(format!("{field} must be at most {max_chars} characters"));
    }
    Ok(Some(trimmed.to_owned()))
}

fn build_dedup_key(
    mode: AgentNotificationMode,
    assistant_id: Option<&AssistantId>,
    session_id: Option<&SessionId>,
    tag: Option<&str>,
) -> String {
    let scope = match mode {
        AgentNotificationMode::Assistant => assistant_id
            .map(|id| format!("assistant:{}", id.as_str()))
            .or_else(|| session_id.map(|id| format!("assistant-session:{}", id.as_str())))
            .unwrap_or_else(|| "assistant:default".to_owned()),
        AgentNotificationMode::Collaboration => session_id
            .map(|id| format!("collab:{}", id.as_str()))
            .unwrap_or_else(|| "collab:default".to_owned()),
    };
    match tag {
        Some(tag) => format!("agent:{scope}:{tag}"),
        None => format!("agent:{scope}"),
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum NotifyUserAction {
    #[default]
    Notify,
    Dismiss,
}

impl From<NotifyUserAction> for AgentNotificationAction {
    fn from(value: NotifyUserAction) -> Self {
        match value {
            NotifyUserAction::Notify => Self::Notify,
            NotifyUserAction::Dismiss => Self::Dismiss,
        }
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum NotifyUserLevel {
    Quiet,
    #[default]
    Normal,
    Important,
}

impl From<NotifyUserLevel> for AgentNotificationLevel {
    fn from(value: NotifyUserLevel) -> Self {
        match value {
            NotifyUserLevel::Quiet => Self::Quiet,
            NotifyUserLevel::Normal => Self::Normal,
            NotifyUserLevel::Important => Self::Important,
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NotifyUserInput {
    /// "notify" (default) pushes or updates a notification; "dismiss" clears an earlier notification with the same tag.
    #[serde(default)]
    action: NotifyUserAction,
    /// Concise 1-2 sentence summary shown in Moki's notification center. Required when action is "notify".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    /// Optional short title. Defaults to the current assistant name or session title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    /// Disturbance level: "normal" (default, highlights bell and wakes Moki), "important" (also triggers OS alert), or "quiet" (lists silently without waking Moki).
    #[serde(default)]
    level: NotifyUserLevel,
    /// Optional deduplication key (e.g. "sub:github-mail"). Reusing the same tag updates in place; pass the same tag with action="dismiss" to clear it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct NotifyUserResolved {
    action: AgentNotificationAction,
    title: Option<String>,
    summary: Option<String>,
    level: AgentNotificationLevel,
    tag: Option<String>,
}

pub(crate) struct NotifyUserTool {
    session: Arc<SessionController>,
    events: ObservationCoordinator,
    default_title: Option<String>,
}

impl NotifyUserTool {
    pub(crate) fn new(
        session: Arc<SessionController>,
        events: ObservationCoordinator,
        default_title: Option<String>,
    ) -> Self {
        Self {
            session,
            events,
            default_title,
        }
    }
}

impl Tool for NotifyUserTool {
    type Input = NotifyUserInput;
    type ResolvedInput = NotifyUserResolved;
    type Output = Value;

    fn name(&self) -> agent_types::ToolName {
        agent_types::ToolName::new("notify_user").expect("static tool name")
    }

    fn description(&self) -> String {
        "Proactively push, update, or dismiss a notification in Moki's top-bar notification center. Use this when a subscription check, background task, or workflow finds something genuinely worth telling the owner—or call action=\"dismiss\" with the same tag once an alert is resolved. Choose level=\"quiet\" for low-priority updates that should not wake Moki, \"normal\" for regular alerts, or \"important\" for urgent ones. Do not call this for routine silent checks when nothing needs the owner's attention.".into()
    }

    fn resolve(
        &self,
        input: NotifyUserInput,
    ) -> Result<ToolResolution<NotifyUserResolved>, ToolError> {
        let title = trim_non_empty(input.title, MAX_TITLE_CHARS, "title")
            .map_err(ToolError::invalid_input)?;
        let summary = trim_non_empty(input.summary, MAX_SUMMARY_CHARS, "summary")
            .map_err(ToolError::invalid_input)?;
        let tag = trim_non_empty(input.tag, MAX_TAG_CHARS, "tag")
            .map_err(ToolError::invalid_input)?;

        let action: AgentNotificationAction = input.action.into();
        let level: AgentNotificationLevel = input.level.into();

        match action {
            AgentNotificationAction::Notify if summary.is_none() => {
                return Err(ToolError::invalid_input(
                    "summary is required when action is \"notify\"",
                ));
            }
            AgentNotificationAction::Dismiss if tag.is_none() => {
                return Err(ToolError::invalid_input(
                    "tag is required when action is \"dismiss\"",
                ));
            }
            _ => {}
        }

        let semantic = json!({
            "action": action,
            "level": level,
            "tag": tag,
        });
        Ok(ToolResolution::with_facts(
            NotifyUserResolved {
                action,
                title,
                summary,
                level,
                tag,
            },
            AgentNotificationAuthorizationFacts,
            semantic,
        ))
    }

    fn execute<'a>(
        &'a self,
        input: NotifyUserResolved,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, Value> {
        Box::pin(async move {
            if context.cancellation.is_cancelled() {
                return Err(ToolError::execution("notification cancelled"));
            }
            let (mode, assistant_id, session_id) = match &self.session.assistant_id {
                Some(assistant_id) => (
                    AgentNotificationMode::Assistant,
                    Some(assistant_id.clone()),
                    Some(self.session.id().clone()),
                ),
                None => (
                    AgentNotificationMode::Collaboration,
                    None,
                    Some(self.session.id().clone()),
                ),
            };
            let dedup_key = build_dedup_key(
                mode,
                assistant_id.as_ref(),
                session_id.as_ref(),
                input.tag.as_deref(),
            );
            let title = input.title.or_else(|| self.default_title.clone());
            let _ = self.events.send(RuntimeEvent::AgentNotification {
                action: input.action,
                mode,
                session_id,
                assistant_id,
                title,
                summary: input.summary,
                level: input.level,
                dedup_key: dedup_key.clone(),
            });
            let status = match input.action {
                AgentNotificationAction::Notify => "notified",
                AgentNotificationAction::Dismiss => "dismissed",
            };
            Ok(json!({
                "status": status,
                "dedup_key": dedup_key,
            }))
        })
    }
}

impl AssistantRuntime {
    /// 供 RuntimeCommand 与受控插件桥（`/plugin-bridge/v1/notifications`）调用的主动通知入口。
    pub async fn publish_agent_notification(
        &self,
        request: PublishAgentNotificationRequest,
    ) -> RuntimeResult<PublishAgentNotificationResult> {
        self.ensure_running()?;
        let title = trim_non_empty(request.title, MAX_TITLE_CHARS, "title")
            .map_err(|_| RuntimeError::InvalidRequest {
                reason: "通知标题长度超出限制（最多 120 字符）",
            })?;
        let summary = trim_non_empty(request.summary, MAX_SUMMARY_CHARS, "summary")
            .map_err(|_| RuntimeError::InvalidRequest {
                reason: "通知内容长度超出限制（最多 300 字符）",
            })?;
        let tag = trim_non_empty(request.tag, MAX_TAG_CHARS, "tag")
            .map_err(|_| RuntimeError::InvalidRequest {
                reason: "通知标签长度超出限制（最多 96 字符）",
            })?;

        match request.action {
            AgentNotificationAction::Notify if summary.is_none() => {
                return Err(RuntimeError::InvalidRequest {
                    reason: "推送通知时必须提供非空的 summary 内容",
                });
            }
            AgentNotificationAction::Dismiss if tag.is_none() => {
                return Err(RuntimeError::InvalidRequest {
                    reason: "撤回通知时必须提供对应的 tag",
                });
            }
            _ => {}
        }

        let mode = request.mode.unwrap_or_else(|| {
            if request.assistant_id.is_some() {
                AgentNotificationMode::Assistant
            } else {
                AgentNotificationMode::Collaboration
            }
        });

        let mut resolved_title = title;
        if mode == AgentNotificationMode::Assistant {
            if let Some(assistant_id) = &request.assistant_id {
                let assistant = super::assistant::lookup_assistant(
                    self.store.as_ref(),
                    AssistantLookup::Id(assistant_id.clone()),
                )
                .await?
                .ok_or(RuntimeError::AssistantNotFound)?;
                if resolved_title.is_none() {
                    resolved_title = Some(assistant.item.assistant.name);
                }
            } else if request.action == AgentNotificationAction::Notify {
                return Err(RuntimeError::InvalidRequest {
                    reason: "助理模式通知必须指定 assistant_id",
                });
            }
        } else if request.session_id.is_none() && request.action == AgentNotificationAction::Notify {
            return Err(RuntimeError::InvalidRequest {
                reason: "协作模式通知必须指定 session_id",
            });
        }

        let dedup_key = build_dedup_key(
            mode,
            request.assistant_id.as_ref(),
            request.session_id.as_ref(),
            tag.as_deref(),
        );
        self.publish(RuntimeEvent::AgentNotification {
            action: request.action,
            mode,
            session_id: request.session_id,
            assistant_id: request.assistant_id,
            title: resolved_title,
            summary,
            level: request.level,
            dedup_key: dedup_key.clone(),
        });

        Ok(PublishAgentNotificationResult {
            status: match request.action {
                AgentNotificationAction::Notify => "notified".to_owned(),
                AgentNotificationAction::Dismiss => "dismissed".to_owned(),
            },
            dedup_key,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedup_key_includes_mode_target_and_optional_tag() {
        let aid = AssistantId::new("a1").unwrap();
        let sid = SessionId::new("s1").unwrap();
        assert_eq!(
            build_dedup_key(AgentNotificationMode::Assistant, Some(&aid), None, Some("sub:gh")),
            "agent:assistant:a1:sub:gh"
        );
        assert_eq!(
            build_dedup_key(AgentNotificationMode::Collaboration, None, Some(&sid), None),
            "agent:collab:s1"
        );
    }
}
