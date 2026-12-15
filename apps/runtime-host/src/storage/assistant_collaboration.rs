//! 同一用户域的一次助理间发送。首次超限只提交暂停，成功时消息与目标输入一并提交。
use super::{
    StorageEngine, StorageResult, conflict, database_write_error,
    input_state::{AcceptancePhase, apply_input_acceptance},
    invalid_data, invalid_data_with_source,
};
use assistant_protocol::{
    AssistantChainPauseReason, AssistantDebugPeer, AssistantId, AssistantMessageId,
    AssistantPeerExchange, AssistantPeerMessageKind, InputId, MessageId, SessionId,
};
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

    /// v0.37.1 调试图谱：按对方助理汇总来往条数与暂停的链。只读。
    pub(super) fn assistant_peer_summaries(
        &self,
        assistant_id: AssistantId,
    ) -> StorageResult<Vec<AssistantDebugPeer>> {
        let unavailable =
            |source| invalid_data_with_source("peer summaries are unavailable", source);
        let mut statement = self
            .connection
            .prepare(
                "SELECT CASE WHEN m.from_assistant_id=?1 THEN m.to_assistant_id ELSE m.from_assistant_id END AS peer,
                        SUM(m.from_assistant_id=?1 AND m.kind='request'),
                        SUM(m.to_assistant_id=?1 AND m.kind='request'),
                        SUM(m.from_assistant_id=?1 AND m.kind='reply'),
                        SUM(m.to_assistant_id=?1 AND m.kind='reply'),
                        MAX(m.created_at_ms),
                        COUNT(DISTINCT CASE WHEN c.paused_at_ms IS NOT NULL THEN m.chain_id END)
                 FROM assistant_collab_messages m
                 JOIN assistant_collab_chains c ON c.chain_id=m.chain_id
                 WHERE m.from_assistant_id=?1 OR m.to_assistant_id=?1
                 GROUP BY peer ORDER BY MAX(m.created_at_ms) DESC, peer",
            )
            .map_err(unavailable)?;
        let rows = statement
            .query_map([assistant_id.as_str()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    [
                        row.get::<_, u32>(1)?,
                        row.get::<_, u32>(2)?,
                        row.get::<_, u32>(3)?,
                        row.get::<_, u32>(4)?,
                    ],
                    row.get::<_, i64>(5)?,
                    row.get::<_, u32>(6)?,
                ))
            })
            .map_err(unavailable)?;
        rows.map(|row| {
            let (
                peer,
                [
                    requests_sent,
                    requests_received,
                    replies_sent,
                    replies_received,
                ],
                last,
                paused,
            ) =
                row.map_err(|source| invalid_data_with_source("peer summary is invalid", source))?;
            Ok(AssistantDebugPeer {
                assistant_id: AssistantId::new(peer)
                    .map_err(|_| invalid_data("invalid peer assistant ID"))?,
                requests_sent,
                requests_received,
                replies_sent,
                replies_received,
                last_exchanged_at_ms: last,
                paused_chain_count: paused,
            })
        })
        .collect()
    }

    /// v0.37.1 调试页：两位助理之间的来往记录。送达会话是收件方的主控会话。
    /// 送达消息：输入仍在时以其状态为准（排队中为空）；输入释放后取送达时记下的
    /// `target_message_id`，v0.37.1 之前的旧记录为空。只读。
    pub(super) fn assistant_peer_exchanges(
        &self,
        query: assistant_runtime::PeerExchangeQuery,
    ) -> StorageResult<Vec<AssistantPeerExchange>> {
        let unavailable =
            |source| invalid_data_with_source("peer exchanges are unavailable", source);
        let mut statement = self
            .connection
            .prepare(
                "SELECT m.message_id, m.from_assistant_id=?1, m.kind, m.in_reply_to, m.chain_id,
                        c.paused_reason, m.summary, m.created_at_ms,
                        COALESCE(i.session_id, s.session_id),
                        CASE WHEN i.input_id IS NULL THEN m.target_message_id
                             WHEN i.state='committed' THEN i.user_message_id END
                 FROM assistant_collab_messages m
                 JOIN assistant_collab_chains c ON c.chain_id=m.chain_id
                 LEFT JOIN inputs i ON i.input_id=m.target_input_id
                 LEFT JOIN sessions s ON s.assistant_id=m.to_assistant_id
                      AND s.role='controller' AND s.contact_id IS NULL
                 WHERE ((m.from_assistant_id=?1 AND m.to_assistant_id=?2)
                        OR (m.from_assistant_id=?2 AND m.to_assistant_id=?1))
                   AND (?3 IS NULL OR m.created_at_ms<?3 OR (m.created_at_ms=?3 AND m.message_id<?4))
                 ORDER BY m.created_at_ms DESC, m.message_id DESC LIMIT ?5",
            )
            .map_err(unavailable)?;
        let before = query.before.as_ref();
        let rows = statement
            .query_map(
                params![
                    query.assistant_id.as_str(),
                    query.peer_id.as_str(),
                    before.map(|cursor| cursor.created_at_ms),
                    before.map(|cursor| cursor.message_id.as_str()),
                    i64::from(query.limit),
                ],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, bool>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, i64>(7)?,
                        row.get::<_, Option<String>>(8)?,
                        row.get::<_, Option<String>>(9)?,
                    ))
                },
            )
            .map_err(unavailable)?;
        rows.map(|row| {
            let (id, outgoing, kind, reply, chain, paused, summary, created, session, message) =
                row.map_err(|source| invalid_data_with_source("peer exchange is invalid", source))?;
            let message_id = |value: String| {
                AssistantMessageId::new(value).map_err(|_| invalid_data("invalid peer message ID"))
            };
            Ok(AssistantPeerExchange {
                message_id: message_id(id)?,
                outgoing,
                kind: match kind.as_str() {
                    "request" => AssistantPeerMessageKind::Request,
                    "reply" => AssistantPeerMessageKind::Reply,
                    _ => return Err(invalid_data("invalid peer message kind")),
                },
                in_reply_to: reply.map(message_id).transpose()?,
                chain_id: InputId::new(chain).map_err(|_| invalid_data("invalid peer chain ID"))?,
                chain_paused: paused
                    .map(|reason| match reason.as_str() {
                        "assistants" => Ok(AssistantChainPauseReason::Assistants),
                        "round_trips" => Ok(AssistantChainPauseReason::RoundTrips),
                        "messages" => Ok(AssistantChainPauseReason::Messages),
                        _ => Err(invalid_data("invalid chain pause reason")),
                    })
                    .transpose()?,
                summary,
                created_at_ms: created,
                target_session_id: session
                    .map(|value| {
                        SessionId::new(value).map_err(|_| invalid_data("invalid session ID"))
                    })
                    .transpose()?,
                target_message_id: message
                    .map(|value| {
                        MessageId::new(value).map_err(|_| invalid_data("invalid message ID"))
                    })
                    .transpose()?,
            })
        })
        .collect()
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
            source_receipt, target_input_id, summary, created_at_ms, target_message_id
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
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
            input.message.id.as_str(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use assistant_runtime::PeerExchangeQuery;
    use tempfile::TempDir;

    fn assistant(value: &str) -> AssistantId {
        AssistantId::new(value).unwrap()
    }

    /// v0.37.1：汇总按对方分组并从本方角度计数；记录按时间倒序分页。送达会话取收件方主控，
    /// 目标输入已释放时取送达时记下的消息，旧记录为空；收件助理没有主控会话时送达位置为空。
    #[test]
    fn peer_summaries_and_exchanges_follow_the_viewer_and_paginate() {
        let temporary = TempDir::new().expect("tempdir");
        let engine = StorageEngine::open(temporary.path()).expect("open engine");
        engine
            .connection
            .execute_batch(
                "INSERT INTO assistants(assistant_id,name,specialist_agents_json,capabilities_json,created_at_ms,updated_at_ms)
                   VALUES('a','甲','[]','{}',1,1);
                 INSERT INTO sessions(session_id,title,system_prompt_json,skill_catalog_json,lifecycle,body_generation,message_count,created_at_ms,updated_at_ms,role,assistant_id)
                   VALUES('ctl-a','甲','[]','[]','active',1,0,1,1,'controller','a');
                 INSERT INTO assistant_collab_chains VALUES ('chain-a', NULL, NULL);
                 INSERT INTO assistant_collab_chains VALUES ('chain-b', 50, 'round_trips');
                 INSERT INTO assistant_collab_messages VALUES
                   ('m1','chain-a','request','a','b',NULL,'r1','in-1','请求一',10,'msg-1'),
                   ('m2','chain-a','reply','b','a','m1','r2','in-2','答复一',20,'msg-2'),
                   ('m3','chain-b','request','b','a',NULL,'r3','in-3','请求二',30,NULL),
                   ('m4','chain-b','request','a','c',NULL,'r4','in-4','请求三',40,'msg-4');",
            )
            .expect("seed collaboration rows");

        let peers = engine.assistant_peer_summaries(assistant("a")).unwrap();
        assert_eq!(
            peers
                .iter()
                .map(|p| (
                    p.assistant_id.as_str(),
                    p.requests_sent,
                    p.requests_received
                ))
                .collect::<Vec<_>>(),
            vec![("c", 1, 0), ("b", 1, 1)]
        );
        let b = &peers[1];
        assert_eq!((b.replies_sent, b.replies_received), (0, 1));
        assert_eq!((b.last_exchanged_at_ms, b.paused_chain_count), (30, 1));

        let query = |before, limit| PeerExchangeQuery {
            assistant_id: assistant("a"),
            peer_id: assistant("b"),
            before,
            limit,
        };
        let first = engine.assistant_peer_exchanges(query(None, 2)).unwrap();
        assert_eq!(
            first
                .iter()
                .map(|e| (e.message_id.as_str(), e.outgoing))
                .collect::<Vec<_>>(),
            vec![("m3", false), ("m2", false)]
        );
        assert_eq!(
            first[0].chain_paused,
            Some(AssistantChainPauseReason::RoundTrips)
        );
        assert_eq!(first[1].kind, AssistantPeerMessageKind::Reply);
        assert_eq!(
            first[1].in_reply_to.as_ref().map(|id| id.as_str()),
            Some("m1")
        );
        // m3 由 b 发给 a，是 v0.37.1 之前的旧记录：输入已释放，仍落在 a 的主控会话上，但没有具体消息。
        assert_eq!(
            first[0].target_session_id.as_ref().map(|id| id.as_str()),
            Some("ctl-a")
        );
        assert!(first[0].target_message_id.is_none());
        // m2 输入已释放，送达消息取送达时记下的列。
        assert_eq!(
            first[1].target_message_id.as_ref().map(|id| id.as_str()),
            Some("msg-2")
        );

        let cursor = assistant_protocol::AssistantPeerExchangeCursor {
            created_at_ms: first[1].created_at_ms,
            message_id: first[1].message_id.clone(),
        };
        let rest = engine
            .assistant_peer_exchanges(query(Some(cursor), 2))
            .unwrap();
        assert_eq!(rest.len(), 1);
        assert_eq!(
            (rest[0].message_id.as_str(), rest[0].outgoing),
            ("m1", true)
        );
        // m1 发给 b，b 没有主控会话。
        assert!(rest[0].target_session_id.is_none());
    }
}
