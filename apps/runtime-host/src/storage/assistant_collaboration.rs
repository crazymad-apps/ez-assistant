//! 同一用户域的一次助理间发送。首次超限只提交暂停，成功时消息与目标输入一并提交。
use super::{
    StorageEngine, StorageResult, conflict, database_write_error,
    input_state::{AcceptancePhase, apply_input_acceptance},
    invalid_data,
};
use assistant_protocol::{AssistantMessageId, InputId, SessionId};
use assistant_runtime::{NewStoredInput, PeerAdmission, PeerSend, StoreError};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

fn sql(e: rusqlite::Error) -> StoreError {
    database_write_error("assistant collaboration storage", e)
}

impl StorageEngine {
    pub(super) fn accept_assistant_message(
        &mut self,
        send: PeerSend,
        input: Option<NewStoredInput>,
    ) -> StorageResult<PeerAdmission> {
        // 文件历史的身份校验由同一个 Store worker 串行读取。事务先判幂等，再使用校验结果。
        let identity = input.as_ref().map_or(Ok(()), |input| {
            self.ensure_new_input_identity(
                &input.session_id,
                &input.input_id,
                None,
                &input.message.id,
            )
        });
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let original = tx
            .query_row(
                "SELECT message_id FROM assistant_collab_messages WHERE source_receipt=?",
                [send.receipt.as_str()],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(sql)?;
        if let Some(original) = original {
            let id = AssistantMessageId::new(original)
                .map_err(|_| invalid_data("invalid peer message ID"))?;
            return Ok(PeerAdmission::Duplicate(id));
        }
        identity?;
        let outcome = route(&tx, &send, input)?;
        tx.commit().map_err(sql)?;
        Ok(outcome)
    }
}

fn route(
    tx: &Transaction<'_>,
    send: &PeerSend,
    input: Option<NewStoredInput>,
) -> StorageResult<PeerAdmission> {
    let peers = tx.query_row(
        "SELECT t.session_id,
                json_extract(a.capabilities_json,'$.deny_file_access') OR json_extract(a.capabilities_json,'$.deny_shell')
         FROM assistants a
         JOIN sessions s ON s.assistant_id=a.assistant_id AND s.role='controller' AND s.contact_id IS NULL
         JOIN runs r ON r.session_id=s.session_id AND r.run_id=?3 AND r.status='running'
         JOIN assistants b ON b.assistant_id=?2
         JOIN sessions t ON t.assistant_id=b.assistant_id AND t.role='controller' AND t.contact_id IS NULL
         WHERE a.assistant_id=?1 AND a.assistant_id<>b.assistant_id
           AND a.deleting_at_ms IS NULL AND b.deleting_at_ms IS NULL
           AND s.lifecycle='active' AND t.lifecycle='active'",
        params![send.from.as_str(), send.to.as_str(), send.source_run.as_str()],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
    ).optional().map_err(sql)?;
    let Some((target, restricted)) = peers else {
        return Ok(PeerAdmission::Rejected("peer_unavailable"));
    };
    let target = SessionId::new(target).map_err(|_| invalid_data("invalid peer controller id"))?;
    let (chain, summary) = if let Some(reply) = &send.reply_to {
        let original = tx.query_row(
            "SELECT chain_id, summary FROM assistant_collab_messages
             WHERE message_id=?1 AND kind='request' AND from_assistant_id=?2 AND to_assistant_id=?3",
            params![reply.as_str(), send.to.as_str(), send.from.as_str()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        ).optional().map_err(sql)?;
        let Some((chain, summary)) = original else {
            return Ok(PeerAdmission::Rejected("invalid_reply"));
        };
        (
            InputId::new(chain).map_err(|_| invalid_data("invalid peer chain id"))?,
            Some(summary),
        )
    } else {
        if restricted {
            return Ok(PeerAdmission::Rejected("restricted"));
        }
        (send.chain.clone(), None)
    };
    let paused = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM assistant_collab_chains WHERE chain_id=? AND paused_at_ms IS NOT NULL)",
        [chain.as_str()], |row| row.get::<_, bool>(0),
    ).map_err(sql)?;
    if paused {
        return Ok(PeerAdmission::Rejected("chain_paused"));
    }
    if send.limits.loop_guard() {
        let (assistants, pair_messages, total) = tx.query_row(
            "WITH m AS (SELECT from_assistant_id f, to_assistant_id t FROM assistant_collab_messages WHERE chain_id=?1),
                  participants AS (SELECT f FROM m UNION SELECT t FROM m UNION SELECT ?2 UNION SELECT ?3)
             SELECT (SELECT COUNT(*) FROM participants),
                    1+(SELECT COUNT(*) FROM m WHERE (f=?2 AND t=?3) OR (f=?3 AND t=?2)),
                    1+(SELECT COUNT(*) FROM m)",
            params![chain.as_str(), send.from.as_str(), send.to.as_str()],
            |row| Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64, row.get::<_, i64>(2)? as u64)),
        ).map_err(sql)?;
        if let Some(limit) = send.limits.exceeded_limit(assistants, pair_messages, total) {
            tx.execute(
                "INSERT INTO assistant_collab_chains(chain_id, paused_at_ms, paused_reason) VALUES(?1,?2,?3)
                 ON CONFLICT(chain_id) DO UPDATE SET paused_at_ms=excluded.paused_at_ms, paused_reason=excluded.paused_reason",
                params![chain.as_str(), send.created_at_ms, limit.reason()],
            ).map_err(sql)?;
            return Ok(PeerAdmission::Rejected(limit.rejection()));
        }
    }
    let Some(input) = input else {
        return Ok(PeerAdmission::Ready {
            target,
            chain,
            original_summary: summary,
        });
    };
    if !send.matches_input(&input, &target, &chain) {
        return Err(conflict("peer message envelope does not match the route"));
    }
    let order = apply_input_acceptance(tx, &input, false, AcceptancePhase::AssistantMessage)?;
    tx.execute(
        "INSERT INTO assistant_collab_chains(chain_id) VALUES(?) ON CONFLICT DO NOTHING",
        [chain.as_str()],
    )
    .map_err(sql)?;
    let kind = if send.reply_to.is_some() {
        "reply"
    } else {
        "request"
    };
    tx.execute(
        "INSERT INTO assistant_collab_messages(
            message_id, chain_id, kind, from_assistant_id, to_assistant_id, in_reply_to,
            source_receipt, target_input_id, summary, created_at_ms
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![
            send.message_id.as_str(),
            chain.as_str(),
            kind,
            send.from.as_str(),
            send.to.as_str(),
            send.reply_to.as_ref().map(|id| id.as_str()),
            send.receipt.as_str(),
            input.input_id.as_str(),
            send.summary,
            send.created_at_ms,
        ],
    )
    .map_err(sql)?;
    Ok(PeerAdmission::Accepted(Box::new(
        input.into_accepted(order),
    )))
}

/// 所属会话已清理，协作消息仍在。独占 Store worker 从未答请求派生通知身份，
/// 在调用方的最终删除事务内接纳通知并清理相关链。事务回滚后可从原请求重试，
/// 提交后由在线队列或启动恢复投递。
pub(super) fn finish_deleted_peer(
    tx: &Transaction<'_>,
    id: &assistant_protocol::AssistantId,
) -> StorageResult<Vec<assistant_runtime::AcceptedInput>> {
    let mut notices = Vec::new();
    let mut statement = tx.prepare(
        "SELECT s.session_id, s.current_variant, m.chain_id, m.message_id, m.summary
         FROM assistant_collab_messages m
         JOIN assistants a ON a.assistant_id=m.from_assistant_id AND a.deleting_at_ms IS NULL
         JOIN sessions s ON s.assistant_id=a.assistant_id AND s.role='controller' AND s.contact_id IS NULL AND s.lifecycle='active'
         WHERE m.to_assistant_id=?1 AND m.kind='request'
           AND m.message_id NOT IN (
             SELECT in_reply_to FROM assistant_collab_messages
             WHERE from_assistant_id=?1 AND in_reply_to IS NOT NULL
           )
         ORDER BY m.created_at_ms, m.message_id"
    ).map_err(sql)?;
    let rows = statement
        .query_map([id.as_str()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })
        .map_err(sql)?;
    for row in rows {
        let (session, variant, chain, request, summary) = row.map_err(sql)?;
        let input = NewStoredInput::peer_deleted(
            SessionId::new(session).map_err(|_| invalid_data("invalid originating controller"))?,
            super::mode::parse_agent_variant(&variant)?,
            InputId::new(chain).map_err(|_| invalid_data("invalid collaboration chain"))?,
            AssistantMessageId::new(request).map_err(|_| invalid_data("invalid peer request"))?,
            id,
            &summary,
        )
        .map_err(|_| invalid_data("peer deletion input could not be constructed"))?;
        let order = apply_input_acceptance(tx, &input, false, AcceptancePhase::AssistantMessage)?;
        notices.push(input.into_accepted(order));
    }
    let mut chains = tx.prepare(
        "SELECT DISTINCT chain_id FROM assistant_collab_messages WHERE from_assistant_id=?1 OR to_assistant_id=?1"
    ).map_err(sql)?;
    let affected = chains
        .query_map([id.as_str()], |r| r.get::<_, String>(0))
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    tx.execute(
        "DELETE FROM assistant_collab_messages WHERE from_assistant_id=?1 OR to_assistant_id=?1",
        [id.as_str()],
    )
    .map_err(sql)?;
    for chain in affected {
        tx.execute(
            "DELETE FROM assistant_collab_chains WHERE chain_id=?1
             AND NOT EXISTS(SELECT 1 FROM assistant_collab_messages WHERE chain_id=?1)",
            [chain],
        )
        .map_err(sql)?;
    }
    Ok(notices)
}
