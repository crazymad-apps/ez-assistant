//! 旧版手动压缩用摘要替换前缀，SQL 仍保存压缩前的执行身份。
//! 只用本会话的完成回执和终态 Run 证明缺失的前缀，不把摘要绑定到旧 Run。

use agent_types::MessageId;
use assistant_protocol::SessionId;
use assistant_runtime::StoredRun;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashSet;

use super::{HistoryMessageKeys, StorageResult, internal_error, invalid_data};

pub(in crate::storage) enum ReceiptGeneration {
    Body,
    BeforeHistoryUpgrade,
}

pub(in crate::storage) struct CompactionReceipt {
    started_at_ms: i64,
    pub(in crate::storage) removed: u64,
}

impl CompactionReceipt {
    pub(in crate::storage) fn read(
        connection: &Connection,
        session: &SessionId,
        keys: &HistoryMessageKeys,
        generation: ReceiptGeneration,
    ) -> StorageResult<Option<Self>> {
        if !keys.starts_with_summary {
            return Ok(None);
        }
        // F02 转换文件时只改变物理代次；到 v1 → v2 转交接纳身份时回执仍指向原代次。
        connection
            .query_row(
                "SELECT o.created_at_ms,o.compacted_message_count FROM session_history_operations o
             JOIN sessions s USING(session_id) WHERE o.session_id=?1 AND o.kind='compact'
             AND o.state='completed' AND o.source_generation<o.result_generation
             AND o.finished_at_ms>=o.created_at_ms AND o.compacted_message_count>0
             AND o.retained_message_count BETWEEN 0 AND ?2
             AND ((?3 AND o.result_generation<s.body_generation)
                  OR (NOT ?3 AND o.result_generation=s.body_generation))
             ORDER BY o.result_generation DESC LIMIT 1",
                params![
                    session.as_str(),
                    i64::try_from(keys.messages.len() - 1)
                        .map_err(|_| invalid_data("conversation size exceeds storage range"))?,
                    matches!(generation, ReceiptGeneration::BeforeHistoryUpgrade)
                ],
                |row| {
                    Ok(Self {
                        started_at_ms: row.get(0)?,
                        removed: row.get::<_, i64>(1)? as u64,
                    })
                },
            )
            .optional()
            .map_err(|e| internal_error("legacy compact receipt could not be read", e))
    }

    pub(in crate::storage) fn covers(&self, finished_at_ms: Option<i64>) -> bool {
        finished_at_ms.is_some_and(|time| time <= self.started_at_ms)
    }
}

pub(super) fn collect_removed_prefix(
    run: &StoredRun,
    keys: &HistoryMessageKeys,
    receipt: Option<&CompactionReceipt>,
    removed: &mut HashSet<MessageId>,
) -> StorageResult<()> {
    let mut seen_retained = false;
    for id in &run.message_ids {
        if keys.messages.contains_key(id) {
            seen_retained = true;
            continue;
        }
        let Some(receipt) = receipt else {
            return Err(invalid_data(
                "legacy run references a missing conversation message",
            ));
        };
        if seen_retained || !run.status.is_terminal() || !receipt.covers(run.finished_at_ms) {
            return Err(invalid_data(
                "missing Run message is outside the compacted prefix",
            ));
        }
        removed.insert(id.clone());
        if removed.len() as u64 > receipt.removed {
            return Err(invalid_data(
                "missing Run messages exceed the compact receipt",
            ));
        }
    }
    Ok(())
}
