//! v0.34.0 F03：启动时删除升级前的旧主控会话。
//!
//! 旧主控在新模式中没有对应位置（2026-11-26 用户确认直接删除）。删除放在 Runtime 启动时，
//! 排在调度执行器、私聊转交和设备网关开放之前；本版已无创建旧主控的入口，所以每次启动都
//! 检查一次即可续办中断的删除。

use assistant_protocol::{SessionListFilter, SessionRoleSnapshot};

use super::AssistantRuntime;
use crate::{RuntimeError, RuntimeResult, SessionSummaryQuery};

impl AssistantRuntime {
    /// 删除全部旧主控会话（`role=controller` 且不属于任何助理）。
    ///
    /// 调用时 Runtime 已完成会话恢复但尚未启动调度和私聊转交，旧主控上不会有执行在进行。
    /// 每个会话由 Store 在一个操作中解除引用并删除；成功后才从内存登记中移除并发布事件。
    ///
    /// # Errors
    /// 读取或删除失败时返回错误；已删除的会话不会回滚，下次启动从剩余的会话继续。
    pub async fn retire_legacy_controllers(&self) -> RuntimeResult<u32> {
        let rows = self
            .store
            .query_session_summaries(SessionSummaryQuery {
                assistant_id: None,
                role: Some(SessionRoleSnapshot::Controller),
                filter: SessionListFilter::All,
                limit: 200,
                ..Default::default()
            })
            .await
            .map_err(|error| RuntimeError::from_store("find legacy controllers", error))?;
        let mut retired = 0;
        for row in rows {
            let removed = self
                .store
                .retire_legacy_controller(row.session_id.clone())
                .await
                .map_err(|error| RuntimeError::from_store("retire legacy controller", error))?;
            if removed {
                self.retire_deleted_session(&row.session_id)?;
                retired += 1;
                eprintln!(
                    "event=legacy_controller_retired session_id={}",
                    row.session_id
                );
            }
        }
        Ok(retired)
    }
}
