//! Runtime 权威工具授权器。
//!
//! Run 只冻结变体和作用域；审批方式与权限文件都在每次调用时读取当前 Session/Registry，
//! 因此成功切换模式或显式 reload 会影响活动 Run 的后续 Tool Call。

use std::{future::Future, path::PathBuf, pin::Pin, sync::Arc};

use agent_core::{
    AuthorizationFuture, PolicyEvaluation, ToolAuthorization, ToolAuthorizer, ToolPolicy,
};
use agent_tools::{
    AbsolutePath, FileAuthorizationFacts, FileBatchAuthorizationFacts, FileOperation,
    ResolvedBatchItemRef, ResolvedToolBatch, ResolvedToolInvocation,
};
use assistant_protocol::{AgentVariant, ApprovalDecision, ApprovalId, ApprovalMode};

use super::{
    PermissionCoordinator, PermissionFileScope, PermissionGrantCoordinator, PermissionPaths,
    matcher::{
        InvocationFactKind, fact_kind, file_matcher_matches_with_paths, matches_rule_with_paths,
    },
};
use crate::{
    InputChannelSource, RuntimeError, RuntimeResult, SessionExecutionEnvironment, SessionRole,
    goal::{GoalRunSignalLatch, GoalSignalAuthorizationFacts, UPDATE_GOAL_TOOL_NAME},
    mcp::{
        McpAuthorizationFacts, McpDiscoveryAuthorizationFacts, McpRegistry,
        failure_code as mcp_failure_code,
    },
    runtime::{SpeakAuthorizationFacts, controller::ControllerAuthorizationFacts, now_ms},
    session::SessionController,
    skill::LoadSkillAuthorizationFacts,
    work_plan::WorkPlanAuthorizationFacts,
};

pub(crate) type ApprovalFuture<'a> = Pin<Box<dyn Future<Output = ApprovalResolution> + Send + 'a>>;

#[derive(Clone, Debug)]
pub(crate) struct ApprovalResolution {
    authorization: ToolAuthorization,
    recheck_ask_rules: bool,
}

impl ApprovalResolution {
    pub(crate) fn allowed(_approval_id: ApprovalId, _decision: ApprovalDecision) -> Self {
        Self {
            authorization: ToolAuthorization::Allow,
            recheck_ask_rules: false,
        }
    }

    pub(crate) fn allowed_by_rule(_approval_id: ApprovalId) -> Self {
        Self {
            authorization: ToolAuthorization::Allow,
            recheck_ask_rules: true,
        }
    }

    /// 宿主按会话职责预先放行，不产生审批。
    pub(crate) fn preauthorized() -> Self {
        Self {
            authorization: ToolAuthorization::Allow,
            recheck_ask_rules: false,
        }
    }

    pub(crate) fn user_denied(_approval_id: ApprovalId, _decision: ApprovalDecision) -> Self {
        Self {
            authorization: deny("tool call was denied by the user"),
            recheck_ask_rules: false,
        }
    }

    pub(crate) fn cancelled(_approval_id: ApprovalId, reason: &'static str) -> Self {
        Self {
            authorization: deny(reason),
            recheck_ask_rules: false,
        }
    }

    pub(crate) fn denied(reason: &'static str) -> Self {
        Self {
            authorization: deny(reason),
            recheck_ask_rules: false,
        }
    }
}

/// 审批等待接缝。具体 pending 状态与用户决策由 Runtime 实现，Core 只观察最终授权结果。
pub(crate) trait PermissionApprovalResolver: Send + Sync {
    fn resolve<'a>(
        &'a self,
        invocation: &'a ResolvedToolInvocation,
        batch: &'a ResolvedToolBatch,
        effective_approval_mode: ApprovalMode,
    ) -> ApprovalFuture<'a>;
}

pub(crate) struct RuntimeToolAuthorizer {
    variant: AgentVariant,
    session_role: SessionRole,
    channel_source: Option<InputChannelSource>,
    session: Arc<SessionController>,
    permission_scopes: Vec<PermissionFileScope>,
    permission_coordinator: Arc<PermissionCoordinator>,
    permission_grants: Option<Arc<PermissionGrantCoordinator>>,
    infrastructure_policies: Vec<Arc<dyn ToolPolicy>>,
    attachment_read_source: Option<Arc<dyn agent_tools::FileReadSource>>,
    default_rules: Option<Arc<dyn super::PermissionRuleSource>>,
    workspace_roots: Vec<AbsolutePath>,
    private_roots: Vec<AbsolutePath>,
    approval_resolver: Arc<dyn PermissionApprovalResolver>,
    goal_signal_latch: Option<Arc<GoalRunSignalLatch>>,
    mcp_registry: Option<Arc<McpRegistry>>,
}

#[derive(Clone)]
pub(crate) struct RunAuthorizationScope {
    pub(crate) variant: AgentVariant,
    pub(crate) session_role: SessionRole,
    pub(crate) channel_source: Option<InputChannelSource>,
}

impl RuntimeToolAuthorizer {
    pub(crate) fn new(
        scope: RunAuthorizationScope,
        session: Arc<SessionController>,
        permission_scopes: Vec<PermissionFileScope>,
        permission_coordinator: Arc<PermissionCoordinator>,
        infrastructure_policies: Vec<Arc<dyn ToolPolicy>>,
        environment: &SessionExecutionEnvironment,
        approval_resolver: Arc<dyn PermissionApprovalResolver>,
    ) -> RuntimeResult<Self> {
        let mut private_roots = vec![absolute(&environment.session_private_directory)?];
        if let Some(workspace_private_directory) = &environment.workspace_private_directory {
            private_roots.push(absolute(workspace_private_directory)?);
        }
        let workspace_roots = if environment.workspace_id.is_some() {
            std::iter::once(&environment.working_directory)
                .chain(environment.additional_workspace_directories.iter())
                .map(|path| absolute(path))
                .collect::<RuntimeResult<Vec<_>>>()?
        } else {
            Vec::new()
        };
        Ok(Self {
            variant: scope.variant,
            session_role: scope.session_role,
            channel_source: scope.channel_source,
            session,
            permission_scopes,
            permission_coordinator,
            permission_grants: None,
            infrastructure_policies,
            default_rules: None,
            attachment_read_source: None,
            workspace_roots,
            private_roots,
            approval_resolver,
            goal_signal_latch: None,
            mcp_registry: None,
        })
    }

    pub(crate) fn with_permission_grants(
        mut self,
        grants: Option<Arc<PermissionGrantCoordinator>>,
    ) -> Self {
        self.permission_grants = grants;
        self
    }

    pub(crate) fn with_attachment_read_source(
        mut self,
        source: Option<Arc<dyn agent_tools::FileReadSource>>,
    ) -> Self {
        self.attachment_read_source = source;
        self
    }

    pub(crate) fn with_default_rules(
        mut self,
        source: Option<Arc<dyn super::PermissionRuleSource>>,
    ) -> Self {
        self.default_rules = source;
        self
    }

    async fn current_rules(&self) -> Result<Vec<Vec<super::PermissionRule>>, ()> {
        let mut loads = self
            .permission_coordinator
            .snapshot(&self.permission_scopes)
            .map_err(|_| ())?;
        loads.sort_by(|a, b| b.scope.cmp(&a.scope));
        let mut rules = Vec::new();
        for load in loads {
            let document = load.document.as_ref().ok_or(())?;
            rules.push(document.rules.clone());
        }
        if let Some(source) = &self.default_rules {
            let document = source.load().await.map_err(|_| ())?;
            document.validate().map_err(|_| ())?;
            rules.push(document.rules);
        }
        Ok(rules)
    }

    /// 会话、工作区、全局、内置依次兜底；同层冲突保持 Deny > Ask > Allow。
    /// 审批后的复核也必须使用同一层级，避免低层默认拒绝覆盖用户已配置的许可。
    fn first_layer_effect(
        &self,
        layers: &[Vec<super::PermissionRule>],
        matches: impl Fn(&super::PermissionRule) -> bool,
    ) -> Option<(bool, bool, bool)> {
        for layer in layers {
            let mut effect = (false, false, false);
            for rule in layer {
                if !rule.variants.contains(&self.variant) || !matches(rule) {
                    continue;
                }
                match rule.effect {
                    super::PermissionEffect::Deny => effect.0 = true,
                    super::PermissionEffect::Ask => effect.1 = true,
                    super::PermissionEffect::Allow => effect.2 = true,
                }
            }
            if effect.0 || effect.1 || effect.2 {
                return Some(effect);
            }
        }
        None
    }

    pub(crate) fn with_goal_signal_latch(mut self, latch: Option<Arc<GoalRunSignalLatch>>) -> Self {
        self.goal_signal_latch = latch;
        self
    }

    pub(crate) fn with_mcp_registry(mut self, registry: Arc<McpRegistry>) -> Self {
        self.mcp_registry = Some(registry);
        self
    }

    /// 把单个活动子任务的 OS 临时目录加入 Plan 可写私有根。
    ///
    /// 该目录只随本次子执行的 lease 存活，不进入 Session 环境或权限文件。
    pub(crate) fn with_additional_private_root(mut self, path: &str) -> RuntimeResult<Self> {
        self.private_roots.push(absolute(path)?);
        Ok(self)
    }

    async fn authorize_inner(
        &self,
        invocation: &ResolvedToolInvocation,
        batch: &ResolvedToolBatch,
    ) -> ToolAuthorization {
        self.evaluate(invocation, batch).await
    }

    async fn evaluate(
        &self,
        invocation: &ResolvedToolInvocation,
        batch: &ResolvedToolBatch,
    ) -> ToolAuthorization {
        // 整批检查必须先于任何权限或工具执行，畸形 ask_user 同样构成隔离屏障。
        let feedback_calls = batch
            .iter()
            .filter(|item| match item {
                ResolvedBatchItemRef::Valid(candidate) => candidate
                    .facts::<crate::feedback::FeedbackAuthorizationFacts>()
                    .is_some(),
                ResolvedBatchItemRef::Invalid { tool_name, .. } => tool_name.as_str() == "ask_user",
            })
            .count();
        if feedback_calls > 0 && (batch.len() != 1 || feedback_calls != 1) {
            return deny("ask_user must be the only tool call; retry it in a separate response");
        }
        let goal_signal_calls = batch
            .iter()
            .filter(|item| match item {
                ResolvedBatchItemRef::Valid(candidate) => {
                    candidate.facts::<GoalSignalAuthorizationFacts>().is_some()
                }
                ResolvedBatchItemRef::Invalid { tool_name, .. } => {
                    tool_name.as_str() == UPDATE_GOAL_TOOL_NAME
                }
            })
            .count();
        if goal_signal_calls > 0 {
            if batch.len() != 1 || goal_signal_calls != 1 {
                return deny("update_goal must be the only tool call in its assistant turn");
            }
            if invocation.facts::<GoalSignalAuthorizationFacts>().is_none() {
                return deny("update_goal must be the only tool call in its assistant turn");
            }
            if self
                .goal_signal_latch
                .as_ref()
                .is_some_and(|latch| latch.has_signal())
            {
                return deny("this Run already reported a Goal terminal signal");
            }
            return ToolAuthorization::Allow;
        }
        // Goal 终态信号后仍允许本输出周期完成播报；speak 不改变 Goal 或其他持久业务状态。
        // 这也使同一 Run 的隐藏补播 Loop 不必为绕过 latch 另建 Input/Run。
        if invocation
            .facts::<crate::runtime::assistant_chat::publish::PublishTextFacts>()
            .is_some()
        {
            return ToolAuthorization::Allow;
        }
        if invocation.facts::<SpeakAuthorizationFacts>().is_some() {
            return ToolAuthorization::Allow;
        }
        if self
            .goal_signal_latch
            .as_ref()
            .is_some_and(|latch| latch.has_signal())
        {
            return deny("no further tools are allowed after a Goal terminal signal");
        }
        if invocation
            .facts::<crate::feedback::FeedbackAuthorizationFacts>()
            .is_some()
        {
            return ToolAuthorization::Allow;
        }
        // 发布只写当前执行的声明卡片，后端工具能力仍走独立授权链。
        if invocation
            .facts::<crate::cards::CardAuthorizationFacts>()
            .is_some()
        {
            return ToolAuthorization::Allow;
        }
        // 打开已声明插件应用只请求客户端展示工作台界面，应用内工具调用仍走独立 UI 工具授权链。
        if invocation
            .facts::<crate::cards::UiAppAuthorizationFacts>()
            .is_some()
            || invocation
                .facts::<crate::runtime::ui_app_context::UiAppReadAuthorizationFacts>()
                .is_some()
            || invocation
                .facts::<crate::runtime::agent_notification::AgentNotificationAuthorizationFacts>()
                .is_some()
        {
            return ToolAuthorization::Allow;
        }
        // WorkPlan 是 Session 内部结构化状态，不触及 OS、网络或 Host 基础设施；只有
        // Runtime 私有工具能构造该 facts，因此不进入用户审批和通用权限匹配。
        if invocation.facts::<WorkPlanAuthorizationFacts>().is_some() {
            return ToolAuthorization::Allow;
        }
        // 交付身份只写当前工具结果；Host 仍强制核验 Session 根和可读普通文件。
        if invocation
            .facts::<crate::artifact::ArtifactAuthorizationFacts>()
            .is_some()
        {
            return ToolAuthorization::Allow;
        }
        // Skill 启用只改变模型指令上下文，不授予任何底层能力；真正的文件、Shell 等
        // 调用仍按各自 facts 进入既有权限链，因此 load_skill 本身不增加审批。
        if invocation.facts::<LoadSkillAuthorizationFacts>().is_some() {
            return ToolAuthorization::Allow;
        }
        if invocation
            .facts::<crate::skill::ReadSkillReferenceAuthorizationFacts>()
            .is_some()
        {
            return ToolAuthorization::Allow;
        }
        // 发现网关只读取本 Run 已披露 Server 的内存目录，并在返回前按当前权限删除
        // 显式 Deny；它不调用远端工具，也不把发现动作本身变成 MCP 授权。
        if invocation
            .facts::<McpDiscoveryAuthorizationFacts>()
            .is_some()
        {
            return ToolAuthorization::Allow;
        }
        // 主控工具只由来源门禁通过的 Controller Run 装配，私有 facts 不进入文件权限规则。
        if invocation.facts::<ControllerAuthorizationFacts>().is_some() {
            return ToolAuthorization::Allow;
        }
        if let Some(facts) = invocation.facts::<crate::runtime::McpManagementAuthorizationFacts>() {
            if facts.write && self.variant == AgentVariant::Plan {
                return deny("Plan cannot configure or refresh MCP servers");
            }
            if facts.validate().await.is_err() {
                return deny("MCP configuration changed; query current metadata before retrying");
            }
            if !facts.write {
                return ToolAuthorization::Allow;
            }
        }
        let schedule = invocation.facts::<crate::runtime::ScheduleManagementFacts>();
        if self.variant == AgentVariant::Plan && schedule.is_some_and(|facts| facts.write) {
            return deny("Plan cannot modify or execute schedules");
        }
        let background = invocation.facts::<crate::runtime::BackgroundManagementFacts>();
        if self.variant == AgentVariant::Plan && background.is_some_and(|facts| facts.write) {
            return deny("Plan cannot stop background runs");
        }
        let ui_app_act =
            invocation.facts::<crate::runtime::ui_app_context::UiAppActAuthorizationFacts>();
        if self.variant == AgentVariant::Plan && ui_app_act.is_some() {
            return deny("Plan cannot operate workbench apps");
        }
        // 授权器按解析后的结构化 facts 判断，未知 facts 默认拒绝；不能退回到工具名或原始
        // JSON 猜测权限，否则新工具可能意外绕过现有策略。
        if fact_kind(invocation) == InvocationFactKind::Unknown {
            return deny("tool authorization facts are unsupported");
        }

        // Tool SPI 的 resolve 是同步且无 I/O；MCP compiled Schema 校验需要有界
        // spawn_blocking，因此在任何权限规则或用户审批之前由 Runtime 授权器完成。
        if let Some(facts) = invocation.facts::<McpAuthorizationFacts>() {
            let Some(registry) = &self.mcp_registry else {
                return deny("mcp_server_unavailable");
            };
            if let Err(failure) = registry.validate_invocation(&facts.invocation).await {
                return deny(mcp_failure_code(failure.kind));
            }
        }

        // Plan 的私有目录限制属于不可被规则放宽的产品硬边界，必须先于用户规则判断。
        if self.variant == AgentVariant::Plan && !self.plan_mutations_are_safe(invocation).await {
            return deny(
                "Plan only permits structured file mutations inside Agent private directories",
            );
        }

        // Host policy 表达附件不可变等基础设施事实，同样优先于可编辑权限文件。
        for policy in &self.infrastructure_policies {
            if let PolicyEvaluation::Decide(ToolAuthorization::Deny { reason }) =
                policy.evaluate(invocation, batch)
            {
                return ToolAuthorization::Deny { reason };
            }
        }

        let Ok(rules) = self.current_rules().await else {
            return deny("permission rules are unavailable");
        };
        let paths =
            match super::PermissionPaths::load(invocation, self.attachment_read_source.as_deref())
                .await
            {
                Ok(paths) => paths,
                Err(reason) => return deny(reason),
            };

        if let Some(facts) = invocation.facts::<FileBatchAuthorizationFacts>() {
            // Workspace 缺省能力只依赖 Session 创建时冻结的目录，不落入可编辑权限文件。
            // 显式 Deny/Ask 仍在最终合并时优先于这份隐式 Allow。
            let mut path_effects = facts
                .paths
                .iter()
                .map(|path| {
                    (
                        false,
                        false,
                        self.workspace_default_allows(facts.operation, path),
                    )
                })
                .collect::<Vec<_>>();
            // 每条路径独立选择首个匹配层，不能用一条路径的 Allow 放行整批。
            for (index, path) in facts.paths.iter().enumerate() {
                if let Some(effect) = self.first_layer_effect(&rules, |rule| {
                    let super::PermissionMatcher::File(matcher) = &rule.matcher else {
                        return false;
                    };
                    file_matcher_matches_with_paths(matcher, facts.operation, path, Some(&paths))
                }) {
                    path_effects[index] = effect;
                }
            }

            if path_effects.iter().any(|(denied, _, _)| *denied) {
                return deny("tool call is denied by a permission rule");
            }
            if path_effects.iter().any(|(_, asked, _)| *asked) {
                let Some(approval_mode) = self.current_approval_mode() else {
                    return deny("session approval mode is unavailable");
                };
                return self
                    .resolve_or_consume_grant(invocation, batch, &paths, approval_mode)
                    .await;
            }
            if path_effects.iter().all(|(_, _, allowed)| *allowed) {
                return ToolAuthorization::Allow;
            }
            return match self.current_approval_mode() {
                None => deny("session approval mode is unavailable"),
                Some(ApprovalMode::Ask) => {
                    self.resolve_or_consume_grant(invocation, batch, &paths, ApprovalMode::Ask)
                        .await
                }
                Some(ApprovalMode::Auto) => ToolAuthorization::Allow,
            };
        }

        let (deny_rule, ask_rule, allow_rule) = self
            .first_layer_effect(&rules, |rule| {
                matches_rule_with_paths(rule, self.variant, invocation, Some(&paths))
            })
            .unwrap_or((
                false,
                false,
                invocation
                    .facts::<FileAuthorizationFacts>()
                    .is_some_and(|facts| {
                        self.workspace_default_allows(facts.operation, &facts.path)
                    })
                    || background.is_some_and(|facts| !facts.write)
                    || schedule.is_some_and(|facts| !facts.write)
                    || (!matches!(self.channel_source, Some(InputChannelSource::Device(_)))
                        && invocation
                            .facts::<McpAuthorizationFacts>()
                            .is_some_and(|facts| {
                                self.permission_coordinator
                                    .is_mcp_always_allowed(&facts.invocation.server_key)
                            })),
            ));

        if deny_rule {
            return deny("tool call is denied by a permission rule");
        }
        if ask_rule {
            let Some(approval_mode) = self.current_approval_mode() else {
                return deny("session approval mode is unavailable");
            };
            return self
                .resolve_or_consume_grant(invocation, batch, &paths, approval_mode)
                .await;
        }
        if allow_rule {
            return ToolAuthorization::Allow;
        }
        if ui_app_act.is_some_and(|facts| facts.destructive) {
            return self
                .resolve_or_consume_grant(invocation, batch, &paths, ApprovalMode::Ask)
                .await;
        }
        match self.current_approval_mode() {
            None => deny("session approval mode is unavailable"),
            Some(ApprovalMode::Ask) => {
                self.resolve_or_consume_grant(invocation, batch, &paths, ApprovalMode::Ask)
                    .await
            }
            Some(ApprovalMode::Auto) => ToolAuthorization::Allow,
        }
    }

    fn current_approval_mode(&self) -> Option<ApprovalMode> {
        self.session.current_approval_mode().ok()
    }

    async fn resolve_or_consume_grant(
        &self,
        invocation: &ResolvedToolInvocation,
        batch: &ResolvedToolBatch,
        paths: &PermissionPaths,
        effective_approval_mode: ApprovalMode,
    ) -> ToolAuthorization {
        if self.session_role == SessionRole::Controller
            && self.session.contact_id.is_none()
            && let Some(grants) = &self.permission_grants
        {
            let Ok(timestamp_ms) = now_ms() else {
                return deny("system clock is unavailable");
            };
            match grants
                .try_consume_controller_grant(self.variant, invocation, paths, timestamp_ms)
                .await
            {
                Ok(Some(_)) => return ToolAuthorization::Allow,
                Ok(None) => {}
                Err(_) => return deny("controller permission grant store is unavailable"),
            }
        }
        if matches!(self.channel_source, Some(InputChannelSource::Device(_))) {
            return deny(
                "tool call is not authorized for voice/device controller session; ask the user to add a controller permission rule or one-time pre-authorization in Settings -> Permissions -> Controller",
            );
        }
        self.resolve_and_recheck(invocation, batch, effective_approval_mode)
            .await
    }

    async fn resolve_and_recheck(
        &self,
        invocation: &ResolvedToolInvocation,
        batch: &ResolvedToolBatch,
        effective_approval_mode: ApprovalMode,
    ) -> ToolAuthorization {
        let resolution = self
            .approval_resolver
            .resolve(invocation, batch, effective_approval_mode)
            .await;
        if resolution.authorization != ToolAuthorization::Allow {
            return resolution.authorization;
        }
        // 审批可能等待很久。期间用户可以 reload 新规则，Session/Host 状态也可能变化；
        // 因此旧的 Allow 只是继续检查的许可，不能直接成为最终执行许可。
        if let Some(evaluation) = self
            .current_hard_or_rule_denial(invocation, batch, resolution.recheck_ask_rules)
            .await
        {
            evaluation
        } else {
            resolution.authorization
        }
    }

    async fn current_hard_or_rule_denial(
        &self,
        invocation: &ResolvedToolInvocation,
        batch: &ResolvedToolBatch,
        recheck_ask_rules: bool,
    ) -> Option<ToolAuthorization> {
        if let Some(facts) = invocation.facts::<crate::runtime::McpManagementAuthorizationFacts>()
            && ((facts.write && self.variant == AgentVariant::Plan)
                || facts.validate().await.is_err())
        {
            return Some(deny(
                "MCP configuration changed or became denied while approval was pending",
            ));
        }
        if let Some(facts) = invocation.facts::<McpAuthorizationFacts>() {
            let Some(registry) = &self.mcp_registry else {
                return Some(deny("mcp_server_unavailable"));
            };
            if let Err(failure) = registry.validate_invocation(&facts.invocation).await {
                return Some(deny(mcp_failure_code(failure.kind)));
            }
        }
        if self.variant == AgentVariant::Plan
            && invocation
                .facts::<crate::runtime::ui_app_context::UiAppActAuthorizationFacts>()
                .is_some()
        {
            return Some(deny("Plan cannot operate workbench apps"));
        }
        if self.variant == AgentVariant::Plan && !self.plan_mutations_are_safe(invocation).await {
            return Some(deny("tool call became denied while approval was pending"));
        }
        if self.infrastructure_policies.iter().any(|policy| {
            matches!(
                policy.evaluate(invocation, batch),
                PolicyEvaluation::Decide(ToolAuthorization::Deny { .. })
            )
        }) {
            return Some(deny("tool call became denied while approval was pending"));
        }
        let Ok(rules) = self.current_rules().await else {
            return Some(deny(
                "permission rules became unavailable while approval was pending",
            ));
        };
        let Ok(paths) =
            super::PermissionPaths::load(invocation, self.attachment_read_source.as_deref()).await
        else {
            return Some(deny(
                "permission paths became unavailable while approval was pending",
            ));
        };
        let denied = if let Some(facts) = invocation.facts::<FileBatchAuthorizationFacts>() {
            facts.paths.iter().any(|path| {
                self.first_layer_effect(&rules, |rule| {
                    let super::PermissionMatcher::File(matcher) = &rule.matcher else {
                        return false;
                    };
                    file_matcher_matches_with_paths(matcher, facts.operation, path, Some(&paths))
                })
                .is_some_and(|(deny, ask, _)| deny || (recheck_ask_rules && ask))
            })
        } else {
            self.first_layer_effect(&rules, |rule| {
                matches_rule_with_paths(rule, self.variant, invocation, Some(&paths))
            })
            .is_some_and(|(deny, ask, _)| deny || (recheck_ask_rules && ask))
        };
        if denied {
            return Some(deny("tool call became denied while approval was pending"));
        }
        None
    }

    // 旧单目标与整批目标共用 Plan 硬边界；规则或一次性审批不得放宽任一位置。
    async fn plan_mutations_are_safe(&self, invocation: &ResolvedToolInvocation) -> bool {
        if let Some(facts) = invocation.facts::<crate::runtime::BackgroundManagementFacts>() {
            return !facts.write;
        }
        if let Some(facts) = invocation.facts::<FileAuthorizationFacts>() {
            return !is_mutation(facts.operation)
                || self.plan_mutation_is_safe(facts.path.clone()).await;
        }
        if let Some(facts) = invocation.facts::<FileBatchAuthorizationFacts>()
            && is_mutation(facts.operation)
        {
            for path in &facts.paths {
                if !self.plan_mutation_is_safe(path.clone()).await {
                    return false;
                }
            }
        }
        true
    }

    async fn plan_mutation_is_safe(&self, target: AbsolutePath) -> bool {
        let roots = self.private_roots.clone();
        tokio::task::spawn_blocking(move || {
            roots.iter().any(|root| {
                target.as_path().starts_with(root.as_path())
                    && physical_path_stays_within(target.as_path().to_path_buf(), root)
            })
        })
        .await
        .unwrap_or(false)
    }

    fn workspace_default_allows(&self, operation: FileOperation, target: &AbsolutePath) -> bool {
        let operation_allowed = match operation {
            FileOperation::Read
            | FileOperation::List
            | FileOperation::Find
            | FileOperation::Search => true,
            FileOperation::Write | FileOperation::Edit | FileOperation::Delete => {
                self.variant == AgentVariant::Build
            }
        };
        operation_allowed
            && self
                .workspace_roots
                .iter()
                .any(|root| target.as_path().starts_with(root.as_path()))
    }
}

impl ToolAuthorizer for RuntimeToolAuthorizer {
    fn authorize<'a>(
        &'a self,
        invocation: &'a ResolvedToolInvocation,
        batch: &'a ResolvedToolBatch,
    ) -> AuthorizationFuture<'a> {
        Box::pin(self.authorize_inner(invocation, batch))
    }
}

fn absolute(path: &str) -> RuntimeResult<AbsolutePath> {
    AbsolutePath::new(path).map_err(|_| RuntimeError::InternalStateUnavailable {
        component: "session private directory",
    })
}

fn is_mutation(operation: FileOperation) -> bool {
    matches!(
        operation,
        FileOperation::Write | FileOperation::Edit | FileOperation::Delete
    )
}

/// 对目标或最近存在祖先做物理解析，拒绝私有目录内通过 symlink 逃逸的路径。
/// 同一用户并发替换路径仍不属于 OS 沙箱保证。
fn physical_path_stays_within(mut target: PathBuf, root: &AbsolutePath) -> bool {
    let Ok(canonical_root) = std::fs::canonicalize(root.as_path()) else {
        return false;
    };
    loop {
        match std::fs::symlink_metadata(&target) {
            Ok(_) => {
                return std::fs::canonicalize(&target)
                    .is_ok_and(|canonical| canonical.starts_with(&canonical_root));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if !target.pop() {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
}

fn deny(reason: &'static str) -> ToolAuthorization {
    ToolAuthorization::Deny {
        reason: reason.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    mod default_rules;
    use std::sync::Arc;

    use agent_core::{ToolAuthorization, ToolAuthorizer};
    use agent_model::SystemPromptSnapshot;
    use agent_tools::{
        Dispatcher, FileAuthorizationFacts, FileBatchAuthorizationFacts, FileOperation,
        ResolvedBatchItemRef, SessionPathResolver, Tool, ToolContext, ToolError, ToolExecuteFuture,
        ToolRegistry, ToolResolution,
    };
    use agent_types::{ToolCall, ToolCallId, ToolName};
    use assistant_protocol::{
        AgentVariant, ApprovalId, ApprovalMode, GoalId, RunId, SessionId, SessionTitleOrigin,
    };
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;
    use crate::permission::{
        PermissionFileRevision, PermissionFileStore, VolatilePermissionFileStore,
    };

    #[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
    struct FileInput {
        path: String,
    }

    struct FileFactsTool {
        operation: FileOperation,
        resolver: SessionPathResolver,
    }

    #[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
    struct BatchFileInput {
        paths: Vec<String>,
    }

    struct BatchFileFactsTool {
        resolver: SessionPathResolver,
    }

    #[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
    struct GoalSignalInput {
        summary: String,
    }

    struct GoalSignalFactsTool;

    impl Tool for GoalSignalFactsTool {
        type Input = GoalSignalInput;
        type ResolvedInput = GoalSignalInput;
        type Output = serde_json::Value;

        fn name(&self) -> ToolName {
            ToolName::new("update_goal").expect("tool name")
        }

        fn description(&self) -> String {
            "test goal signal facts".to_owned()
        }

        fn resolve(
            &self,
            input: Self::Input,
        ) -> Result<ToolResolution<Self::ResolvedInput>, ToolError> {
            let semantic = json!({"summary": input.summary});
            Ok(ToolResolution::with_facts(
                input,
                GoalSignalAuthorizationFacts,
                semantic,
            ))
        }

        fn execute<'a>(
            &'a self,
            _input: Self::ResolvedInput,
            _context: ToolContext,
        ) -> ToolExecuteFuture<'a, Self::Output> {
            Box::pin(std::future::ready(Ok(json!({"ok": true}))))
        }
    }

    impl Tool for BatchFileFactsTool {
        type Input = BatchFileInput;
        type ResolvedInput = BatchFileInput;
        type Output = serde_json::Value;

        fn name(&self) -> ToolName {
            ToolName::new("inspect_images").expect("tool name")
        }

        fn description(&self) -> String {
            "test batch file facts".to_owned()
        }

        fn resolve(
            &self,
            input: Self::Input,
        ) -> Result<ToolResolution<Self::ResolvedInput>, ToolError> {
            let paths = input
                .paths
                .iter()
                .map(|path| {
                    self.resolver
                        .resolve(path)
                        .map_err(|error| ToolError::invalid_input(error.to_string()))
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ToolResolution::with_facts(
                input,
                FileBatchAuthorizationFacts {
                    operation: FileOperation::Read,
                    paths: paths.clone(),
                },
                json!({"paths": paths, "operation": "read"}),
            ))
        }

        fn execute<'a>(
            &'a self,
            _input: Self::ResolvedInput,
            _context: ToolContext,
        ) -> ToolExecuteFuture<'a, Self::Output> {
            Box::pin(std::future::ready(Ok(json!({"ok": true}))))
        }
    }

    impl Tool for FileFactsTool {
        type Input = FileInput;
        type ResolvedInput = FileInput;
        type Output = serde_json::Value;

        fn name(&self) -> ToolName {
            ToolName::new(match self.operation {
                FileOperation::Write => "write_file",
                FileOperation::Edit => "edit_file",
                FileOperation::Delete => "delete_file",
                _ => "read_file",
            })
            .expect("tool name")
        }

        fn description(&self) -> String {
            "test file facts".to_owned()
        }

        fn resolve(
            &self,
            input: Self::Input,
        ) -> Result<ToolResolution<Self::ResolvedInput>, ToolError> {
            let path = self
                .resolver
                .resolve(&input.path)
                .map_err(|error| ToolError::invalid_input(error.to_string()))?;
            Ok(ToolResolution::with_facts(
                input,
                FileAuthorizationFacts {
                    operation: self.operation,
                    path: path.clone(),
                },
                json!({"path": path.as_path()}),
            ))
        }

        fn execute<'a>(
            &'a self,
            _input: Self::ResolvedInput,
            _context: ToolContext,
        ) -> ToolExecuteFuture<'a, Self::Output> {
            Box::pin(std::future::ready(Ok(json!({"ok": true}))))
        }
    }

    struct StaticApproval(ToolAuthorization);

    impl PermissionApprovalResolver for StaticApproval {
        fn resolve<'a>(
            &'a self,
            _invocation: &'a ResolvedToolInvocation,
            _batch: &'a ResolvedToolBatch,
            _effective_approval_mode: ApprovalMode,
        ) -> ApprovalFuture<'a> {
            let resolution = if self.0 == ToolAuthorization::Allow {
                ApprovalResolution::allowed(
                    ApprovalId::new("approval-test").expect("approval id"),
                    ApprovalDecision::AllowOnce,
                )
            } else {
                ApprovalResolution::denied("scripted rejection")
            };
            Box::pin(std::future::ready(resolution))
        }
    }

    fn test_authorizer(
        variant: AgentVariant,
        approval_mode: ApprovalMode,
        permission_scopes: Vec<PermissionFileScope>,
        permission_coordinator: Arc<PermissionCoordinator>,
        infrastructure_policies: Vec<Arc<dyn ToolPolicy>>,
        environment: &SessionExecutionEnvironment,
        approval_resolver: Arc<dyn PermissionApprovalResolver>,
    ) -> RuntimeResult<RuntimeToolAuthorizer> {
        RuntimeToolAuthorizer::new(
            RunAuthorizationScope {
                variant,
                session_role: crate::SessionRole::Standard,
                channel_source: None,
            },
            Arc::new(SessionController::new(crate::StoredSession {
                assistant_id: None,
                contact_id: None,
                context_management_mode: None,
                server_history_key: None,
                custom_agent: None,
                agent_shell_environment: None,
                agent_shell_kind: None,
                session_id: SessionId::new("s-test").expect("session id"),
                title: "test".to_owned(),
                model_selection: None,
                reasoning_effort: None,
                system_prompt: SystemPromptSnapshot::default(),
                environment: environment.clone(),
                lifecycle: crate::StoredSessionLifecycle::Active,
                current_variant: variant,
                approval_mode,
                role: crate::SessionRole::Standard,
                materialization_key: None,
                automatic_title_pending: false,
                proxy: None,
                pc_output_hosting: None,
                body_generation: 1,
                message_count: 0,
                created_at_ms: 1,
                updated_at_ms: 1,
                archived_at_ms: None,
                is_pinned: false,
                title_origin: SessionTitleOrigin::Generated,
                conversation_state: crate::StoredConversationState::Available,
            })),
            permission_scopes,
            permission_coordinator,
            infrastructure_policies,
            environment,
            approval_resolver,
        )
    }

    #[tokio::test]
    async fn deny_and_ask_override_allow_and_auto() {
        let root = TempDir::new().expect("tempdir");
        let environment = environment(&root);
        let target = root.path().join("workspace/out.txt");
        let global = file_rule_document("allow", target.to_string_lossy().as_ref());
        let workspace = file_rule_document("ask", target.to_string_lossy().as_ref());
        let session = file_rule_document("deny", target.to_string_lossy().as_ref());
        let permission_coordinator = coordinator([
            (PermissionFileScope::Global, global),
            (workspace_scope(), workspace),
            (session_scope(), session),
        ])
        .await;
        let authorizer = test_authorizer(
            AgentVariant::Build,
            ApprovalMode::Auto,
            scopes(),
            permission_coordinator,
            Vec::new(),
            &environment,
            Arc::new(StaticApproval(ToolAuthorization::Allow)),
        )
        .expect("authorizer");
        assert!(matches!(
            authorize_file(&authorizer, &environment, &target).await,
            ToolAuthorization::Deny { .. }
        ));

        let ask_coordinator = coordinator([
            (
                PermissionFileScope::Global,
                file_rule_document("allow", target.to_string_lossy().as_ref()),
            ),
            (
                workspace_scope(),
                file_rule_document("ask", target.to_string_lossy().as_ref()),
            ),
            (session_scope(), empty_document()),
        ])
        .await;
        let ask_authorizer = test_authorizer(
            AgentVariant::Build,
            ApprovalMode::Auto,
            scopes(),
            ask_coordinator,
            Vec::new(),
            &environment,
            Arc::new(StaticApproval(ToolAuthorization::Deny {
                reason: "scripted rejection".to_owned(),
            })),
        )
        .expect("ask authorizer");
        assert_eq!(
            authorize_file(&ask_authorizer, &environment, &target).await,
            ToolAuthorization::Deny {
                reason: "scripted rejection".to_owned()
            }
        );
    }

    #[tokio::test]
    async fn plan_only_allows_structured_mutation_in_physical_private_roots() {
        let root = TempDir::new().expect("tempdir");
        let environment = environment(&root);
        let coordinator = coordinator([
            (PermissionFileScope::Global, empty_document()),
            (workspace_scope(), empty_document()),
            (session_scope(), empty_document()),
        ])
        .await;
        let plan = test_authorizer(
            AgentVariant::Plan,
            ApprovalMode::Auto,
            scopes(),
            coordinator.clone(),
            Vec::new(),
            &environment,
            Arc::new(StaticApproval(ToolAuthorization::Allow)),
        )
        .expect("plan authorizer");
        let private_target =
            PathBuf::from(&environment.session_private_directory).join("analysis.js");
        assert_eq!(
            authorize_file(&plan, &environment, &private_target).await,
            ToolAuthorization::Allow
        );
        let workspace_target = root.path().join("workspace/product.rs");
        assert!(matches!(
            authorize_file(&plan, &environment, &workspace_target).await,
            ToolAuthorization::Deny { .. }
        ));

        let build = test_authorizer(
            AgentVariant::Build,
            ApprovalMode::Auto,
            scopes(),
            coordinator,
            Vec::new(),
            &environment,
            Arc::new(StaticApproval(ToolAuthorization::Allow)),
        )
        .expect("build authorizer");
        assert_eq!(
            authorize_file(&build, &environment, &workspace_target).await,
            ToolAuthorization::Allow
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = root.path().join("outside");
            std::fs::create_dir(&outside).expect("outside");
            let link = PathBuf::from(&environment.session_private_directory).join("escape");
            symlink(&outside, &link).expect("symlink");
            assert!(matches!(
                authorize_file(&plan, &environment, &link.join("escaped.txt")).await,
                ToolAuthorization::Deny { .. }
            ));
        }
    }

    #[tokio::test]
    async fn workspace_defaults_use_frozen_primary_and_additional_roots() {
        let root = TempDir::new().expect("tempdir");
        let environment = environment(&root);
        let permissions = coordinator([
            (PermissionFileScope::Global, empty_document()),
            (workspace_scope(), empty_document()),
            (session_scope(), empty_document()),
        ])
        .await;
        let rejecting_approval = Arc::new(StaticApproval(ToolAuthorization::Deny {
            reason: "unexpected approval".to_owned(),
        }));
        let plan = test_authorizer(
            AgentVariant::Plan,
            ApprovalMode::Ask,
            scopes(),
            permissions.clone(),
            Vec::new(),
            &environment,
            rejecting_approval.clone(),
        )
        .expect("plan authorizer");
        let build = test_authorizer(
            AgentVariant::Build,
            ApprovalMode::Ask,
            scopes(),
            permissions,
            Vec::new(),
            &environment,
            rejecting_approval,
        )
        .expect("build authorizer");
        let primary = PathBuf::from(&environment.working_directory).join("src/lib.rs");
        let additional =
            PathBuf::from(&environment.additional_workspace_directories[0]).join("docs/design.md");
        let outside = root.path().join("outside/readme.md");

        for operation in [
            FileOperation::Read,
            FileOperation::List,
            FileOperation::Find,
            FileOperation::Search,
        ] {
            assert_eq!(
                authorize_file_operation(&plan, &environment, &primary, operation).await,
                ToolAuthorization::Allow
            );
            assert_eq!(
                authorize_file_operation(&build, &environment, &additional, operation).await,
                ToolAuthorization::Allow
            );
        }
        for operation in [
            FileOperation::Write,
            FileOperation::Edit,
            FileOperation::Delete,
        ] {
            assert_eq!(
                authorize_file_operation(&build, &environment, &additional, operation).await,
                ToolAuthorization::Allow
            );
            assert!(matches!(
                authorize_file_operation(&plan, &environment, &primary, operation).await,
                ToolAuthorization::Deny { .. }
            ));
        }
        assert_eq!(
            authorize_file_operation(&build, &environment, &outside, FileOperation::Read).await,
            ToolAuthorization::Deny {
                reason: "scripted rejection".to_owned()
            }
        );
    }

    #[tokio::test]
    async fn active_authorizer_reads_the_current_session_approval_mode_per_call() {
        let root = TempDir::new().expect("tempdir");
        let environment = environment(&root);
        let target = root.path().join("outside/readme.md");
        let permissions = coordinator([
            (PermissionFileScope::Global, empty_document()),
            (workspace_scope(), empty_document()),
            (session_scope(), empty_document()),
        ])
        .await;
        let authorizer = test_authorizer(
            AgentVariant::Build,
            ApprovalMode::Ask,
            scopes(),
            permissions,
            Vec::new(),
            &environment,
            Arc::new(StaticApproval(ToolAuthorization::Deny {
                reason: "approval required".to_owned(),
            })),
        )
        .expect("authorizer");

        assert!(matches!(
            authorize_file_operation(&authorizer, &environment, &target, FileOperation::Read).await,
            ToolAuthorization::Deny { .. }
        ));
        authorizer
            .session
            .lock_state()
            .expect("session state")
            .approval_mode = ApprovalMode::Auto;
        assert_eq!(
            authorize_file_operation(&authorizer, &environment, &target, FileOperation::Read).await,
            ToolAuthorization::Allow
        );
    }

    #[tokio::test]
    async fn workspace_batch_default_requires_every_path_to_be_in_a_frozen_root() {
        let root = TempDir::new().expect("tempdir");
        let environment = environment(&root);
        let permissions = coordinator([
            (PermissionFileScope::Global, empty_document()),
            (workspace_scope(), empty_document()),
            (session_scope(), empty_document()),
        ])
        .await;
        let authorizer = test_authorizer(
            AgentVariant::Build,
            ApprovalMode::Ask,
            scopes(),
            permissions,
            Vec::new(),
            &environment,
            Arc::new(StaticApproval(ToolAuthorization::Deny {
                reason: "unexpected approval".to_owned(),
            })),
        )
        .expect("authorizer");
        let primary = PathBuf::from(&environment.working_directory).join("a.png");
        let additional =
            PathBuf::from(&environment.additional_workspace_directories[0]).join("b.png");
        assert_eq!(
            authorize_batch_read(&authorizer, &environment, &[&primary, &additional]).await,
            ToolAuthorization::Allow
        );

        let outside = root.path().join("outside.png");
        assert_eq!(
            authorize_batch_read(&authorizer, &environment, &[&primary, &outside]).await,
            ToolAuthorization::Deny {
                reason: "scripted rejection".to_owned()
            }
        );
    }

    #[tokio::test]
    async fn plan_child_can_write_only_inside_its_additional_private_root() {
        let root = TempDir::new().expect("tempdir");
        let environment = environment(&root);
        let child_private = root.path().join("child-private");
        std::fs::create_dir(&child_private).expect("child private directory");
        let coordinator = coordinator([
            (PermissionFileScope::Global, empty_document()),
            (workspace_scope(), empty_document()),
            (session_scope(), empty_document()),
        ])
        .await;
        let plan = test_authorizer(
            AgentVariant::Plan,
            ApprovalMode::Auto,
            scopes(),
            coordinator,
            Vec::new(),
            &environment,
            Arc::new(StaticApproval(ToolAuthorization::Allow)),
        )
        .expect("plan authorizer")
        .with_additional_private_root(child_private.to_string_lossy().as_ref())
        .expect("child private root");

        assert_eq!(
            authorize_file(&plan, &environment, &child_private.join("analysis.rs")).await,
            ToolAuthorization::Allow
        );
        assert!(matches!(
            authorize_file(&plan, &environment, &root.path().join("outside.rs")).await,
            ToolAuthorization::Deny { .. }
        ));
    }

    #[tokio::test]
    async fn active_authorizer_reads_the_reloaded_registry_on_each_call() {
        let root = TempDir::new().expect("tempdir");
        let environment = environment(&root);
        let target = root.path().join("workspace/reload.txt");
        let scope = PermissionFileScope::Global;
        let store = Arc::new(VolatilePermissionFileStore::default());
        let revision = store
            .replace_permission_file(
                &scope,
                &PermissionFileRevision::Missing,
                file_rule_document("allow", target.to_string_lossy().as_ref()),
            )
            .await
            .expect("initial permission file");
        let coordinator =
            Arc::new(PermissionCoordinator::open(store.clone(), vec![scope.clone()]).await);
        let authorizer = test_authorizer(
            AgentVariant::Build,
            ApprovalMode::Ask,
            vec![scope.clone()],
            coordinator.clone(),
            Vec::new(),
            &environment,
            Arc::new(StaticApproval(ToolAuthorization::Deny {
                reason: "unexpected approval".to_owned(),
            })),
        )
        .expect("authorizer");
        assert_eq!(
            authorize_file(&authorizer, &environment, &target).await,
            ToolAuthorization::Allow
        );

        store
            .replace_permission_file(
                &scope,
                &revision,
                file_rule_document("deny", target.to_string_lossy().as_ref()),
            )
            .await
            .expect("replace permission file");
        let outcome = coordinator
            .reload(vec![scope])
            .await
            .expect("reload permissions");
        assert!(outcome.applied);
        assert!(matches!(
            authorize_file(&authorizer, &environment, &target).await,
            ToolAuthorization::Deny { .. }
        ));
    }

    #[tokio::test]
    async fn batch_reads_combine_separate_allow_roots_and_deny_any_matching_path() {
        let root = TempDir::new().expect("tempdir");
        let environment = environment(&root);
        let workspace_image = root.path().join("workspace/a.png");
        let private_image = root.path().join("session-private/b.png");
        let paths = [&workspace_image, &private_image];
        let allowed = coordinator([
            (
                PermissionFileScope::Global,
                batch_read_rule_document(
                    [
                        ("allow-workspace", "allow", root.path().join("workspace")),
                        (
                            "allow-private",
                            "allow",
                            root.path().join("session-private"),
                        ),
                    ]
                    .as_slice(),
                ),
            ),
            (workspace_scope(), empty_document()),
            (session_scope(), empty_document()),
        ])
        .await;
        let authorizer = test_authorizer(
            AgentVariant::Build,
            ApprovalMode::Ask,
            scopes(),
            allowed,
            Vec::new(),
            &environment,
            Arc::new(StaticApproval(ToolAuthorization::Deny {
                reason: "unexpected approval".to_owned(),
            })),
        )
        .expect("authorizer");
        assert_eq!(
            authorize_batch_read(&authorizer, &environment, &paths).await,
            ToolAuthorization::Allow
        );

        let denied = coordinator([
            (
                PermissionFileScope::Global,
                batch_read_rule_document(
                    [
                        ("allow-all", "allow", root.path().to_path_buf()),
                        ("deny-private", "deny", root.path().join("session-private")),
                    ]
                    .as_slice(),
                ),
            ),
            (workspace_scope(), empty_document()),
            (session_scope(), empty_document()),
        ])
        .await;
        let authorizer = test_authorizer(
            AgentVariant::Build,
            ApprovalMode::Auto,
            scopes(),
            denied,
            Vec::new(),
            &environment,
            Arc::new(StaticApproval(ToolAuthorization::Allow)),
        )
        .expect("authorizer");
        assert!(matches!(
            authorize_batch_read(&authorizer, &environment, &paths).await,
            ToolAuthorization::Deny { .. }
        ));
    }

    async fn authorize_file(
        authorizer: &RuntimeToolAuthorizer,
        environment: &SessionExecutionEnvironment,
        target: &std::path::Path,
    ) -> ToolAuthorization {
        authorize_file_operation(authorizer, environment, target, FileOperation::Write).await
    }

    async fn authorize_file_operation(
        authorizer: &RuntimeToolAuthorizer,
        environment: &SessionExecutionEnvironment,
        target: &std::path::Path,
        operation: FileOperation,
    ) -> ToolAuthorization {
        let tool_name = match operation {
            FileOperation::Write => "write_file",
            FileOperation::Edit => "edit_file",
            FileOperation::Delete => "delete_file",
            _ => "read_file",
        };
        let mut registry = ToolRegistry::new();
        registry
            .register(FileFactsTool {
                operation,
                resolver: SessionPathResolver::new(
                    AbsolutePath::new(&environment.working_directory).expect("working directory"),
                ),
            })
            .expect("register tool");
        let batch = Dispatcher::resolve_batch(
            &registry.snapshot(),
            &[ToolCall {
                id: ToolCallId::new("call-write").expect("call id"),
                name: ToolName::new(tool_name).expect("tool name"),
                arguments: json!({"path": target}),
            }],
        );
        let ResolvedBatchItemRef::Valid(invocation) = batch.get(0).expect("batch item") else {
            panic!("file call resolves");
        };
        authorizer.authorize(invocation, &batch).await
    }

    async fn authorize_batch_read(
        authorizer: &RuntimeToolAuthorizer,
        environment: &SessionExecutionEnvironment,
        paths: &[&std::path::PathBuf],
    ) -> ToolAuthorization {
        let mut registry = ToolRegistry::new();
        registry
            .register(BatchFileFactsTool {
                resolver: SessionPathResolver::new(
                    AbsolutePath::new(&environment.working_directory).expect("working directory"),
                ),
            })
            .expect("register tool");
        let batch = Dispatcher::resolve_batch(
            &registry.snapshot(),
            &[ToolCall {
                id: ToolCallId::new("call-inspect").expect("call id"),
                name: ToolName::new("inspect_images").expect("tool name"),
                arguments: json!({"paths": paths}),
            }],
        );
        let ResolvedBatchItemRef::Valid(invocation) = batch.get(0).expect("batch item") else {
            panic!("batch read resolves");
        };
        authorizer.authorize(invocation, &batch).await
    }

    #[tokio::test]
    async fn goal_signal_must_be_alone_and_closes_the_run_tool_gate() {
        let root = TempDir::new().expect("tempdir");
        let environment = environment(&root);
        let permissions = coordinator([
            (PermissionFileScope::Global, empty_document()),
            (workspace_scope(), empty_document()),
            (session_scope(), empty_document()),
        ])
        .await;
        let latch = Arc::new(crate::goal::GoalRunSignalLatch::new(
            crate::goal::GoalRunBinding {
                goal_id: GoalId::new("goal-authorizer").expect("goal id"),
                generation: 1,
                run_id: RunId::new("run-authorizer").expect("run id"),
            },
        ));
        let authorizer = test_authorizer(
            AgentVariant::Build,
            ApprovalMode::Auto,
            scopes(),
            permissions,
            Vec::new(),
            &environment,
            Arc::new(StaticApproval(ToolAuthorization::Allow)),
        )
        .expect("authorizer")
        .with_goal_signal_latch(Some(latch.clone()));

        let mut registry = ToolRegistry::new();
        registry.register(GoalSignalFactsTool).expect("goal tool");
        registry
            .register(FileFactsTool {
                operation: FileOperation::Write,
                resolver: SessionPathResolver::new(
                    AbsolutePath::new(&environment.working_directory).expect("working directory"),
                ),
            })
            .expect("file tool");
        let snapshot = registry.snapshot();
        let goal_call = ToolCall {
            id: ToolCallId::new("call-goal").expect("call id"),
            name: ToolName::new("update_goal").expect("tool name"),
            arguments: json!({"summary": "done"}),
        };
        let file_call = ToolCall {
            id: ToolCallId::new("call-write").expect("call id"),
            name: ToolName::new("write_file").expect("tool name"),
            arguments: json!({"path": root.path().join("workspace/out.txt")}),
        };
        let mixed = Dispatcher::resolve_batch(&snapshot, &[file_call.clone(), goal_call.clone()]);
        for item in mixed.iter() {
            let ResolvedBatchItemRef::Valid(invocation) = item else {
                panic!("mixed calls resolve");
            };
            assert!(matches!(
                authorizer.authorize(invocation, &mixed).await,
                ToolAuthorization::Deny { .. }
            ));
        }

        let malformed_goal = ToolCall {
            id: ToolCallId::new("call-goal-invalid").expect("call id"),
            name: ToolName::new("update_goal").expect("tool name"),
            arguments: json!({}),
        };
        let malformed_mixed =
            Dispatcher::resolve_batch(&snapshot, &[file_call.clone(), malformed_goal]);
        let ResolvedBatchItemRef::Valid(file_invocation) =
            malformed_mixed.get(0).expect("file item")
        else {
            panic!("file call resolves");
        };
        assert!(matches!(
            authorizer
                .authorize(file_invocation, &malformed_mixed)
                .await,
            ToolAuthorization::Deny { .. }
        ));

        let goal_only = Dispatcher::resolve_batch(&snapshot, std::slice::from_ref(&goal_call));
        let ResolvedBatchItemRef::Valid(goal_invocation) = goal_only.get(0).expect("goal item")
        else {
            panic!("goal call resolves");
        };
        assert_eq!(
            authorizer.authorize(goal_invocation, &goal_only).await,
            ToolAuthorization::Allow
        );

        latch
            .record(crate::goal::GoalAgentStatus::Complete, "done".to_owned())
            .expect("record signal");
        assert!(matches!(
            authorizer.authorize(goal_invocation, &goal_only).await,
            ToolAuthorization::Deny { .. }
        ));
        let file_only = Dispatcher::resolve_batch(&snapshot, std::slice::from_ref(&file_call));
        let ResolvedBatchItemRef::Valid(file_invocation) = file_only.get(0).expect("file item")
        else {
            panic!("file call resolves");
        };
        assert!(matches!(
            authorizer.authorize(file_invocation, &file_only).await,
            ToolAuthorization::Deny { .. }
        ));
    }

    async fn coordinator<const N: usize>(
        documents: [(PermissionFileScope, Vec<u8>); N],
    ) -> Arc<PermissionCoordinator> {
        let store = Arc::new(VolatilePermissionFileStore::default());
        let scopes = documents
            .iter()
            .map(|(scope, _)| scope.clone())
            .collect::<Vec<_>>();
        for (scope, document) in documents {
            store
                .replace_permission_file(&scope, &PermissionFileRevision::Missing, document)
                .await
                .expect("write permission file");
        }
        Arc::new(PermissionCoordinator::open(store, scopes).await)
    }

    fn environment(root: &TempDir) -> SessionExecutionEnvironment {
        let workspace = root.path().join("workspace");
        let additional_workspace = root.path().join("workspace-additional");
        let workspace_private = root.path().join("workspace-private");
        let attachments = root.path().join("attachments");
        let tool_images = root.path().join("tool-images");
        let session_private = root.path().join("session-private");
        for directory in [
            &workspace,
            &additional_workspace,
            &workspace_private,
            &attachments,
            &tool_images,
            &session_private,
        ] {
            std::fs::create_dir(directory).expect("directory");
        }
        SessionExecutionEnvironment {
            workspace_id: Some(
                assistant_protocol::WorkspaceId::new("w-test").expect("workspace id"),
            ),
            working_directory: workspace.to_string_lossy().into_owned(),
            additional_workspace_directories: vec![
                additional_workspace.to_string_lossy().into_owned(),
            ],
            workspace_private_directory: Some(workspace_private.to_string_lossy().into_owned()),
            session_attachment_directory: attachments.to_string_lossy().into_owned(),
            session_tool_image_directory: tool_images.to_string_lossy().into_owned(),
            session_private_directory: session_private.to_string_lossy().into_owned(),
        }
    }

    fn scopes() -> Vec<PermissionFileScope> {
        vec![
            PermissionFileScope::Global,
            workspace_scope(),
            session_scope(),
        ]
    }

    fn workspace_scope() -> PermissionFileScope {
        PermissionFileScope::Workspace(
            assistant_protocol::WorkspaceId::new("w-test").expect("workspace id"),
        )
    }

    fn session_scope() -> PermissionFileScope {
        PermissionFileScope::Session(
            assistant_protocol::SessionId::new("s-test").expect("session id"),
        )
    }

    fn empty_document() -> Vec<u8> {
        br#"{"schema_version":1,"rules":[]}"#.to_vec()
    }

    fn file_rule_document(effect: &str, path: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "rules": [{
                "id": format!("{effect}-write"),
                "effect": effect,
                "variants": ["build"],
                "matcher": {
                    "type": "file",
                    "operation": "write",
                    "path": path,
                    "path_match": "exact"
                }
            }]
        }))
        .expect("permission JSON")
    }

    fn batch_read_rule_document(rules: &[(&str, &str, PathBuf)]) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "rules": rules.iter().map(|(id, effect, path)| json!({
                "id": id,
                "effect": effect,
                "variants": ["build"],
                "matcher": {
                    "type": "file",
                    "operation": "read",
                    "path": path,
                    "path_match": "recursive"
                }
            })).collect::<Vec<_>>()
        }))
        .expect("permission JSON")
    }
}
