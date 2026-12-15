//! 助理间消息接纳时使用的防循环策略。

use serde::Deserialize;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CollaborationConfig {
    loop_guard: bool,
    max_assistants_per_chain: u32,
    max_round_trips_per_pair: u32,
    max_messages_per_chain: u32,
}

impl Default for CollaborationConfig {
    fn default() -> Self {
        Self {
            loop_guard: true,
            max_assistants_per_chain: 3,
            max_round_trips_per_pair: 5,
            max_messages_per_chain: 30,
        }
    }
}

/// 委托链首次超限时持久化的原因。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CollaborationLimit {
    Assistants,
    RoundTrips,
    Messages,
}

impl CollaborationConfig {
    pub(super) fn valid_limits(self) -> bool {
        [
            self.max_assistants_per_chain,
            self.max_round_trips_per_pair,
            self.max_messages_per_chain,
        ]
        .into_iter()
        .all(|limit| limit <= 1000)
    }

    pub fn loop_guard(self) -> bool {
        self.loop_guard
    }

    /// 调用者在接纳事务内统计包含候选消息的值，双向消息归入同一对。
    /// 已暂停的链由 Store 单独拒收；热重载只改变此处的新增发送判定。
    pub fn exceeded_limit(
        self,
        distinct_assistants: u64,
        pair_messages: u64,
        chain_messages: u64,
    ) -> Option<CollaborationLimit> {
        if !self.loop_guard {
            return None;
        }
        let exceeds = |value, limit| limit != 0 && value > u64::from(limit);
        if exceeds(distinct_assistants, self.max_assistants_per_chain) {
            Some(CollaborationLimit::Assistants)
        } else if exceeds(pair_messages.div_ceil(2), self.max_round_trips_per_pair) {
            Some(CollaborationLimit::RoundTrips)
        } else if exceeds(chain_messages, self.max_messages_per_chain) {
            Some(CollaborationLimit::Messages)
        } else {
            None
        }
    }
}

impl CollaborationLimit {
    /// 调试页展示的暂停原因。
    pub fn pause_reason(self) -> assistant_protocol::AssistantChainPauseReason {
        match self {
            Self::Assistants => assistant_protocol::AssistantChainPauseReason::Assistants,
            Self::RoundTrips => assistant_protocol::AssistantChainPauseReason::RoundTrips,
            Self::Messages => assistant_protocol::AssistantChainPauseReason::Messages,
        }
    }
    pub fn reason(self) -> &'static str {
        match self {
            Self::Assistants => "assistants",
            Self::RoundTrips => "round_trips",
            Self::Messages => "messages",
        }
    }
    pub fn rejection(self) -> &'static str {
        match self {
            Self::Assistants => "chain_limit:assistants",
            Self::RoundTrips => "chain_limit:round_trips",
            Self::Messages => "chain_limit:messages",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile_runtime_config;

    #[test]
    fn collaboration_limits_use_inclusive_boundaries_and_can_be_disabled() {
        let config = CollaborationConfig::default();
        assert_eq!(config.exceeded_limit(3, 10, 30), None);
        assert_eq!(
            config.exceeded_limit(4, 1, 1),
            Some(CollaborationLimit::Assistants)
        );
        assert_eq!(
            config.exceeded_limit(2, 11, 11),
            Some(CollaborationLimit::RoundTrips)
        );
        assert_eq!(
            config.exceeded_limit(3, 8, 31),
            Some(CollaborationLimit::Messages)
        );
        for (field, counts) in [
            ("max_assistants_per_chain=0", (4, 1, 1)),
            ("max_round_trips_per_pair=0", (2, 11, 11)),
            ("max_messages_per_chain=0", (3, 1, 31)),
            ("loop_guard=false", (4, 11, 31)),
        ] {
            let compiled = compile_runtime_config(&format!(
                "schema_version=1\n[assistant.collaboration]\n{field}"
            ));
            assert_eq!(
                compiled
                    .active()
                    .unwrap()
                    .collaboration()
                    .exceeded_limit(counts.0, counts.1, counts.2),
                None
            );
        }
    }

    #[test]
    fn invalid_collaboration_table_rejects_entire_snapshot() {
        for invalid in [
            "max_messages_per_chain=-1",
            "max_assistants_per_chain=1001",
            "max_round_trips_per_pair=1001",
            "loop_guard=false\nmax_messages_per_chain=1001",
            "loop_guard=0",
            "typo=1",
        ] {
            assert!(
                compile_runtime_config(&format!(
                    "schema_version=1\n[assistant.collaboration]\n{invalid}"
                ))
                .active()
                .is_none()
            );
        }
    }
}
