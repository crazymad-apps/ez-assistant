//! 计划的调用方范围与归属规则。
//!
//! 公共命令（定时任务页、助理右侧栏）与会话内的计划工具看到的计划不同：协作会话只管理主人的
//! 计划，助理主控只管理本助理的计划，接待会话只管理本联系人的计划。范围不符的计划一律按
//! 「不存在」处理，不暴露其他归属。

use assistant_protocol::{
    AssistantContactId, AssistantId, AssistantReceptionMode, ScheduleAction,
    ScheduleExecutionReason, ScheduleOwner, ScheduleReportTarget, ScheduleSettings, SessionId,
    SessionLifecycle,
};

use super::super::{AssistantRuntime, assistant::lookup_assistant};
use crate::{AssistantLookup, RuntimeError, RuntimeResult, SessionRole, StoredSchedule};

/// 发起计划操作的一方。只在 Runtime 内部区分，不进入应用协议。
#[derive(Clone, Debug)]
pub(in crate::runtime) enum ScheduleCaller {
    /// 已认证客户端：可见全部归属，按请求筛选；不能改写助理计划的定义。
    Client,
    /// 协作会话中的计划工具：只管理主人的计划，新建时缺省汇报给本会话。
    Session(SessionId),
    /// 助理主控中的计划工具：只管理本助理的计划，汇报目标固定为本助理。
    Assistant(AssistantId),
    /// 接待会话中的计划工具：只管理本联系人的计划，汇报目标固定为本联系人的接待会话。
    Contact(AssistantId, AssistantContactId),
}

/// 每位联系人（每个群）未结束的计划上限；已结束的一次性计划不计。
pub(in crate::runtime) const MAX_CONTACT_SCHEDULES: usize = 10;

impl ScheduleCaller {
    /// 列表的归属过滤。客户端使用请求中的筛选，缺省为主人的计划。
    pub(super) fn list_owner(&self, requested: Option<ScheduleOwner>) -> ScheduleOwner {
        match self {
            Self::Client => requested.unwrap_or_default(),
            Self::Session(_) => ScheduleOwner::User,
            Self::Assistant(id) => ScheduleOwner::Assistant {
                assistant_id: id.clone(),
            },
            Self::Contact(assistant_id, contact_id) => ScheduleOwner::Contact {
                assistant_id: assistant_id.clone(),
                contact_id: contact_id.clone(),
            },
        }
    }

    /// 新建计划的归属。
    pub(in crate::runtime) fn new_owner(&self) -> ScheduleOwner {
        self.list_owner(None)
    }

    pub(super) fn can_see(&self, owner: &ScheduleOwner) -> bool {
        matches!(self, Self::Client) || self.list_owner(None) == *owner
    }

    /// 按调用方补全或固定汇报目标：协作会话缺省汇报给本会话，助理计划只汇报给本助理。
    pub(super) fn report_target(
        &self,
        requested: Option<ScheduleReportTarget>,
    ) -> ScheduleReportTarget {
        match self {
            Self::Client => requested.unwrap_or_default(),
            Self::Session(session_id) => requested.unwrap_or(ScheduleReportTarget::Session {
                session_id: session_id.clone(),
            }),
            Self::Assistant(assistant_id) => ScheduleReportTarget::Assistant {
                assistant_id: assistant_id.clone(),
            },
            Self::Contact(assistant_id, contact_id) => ScheduleReportTarget::Contact {
                assistant_id: assistant_id.clone(),
                contact_id: contact_id.clone(),
            },
        }
    }
}

impl AssistantRuntime {
    /// 读取调用方可见的计划；范围不符与不存在返回同一错误。
    pub(super) async fn load_visible_schedule(
        &self,
        caller: &ScheduleCaller,
        schedule_id: assistant_protocol::ScheduleId,
    ) -> RuntimeResult<StoredSchedule> {
        let plan = self.load_schedule(schedule_id).await?;
        if !caller.can_see(&plan.owner) {
            return Err(RuntimeError::ScheduleNotFound);
        }
        Ok(plan)
    }

    /// 助理计划的定义规则：受限助理不用脚本，模型跟随助理，专业智能体限于已配备范围。
    pub(super) async fn check_plan_owner_rules(
        &self,
        owner: &ScheduleOwner,
        settings: &ScheduleSettings,
    ) -> RuntimeResult<()> {
        let assistant_id = match owner {
            ScheduleOwner::User => return Ok(()),
            ScheduleOwner::Assistant { assistant_id } => assistant_id,
            ScheduleOwner::Contact { .. } => return contact_plan_rules(settings),
        };
        let assistant = lookup_assistant(
            self.store.as_ref(),
            AssistantLookup::Id(assistant_id.clone()),
        )
        .await?
        .ok_or(RuntimeError::AssistantNotFound)?
        .item
        .assistant;
        match &settings.configuration.action {
            ScheduleAction::Script { .. } if assistant.capabilities.deny_shell => {
                Err(RuntimeError::InvalidRequest {
                    reason: "已禁止 Shell 的助理不能使用脚本型计划",
                })
            }
            ScheduleAction::Script { .. } => Ok(()),
            ScheduleAction::Agent {
                custom_agent,
                model_selection,
                ..
            } => {
                // 助理名下的会话在领取输入前按助理的模型对齐，计划另指定的模型不会生效。
                if model_selection.is_some() {
                    return Err(RuntimeError::InvalidRequest {
                        reason: "助理的计划使用助理的工作模型，不能另行指定",
                    });
                }
                if custom_agent
                    .as_ref()
                    .is_some_and(|agent| !assistant.specialist_agents.contains(agent))
                {
                    return Err(RuntimeError::InvalidRequest {
                        reason: "助理未配备指定来源的专业智能体",
                    });
                }
                Ok(())
            }
        }
    }

    /// 汇报目标必须是活动中的协作会话或未在删除的助理。只在目标变化时校验，
    /// 未改目标的编辑不因目标稍后失效而被拒绝（失效由 Runtime 另行改写为不汇报）。
    pub(super) async fn validate_report_target(
        &self,
        target: &ScheduleReportTarget,
    ) -> RuntimeResult<()> {
        match target {
            ScheduleReportTarget::None => Ok(()),
            ScheduleReportTarget::Session { session_id } => {
                let invalid = || RuntimeError::InvalidRequest {
                    reason: "汇报目标需要是活动中的协作会话",
                };
                if super::is_scheduled_session(session_id) {
                    return Err(invalid());
                }
                let session = self.session(session_id).await.map_err(|_| invalid())?;
                let active = session.lock_state()?.lifecycle == SessionLifecycle::Active;
                if session.assistant_id.is_some()
                    || session.role()? != SessionRole::Standard
                    || !active
                {
                    return Err(invalid());
                }
                Ok(())
            }
            ScheduleReportTarget::Assistant { assistant_id } => {
                match lookup_assistant(
                    self.store.as_ref(),
                    AssistantLookup::Id(assistant_id.clone()),
                )
                .await
                {
                    Ok(Some(_)) => Ok(()),
                    Ok(None) | Err(RuntimeError::AssistantDeleting) => {
                        Err(RuntimeError::InvalidRequest {
                            reason: "汇报目标助理不存在或正在删除",
                        })
                    }
                    Err(other) => Err(other),
                }
            }
            ScheduleReportTarget::Contact {
                assistant_id,
                contact_id,
            } => {
                if self
                    .contact_reception_session(assistant_id, contact_id)
                    .await?
                    .is_none()
                {
                    return Err(RuntimeError::InvalidRequest {
                        reason: "汇报目标联系人不存在或没有接待会话",
                    });
                }
                Ok(())
            }
        }
    }

    /// 联系人当前的接待会话；联系人不存在或尚无接待会话时为空。
    pub(in crate::runtime) async fn contact_reception_session(
        &self,
        assistant_id: &AssistantId,
        contact_id: &AssistantContactId,
    ) -> RuntimeResult<Option<SessionId>> {
        Ok(self
            .store
            .assistant_contacts(assistant_id.clone())
            .await
            .map_err(|e| RuntimeError::from_store("read schedule contact", e))?
            .into_iter()
            .find(|contact| &contact.contact_id == contact_id)
            .and_then(|contact| contact.reception_session_id))
    }

    /// 联系人的计划能否执行：接待开启且为委托办理或自行办理、渠道未停用时返回当前接待方式。
    /// 网络暂时断开不算不可用，结果仍会送回接待会话，由渠道恢复后发出。
    pub(in crate::runtime) async fn contact_schedule_mode(
        &self,
        assistant_id: &AssistantId,
        contact_id: &AssistantContactId,
    ) -> RuntimeResult<Option<AssistantReceptionMode>> {
        let Some(contact) = self
            .store
            .assistant_contacts(assistant_id.clone())
            .await
            .map_err(|e| RuntimeError::from_store("read schedule contact", e))?
            .into_iter()
            .find(|contact| &contact.contact_id == contact_id)
        else {
            return Ok(None);
        };
        let Some(channel) = self
            .store
            .assistant_channels()
            .await
            .map_err(|e| RuntimeError::from_store("read schedule channel", e))?
            .into_iter()
            .find(|channel| channel.channel_id == contact.channel_id)
        else {
            return Ok(None);
        };
        let reception = contact.reception(&channel);
        let usable = channel.stopped_at_ms.is_none()
            && contact.reception_session_id.is_some()
            && reception.enabled
            && reception.mode != AssistantReceptionMode::ReplyOnly;
        Ok(usable.then_some(reception.mode))
    }

    /// 本联系人未结束的计划数：排除删除中与已触发的一次性计划。
    pub(in crate::runtime) async fn contact_schedule_count(
        &self,
        owner: &ScheduleOwner,
    ) -> RuntimeResult<usize> {
        let page = self
            .store
            .list_schedules(0, u32::MAX, Some(owner.clone()))
            .await
            .map_err(|error| RuntimeError::from_store("count contact schedules", error))?;
        Ok(page
            .schedules
            .iter()
            .filter(|plan| !plan.deleting && !plan.once_triggered)
            .count())
    }

    /// 计划虽启用但不会执行的原因。只由当前状态推导，不持久化。
    pub(super) async fn schedule_blocked_reason(
        &self,
        owner: &ScheduleOwner,
        settings: &ScheduleSettings,
    ) -> RuntimeResult<Option<ScheduleExecutionReason>> {
        let assistant_id = match owner {
            ScheduleOwner::User => return Ok(None),
            ScheduleOwner::Assistant { assistant_id } => assistant_id,
            ScheduleOwner::Contact {
                assistant_id,
                contact_id,
            } => {
                let ready = self
                    .contact_schedule_mode(assistant_id, contact_id)
                    .await?
                    .is_some();
                return Ok((!ready).then_some(ScheduleExecutionReason::ReceptionUnavailable));
            }
        };
        if !matches!(settings.configuration.action, ScheduleAction::Script { .. }) {
            return Ok(None);
        }
        let denied = match lookup_assistant(
            self.store.as_ref(),
            AssistantLookup::Id(assistant_id.clone()),
        )
        .await
        {
            Ok(Some(row)) => row.item.assistant.capabilities.deny_shell,
            // 删除中或已删除的助理，其计划由删除流程清理，这里不额外推导原因。
            Ok(None) | Err(RuntimeError::AssistantDeleting) => false,
            Err(other) => return Err(other),
        };
        Ok(denied.then_some(ScheduleExecutionReason::ShellDenied))
    }

    /// 执行开始时读取计划归属。计划已不存在（并发删除）时按主人的计划继续，由删除流程收尾。
    pub(super) async fn schedule_owner_for_execution(
        &self,
        schedule_id: &assistant_protocol::ScheduleId,
    ) -> RuntimeResult<ScheduleOwner> {
        Ok(self
            .store
            .get_schedule(schedule_id.clone())
            .await
            .map_err(|error| RuntimeError::from_store("read schedule owner", error))?
            .map(|plan| plan.owner)
            .unwrap_or_default())
    }

    /// 脚本执行前按当前设置判定：助理已开启「禁止 Shell」时不启动进程。
    /// 设置无法读取时同样不启动，宁可跳过一次也不越过限制。
    pub(super) async fn assistant_denies_shell(&self, owner: Option<&AssistantId>) -> bool {
        let Some(owner) = owner else { return false };
        match lookup_assistant(self.store.as_ref(), AssistantLookup::Id(owner.clone())).await {
            Ok(Some(row)) => row.item.assistant.capabilities.deny_shell,
            Ok(None) | Err(_) => true,
        }
    }

    /// 汇报目标失效后，把仍指向它的计划改为不汇报并标记失效。
    ///
    /// 在目标的归档、删除或助理删除标记已可靠提交之后调用。失败只记录诊断，不回滚调用方
    /// 已完成的操作：投递时会再次核对目标，失效目标的结果不会送出（见 `report_session`）。
    pub(in crate::runtime) async fn invalidate_report_targets(&self, target: ScheduleReportTarget) {
        match self.store.invalidate_schedule_targets(target).await {
            Ok(0) => {}
            Ok(changed) => {
                eprintln!("event=schedule_report_targets_invalidated count={changed}");
                self.schedule_changed();
            }
            Err(error) => {
                eprintln!("event=schedule_report_targets_invalidation_failed error={error}")
            }
        }
    }

    /// 删除助理前展示的计划影响：名下计划数（含其联系人的任务），以及以它为汇报目标的主人计划数。
    pub(in crate::runtime) async fn assistant_schedule_impact(
        &self,
        id: &AssistantId,
    ) -> RuntimeResult<(u64, u64)> {
        let target = ScheduleReportTarget::Assistant {
            assistant_id: id.clone(),
        };
        let (mut owned, mut reporting) = (0, 0);
        for plan in self.all_schedules().await? {
            if owned_by_assistant(&plan.owner, id) {
                owned += 1;
            } else if plan.owner == ScheduleOwner::User
                && !plan.deleting
                && plan.settings.report_target == target
            {
                reporting += 1;
            }
        }
        Ok((owned, reporting))
    }

    /// 全部归属的计划，逐页读完。
    async fn all_schedules(&self) -> RuntimeResult<Vec<StoredSchedule>> {
        let mut plans = Vec::new();
        loop {
            let page = self
                .store
                .list_schedules(plans.len() as u32, 200, None)
                .await
                .map_err(|error| RuntimeError::from_store("list all schedules", error))?;
            let count = page.schedules.len();
            plans.extend(page.schedules);
            if count == 0 || plans.len() as u32 >= page.page.total {
                return Ok(plans);
            }
        }
    }

    /// 删除助理时写入名下计划（含其联系人的任务）的删除标记并取消其监督者；返回这些计划，供调用方等待清理。
    ///
    /// 调用方已提交助理的删除标记并持有生命周期写门禁；这里只取计划变更门禁，不等待清理。
    pub(in crate::runtime) async fn stop_assistant_schedules(
        &self,
        id: &AssistantId,
    ) -> RuntimeResult<Vec<assistant_protocol::ScheduleId>> {
        let _mutation = self.schedule_mutation_gate.lock().await;
        let plans: Vec<_> = self
            .all_schedules()
            .await?
            .into_iter()
            .filter(|plan| owned_by_assistant(&plan.owner, id))
            .map(|plan| plan.schedule_id)
            .collect();
        for plan in &plans {
            self.store
                .mark_schedule_deleting(plan.clone())
                .await
                .map_err(|error| {
                    RuntimeError::from_store("mark assistant schedule deletion", error)
                })?;
            self.scheduler.cancel_plan(plan);
        }
        if !plans.is_empty() {
            self.schedule_changed();
        }
        Ok(plans)
    }
}

/// 计划是否随该助理一并删除：助理自己的计划与其联系人的任务。
fn owned_by_assistant(owner: &ScheduleOwner, id: &AssistantId) -> bool {
    match owner {
        ScheduleOwner::User => false,
        ScheduleOwner::Assistant { assistant_id } | ScheduleOwner::Contact { assistant_id, .. } => {
            assistant_id == id
        }
    }
}

/// 联系人的计划只能是 Agent 型，模型与专业智能体跟随助理，不另行指定。
fn contact_plan_rules(settings: &ScheduleSettings) -> RuntimeResult<()> {
    match &settings.configuration.action {
        ScheduleAction::Script { .. } => Err(RuntimeError::InvalidRequest {
            reason: "联系人的定时任务不能使用脚本",
        }),
        ScheduleAction::Agent {
            custom_agent,
            model_selection,
            ..
        } if custom_agent.is_some() || model_selection.is_some() => {
            Err(RuntimeError::InvalidRequest {
                reason: "联系人的定时任务使用助理的工作模型，不能另行指定模型或专业智能体",
            })
        }
        ScheduleAction::Agent { .. } => Ok(()),
    }
}
