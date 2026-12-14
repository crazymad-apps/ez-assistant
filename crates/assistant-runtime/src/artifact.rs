//! 正式交付声明以成功 Tool Result 为唯一事实，列表从完整产品历史派生。

use std::{collections::HashMap, sync::Arc};

use agent_tools::{Tool, ToolContext, ToolError, ToolExecuteFuture, ToolResolution};
use agent_types::ConversationSnapshot;
use agent_types::{AssistantPart, ConversationMessage, ToolName, ToolResultStatus};
use assistant_protocol::{RunId, SessionArtifact, SessionResourceLocator};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Host 为单个 Session 冻结的文件边界；不授予任意 Host 文件读取权限。
pub trait ArtifactFiles: Send + Sync {
    /// 纯词法定位；撤销缺失文件也必须使用同一稳定定位。
    fn locate(&self, path: &str) -> Result<SessionResourceLocator, ToolError>;
    /// 交付到独立 IM 时返回已按同一根与普通文件规则打开的句柄，避免检查后重新按路径打开。
    fn open_for_publish<'a>(
        &'a self,
        _locator: &'a SessionResourceLocator,
    ) -> ToolExecuteFuture<'a, std::fs::File> {
        Box::pin(async { Err(ToolError::execution("file publication unavailable")) })
    }
    /// 声明时核验根内可受控读取的普通文件，不读取或返回正文。
    fn check<'a>(&'a self, locator: &'a SessionResourceLocator) -> ToolExecuteFuture<'a, ()>;
}

const TOOL_NAME: &str = "declare_artifact";
/// 工作会话向派它的主控或分身交付结果；附带的文件按交付声明处理。
pub(crate) const DELIVERY_TOOL_NAME: &str = "report_to_controller";
const MAX_DELIVERY_MESSAGE_BYTES: usize = 48 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ArtifactAction {
    Declare,
    Withdraw,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ArtifactInput {
    action: ArtifactAction,
    /// 文件在 Host 上的绝对路径，或相对于当前工作目录的路径。
    path: String,
    /// declare 必填；withdraw 可省略。
    title: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct ArtifactDeclaration {
    action: ArtifactAction,
    locator: SessionResourceLocator,
    title: String,
    source_run_id: RunId,
}

pub(crate) struct ArtifactAuthorizationFacts;

pub(crate) struct DeclareArtifactTool {
    files: Arc<dyn ArtifactFiles>,
    run_id: RunId,
    work_delivery: Option<(std::path::PathBuf, bool)>,
}

impl DeclareArtifactTool {
    pub(crate) fn new(files: Arc<dyn ArtifactFiles>, run_id: RunId) -> Self {
        Self {
            files,
            run_id,
            work_delivery: None,
        }
    }
    /// 工作会话的声明在结算时自动向主控交付，因此声明时就校验实际读取权限。
    pub(crate) fn for_work_delivery(mut self, working_directory: &str, restricted: bool) -> Self {
        self.work_delivery = Some((working_directory.into(), restricted));
        self
    }
}

impl Tool for DeclareArtifactTool {
    type Input = ArtifactInput;
    type ResolvedInput = ArtifactDeclaration;
    type Output = ArtifactDeclaration;

    fn name(&self) -> ToolName {
        ToolName::new(TOOL_NAME).expect("static tool name")
    }

    fn description(&self) -> String {
        "Declare a file explicitly requested as a user deliverable in the current session's artifact list. Call after creating and verifying the final file; do not declare helper scripts, caches, temporary files, or every file you read. Supply action=declare, path and a concise title. The path must be within this session's workspace roots or private directory. Repeating a path updates its title without duplicating it. Use action=withdraw with the same path to remove its delivery status, even if the file is missing; this never deletes the file. Only the parent agent confirms final deliverables. The declaration is committed with this tool result.".to_owned()
    }

    fn resolve(
        &self,
        input: Self::Input,
    ) -> Result<ToolResolution<Self::ResolvedInput>, ToolError> {
        let title = input.title.unwrap_or_default().trim().to_owned();
        if matches!(input.action, ArtifactAction::Declare)
            && (title.is_empty()
                || title.chars().count() > 200
                || title.chars().any(char::is_control))
        {
            return Err(ToolError::invalid_input(
                "declare requires a nonempty title of at most 200 characters without control characters",
            ));
        }
        let declaration = ArtifactDeclaration {
            action: input.action,
            locator: self.files.locate(&input.path)?,
            title,
            source_run_id: self.run_id.clone(),
        };
        let semantic = serde_json::to_value(&declaration)
            .map_err(|_| ToolError::invalid_input("artifact declaration is invalid"))?;
        if let Some((directory, restricted)) = &self.work_delivery
            && matches!(declaration.action, ArtifactAction::Declare)
        {
            if *restricted
                && declaration.locator.root
                    != assistant_protocol::SessionResourceRoot::SessionPrivate
            {
                return Err(ToolError::invalid_input(
                    "only session private files may be delivered",
                ));
            }
            let path = agent_tools::AbsolutePath::new(directory.join(&input.path))
                .map_err(|_| ToolError::invalid_input("invalid work deliverable path"))?;
            return Ok(ToolResolution::with_facts(
                declaration,
                agent_tools::FileBatchAuthorizationFacts {
                    operation: agent_tools::FileOperation::Read,
                    paths: vec![path],
                },
                semantic,
            ));
        }
        Ok(ToolResolution::with_facts(
            declaration,
            ArtifactAuthorizationFacts,
            semantic,
        ))
    }

    fn execute<'a>(
        &'a self,
        input: Self::ResolvedInput,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, Self::Output> {
        Box::pin(async move {
            if context.cancellation.is_cancelled() {
                return Err(ToolError::execution("artifact declaration cancelled"));
            }
            if matches!(input.action, ArtifactAction::Declare) {
                self.files.check(&input.locator).await?;
            }
            if context.cancellation.is_cancelled() {
                return Err(ToolError::execution("artifact declaration cancelled"));
            }
            // 不在这里维护第二份状态；Recorder 完成整批 exchange 后才成为可恢复事实。
            Ok(input)
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeliveryInput {
    /// 交给主控的结果正文。
    message: String,
    /// 随结果交付的文件，绝对路径或相对于工作目录的路径。
    #[serde(default)]
    files: Vec<String>,
}

/// 一次交付的可靠事实；结算时由交付投影汇入工作汇报。
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct DeliveryRecord {
    message: String,
    files: Vec<ArtifactDeclaration>,
    source_run_id: RunId,
    /// 已在工具调用时送达主控或接待会话；旧记录缺省为否，仍由结算汇报。
    #[serde(default)]
    sent: bool,
}

/// 工作会话的交付工具；文件校验与 `declare_artifact` 的工作交付模式一致。
pub(crate) struct WorkDeliveryTool {
    /// 会话没有可交付的文件边界时只能交付正文。
    files: Option<Arc<dyn ArtifactFiles>>,
    run_id: RunId,
    working_directory: std::path::PathBuf,
    restricted: bool,
    /// 立即送达所需的 Runtime、工作会话与委托链；缺失时只记录，由结算汇报。
    work: Option<(
        std::sync::Weak<crate::AssistantRuntime>,
        assistant_protocol::SessionId,
        Option<assistant_protocol::InputId>,
    )>,
}

impl WorkDeliveryTool {
    pub(crate) fn new(
        files: Option<Arc<dyn ArtifactFiles>>,
        run_id: RunId,
        working_directory: &str,
        restricted: bool,
    ) -> Self {
        Self {
            files,
            run_id,
            working_directory: working_directory.into(),
            restricted,
            work: None,
        }
    }

    pub(crate) fn delivering_now(
        mut self,
        runtime: std::sync::Weak<crate::AssistantRuntime>,
        session_id: assistant_protocol::SessionId,
        chain: Option<assistant_protocol::InputId>,
    ) -> Self {
        self.work = Some((runtime, session_id, chain));
        self
    }
}

impl Tool for WorkDeliveryTool {
    type Input = DeliveryInput;
    type ResolvedInput = DeliveryRecord;
    type Output = DeliveryRecord;

    fn name(&self) -> ToolName {
        ToolName::new(DELIVERY_TOOL_NAME).expect("static tool name")
    }

    fn description(&self) -> String {
        "Deliver your result to the assistant that assigned this work. Write the message for that assistant: what was done, the result and anything it must know. Put the finished files the owner needs in files; they arrive attached and ready to publish, so do not list their paths in the message. Leave out intermediate files. Deliver once when the task is complete, then call update_goal with status complete. The delivery reaches the assistant immediately.".to_owned()
    }

    fn resolve(
        &self,
        input: Self::Input,
    ) -> Result<ToolResolution<Self::ResolvedInput>, ToolError> {
        let message = input.message.trim().to_owned();
        if message.is_empty() || message.len() > MAX_DELIVERY_MESSAGE_BYTES {
            return Err(ToolError::invalid_input(
                "message must be nonempty and at most 48 KiB",
            ));
        }
        let mut files = Vec::new();
        let mut paths = Vec::new();
        let boundary = match (&self.files, input.files.is_empty()) {
            (Some(files), _) => Some(files),
            (None, true) => None,
            (None, false) => {
                return Err(ToolError::invalid_input(
                    "files cannot be delivered from this session",
                ));
            }
        };
        for path in input.files {
            let locator = boundary.expect("checked file boundary").locate(&path)?;
            if self.restricted
                && locator.root != assistant_protocol::SessionResourceRoot::SessionPrivate
            {
                return Err(ToolError::invalid_input(
                    "only session private files may be delivered",
                ));
            }
            let title = std::path::Path::new(&locator.relative_path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(locator.relative_path.as_str())
                .to_owned();
            paths.push(
                agent_tools::AbsolutePath::new(self.working_directory.join(&path))
                    .map_err(|_| ToolError::invalid_input("invalid work deliverable path"))?,
            );
            files.push(ArtifactDeclaration {
                action: ArtifactAction::Declare,
                locator,
                title,
                source_run_id: self.run_id.clone(),
            });
        }
        let record = DeliveryRecord {
            message,
            files,
            source_run_id: self.run_id.clone(),
            sent: false,
        };
        let semantic = serde_json::to_value(&record)
            .map_err(|_| ToolError::invalid_input("delivery is invalid"))?;
        Ok(if paths.is_empty() {
            ToolResolution::with_facts(record, ArtifactAuthorizationFacts, semantic)
        } else {
            ToolResolution::with_facts(
                record,
                agent_tools::FileBatchAuthorizationFacts {
                    operation: agent_tools::FileOperation::Read,
                    paths,
                },
                semantic,
            )
        })
    }

    fn execute<'a>(
        &'a self,
        mut input: Self::ResolvedInput,
        context: ToolContext,
    ) -> ToolExecuteFuture<'a, Self::Output> {
        Box::pin(async move {
            for file in &input.files {
                if context.cancellation.is_cancelled() {
                    return Err(ToolError::execution("delivery cancelled"));
                }
                if let Some(files) = &self.files {
                    files.check(&file.locator).await?;
                }
            }
            // 交付立即送达，不依赖后续模型调用或 Run 结算；送达标记随 exchange 成为可恢复事实。
            if let Some((runtime, session_id, chain)) = &self.work {
                let call = context
                    .call_id()
                    .and_then(|id| assistant_protocol::ToolCallId::new(id.as_str()).ok())
                    .ok_or_else(|| ToolError::execution("delivery call identity missing"))?;
                runtime
                    .upgrade()
                    .ok_or_else(|| ToolError::execution("runtime stopped"))?
                    .deliver_work_now(
                        session_id,
                        &self.run_id,
                        &call,
                        chain.clone(),
                        input.message.clone(),
                        input.files.iter().map(|f| f.locator.clone()).collect(),
                        self.files.as_ref(),
                    )
                    .await
                    .map_err(|e| ToolError::execution(e.to_protocol_info().message))?;
                input.sent = true;
            }
            Ok(input)
        })
    }
}

/// 可靠声明的当前净状态；只保留标题与文件定位，不保留工具正文。
/// 交付工具附带的文件同样计为声明，交付正文按 Run 保留，供结算时汇入工作汇报。
#[derive(Clone, Debug, Default)]
pub(crate) struct ArtifactProjection {
    calls: HashMap<agent_types::ToolCallId, bool>,
    indexes: HashMap<String, usize>,
    artifacts: Vec<Option<SessionArtifact>>,
    deliveries: Vec<(RunId, String, bool)>,
}

impl ArtifactProjection {
    pub(crate) fn push(&mut self, message: &ConversationMessage) {
        match message {
            ConversationMessage::Assistant(assistant) => {
                self.calls.clear();
                self.calls
                    .extend(assistant.parts.iter().filter_map(|part| match part {
                        AssistantPart::ToolCall(call) if call.name.as_str() == TOOL_NAME => {
                            Some((call.id.clone(), false))
                        }
                        AssistantPart::ToolCall(call)
                            if call.name.as_str() == DELIVERY_TOOL_NAME =>
                        {
                            Some((call.id.clone(), true))
                        }
                        _ => None,
                    }));
            }
            ConversationMessage::Tool(message) => {
                let Some(delivery) = self.calls.remove(&message.result.call_id) else {
                    return;
                };
                if message.result.status != ToolResultStatus::Success {
                    return;
                }
                let Some(value) = message.result.content.as_single_json() else {
                    return;
                };
                if delivery {
                    let Ok(record) = serde_json::from_value::<DeliveryRecord>(value.clone()) else {
                        return;
                    };
                    for declaration in record.files {
                        self.apply(declaration);
                    }
                    self.deliveries
                        .push((record.source_run_id, record.message, record.sent));
                    return;
                }
                let Ok(declaration) = serde_json::from_value::<ArtifactDeclaration>(value.clone())
                else {
                    return;
                };
                self.apply(declaration);
            }
            _ => self.calls.clear(),
        }
    }

    fn apply(&mut self, declaration: ArtifactDeclaration) {
        let Ok(key) = serde_json::to_string(&declaration.locator) else {
            return;
        };
        match declaration.action {
            ArtifactAction::Declare => {
                let artifact = SessionArtifact {
                    title: declaration.title,
                    locator: declaration.locator,
                    source_run_id: declaration.source_run_id,
                };
                if let Some(&index) = self.indexes.get(&key) {
                    self.artifacts[index] = Some(artifact);
                } else {
                    self.indexes.insert(key, self.artifacts.len());
                    self.artifacts.push(Some(artifact));
                }
            }
            ArtifactAction::Withdraw => {
                if let Some(index) = self.indexes.remove(&key) {
                    self.artifacts[index] = None;
                }
            }
        }
    }

    /// 某次 Run 中按顺序交付、尚待结算汇报的正文；已立即送达的不再重复。
    pub(crate) fn deliveries<'a>(&'a self, run_id: &'a RunId) -> impl Iterator<Item = &'a str> {
        self.deliveries
            .iter()
            .filter(move |(source, _, sent)| source == run_id && !sent)
            .map(|(_, message, _)| message.as_str())
    }

    /// 某次 Run 是否已有交付在工具调用时送达。
    pub(crate) fn sent_delivery(&self, run_id: &RunId) -> bool {
        self.deliveries
            .iter()
            .any(|(source, _, sent)| source == run_id && *sent)
    }

    pub(crate) fn len(&self) -> usize {
        self.indexes.len()
    }

    pub(crate) fn entries(&self) -> impl Iterator<Item = &SessionArtifact> {
        self.artifacts.iter().flatten()
    }
}

pub(crate) fn project_artifacts(history: &ConversationSnapshot) -> Vec<SessionArtifact> {
    let mut projection = ArtifactProjection::default();
    for message in &history.messages {
        projection.push(message);
    }
    projection.entries().cloned().collect()
}

#[cfg(test)]
mod tests;
