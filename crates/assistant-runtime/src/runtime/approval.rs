//! Pending approval 查询与用户决策命令。
//!
//! 该模块是“客户端决策”到“Core 继续执行”的线性化边界。持久授权必须先完成权限文件
//! CAS 写入和内存 Registry 更新，之后才能唤醒 Core；否则工具可能已经执行，而规则尚未
//! 成为可恢复事实。

use agent_tools::FileBatchAuthorizationFacts;
use assistant_protocol::{
    ApprovalDecision, ApprovalId, ApprovalStatus, DecideApprovalRequest, DecideApprovalResult,
    ListPendingApprovalsRequest, ListPendingApprovalsResult, RejectApprovalAndStopRunRequest,
    RejectApprovalAndStopRunResult, RuntimeEvent,
};

use super::AssistantRuntime;
use crate::{
    PermissionEffect, PermissionFileScope, PermissionRule, RuntimeError, RuntimeResult,
    permission::{file_matcher_matches, is_exact_allow_rule, matches_rule, rules_for_approval},
};

/// HTTP 请求被中断或任务 panic 时，把未完成的 `Resolving` 恢复为可重试状态。
///
/// `Resolving` 只是并发占用态，不是用户决策已经生效的事实。只有 `resolve` 成功后才能
/// disarm；权限文件无效、CAS 失败和请求 Future 被丢弃都应允许客户端用同一审批重试。
struct ResolutionGuard<'a> {
    runtime: &'a AssistantRuntime,
    session_id: assistant_protocol::SessionId,
    approval_id: ApprovalId,
    armed: bool,
}

impl ResolutionGuard<'_> {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ResolutionGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.runtime.event_sender.publish_transition(|| {
                self.runtime
                    .approval_registry
                    .restore_pending(&self.approval_id)?;
                Ok((
                    (),
                    Some(RuntimeEvent::SessionChanged {
                        session_id: self.session_id.clone(),
                    }),
                ))
            });
        }
    }
}

impl AssistantRuntime {
    /// 拒绝队首审批并立即请求停止其所属父 Run。
    pub async fn reject_approval_and_stop_run(
        &self,
        request: RejectApprovalAndStopRunRequest,
    ) -> RuntimeResult<RejectApprovalAndStopRunResult> {
        if self.approval_registry.revision(&request.session_id)? != request.expected_queue_revision
        {
            return Err(RuntimeError::QueueConflict);
        }
        let approval = self
            .approval_registry
            .list(&request.session_id)?
            .into_iter()
            .find(|approval| approval.approval_id == request.approval_id)
            .ok_or_else(|| RuntimeError::ApprovalNotFound {
                approval_id: request.approval_id.clone(),
            })?;
        self.decide_approval(DecideApprovalRequest {
            session_id: request.session_id.clone(),
            approval_id: request.approval_id,
            decision: ApprovalDecision::Deny,
        })
        .await?;
        let run = self
            .cancel_run(assistant_protocol::CancelRunRequest {
                session_id: request.session_id.clone(),
                run_id: approval.run_id,
            })
            .await?
            .run;
        let session = self.session(&request.session_id).await?;
        {
            let _mutation = session.mutation().await;
            let mut state = session.lock_state()?;
            state.queue_paused_by_user = true;
            state.queue_revision = state.queue_revision.saturating_add(1);
        }
        let revision = session.lock_state()?.queue_revision;
        self.publish(RuntimeEvent::QueueChanged {
            session_id: request.session_id.clone(),
            revision,
        });
        Ok(RejectApprovalAndStopRunResult {
            run,
            approvals: self.approval_queue(&request.session_id)?,
        })
    }

    /// 在传播 Run cancellation 前原子占用并移除仍在等待的内存审批。
    pub(super) async fn cancel_run_approvals(
        &self,
        session_id: &assistant_protocol::SessionId,
        run_id: &assistant_protocol::RunId,
    ) -> RuntimeResult<()> {
        self.event_sender.publish_batch_transition(|| {
            let approvals = self
                .approval_registry
                .begin_run_cancellation(session_id, run_id)?;
            if approvals.is_empty() {
                return Ok(((), Vec::new()));
            }
            let removed = match self.approval_registry.finish_run_cancellation(&approvals) {
                Ok(removed) => removed,
                Err(error) => {
                    self.approval_registry.abort_run_cancellation(&approvals)?;
                    return Err(error);
                }
            };
            let events = removed
                .into_iter()
                .map(|approval| RuntimeEvent::ApprovalCancelled {
                    session_id: approval.session_id,
                    run_id: approval.run_id,
                    child_task_id: approval.child_task_id,
                    approval_id: approval.approval_id,
                })
                .collect();
            Ok(((), events))
        })
    }

    pub async fn list_pending_approvals(
        &self,
        request: ListPendingApprovalsRequest,
    ) -> RuntimeResult<ListPendingApprovalsResult> {
        self.session(&request.session_id).await?;
        Ok(ListPendingApprovalsResult {
            approvals: self.approval_registry.list(&request.session_id)?,
        })
    }

    pub async fn decide_approval(
        &self,
        request: DecideApprovalRequest,
    ) -> RuntimeResult<DecideApprovalResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let session = self.session(&request.session_id).await?;
        let snapshot = self.event_sender.publish_transition(|| {
            let snapshot = self
                .approval_registry
                .begin_resolution(&request.session_id, &request.approval_id)?;
            Ok((
                snapshot,
                Some(RuntimeEvent::SessionChanged {
                    session_id: request.session_id.clone(),
                }),
            ))
        })?;
        let mut resolution = ResolutionGuard {
            runtime: self,
            session_id: request.session_id.clone(),
            approval_id: request.approval_id.clone(),
            armed: true,
        };
        if !snapshot.available_decisions.contains(&request.decision) {
            return Err(RuntimeError::PermissionScopeUnavailable);
        }

        let persistent_scope = match request.decision {
            ApprovalDecision::AllowSession => {
                Some(PermissionFileScope::Session(request.session_id.clone()))
            }
            ApprovalDecision::AllowWorkspace => Some(PermissionFileScope::Workspace(
                session
                    .environment()
                    .workspace_id
                    .clone()
                    .ok_or(RuntimeError::PermissionScopeUnavailable)?,
            )),
            ApprovalDecision::AllowOnce
            | ApprovalDecision::AllowAlways
            | ApprovalDecision::Deny => None,
        };
        let mut persisted_rules = Vec::new();
        if let Some(scope) = persistent_scope.as_ref() {
            // 不提前唤醒 Core：append_allow_rules 同时保证磁盘事实和运行时快照就绪。
            // 若这里失败，ResolutionGuard 会把审批恢复为 Pending，工具保持未执行。
            let result = match rules_for_approval(&snapshot) {
                Ok(rules) => {
                    persisted_rules.clone_from(&rules);
                    self.permission_coordinator
                        .append_allow_rules(scope.clone(), rules)
                        .await
                }
                Err(error) => Err(error),
            };
            result?;
        }

        // AllowOnce/Deny 无持久化步骤；持久 Allow 则只会在上面的写入成功后到达这里。
        // resolve 是唯一向等待中的 Core 发送最终 decision 的位置。
        self.event_sender.publish_transition(|| {
            let result = self
                .approval_registry
                .resolve(&request.approval_id, request.decision);
            // receiver 已关闭时 resolve 仍移除了条目，必须发布新的队列基线。
            let event = match &result {
                Ok(resolved) => RuntimeEvent::ApprovalResolved {
                    session_id: resolved.session_id.clone(),
                    run_id: resolved.run_id.clone(),
                    child_task_id: resolved.child_task_id.clone(),
                    approval_id: request.approval_id.clone(),
                    decision: request.decision,
                },
                Err(_) => RuntimeEvent::SessionChanged {
                    session_id: request.session_id.clone(),
                },
            };
            Ok((result, Some(event)))
        })??;
        resolution.disarm();
        if let Some(scope) = persistent_scope {
            self.drain_exact_rule_approvals(&scope, &persisted_rules);
        }
        Ok(DecideApprovalResult {
            approval_id: request.approval_id,
            decision: request.decision,
        })
    }

    pub(super) fn drain_exact_rule_approvals(
        &self,
        scope: &PermissionFileScope,
        candidate_rules: &[PermissionRule],
    ) {
        let exact_rules = candidate_rules
            .iter()
            .filter(|rule| is_exact_allow_rule(rule))
            .collect::<Vec<_>>();
        if exact_rules.is_empty() {
            return;
        }
        for session_id in self.permission_scope_session_ids(scope) {
            loop {
                let Ok(Some((approval, invocation))) =
                    self.approval_registry.head_with_invocation(&session_id)
                else {
                    break;
                };
                if approval.status != ApprovalStatus::Pending
                    || !candidate_rules_cover_invocation(
                        &exact_rules,
                        approval.variant,
                        &invocation,
                    )
                    || !self.current_rules_allow_without_ask(
                        &session_id,
                        approval.variant,
                        &invocation,
                    )
                {
                    break;
                }
                if self
                    .event_sender
                    .publish_transition(|| {
                        let snapshot = self
                            .approval_registry
                            .begin_resolution(&session_id, &approval.approval_id)?;
                        Ok((
                            snapshot,
                            Some(RuntimeEvent::SessionChanged {
                                session_id: session_id.clone(),
                            }),
                        ))
                    })
                    .is_err()
                {
                    break;
                }
                let mut resolution = ResolutionGuard {
                    runtime: self,
                    session_id: session_id.clone(),
                    approval_id: approval.approval_id.clone(),
                    armed: true,
                };
                // 规则可能在取得 resolving lease 前再次变化；最后一次复核失败时恢复队首，
                // 不能越过它继续处理后面的审批。
                if !self.current_rules_allow_without_ask(&session_id, approval.variant, &invocation)
                {
                    break;
                }
                let decision = match scope {
                    PermissionFileScope::Session(_) | PermissionFileScope::Controller => {
                        ApprovalDecision::AllowSession
                    }
                    PermissionFileScope::Workspace(_) => ApprovalDecision::AllowWorkspace,
                    PermissionFileScope::Global => break,
                };
                let resolved = self.event_sender.publish_transition(|| {
                    let result = self
                        .approval_registry
                        .resolve_by_rule(&approval.approval_id);
                    let event = match &result {
                        Ok(resolved) => RuntimeEvent::ApprovalResolved {
                            session_id: resolved.session_id.clone(),
                            run_id: resolved.run_id.clone(),
                            child_task_id: resolved.child_task_id.clone(),
                            approval_id: resolved.approval_id.clone(),
                            decision,
                        },
                        Err(_) => RuntimeEvent::SessionChanged {
                            session_id: session_id.clone(),
                        },
                    };
                    Ok((result, Some(event)))
                });
                if !matches!(resolved, Ok(Ok(_))) {
                    break;
                }
                resolution.disarm();
            }
        }
    }

    /// 「始终允许」某 MCP 服务后，立即放行所有会话队首中等待该服务且未被显式 Deny/Ask 拦截的 Agent 审批。
    pub(super) fn drain_always_allowed_mcp_approvals(
        &self,
        server_key: &assistant_protocol::McpServerKey,
    ) {
        let session_ids = self
            .sessions
            .read()
            .map(|sessions| sessions.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        for session_id in session_ids {
            loop {
                let Ok(Some((approval, invocation))) =
                    self.approval_registry.head_with_invocation(&session_id)
                else {
                    break;
                };
                let matches_server = invocation
                    .facts::<crate::mcp::McpAuthorizationFacts>()
                    .is_some_and(|facts| &facts.invocation.server_key == server_key);
                if approval.status != ApprovalStatus::Pending
                    || !matches_server
                    || !self.permission_coordinator.is_mcp_always_allowed(server_key)
                    || self.current_rules_explicitly_block_or_ask(
                        &session_id,
                        approval.variant,
                        &invocation,
                    )
                {
                    break;
                }
                if self
                    .event_sender
                    .publish_transition(|| {
                        let snapshot = self
                            .approval_registry
                            .begin_resolution(&session_id, &approval.approval_id)?;
                        Ok((
                            snapshot,
                            Some(RuntimeEvent::SessionChanged {
                                session_id: session_id.clone(),
                            }),
                        ))
                    })
                    .is_err()
                {
                    break;
                }
                let mut resolution = ResolutionGuard {
                    runtime: self,
                    session_id: session_id.clone(),
                    approval_id: approval.approval_id.clone(),
                    armed: true,
                };
                if !self.permission_coordinator.is_mcp_always_allowed(server_key)
                    || self.current_rules_explicitly_block_or_ask(
                        &session_id,
                        approval.variant,
                        &invocation,
                    )
                {
                    break;
                }
                let resolved = self.event_sender.publish_transition(|| {
                    let result = self
                        .approval_registry
                        .resolve_by_rule(&approval.approval_id);
                    let event = match &result {
                        Ok(resolved) => RuntimeEvent::ApprovalResolved {
                            session_id: resolved.session_id.clone(),
                            run_id: resolved.run_id.clone(),
                            child_task_id: resolved.child_task_id.clone(),
                            approval_id: resolved.approval_id.clone(),
                            decision: ApprovalDecision::AllowAlways,
                        },
                        Err(_) => RuntimeEvent::SessionChanged {
                            session_id: session_id.clone(),
                        },
                    };
                    Ok((result, Some(event)))
                });
                if !matches!(resolved, Ok(Ok(_))) {
                    break;
                }
                resolution.disarm();
            }
        }
    }

    fn current_rules_explicitly_block_or_ask(
        &self,
        session_id: &assistant_protocol::SessionId,
        variant: assistant_protocol::AgentVariant,
        invocation: &agent_tools::ResolvedToolInvocation,
    ) -> bool {
        let Ok(Some(session)) = self.session_loader.cached(session_id) else {
            return true;
        };
        let Ok(loads) = self
            .permission_coordinator
            .snapshot(&session.permission_scopes())
        else {
            return true;
        };
        for load in loads {
            let Some(document) = &load.document else {
                return true;
            };
            for rule in &document.rules {
                if !matches_rule(rule, variant, invocation) {
                    continue;
                }
                if matches!(rule.effect, PermissionEffect::Deny | PermissionEffect::Ask) {
                    return true;
                }
            }
        }
        false
    }

    fn permission_scope_session_ids(
        &self,
        scope: &PermissionFileScope,
    ) -> Vec<assistant_protocol::SessionId> {
        match scope {
            PermissionFileScope::Session(session_id) => vec![session_id.clone()],
            PermissionFileScope::Workspace(workspace_id) => self
                .sessions
                .read()
                .map(|sessions| {
                    sessions
                        .values()
                        .filter(|session| {
                            session.environment().workspace_id.as_ref() == Some(workspace_id)
                        })
                        .map(|session| session.id().clone())
                        .collect()
                })
                .unwrap_or_default(),
            PermissionFileScope::Controller => self
                .sessions
                .read()
                .map(|sessions| {
                    sessions
                        .values()
                        .filter(|session| {
                            session.role().ok() == Some(crate::SessionRole::Controller)
                        })
                        .map(|session| session.id().clone())
                        .collect()
                })
                .unwrap_or_default(),
            PermissionFileScope::Global => Vec::new(),
        }
    }

    fn current_rules_allow_without_ask(
        &self,
        session_id: &assistant_protocol::SessionId,
        variant: assistant_protocol::AgentVariant,
        invocation: &agent_tools::ResolvedToolInvocation,
    ) -> bool {
        let Ok(Some(session)) = self.session_loader.cached(session_id) else {
            return false;
        };
        let Ok(loads) = self
            .permission_coordinator
            .snapshot(&session.permission_scopes())
        else {
            return false;
        };
        let mut allow = false;
        if let Some(facts) = invocation.facts::<FileBatchAuthorizationFacts>() {
            let mut path_allow = vec![false; facts.paths.len()];
            for load in loads {
                let Some(document) = &load.document else {
                    return false;
                };
                for rule in &document.rules {
                    if !rule.variants.contains(&variant) {
                        continue;
                    }
                    let crate::PermissionMatcher::File(matcher) = &rule.matcher else {
                        continue;
                    };
                    for (index, path) in facts.paths.iter().enumerate() {
                        if !file_matcher_matches(matcher, facts.operation, path) {
                            continue;
                        }
                        match rule.effect {
                            PermissionEffect::Deny | PermissionEffect::Ask => return false,
                            PermissionEffect::Allow => path_allow[index] = true,
                        }
                    }
                }
            }
            return path_allow.into_iter().all(|allowed| allowed);
        }
        for load in loads {
            let Some(document) = &load.document else {
                return false;
            };
            for rule in &document.rules {
                if !matches_rule(rule, variant, invocation) {
                    continue;
                }
                match rule.effect {
                    PermissionEffect::Deny | PermissionEffect::Ask => return false,
                    PermissionEffect::Allow => allow = true,
                }
            }
        }
        allow
    }
}

fn candidate_rules_cover_invocation(
    rules: &[&PermissionRule],
    variant: assistant_protocol::AgentVariant,
    invocation: &agent_tools::ResolvedToolInvocation,
) -> bool {
    if let Some(facts) = invocation.facts::<FileBatchAuthorizationFacts>() {
        return facts.paths.iter().all(|path| {
            rules.iter().any(|rule| {
                rule.variants.contains(&variant)
                    && matches!(&rule.matcher, crate::PermissionMatcher::File(matcher)
                        if file_matcher_matches(matcher, facts.operation, path))
            })
        });
    }
    rules
        .iter()
        .any(|rule| matches_rule(rule, variant, invocation))
}
