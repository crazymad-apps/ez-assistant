//! v0.34.0 F03：升级后删除旧主控会话。
//!
//! 旧主控是 `role='controller' AND assistant_id IS NULL` 的会话。删除需要移除会话目录，
//! 不能放进迁移事务，因此由 Runtime 启动时调用；本版不再有任何创建旧主控的入口，
//! 所以启动时仍查得到旧主控即说明上次未完成，重复执行即可续办。

use assistant_protocol::SessionId;

use super::{StorageEngine, StorageResult, database_write_error, internal_error};

impl StorageEngine {
    /// 解除旧主控的代理关系与投递回执引用，再按普通会话的分阶段删除移除其行与目录。
    ///
    /// 目标已不存在或不是旧主控时返回 `false`，不做任何修改。成功后回收不再被引用的正文。
    pub(super) fn retire_legacy_controller(&mut self, id: SessionId) -> StorageResult<bool> {
        let legacy: bool = self
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions
                 WHERE session_id=?1 AND role='controller' AND assistant_id IS NULL)",
                [id.as_str()],
                |row| row.get(0),
            )
            .map_err(|source| internal_error("legacy controller could not be read", source))?;
        if !legacy {
            return Ok(false);
        }
        let transaction = self.connection.transaction().map_err(|source| {
            database_write_error("legacy controller retirement could not begin", source)
        })?;
        for sql in [
            // 被代理的协作会话保留，只解除代理关系。
            "UPDATE sessions SET proxy_controller_session_id=NULL, proxy_changed_at_ms=NULL
             WHERE proxy_controller_session_id=?1",
            // 投递回执不级联，先移除；归档结果文件按回执是否存在由计划清理决定。
            "DELETE FROM schedule_deliveries WHERE session_id=?1",
            "UPDATE sessions SET pc_output_device_id=NULL WHERE session_id=?1",
        ] {
            transaction.execute(sql, [id.as_str()]).map_err(|source| {
                database_write_error("legacy controller references could not be cleared", source)
            })?;
        }
        transaction.commit().map_err(|source| {
            database_write_error("legacy controller retirement could not commit", source)
        })?;
        self.remove_session_staged(&id, "legacy-controller")?;
        self.collect_released_blobs();
        Ok(true)
    }
}
