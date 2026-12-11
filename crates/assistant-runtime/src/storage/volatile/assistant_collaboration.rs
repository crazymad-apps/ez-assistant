//! 易失适配器在同一个 Store 锁内确认路由并接纳目标输入。
use super::*;
use crate::{PeerAdmission, PeerSend};
use assistant_protocol::{
    AssistantDebugPeer, AssistantId, AssistantPeerExchange, AssistantPeerMessageKind,
};

impl VolatileRuntimeStore {
    pub(super) fn route_peer_message(
        &self,
        mut send: PeerSend,
        input: Option<NewStoredInput>,
    ) -> Result<PeerAdmission, StoreError> {
        let mut state = self.lock()?;
        if let Some(original) = state
            .peer_messages
            .values()
            .find(|m| m.receipt == send.receipt)
        {
            return Ok(PeerAdmission::Duplicate(original.message_id.clone()));
        }
        let live = |id| {
            state.assistants.get(id).map(|(a, _)| a).filter(|a| {
                !a.deleting
                    && state
                        .sessions
                        .get(&a.controller_session_id)
                        .is_some_and(|s| s.lifecycle == StoredSessionLifecycle::Active)
            })
        };
        let (Some(from), Some(to)) = (live(&send.from), live(&send.to)) else {
            return Ok(PeerAdmission::Rejected("peer_unavailable"));
        };
        if send.from == send.to
            || !state.runs.get(&send.source_run).is_some_and(|r| {
                r.session_id == from.controller_session_id && r.status == RunStatus::Running
            })
        {
            return Ok(PeerAdmission::Rejected("peer_unavailable"));
        }
        let target = to.controller_session_id.clone();
        let caps = &from.item.assistant.capabilities;
        let summary = if let Some(reply) = &send.reply_to {
            let Some(original) = state
                .peer_messages
                .get(reply)
                .filter(|r| r.reply_to.is_none() && r.from == send.to && r.to == send.from)
            else {
                return Ok(PeerAdmission::Rejected("invalid_reply"));
            };
            send.chain = original.chain.clone();
            Some(original.summary.clone())
        } else {
            if caps.deny_shell || caps.deny_file_access {
                return Ok(PeerAdmission::Rejected("restricted"));
            }
            None
        };
        if state.paused_chains.contains_key(&send.chain) {
            return Ok(PeerAdmission::Rejected("chain_paused"));
        }
        if send.limits.loop_guard() {
            let mut participants = BTreeSet::from([&send.from, &send.to]);
            let mut pair = 1;
            let mut total = 1;
            for m in state
                .peer_messages
                .values()
                .filter(|m| m.chain == send.chain)
            {
                participants.extend([&m.from, &m.to]);
                total += 1;
                if (m.from == send.from && m.to == send.to)
                    || (m.from == send.to && m.to == send.from)
                {
                    pair += 1;
                }
            }
            if let Some(limit) = send
                .limits
                .exceeded_limit(participants.len() as u64, pair, total)
            {
                state.paused_chains.insert(send.chain, limit);
                return Ok(PeerAdmission::Rejected(limit.rejection()));
            }
        }
        let Some(input) = input else {
            return Ok(PeerAdmission::Ready {
                target,
                chain: send.chain,
                original_summary: summary,
            });
        };
        if !send.matches_input(&input, &target, &send.chain) {
            return Err(conflict("peer message envelope does not match the route"));
        }
        let accepted = Self::accept_input_locked(&mut state, input, true)?;
        state.peer_messages.insert(send.message_id.clone(), send);
        Ok(PeerAdmission::Accepted(Box::new(accepted)))
    }

    /// 与易失 Store 的同一锁内统计；排序与 SQLite 实现一致：最近来往在前。
    pub(super) fn peer_summaries(
        &self,
        assistant_id: &AssistantId,
    ) -> Result<Vec<AssistantDebugPeer>, StoreError> {
        let state = self.lock()?;
        let mut peers: BTreeMap<AssistantId, (AssistantDebugPeer, BTreeSet<InputId>)> =
            BTreeMap::new();
        for m in state.peer_messages.values() {
            let outgoing = &m.from == assistant_id;
            if !outgoing && &m.to != assistant_id {
                continue;
            }
            let peer = if outgoing { &m.to } else { &m.from };
            let (entry, paused) = peers.entry(peer.clone()).or_insert_with(|| {
                (
                    AssistantDebugPeer {
                        assistant_id: peer.clone(),
                        requests_sent: 0,
                        requests_received: 0,
                        replies_sent: 0,
                        replies_received: 0,
                        last_exchanged_at_ms: m.created_at_ms,
                        paused_chain_count: 0,
                    },
                    BTreeSet::new(),
                )
            });
            match (m.reply_to.is_some(), outgoing) {
                (false, true) => entry.requests_sent += 1,
                (false, false) => entry.requests_received += 1,
                (true, true) => entry.replies_sent += 1,
                (true, false) => entry.replies_received += 1,
            }
            entry.last_exchanged_at_ms = entry.last_exchanged_at_ms.max(m.created_at_ms);
            if state.paused_chains.contains_key(&m.chain) {
                paused.insert(m.chain.clone());
            }
        }
        let mut peers: Vec<_> = peers
            .into_values()
            .map(|(mut peer, paused)| {
                peer.paused_chain_count = paused.len() as u32;
                peer
            })
            .collect();
        peers.sort_by_key(|peer| std::cmp::Reverse(peer.last_exchanged_at_ms));
        Ok(peers)
    }

    /// 送达会话为收件方主控；消息按目标输入的幂等键（即发送回执）找回，输入已不存在时为空。
    pub(super) fn peer_exchanges(
        &self,
        query: crate::PeerExchangeQuery,
    ) -> Result<Vec<AssistantPeerExchange>, StoreError> {
        let state = self.lock()?;
        let mut rows: Vec<_> = state
            .peer_messages
            .values()
            .filter(|m| {
                (m.from == query.assistant_id && m.to == query.peer_id)
                    || (m.from == query.peer_id && m.to == query.assistant_id)
            })
            .filter(|m| {
                query.before.as_ref().is_none_or(|before| {
                    (m.created_at_ms, &m.message_id) < (before.created_at_ms, &before.message_id)
                })
            })
            .map(|m| {
                let target = state
                    .inputs
                    .values()
                    .find(|input| input.idempotency_key.as_ref() == Some(&m.receipt));
                AssistantPeerExchange {
                    message_id: m.message_id.clone(),
                    outgoing: m.from == query.assistant_id,
                    kind: if m.reply_to.is_some() {
                        AssistantPeerMessageKind::Reply
                    } else {
                        AssistantPeerMessageKind::Request
                    },
                    in_reply_to: m.reply_to.clone(),
                    chain_id: m.chain.clone(),
                    chain_paused: state
                        .paused_chains
                        .get(&m.chain)
                        .map(|limit| limit.pause_reason()),
                    summary: m.summary.clone(),
                    created_at_ms: m.created_at_ms,
                    target_session_id: target.map(|input| input.session_id.clone()).or_else(|| {
                        state
                            .sessions
                            .values()
                            .find(|session| {
                                session.assistant_id.as_ref() == Some(&m.to)
                                    && session.role == SessionRole::Controller
                                    && session.contact_id.is_none()
                            })
                            .map(|session| session.session_id.clone())
                    }),
                    target_message_id: target
                        .filter(|input| input.state == crate::StoredInputState::Committed)
                        .and_then(|input| {
                            assistant_protocol::MessageId::new(input.user_message_id.as_str()).ok()
                        }),
                }
            })
            .collect();
        rows.sort_by(|a, b| {
            (b.created_at_ms, &b.message_id).cmp(&(a.created_at_ms, &a.message_id))
        });
        rows.truncate(query.limit as usize);
        Ok(rows)
    }
}
