//! 计划的调用方范围与归属规则。
//!
//! 公共命令（定时任务页、助理右侧栏）与会话内的计划工具看到的计划不同：协作会话只管理主人的
//! 计划，助理主控只管理本助理的计划。范围不符的计划一律按「不存在」处理，不暴露其他归属。

use assistant_protocol::{
    AssistantId, ScheduleAction, ScheduleExecutionReason, ScheduleOwner, ScheduleReportTarget,
    ScheduleSettings, SessionId, SessionLifecycle,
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
}

impl ScheduleCaller {
    /// 列表的归属过滤。客户端使用请求中的筛选，缺省为主人的计划。
    pub(super) fn list_owner(&self, requested: Option<ScheduleOwner>) -> ScheduleOwner {
        match self {
            Self::Client => requested.unwrap_or_default(),
            Self::Session(_) => ScheduleOwner::User,
            Self::Assistant(id) => ScheduleOwner::Assistant {
                assistant_id: id.clone(),
            },
        }
    }

    /// 新建计划的归属。
    pub(super) fn new_owner(&self) -> ScheduleOwner {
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
        let ScheduleOwner::Assistant { assistant_id } = owner else {
            return Ok(());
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
        }
    }

    /// 计划虽启用但不会执行的原因。只由当前状态推导，不持久化。
    pub(super) async fn schedule_blocked_reason(
        &self,
        owner: &ScheduleOwner,
        settings: &ScheduleSettings,
    ) -> RuntimeResult<Option<ScheduleExecutionReason>> {
        let ScheduleOwner::Assistant { assistant_id } = owner else {
            return Ok(None);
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
    ) -> RuntimeResult<Option<AssistantId>> {
        Ok(self
            .store
            .get_schedule(schedule_id.clone())
            .await
            .map_err(|error| RuntimeError::from_store("read schedule owner", error))?
            .and_then(|plan| match plan.owner {
                ScheduleOwner::User => None,
                ScheduleOwner::Assistant { assistant_id } => Some(assistant_id),
            }))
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

    /// 删除助理前展示的计划影响：名下计划数，以及以它为汇报目标的主人计划数。
    pub(in crate::runtime) async fn assistant_schedule_impact(
        &self,
        id: &AssistantId,
    ) -> RuntimeResult<(u64, u64)> {
        let owned = self
            .store
            .list_schedules(
                0,
                1,
                Some(ScheduleOwner::Assistant {
                    assistant_id: id.clone(),
                }),
            )
            .await
            .map_err(|error| RuntimeError::from_store("count assistant schedules", error))?
            .page
            .total;
        let target = ScheduleReportTarget::Assistant {
            assistant_id: id.clone(),
        };
        let mut reporting = 0_u64;
        let mut offset = 0;
        loop {
            let page = self
                .store
                .list_schedules(offset, 200, Some(ScheduleOwner::User))
                .await
                .map_err(|error| RuntimeError::from_store("count reporting schedules", error))?;
            let count = page.schedules.len() as u32;
            reporting += page
                .schedules
                .iter()
                .filter(|plan| !plan.deleting && plan.settings.report_target == target)
                .count() as u64;
            offset += count;
            if count == 0 || offset >= page.page.total {
                break;
            }
        }
        Ok((u64::from(owned), reporting))
    }

    /// 删除助理时写入名下计划的删除标记并取消其监督者；返回这些计划，供调用方等待清理。
    ///
    /// 调用方已提交助理的删除标记并持有生命周期写门禁；这里只取计划变更门禁，不等待清理。
    pub(in crate::runtime) async fn stop_assistant_schedules(
        &self,
        id: &AssistantId,
    ) -> RuntimeResult<Vec<assistant_protocol::ScheduleId>> {
        let owner = ScheduleOwner::Assistant {
            assistant_id: id.clone(),
        };
        let _mutation = self.schedule_mutation_gate.lock().await;
        let mut plans = Vec::new();
        let mut offset = 0;
        loop {
            let page = self
                .store
                .list_schedules(offset, 200, Some(owner.clone()))
                .await
                .map_err(|error| RuntimeError::from_store("list assistant schedules", error))?;
            let count = page.schedules.len() as u32;
            plans.extend(page.schedules.into_iter().map(|plan| plan.schedule_id));
            offset += count;
            if count == 0 || offset >= page.page.total {
                break;
            }
        }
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
