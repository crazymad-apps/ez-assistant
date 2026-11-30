//! 易失适配器在同一个 Store 锁内确认路由并接纳目标输入。
use super::*;
use crate::{PeerAdmission, PeerSend};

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
        if state.paused_chains.contains(&send.chain) {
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
                state.paused_chains.insert(send.chain);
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
}
