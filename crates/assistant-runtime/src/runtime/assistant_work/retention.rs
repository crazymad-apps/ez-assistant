//! 工作会话的闲置归档与派工恢复（v0.37.2 F04）。
//!
//! 定期检查把超过 7 天没有活动、也没有未完事项的工作会话归档；派工写入前按需恢复。
//! 归档只改变会话状态，对话、文件和工作区都保留。

use std::{sync::Arc, time::Duration};

use assistant_protocol::{AssistantContactId, AssistantId, RuntimeEvent, SessionLifecycle};

use super::is_work_session;
use crate::{
    IdleWorkSession, IdleWorkSessionQuery, RuntimeError, RuntimeResult, SessionSummaryQuery,
    goal::GoalState,
    runtime::{AssistantRuntime, now_ms},
    session::SessionController,
};

/// 首次检查前的等待。长期运行脚本的会话可能很久没有 Run，Host 刚启动时脚本已停，
/// 先让重启提醒送达，由助理决定是否继续。
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(10 * 60);
const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
const IDLE_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const PAGE_SIZE: u32 = 50;

impl AssistantRuntime {
    /// Host 在本用户域就绪后调用一次；重复调用不会启动第二个监督者。
    pub fn start_work_session_archiving(self: &Arc<Self>) {
        if self
            .work_archiving_started
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        let weak = Arc::downgrade(self);
        let cancel = self.root_cancellation.clone();
        self.tasks.spawn_passive(
            async move {
                let mut delay = FIRST_CHECK_DELAY;
                loop {
                    tokio::select! {
                        () = cancel.cancelled() => break,
                        () = tokio::time::sleep(delay) => {}
                    }
                    delay = CHECK_INTERVAL;
                    let Some(runtime) = weak.upgrade() else {
                        break;
                    };
                    let result = match now_ms() {
                        Ok(now) => runtime.archive_idle_work_sessions(now).await,
                        Err(error) => Err(error),
                    };
                    if let Err(error) = result {
                        eprintln!("event=work_session_archive_scan_failed error={error}");
                    }
                }
            },
            async {},
        );
    }

    /// 检查一遍全部助理的闲置工作会话；单个会话失败不影响其他会话，下次检查重试。
    pub(crate) async fn archive_idle_work_sessions(&self, now: i64) -> RuntimeResult<()> {
        let updated_before_ms = now.saturating_sub(IDLE_MS);
        let mut after = None;
        loop {
            let page = self
                .store
                .idle_work_sessions(IdleWorkSessionQuery {
                    updated_before_ms,
                    after: after.take(),
                    limit: PAGE_SIZE,
                })
                .await
                .map_err(|e| RuntimeError::from_store("list idle work sessions", e))?;
            let is_last = page.len() < PAGE_SIZE as usize;
            for row in &page {
                // 逐个取门禁，避免整轮检查挡住等待写门禁的删除等操作。
                let _operation = self.operation_gate.read().await;
                self.ensure_running()?;
                if let Err(error) = self.archive_if_idle(row, updated_before_ms, now).await {
                    eprintln!(
                        "event=work_session_auto_archive_failed session_id={} error={error}",
                        row.session_id
                    );
                }
            }
            // 用游标继续，被跳过的会话不会挡住后面的。
            after = page.into_iter().last();
            if is_last {
                return Ok(());
            }
        }
    }

    async fn archive_if_idle(
        &self,
        row: &IdleWorkSession,
        updated_before_ms: i64,
        now: i64,
    ) -> RuntimeResult<()> {
        let target = self
            .session_loader
            .prepare_scoped(&row.session_id, true)
            .await?;
        let _mutation = target.mutation().await;
        if target.ensure_active().is_err()
            || target.ensure_healthy().is_err()
            || target.ensure_idle().is_err()
            || self.assistant_session_busy(&target, true)?
        {
            return Ok(());
        }
        {
            let state = target.lock_state()?;
            let goal_running = state
                .goal
                .as_ref()
                .is_some_and(|goal| goal.state == GoalState::Running);
            if goal_running || state.updated_at_ms >= updated_before_ms {
                return Ok(());
            }
        }
        self.commit_work_session_archive(&target, now).await
    }

    /// 写入归档并同步内存。调用方持有目标的变更锁，并已处理未完的执行。
    pub(super) async fn commit_work_session_archive(
        &self,
        target: &SessionController,
        now: i64,
    ) -> RuntimeResult<()> {
        self.set_work_session_archive(target, true, now).await?;
        self.ui_tools.retire_session(target.id());
        self.ui_app_context.retire_session(target.id());
        Ok(())
    }

    /// 派工写入前恢复已归档的工作会话；未归档时不做任何事。调用方持有目标的变更锁。
    ///
    /// 不取 `assistant_mutation_gate`：确认放行先取该锁再取会话锁，这里反向获取会死锁。
    /// 并发恢复因此可能略微超过活动上限。
    pub(in crate::runtime) async fn reactivate_work_session(
        &self,
        target: &SessionController,
    ) -> RuntimeResult<()> {
        {
            let state = target.lock_state()?;
            if state.lifecycle != SessionLifecycle::Archived || state.assistant_deleting {
                return Ok(());
            }
        }
        let owner = target
            .assistant_id
            .as_ref()
            .ok_or(RuntimeError::ControllerUnavailable)?;
        if self
            .active_work_sessions(owner, target.contact_id.as_ref())
            .await?
            .len()
            >= crate::MAX_ASSISTANT_WORK_SESSIONS
        {
            return Err(work_session_limit());
        }
        self.set_work_session_archive(target, false, now_ms()?)
            .await
    }

    async fn set_work_session_archive(
        &self,
        target: &SessionController,
        archived: bool,
        now: i64,
    ) -> RuntimeResult<()> {
        self.store
            .set_session_archive(crate::ArchiveChange {
                work_owner: target.assistant_id.clone(),
                contact_id: target.contact_id.clone(),
                session_id: target.id().clone(),
                archived,
                changed_at_ms: now,
            })
            .await
            .map_err(|e| RuntimeError::from_store("change work session archive", e))?;
        {
            let mut state = target.lock_state()?;
            (state.lifecycle, state.archived_at_ms) = if archived {
                (SessionLifecycle::Archived, Some(now))
            } else {
                (SessionLifecycle::Active, None)
            };
        }
        self.publish(RuntimeEvent::SessionChanged {
            session_id: target.id().clone(),
        });
        Ok(())
    }

    /// 一侧（主人或一位联系人）的活动工作会话。
    pub(super) async fn active_work_sessions(
        &self,
        owner: &AssistantId,
        contact_id: Option<&AssistantContactId>,
    ) -> RuntimeResult<Vec<assistant_protocol::SessionSummary>> {
        // 助理计划的定时执行会话同样归属本助理，但不是工作会话；按身份前缀排除。
        // 执行会话在结果收尾后即释放，数量有限，多取一倍足以覆盖。
        let mut rows = self
            .store
            .query_session_summaries(SessionSummaryQuery {
                assistant_id: Some(owner.clone()),
                contact_id: contact_id.cloned(),
                role: Some(assistant_protocol::SessionRoleSnapshot::Standard),
                filter: assistant_protocol::SessionListFilter::Active,
                limit: 2 * crate::MAX_ASSISTANT_WORK_SESSIONS as u32,
                ..Default::default()
            })
            .await
            .map_err(|e| RuntimeError::from_store("list work sessions", e))?;
        rows.retain(|row| is_work_session(&row.session_id));
        rows.truncate(crate::MAX_ASSISTANT_WORK_SESSIONS);
        Ok(rows)
    }
}

pub(super) fn work_session_limit() -> RuntimeError {
    RuntimeError::InvalidRequest {
        reason: "已有 100 个活动工作会话，请先归档",
    }
}
