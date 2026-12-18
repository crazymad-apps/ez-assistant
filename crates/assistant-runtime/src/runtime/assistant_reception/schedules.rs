//! 分身为本联系人（本群）管理定时任务（v0.37.2 F02）。
//!
//! - 委托办理与自行办理的接待会话装配 `manage_contact_schedules`，只能看到和修改本联系人的计划，
//!   动作只有 Agent 型，模型、专业智能体与汇报目标都不由分身选择。
//! - 委托办理开启「委托前确认」时，新建与修改先进入待确认（关卡一）；主人放行后才写入，
//!   修改后放行只替换每次要做的事。暂停、恢复与删除直接生效。
//! - 委托办理开启「交付前确认」时，每次执行的结果先进入待确认（关卡二），主人放行后才送回
//!   接待会话。登记即视为本次结果收尾；待确认只在内存中，Host 重启或到期后不再送达。

use std::sync::Arc;

use agent_tools::{Tool, ToolContext, ToolError, ToolExecuteFuture, ToolResolution};
use agent_types::ToolName;
use assistant_protocol::{
    ApprovalMode, AssistantConfirmationAction, AssistantConfirmationId, AssistantConfirmationKind,
    AssistantConfirmationOutcome, AssistantConfirmationPurpose, AssistantContactId,
    AssistantReceptionMode, CreateScheduleRequest, IdempotencyKey, ListScheduleExecutionsRequest,
    ListSchedulesRequest, ResolveAssistantConfirmationResult, RuntimeEvent, ScheduleAction,
    ScheduleConfiguration, ScheduleExecution, ScheduleId, ScheduleRule, ScheduleSnapshot,
    ScheduleTarget, ScheduleWeekday, SessionId, SetScheduleEnabledRequest, UpdateScheduleRequest,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    ReceptionToolContext,
    confirmation::{PendingConfirmation, PendingRoute, confirmation_expiry, new_confirmation_id},
    work_gate::DelegateGates,
};
use crate::{
    CrossSessionInputBinding, CrossSessionInputEnvelope, RuntimeError, RuntimeResult,
    internal_boundary::{
        InternalBoundaryCoordinator, InternalBoundaryRequest, InternalBoundarySource,
    },
    runtime::{
        AssistantRuntime,
        controller::ControllerAuthorizationFacts,
        input::projection,
        schedule::{
            ScheduleCaller,
            management_tools::{Rule, convert},
        },
    },
};

const TOOL_NAME: &str = "manage_contact_schedules";
const MAX_INSTRUCTIONS_BYTES: usize = 8 * 1024;

/// 一项等待关卡一的新建或修改；`schedule_id` 为空表示新建。
#[derive(Serialize)]
pub(in crate::runtime) struct HeldScheduleChange {
    pub(in crate::runtime) schedule_id: Option<ScheduleId>,
    pub(in crate::runtime) configuration: ScheduleConfiguration,
}

pub(in crate::runtime) struct ContactScheduleTool {
    pub(super) context: ReceptionToolContext,
    pub(super) contact_id: AssistantContactId,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::runtime) enum Input {
    List,
    Create {
        name: String,
        rule: Rule,
        instructions: String,
    },
    Update {
        schedule_id: String,
        name: String,
        rule: Rule,
        instructions: String,
    },
    SetEnabled {
        schedule_id: String,
        enabled: bool,
    },
    Delete {
        schedule_id: String,
    },
    ListRuns {
        schedule_id: String,
    },
}

#[derive(Serialize)]
#[serde(tag = "operation", content = "request", rename_all = "snake_case")]
pub(in crate::runtime) enum Request {
    List,
    Change(Box<HeldScheduleChange>),
    SetEnabled(SetScheduleEnabledRequest),
    Delete(ScheduleTarget),
    ListRuns(ScheduleTarget),
}

fn schedule_id(raw: String) -> Result<ScheduleId, ToolError> {
    ScheduleId::new(raw).map_err(|_| ToolError::invalid_input("invalid schedule_id"))
}

fn configuration(
    name: String,
    rule: Rule,
    instructions: String,
) -> Result<ScheduleConfiguration, ToolError> {
    let instructions = instructions.trim().to_owned();
    if instructions.is_empty() || instructions.len() > MAX_INSTRUCTIONS_BYTES {
        return Err(ToolError::invalid_input(
            "describe what to do on each run in at most 8 KB",
        ));
    }
    Ok(ScheduleConfiguration {
        name: name.trim().to_owned(),
        enabled: true,
        workspace_id: None,
        rule: convert(rule)?,
        action: ScheduleAction::Agent {
            instructions,
            custom_agent: None,
            model_selection: None,
            // 定时执行无人值守，不能发起临时询问。
            approval_mode: ApprovalMode::Auto,
        },
    })
}

impl Tool for ContactScheduleTool {
    type Input = Input;
    type ResolvedInput = Request;
    type Output = Value;

    fn name(&self) -> ToolName {
        ToolName::new(TOOL_NAME).expect("static tool name")
    }

    fn description(&self) -> String {
        "Manage this contact's scheduled tasks (定时任务): things you do for them at set times, such as \"every weekday at 09:00 send me the stock report\". list shows them with their ids; create and update take a name, a rule and the instructions for each run (write them complete: each run starts fresh in the background and cannot see this chat or ask questions). A run cannot message anyone: describe what it should produce, such as the reminder text or the report, never ask it to send or notify; its final report comes back to you here; set_enabled pauses or resumes; delete removes; list_runs shows recent runs. Rules: once {date: YYYY-MM-DD, time: HH:MM}, daily {time}, weekly {weekdays, time}, in the owner's computer's local time. Only act on the contact's request. Each run's result reaches you here as a message starting with 定时任务.".into()
    }

    fn resolve(&self, input: Input) -> Result<ToolResolution<Request>, ToolError> {
        let semantic = serde_json::to_value(&input)
            .map_err(|_| ToolError::invalid_input("invalid schedule request"))?;
        let request = match input {
            Input::List => Request::List,
            Input::Create {
                name,
                rule,
                instructions,
            } => Request::Change(Box::new(HeldScheduleChange {
                schedule_id: None,
                configuration: configuration(name, rule, instructions)?,
            })),
            Input::Update {
                schedule_id: id,
                name,
                rule,
                instructions,
            } => Request::Change(Box::new(HeldScheduleChange {
                schedule_id: Some(schedule_id(id)?),
                configuration: configuration(name, rule, instructions)?,
            })),
            Input::SetEnabled {
                schedule_id: id,
                enabled,
            } => Request::SetEnabled(SetScheduleEnabledRequest {
                schedule_id: schedule_id(id)?,
                enabled,
            }),
            Input::Delete { schedule_id: id } => Request::Delete(ScheduleTarget {
                schedule_id: schedule_id(id)?,
            }),
            Input::ListRuns { schedule_id: id } => Request::ListRuns(ScheduleTarget {
                schedule_id: schedule_id(id)?,
            }),
        };
        Ok(ToolResolution::with_facts(
            request,
            ControllerAuthorizationFacts,
            semantic,
        ))
    }

    fn execute<'a>(
        &'a self,
        request: Request,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, Value> {
        Box::pin(async move {
            let key = self.context.receipt(&context, TOOL_NAME)?;
            let runtime = self.context.runtime().map_err(tool_error)?;
            let caller =
                ScheduleCaller::Contact(self.context.assistant_id.clone(), self.contact_id.clone());
            if runtime
                .contact_schedule_mode(&self.context.assistant_id, &self.contact_id)
                .await
                .map_err(tool_error)?
                .is_none()
            {
                return Err(ToolError::execution(
                    "scheduled tasks are not available in this chat now",
                ));
            }
            match request {
                Request::List => {
                    let listed = runtime
                        .list_schedules_as(&caller, ListSchedulesRequest::default())
                        .await
                        .map_err(tool_error)?;
                    Ok(
                        json!({ "schedules": listed.schedules.iter().map(brief).collect::<Vec<_>>() }),
                    )
                }
                Request::Change(change) => {
                    let gates = runtime
                        .delegate_gates(&self.context.assistant_id, &self.contact_id)
                        .await
                        .map_err(tool_error)?
                        .filter(|gates| gates.confirm_task);
                    match gates {
                        Some(gates) => {
                            let id = runtime
                                .hold_schedule_change(&self.context, gates, key, *change)
                                .await
                                .map_err(tool_error)?;
                            Ok(json!({
                                "status": "pending_owner_confirmation",
                                "confirmation_id": id,
                                "note": "Tell the contact it is waiting for confirmation. A receipt will tell you the outcome.",
                            }))
                        }
                        None => runtime
                            .apply_schedule_change(&caller, *change)
                            .await
                            .map(|plan| brief(&plan))
                            .map_err(tool_error),
                    }
                }
                Request::SetEnabled(request) => runtime
                    .set_schedule_enabled_as(&caller, request)
                    .await
                    .map(|plan| brief(&plan))
                    .map_err(tool_error),
                Request::Delete(request) => {
                    runtime
                        .delete_schedule_as(&caller, request.clone())
                        .await
                        .map_err(tool_error)?;
                    Ok(json!({ "schedule_id": request.schedule_id, "deleted": true }))
                }
                Request::ListRuns(target) => {
                    runtime
                        .get_schedule_as(&caller, target.clone())
                        .await
                        .map_err(tool_error)?;
                    let runs = runtime
                        .list_schedule_executions(ListScheduleExecutionsRequest {
                            schedule_id: target.schedule_id,
                            page: Some(assistant_protocol::ContextPageRequest {
                                offset: Some(0),
                                limit: Some(5),
                            }),
                        })
                        .await
                        .map_err(tool_error)?;
                    Ok(json!({ "runs": runs.executions }))
                }
            }
        })
    }
}

fn tool_error(error: RuntimeError) -> ToolError {
    ToolError::execution(error.to_protocol_info().message)
}

/// 分身看到的计划摘要：不含汇报目标等内部字段。
fn brief(plan: &ScheduleSnapshot) -> Value {
    let configuration = &plan.settings.configuration;
    let instructions = match &configuration.action {
        ScheduleAction::Agent { instructions, .. } => instructions.as_str(),
        ScheduleAction::Script { .. } => "",
    };
    json!({
        "schedule_id": plan.schedule_id,
        "name": configuration.name,
        "rule": configuration.rule,
        "instructions": instructions,
        "enabled": configuration.enabled,
        "next_run_at": plan.next_run_at,
        "blocked_reason": plan.blocked_reason,
    })
}

/// 时间规则的中文说明，供主人确认。
fn rule_text(rule: &ScheduleRule) -> String {
    match rule {
        ScheduleRule::Once { date, time } => format!("{date} {time}（一次）"),
        ScheduleRule::Daily { time } => format!("每天 {time}"),
        ScheduleRule::Weekly { weekdays, time } => {
            let days: Vec<_> = weekdays
                .iter()
                .map(|day| match day {
                    ScheduleWeekday::Monday => "一",
                    ScheduleWeekday::Tuesday => "二",
                    ScheduleWeekday::Wednesday => "三",
                    ScheduleWeekday::Thursday => "四",
                    ScheduleWeekday::Friday => "五",
                    ScheduleWeekday::Saturday => "六",
                    ScheduleWeekday::Sunday => "日",
                })
                .collect();
            format!("每周{} {time}", days.join("、"))
        }
    }
}

fn instructions_of(configuration: &ScheduleConfiguration) -> &str {
    match &configuration.action {
        ScheduleAction::Agent { instructions, .. } => instructions,
        ScheduleAction::Script { .. } => "",
    }
}

impl AssistantRuntime {
    /// 新建或按分身给出的名称、时间与内容整体替换；启停状态沿用原计划。
    pub(in crate::runtime) async fn apply_schedule_change(
        &self,
        caller: &ScheduleCaller,
        change: HeldScheduleChange,
    ) -> RuntimeResult<ScheduleSnapshot> {
        let Some(schedule_id) = change.schedule_id else {
            return self
                .create_schedule_as(
                    caller,
                    CreateScheduleRequest {
                        configuration: change.configuration,
                        report_target: None,
                    },
                )
                .await;
        };
        let current = self
            .get_schedule_as(
                caller,
                ScheduleTarget {
                    schedule_id: schedule_id.clone(),
                },
            )
            .await?;
        let mut settings = current.settings;
        let enabled = settings.configuration.enabled;
        settings.configuration = change.configuration;
        settings.configuration.enabled = enabled;
        self.update_schedule_as(
            caller,
            UpdateScheduleRequest {
                schedule_id,
                settings,
                expected_settings: None,
            },
        )
        .await
    }

    /// 关卡一：登记一项新建或修改；同一工具调用重试返回原确认 ID。修改先核对目标仍属于本联系人。
    async fn hold_schedule_change(
        self: &Arc<Self>,
        context: &ReceptionToolContext,
        gates: DelegateGates,
        key: IdempotencyKey,
        change: HeldScheduleChange,
    ) -> RuntimeResult<AssistantConfirmationId> {
        if let Some(existing) = self.contact_confirmations.existing_by_receipt(
            AssistantConfirmationKind::Delegation,
            context.session.id(),
            &key,
        )? {
            return Ok(existing);
        }
        let caller = ScheduleCaller::Contact(
            context.assistant_id.clone(),
            gates.contact.contact_id.clone(),
        );
        let heading = match &change.schedule_id {
            None => {
                let owner = caller.new_owner();
                if self.contact_schedule_count(&owner).await?
                    >= crate::runtime::schedule::MAX_CONTACT_SCHEDULES
                {
                    return Err(RuntimeError::InvalidRequest {
                        reason: "这位联系人的定时任务已达 10 个，请先删除不用的任务",
                    });
                }
                "新建定时任务".to_owned()
            }
            Some(id) => {
                let current = self
                    .get_schedule_as(
                        &caller,
                        ScheduleTarget {
                            schedule_id: id.clone(),
                        },
                    )
                    .await?;
                format!("修改定时任务「{}」", current.settings.configuration.name)
            }
        };
        let message = format!(
            "{heading}\n名称：{}\n时间：{}\n每次要做的事：\n{}",
            change.configuration.name,
            rule_text(&change.configuration.rule),
            instructions_of(&change.configuration),
        );
        let contact_name = super::tools::confirmation_name(context, self, &gates.contact).await?;
        let (created_at_ms, expires_at_ms, deadline) = confirmation_expiry(self)?;
        let entry = PendingConfirmation {
            confirmation_id: new_confirmation_id()?,
            assistant_id: context.assistant_id.clone(),
            kind: AssistantConfirmationKind::Delegation,
            purpose: AssistantConfirmationPurpose::Schedule,
            route: PendingRoute::ScheduleChange {
                change: Box::new(change),
            },
            contact_id: gates.contact.contact_id.clone(),
            contact_name,
            platform: gates.platform,
            source_session_id: context.session.id().clone(),
            target_session_id: context.session.id().clone(),
            tool_receipt: key,
            message,
            files: Vec::new(),
            created_at_ms,
            expires_at_ms,
            deadline,
        };
        let (id, inserted) = self.contact_confirmations.insert_or_existing(entry)?;
        if inserted {
            self.ensure_confirmation_expiry_worker();
            self.publish(RuntimeEvent::AssistantConfirmationsChanged {
                assistant_id: context.assistant_id.clone(),
            });
        }
        Ok(id)
    }

    /// 处理关卡一的定时任务：先按分身的范围写入（写入自带门禁），再持门禁给接待会话回执。
    pub(super) async fn resolve_schedule_change(
        &self,
        entry: PendingConfirmation,
        action: AssistantConfirmationAction,
    ) -> RuntimeResult<ResolveAssistantConfirmationResult> {
        let PendingRoute::ScheduleChange { change } = &entry.route else {
            return Err(RuntimeError::InternalStateUnavailable {
                component: "schedule confirmation route",
            });
        };
        let (outcome, status, guidance, detail) = match action {
            AssistantConfirmationAction::Reject { reason } => (
                AssistantConfirmationOutcome::Rejected,
                "rejected",
                "The owner did not approve this scheduled task, so nothing changed. Tell the contact politely; if the owner gave a reason, you may adjust the task accordingly and submit it again.",
                reason
                    .filter(|text| !text.trim().is_empty())
                    .map(Value::String),
            ),
            AssistantConfirmationAction::Approve { .. }
            | AssistantConfirmationAction::Send { .. } => {
                let mut configuration = change.configuration.clone();
                let mut edited = false;
                if let AssistantConfirmationAction::Send { text: Some(text) } = &action
                    && let ScheduleAction::Agent { instructions, .. } = &mut configuration.action
                {
                    edited = instructions.trim() != text.trim();
                    *instructions = text.trim().to_owned();
                }
                let caller =
                    ScheduleCaller::Contact(entry.assistant_id.clone(), entry.contact_id.clone());
                let applied = self
                    .apply_schedule_change(
                        &caller,
                        HeldScheduleChange {
                            schedule_id: change.schedule_id.clone(),
                            configuration,
                        },
                    )
                    .await;
                match applied {
                    Ok(plan) => (
                        AssistantConfirmationOutcome::Forwarded,
                        "approved",
                        if edited {
                            "The owner changed what each run does, then approved; the scheduled task is saved as shown, which differs from what you submitted. Tell the contact when it runs and what it now does according to the saved instructions, and that this was adjusted from their request."
                        } else {
                            "The owner approved and the scheduled task is saved as shown. Tell the contact briefly what will happen and when."
                        },
                        Some(brief(&plan)),
                    ),
                    Err(error) => (
                        AssistantConfirmationOutcome::Forwarded,
                        "failed",
                        "The owner approved, but the scheduled task could not be saved. Tell the contact and follow the reason, for example by removing unused tasks first.",
                        Some(Value::String(error.to_protocol_info().message)),
                    ),
                }
            }
        };
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let _assistants = self.assistant_mutation_gate.lock().await;
        let _binding = self.model_binding_gate.read().await;
        self.confirmation_receipt_locked(&entry, "scheduled_task", status, guidance, detail)
            .await?;
        self.publish(RuntimeEvent::AssistantConfirmationsChanged {
            assistant_id: entry.assistant_id.clone(),
        });
        Ok(ResolveAssistantConfirmationResult {
            confirmation_id: entry.confirmation_id,
            outcome,
        })
    }

    /// 关卡二：登记一次执行结果，主人放行后才送回接待会话。同一执行重复登记时沿用原项。
    pub(in crate::runtime) async fn hold_schedule_report(
        self: &Arc<Self>,
        execution: &ScheduleExecution,
        reception: SessionId,
        summary: String,
        gates: DelegateGates,
    ) -> RuntimeResult<()> {
        let key = IdempotencyKey::new(format!(
            "schedule-report-{}",
            execution.summary.execution_id
        ))
        .map_err(|_| RuntimeError::InternalStateUnavailable {
            component: "schedule report confirmation key",
        })?;
        if self
            .contact_confirmations
            .existing_by_receipt(AssistantConfirmationKind::Delivery, &reception, &key)?
            .is_some()
        {
            return Ok(());
        }
        let (created_at_ms, expires_at_ms, deadline) = confirmation_expiry(self)?;
        let assistant_id = gates.contact.assistant_id.clone();
        let entry = PendingConfirmation {
            confirmation_id: new_confirmation_id()?,
            assistant_id: assistant_id.clone(),
            kind: AssistantConfirmationKind::Delivery,
            purpose: AssistantConfirmationPurpose::WorkResult,
            route: PendingRoute::ScheduleReport,
            contact_id: gates.contact.contact_id.clone(),
            contact_name: gates.contact.display_name.clone(),
            platform: gates.platform,
            source_session_id: reception.clone(),
            target_session_id: reception,
            tool_receipt: key,
            message: summary,
            files: Vec::new(),
            created_at_ms,
            expires_at_ms,
            deadline,
        };
        let (_, inserted) = self.contact_confirmations.insert_or_existing(entry)?;
        if inserted {
            self.ensure_confirmation_expiry_worker();
            self.publish(RuntimeEvent::AssistantConfirmationsChanged { assistant_id });
        }
        Ok(())
    }

    /// 关卡二放行：把报告正文作为内部消息写入接待会话；主人修改时替换正文。调用方已持有外部门禁。
    pub(super) async fn release_schedule_report_locked(
        &self,
        entry: &PendingConfirmation,
        text: Option<String>,
    ) -> RuntimeResult<()> {
        let body = match text.filter(|text| !text.trim().is_empty()) {
            Some(edited) => format!("{}\n{}", super::work_gate::OWNER_EDITED, edited.trim()),
            None => entry.message.clone(),
        };
        self.reception_notice_locked(
            entry,
            "release",
            format!(
                "Result of a scheduled task you set up for this contact, released by the owner. Send the contact what matters via publish_message, or finish with NO_REPLY if there is nothing worth sending.\n{body}"
            ),
        )
        .await
    }

    /// 拒绝或到期：告诉接待会话结果，调用方已持有外部门禁。
    pub(super) async fn decline_schedule_locked(
        &self,
        entry: &PendingConfirmation,
        expired: bool,
        reason: Option<String>,
    ) -> RuntimeResult<()> {
        let report = matches!(entry.route, PendingRoute::ScheduleReport);
        let (status, guidance) = match (report, expired) {
            (true, false) => (
                "rejected",
                "The owner did not approve this run's result of a scheduled task, so it was not passed to you. Do not mention it to the contact unless they ask; finish with NO_REPLY.",
            ),
            (true, true) => (
                "expired",
                "A run's result of a scheduled task expired while waiting for the owner and was not passed to you. Finish with NO_REPLY unless the contact asks about it.",
            ),
            (false, false) => (
                "rejected",
                "The owner did not approve this scheduled task, so nothing changed. Tell the contact politely; if the owner gave a reason, you may adjust the task accordingly and submit it again.",
            ),
            (false, true) => (
                "expired",
                "This scheduled task change expired while waiting for the owner, so nothing changed. Tell the contact politely and offer to submit it again.",
            ),
        };
        self.confirmation_receipt_locked(
            entry,
            "scheduled_task",
            status,
            guidance,
            reason.map(Value::String),
        )
        .await
    }

    /// 定时任务与订阅的确认回执；`kind` 说明是哪一类。
    pub(super) async fn confirmation_receipt_locked(
        &self,
        entry: &PendingConfirmation,
        kind: &str,
        status: &str,
        guidance: &str,
        detail: Option<Value>,
    ) -> RuntimeResult<()> {
        let mut payload = json!({
            "confirmation_id": entry.confirmation_id,
            "kind": kind,
            "outcome": status,
        });
        if let Some(detail) = detail {
            payload["detail"] = detail;
        }
        self.reception_notice_locked(
            entry,
            "receipt",
            format!(
                "Internal confirmation receipt from the owner for confirmation {}. {guidance}\n{payload}",
                entry.confirmation_id
            ),
        )
        .await
    }

    /// 写入一条只给分身看的内部消息并唤醒接待会话；同一确认的同一用途只写一次。
    async fn reception_notice_locked(
        &self,
        entry: &PendingConfirmation,
        purpose: &str,
        text: String,
    ) -> RuntimeResult<()> {
        let key = IdempotencyKey::new(format!("confirmation:{}:{purpose}", entry.confirmation_id))
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "confirmation notice key",
            })?;
        let (message, _) = InternalBoundaryCoordinator::hidden_message(InternalBoundaryRequest {
            source: InternalBoundarySource::ContactConfirmationReceipt,
            text,
        })?;
        let envelope = CrossSessionInputEnvelope {
            binding: CrossSessionInputBinding::ContactConfirmationReceipt {
                confirmation_id: entry.confirmation_id.clone(),
                contact_id: entry.contact_id.clone(),
            },
            chain_id: None,
            reply_route: Default::default(),
        };
        let reception = self
            .session_loader
            .prepare_scoped(&entry.source_session_id, true)
            .await?;
        let _gate = reception.mutation().await;
        reception.ensure_healthy()?;
        let input = self
            .assistant_internal_input(&reception, message, key, envelope)
            .await?;
        let accepted = self.store.accept_input(input).await.map_err(|error| {
            RuntimeError::from_store("accept schedule confirmation notice", error)
        })?;
        if !accepted.is_duplicate() {
            let mut state = reception.lock_state()?;
            projection::project_accepted_input(&mut state, accepted, None)?;
            state.resume_required = false;
        }
        drop(_gate);
        self.wake_queue(reception)
    }
}

/// 本联系人的方式是否装配计划工具：仅答复不装配。
pub(in crate::runtime) fn schedules_enabled(mode: AssistantReceptionMode) -> bool {
    mode != AssistantReceptionMode::ReplyOnly
}
