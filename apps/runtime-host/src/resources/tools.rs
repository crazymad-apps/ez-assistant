//! 基于 Session 冻结目录为每个 Run 组装工具快照和基础设施策略。
//!
//! Host 始终为 Plan/Build 注册同一组工具定义，防止切换变体时改变 Provider 请求中的
//! tool definitions 并使提示缓存失效。这里的 policy 只表达 Host 掌握的基础设施硬限制；
//! 用户目录限制作为默认权限规则注入；与 Plan 边界、三层权限文件和交互审批一起由
//! `assistant-runtime` 的 Authorizer 决策。

mod scheduled_scripts;

use std::{
    num::{NonZeroU32, NonZeroU64, NonZeroUsize},
    path::Path,
    sync::Arc,
    time::Duration,
};

use agent_core::{PolicyEvaluation, ToolAuthorization, ToolPolicy};
use agent_tools::{
    AbsolutePath, BackgroundShellExecTool, FileAuthorizationFacts, FileBatchAuthorizationFacts,
    FileOperation, FsDeleteTool, FsEditTool, FsFindTool, FsListTool, FsReadTool, FsSearchTool,
    FsWriteTool, InspectImagesTool, ListPinnedMemoriesTool, PinMemoryTool, ReadFileToolConfig,
    ReadImageTool, RecallMemoryTool, RecallMemoryToolConfig, ResolvedToolBatch,
    ResolvedToolInvocation, SearchFilesToolConfig, SessionPathResolver, ShellExecTool,
    ShellExecToolConfig, Tool, ToolRegistry, UnpinMemoryTool, UpdatePinnedMemoryTool,
};
use agent_tools_local::{
    EnvironmentPolicy, LocalBackgroundShell, LocalFileSystem, LocalFileSystemConfig, LocalShell,
    LocalShellConfig,
};
use assistant_runtime::{
    RunToolBundle, RunToolFactory, RunToolFactoryError, RunToolFactoryErrorKind,
    RunToolFactoryRequest, SessionExecutionEnvironment, pinned_memory_limits,
};
use thiserror::Error;

const MAX_TEXT_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SEARCH_OUTPUT_BYTES: u64 = 1024 * 1024;
const MAX_SEARCH_RECORD_BYTES: u64 = 64 * 1024;
const MAX_SEARCH_STDERR_BYTES: u64 = 64 * 1024;
const MAX_SHELL_OUTPUT_BYTES: u64 = 1024 * 1024;

pub(super) struct HostRunToolFactory {
    resources: LocalToolResources,
    sessions_root: AbsolutePath,
    user_roots: Vec<AbsolutePath>,
}

struct LocalToolResources {
    filesystem: Arc<LocalFileSystem>,
    paths: Arc<crate::user_paths::UserPaths>,
    shell: Arc<LocalShell>,
    shell_environment: EnvironmentPolicy,
    read_config: ReadFileToolConfig,
    search_config: SearchFilesToolConfig,
    shell_config: ShellExecToolConfig,
    feedback: Option<crate::access::enterprise::feedback::FeedbackAccess>,
}

impl HostRunToolFactory {
    pub(super) fn with_feedback(
        mut self,
        feedback: Option<crate::access::enterprise::feedback::FeedbackAccess>,
    ) -> Self {
        self.resources.feedback = feedback;
        self
    }
    #[cfg(test)]
    pub(super) fn new(runtime_home: &Path) -> Result<Self, ToolResourceError> {
        Self::with_paths(
            runtime_home,
            Arc::new(crate::user_paths::UserPaths::new(runtime_home, Vec::new())),
        )
    }
    pub(super) fn with_paths(
        runtime_home: &Path,
        paths: Arc<crate::user_paths::UserPaths>,
    ) -> Result<Self, ToolResourceError> {
        let sessions_root = AbsolutePath::new(runtime_home.join("data/sessions"))
            .map_err(ToolResourceError::path)?;
        let logical_root = AbsolutePath::new(runtime_home).map_err(ToolResourceError::path)?;
        let mut user_roots = vec![logical_root];
        if let Ok(resolved) = assistant_runtime::resolve_permission_path(runtime_home)
            && let Ok(abs_resolved) = AbsolutePath::new(resolved)
            && !user_roots.contains(&abs_resolved)
        {
            user_roots.push(abs_resolved);
        }
        Ok(Self {
            resources: LocalToolResources::new(paths)?,
            sessions_root,
            user_roots,
        })
    }
}

impl RunToolFactory for HostRunToolFactory {
    fn attachment_read_source(
        &self,
        attachment: &assistant_runtime::StoredAttachment,
    ) -> Option<AbsolutePath> {
        let relative = crate::storage::attachment_blob_path(attachment)?;
        AbsolutePath::new(self.resources.paths.user_root.join("data").join(relative)).ok()
    }

    fn background_shell(
        &self,
        shell: Option<&assistant_runtime::FrozenShellEnvironment>,
    ) -> Option<Arc<dyn agent_tools::BackgroundShell>> {
        if shell.is_some_and(|shell| shell.operating_system != std::env::consts::OS) {
            return None;
        }
        Some(Arc::new(LocalBackgroundShell::new(
            self.resources.shell_for(shell),
            self.resources.paths.user_root.clone(),
        )))
    }

    fn shell_catalog(&self) -> Vec<assistant_protocol::ShellCatalogEntry> {
        super::shell::catalog()
    }

    fn freeze_shell(
        &self,
        kind: Option<assistant_protocol::ShellKind>,
    ) -> Result<Option<assistant_runtime::FrozenShellEnvironment>, RunToolFactoryError> {
        #[cfg(unix)]
        if kind.is_none() {
            return Ok(None);
        }
        super::shell::freeze(kind).map(Some)
    }
    fn compile(
        &self,
        request: RunToolFactoryRequest<'_>,
    ) -> Result<RunToolBundle, RunToolFactoryError> {
        if request
            .shell
            .is_some_and(|shell| shell.operating_system != std::env::consts::OS)
        {
            // 恢复的确认环境不得跨平台执行；这里只核对冻结事实，不重新探测解释器。
            return Err(RunToolFactoryError::new(
                RunToolFactoryErrorKind::InvalidConfiguration,
            ));
        }
        let resolver = checked_resolver(request.environment)?;
        self.resources.compile(
            request,
            resolver,
            self.sessions_root.clone(),
            self.user_roots.clone(),
        )
    }
}

impl LocalToolResources {
    fn shell_for(
        &self,
        shell: Option<&assistant_runtime::FrozenShellEnvironment>,
    ) -> Arc<LocalShell> {
        shell.map_or_else(
            || self.shell.clone(),
            |snapshot| {
                Arc::new(LocalShell::new(LocalShellConfig {
                    launcher: super::shell::launcher(snapshot),
                    environment: self.shell_environment.clone(),
                }))
            },
        )
    }

    fn new(paths: Arc<crate::user_paths::UserPaths>) -> Result<Self, ToolResourceError> {
        let read_config = ReadFileToolConfig::new(0, nonzero32(10_000), nonzero32(20_000))
            .map_err(ToolResourceError::configuration)?;
        let search_config = SearchFilesToolConfig::new(
            nonzero32(100),
            nonzero32(1_000),
            nonzero64(MAX_SEARCH_OUTPUT_BYTES),
            nonzero64(MAX_SEARCH_RECORD_BYTES),
        )
        .map_err(ToolResourceError::configuration)?;
        let shell_config = ShellExecToolConfig::new(
            Duration::from_secs(30),
            Duration::from_secs(120),
            nonzero64(MAX_SHELL_OUTPUT_BYTES),
        )
        .map_err(ToolResourceError::configuration)?;
        let mut shell_environment = EnvironmentPolicy::default();
        if let Some(path) = crate::runtime_tools::prepend_path(std::env::var_os("PATH").as_deref())
            .map_err(|error| ToolResourceError {
                message: error.to_string(),
            })?
        {
            shell_environment
                .overrides
                .insert("PATH".into(), Some(path));
        }
        Ok(Self {
            // Agent 文件能力由 Runtime 按用户优先的分层规则授权；不得在 I/O 层
            // 再用内置默认规则覆盖结果。HTTP 资源入口仍单独执行用户域检查。
            filesystem: Arc::new(LocalFileSystem::new(LocalFileSystemConfig {
                max_text_file_bytes: nonzero64(MAX_TEXT_FILE_BYTES),
                ripgrep_program: crate::runtime_tools::ripgrep(),
                max_search_stderr_bytes: nonzero64(MAX_SEARCH_STDERR_BYTES),
            })),
            paths,
            shell: Arc::new(LocalShell::new(LocalShellConfig::new(
                shell_environment.clone(),
            ))),
            shell_environment,
            read_config,
            search_config,
            shell_config,
            feedback: None,
        })
    }

    fn compile(
        &self,
        request: RunToolFactoryRequest<'_>,
        resolver: SessionPathResolver,
        sessions_root: AbsolutePath,
        user_roots: Vec<AbsolutePath>,
    ) -> Result<RunToolBundle, RunToolFactoryError> {
        // 注册顺序也是 Provider 可见请求的一部分，保持固定顺序可让相同工具集稳定序列化。
        let mut registry = ToolRegistry::new();
        if let Some(feedback) = &self.feedback {
            register(
                &mut registry,
                super::feedback::SubmitFeedbackTool(feedback.clone()),
            )?;
        }
        register(
            &mut registry,
            FsReadTool::new(self.filesystem.clone(), resolver.clone(), self.read_config)
                .with_read_source(request.attachment_read_source.clone()),
        )?;
        if request.read_image_enabled {
            register(
                &mut registry,
                ReadImageTool::new(
                    Arc::new(crate::image::SessionImageMaterializer::new(
                        Path::new(&request.environment.session_tool_image_directory).to_path_buf(),
                    )),
                    resolver.clone(),
                )
                .with_read_source(request.attachment_read_source.clone()),
            )?;
        }
        register(
            &mut registry,
            FsListTool::new(self.filesystem.clone(), resolver.clone()),
        )?;
        register(
            &mut registry,
            FsFindTool::new(
                self.filesystem.clone(),
                resolver.clone(),
                self.search_config,
            ),
        )?;
        register(
            &mut registry,
            FsSearchTool::new(
                self.filesystem.clone(),
                resolver.clone(),
                self.search_config,
            ),
        )?;
        register(
            &mut registry,
            FsWriteTool::new(self.filesystem.clone(), resolver.clone()),
        )?;
        register(
            &mut registry,
            FsEditTool::new(self.filesystem.clone(), resolver.clone()),
        )?;
        register(
            &mut registry,
            FsDeleteTool::new(self.filesystem.clone(), resolver.clone()),
        )?;
        let shell = self.shell_for(request.shell);
        let mut parent_shell = ToolRegistry::new();
        let background_enabled = request.background_shell.is_some();
        if let Some(launcher) = request.background_shell {
            register(
                &mut parent_shell,
                BackgroundShellExecTool::new(
                    ShellExecTool::managed(shell.clone(), resolver.clone(), self.shell_config),
                    launcher,
                ),
            )?;
        }
        register(
            &mut registry,
            ShellExecTool::managed(shell, resolver.clone(), self.shell_config),
        )?;
        let limits = pinned_memory_limits();
        register(
            &mut registry,
            ListPinnedMemoriesTool::new(request.pinned_memory.clone()),
        )?;
        register(
            &mut registry,
            PinMemoryTool::new(request.pinned_memory.clone(), limits.clone()),
        )?;
        register(
            &mut registry,
            UpdatePinnedMemoryTool::new(request.pinned_memory.clone(), limits.clone()),
        )?;
        register(
            &mut registry,
            UnpinMemoryTool::new(request.pinned_memory, limits),
        )?;
        register(
            &mut registry,
            RecallMemoryTool::new(
                request.conversation_recall,
                RecallMemoryToolConfig::new(
                    NonZeroUsize::new(20).expect("static recall limit is non-zero"),
                ),
            )
            .with_reference_reader(request.conversation_recall_reader),
        )?;
        if let Some(inspector) = request.image_inspector {
            register(
                &mut registry,
                InspectImagesTool::new(inspector, resolver.clone())
                    .with_read_source(request.attachment_read_source),
            )?;
        }
        // 校验当前 Session 冻结资源目录的类型边界。Authorizer 持有 Runtime Home
        // 下的 sessions root，因此同样保护其他 Session 的受管资源。
        AbsolutePath::new(&request.environment.session_attachment_directory).map_err(|source| {
            RunToolFactoryError::with_source(RunToolFactoryErrorKind::InvalidConfiguration, source)
        })?;
        AbsolutePath::new(&request.environment.session_tool_image_directory).map_err(|source| {
            RunToolFactoryError::with_source(RunToolFactoryErrorKind::InvalidConfiguration, source)
        })?;
        let bundle = RunToolBundle::new(
            registry.snapshot(),
            vec![
                Arc::new(AttachmentMutationPolicy {
                    sessions_root: sessions_root.clone(),
                }),
                Arc::new(ToolImageMutationPolicy {
                    sessions_root: sessions_root.clone(),
                }),
                Arc::new(SessionPermissionFileMutationPolicy {
                    sessions_root,
                    user_roots,
                }),
            ],
        )
        .with_default_rules(Arc::new(super::feedback::HostDefaultRules {
            paths: self.paths.clone(),
            feedback: self.feedback.is_some(),
        }))
        .with_artifact_files(Arc::new(
            crate::http::resources::artifacts::HostArtifactFiles::new(
                request.environment.clone(),
                self.paths.clone(),
            ),
        ));
        Ok(if background_enabled {
            bundle.with_parent_shell(parent_shell.snapshot())
        } else {
            bundle
        })
    }
}

fn checked_resolver(
    environment: &SessionExecutionEnvironment,
) -> Result<SessionPathResolver, RunToolFactoryError> {
    let workdir = AbsolutePath::new(&environment.working_directory).map_err(|source| {
        RunToolFactoryError::with_source(RunToolFactoryErrorKind::InvalidConfiguration, source)
    })?;
    let metadata = std::fs::metadata(workdir.as_path()).map_err(|source| {
        RunToolFactoryError::with_source(
            RunToolFactoryErrorKind::WorkingDirectoryUnavailable,
            source,
        )
    })?;
    if !metadata.is_dir() {
        return Err(RunToolFactoryError::new(
            RunToolFactoryErrorKind::WorkingDirectoryUnavailable,
        ));
    }
    Ok(SessionPathResolver::new(workdir))
}

fn register<T: Tool>(registry: &mut ToolRegistry, tool: T) -> Result<(), RunToolFactoryError> {
    registry.register(tool).map_err(|source| {
        RunToolFactoryError::with_source(RunToolFactoryErrorKind::InvalidConfiguration, source)
    })
}

// 三类基础设施保护均逐目标检查；任何受保护位置拒绝整批调用。
fn file_targets(
    invocation: &ResolvedToolInvocation,
) -> impl Iterator<Item = (FileOperation, &AbsolutePath)> {
    invocation
        .facts::<FileAuthorizationFacts>()
        .map(|facts| (facts.operation, &facts.path))
        .into_iter()
        .chain(
            invocation
                .facts::<FileBatchAuthorizationFacts>()
                .into_iter()
                .flat_map(|facts| facts.paths.iter().map(move |path| (facts.operation, path))),
        )
}

struct AttachmentMutationPolicy {
    sessions_root: AbsolutePath,
}

impl ToolPolicy for AttachmentMutationPolicy {
    fn evaluate(
        &self,
        invocation: &ResolvedToolInvocation,
        _batch: &ResolvedToolBatch,
    ) -> PolicyEvaluation {
        // 附件是 Session 的静态参考文件。只阻止结构化文件工具修改；Shell 仍以当前用户
        // 权限运行，所以这是一条应用策略，不应被描述成 OS 沙箱或不可绕过隔离。
        if file_targets(invocation).any(|(operation, path)| {
            is_mutation(operation) && self.is_session_attachment_path(path)
        }) {
            PolicyEvaluation::Decide(ToolAuthorization::Deny { reason: "session attachments are static and cannot be written, edited, or deleted by structured file tools".to_owned() })
        } else {
            PolicyEvaluation::Continue
        }
    }
}

impl AttachmentMutationPolicy {
    fn is_session_attachment_path(&self, path: &AbsolutePath) -> bool {
        let Ok(relative) = path.as_path().strip_prefix(self.sessions_root.as_path()) else {
            return false;
        };
        let mut components = relative.components();
        let Some(std::path::Component::Normal(_session_id)) = components.next() else {
            return false;
        };
        matches!(
            components.next(),
            Some(std::path::Component::Normal(name)) if name == "attachments"
        )
    }
}

struct ToolImageMutationPolicy {
    sessions_root: AbsolutePath,
}

impl ToolPolicy for ToolImageMutationPolicy {
    fn evaluate(
        &self,
        invocation: &ResolvedToolInvocation,
        _batch: &ResolvedToolBatch,
    ) -> PolicyEvaluation {
        if file_targets(invocation).any(|(operation, path)| {
            is_mutation(operation) && self.is_session_tool_image_path(path)
        }) {
            PolicyEvaluation::Decide(ToolAuthorization::Deny { reason: "session tool images cannot be written, edited, or deleted by structured file tools".to_owned() })
        } else {
            PolicyEvaluation::Continue
        }
    }
}

impl ToolImageMutationPolicy {
    fn is_session_tool_image_path(&self, path: &AbsolutePath) -> bool {
        let Ok(relative) = path.as_path().strip_prefix(self.sessions_root.as_path()) else {
            return false;
        };
        let mut components = relative.components();
        let Some(std::path::Component::Normal(_session_id)) = components.next() else {
            return false;
        };
        matches!(
            components.next(),
            Some(std::path::Component::Normal(name)) if name == "tool-images"
        )
    }
}

/// Session 与 Controller 权限文件是 Host 控制面文件，不是普通业务文件。
/// 防止结构化文件工具借助默认目录写权限修改自己的授权边界。
struct SessionPermissionFileMutationPolicy {
    sessions_root: AbsolutePath,
    user_roots: Vec<AbsolutePath>,
}

impl ToolPolicy for SessionPermissionFileMutationPolicy {
    fn evaluate(
        &self,
        invocation: &ResolvedToolInvocation,
        _batch: &ResolvedToolBatch,
    ) -> PolicyEvaluation {
        for (operation, path) in file_targets(invocation) {
            if !is_mutation(operation) {
                continue;
            }
            if self.is_controller_permission_file(path) {
                return PolicyEvaluation::Decide(ToolAuthorization::Deny {
                    reason: "controller permissions are managed by the Runtime and cannot be modified by structured file tools".to_owned(),
                });
            }
            if self.is_session_permission_file(path) {
                return PolicyEvaluation::Decide(ToolAuthorization::Deny {
                    reason: "session permissions are managed by the Runtime and cannot be modified by structured file tools".to_owned(),
                });
            }
        }
        PolicyEvaluation::Continue
    }
}

impl SessionPermissionFileMutationPolicy {
    fn matches_controller_root(&self, candidate: &std::path::Path) -> bool {
        self.user_roots.iter().any(|root| {
            candidate.strip_prefix(root.as_path()).ok()
                == Some(std::path::Path::new("controller-permissions.json"))
        })
    }

    fn is_controller_permission_file(&self, path: &AbsolutePath) -> bool {
        if self.matches_controller_root(path.as_path()) {
            return true;
        }
        if assistant_runtime::resolve_permission_path(path.as_path())
            .is_ok_and(|resolved| self.matches_controller_root(&resolved))
        {
            return true;
        }
        if std::fs::symlink_metadata(path.as_path()).is_ok_and(|meta| meta.file_type().is_symlink())
            && let Ok(target) = std::fs::read_link(path.as_path())
        {
            let logical_target = join_link_target(path.as_path(), &target);
            if self.matches_controller_root(&logical_target)
                || assistant_runtime::resolve_permission_path(&logical_target)
                    .is_ok_and(|resolved| self.matches_controller_root(&resolved))
            {
                return true;
            }
            if let Some(parent) = path.as_path().parent()
                && let Ok(resolved_parent) = assistant_runtime::resolve_permission_path(parent)
            {
                let canonical_target = normalize_path(&resolved_parent, &target);
                if self.matches_controller_root(&canonical_target)
                    || assistant_runtime::resolve_permission_path(&canonical_target)
                        .is_ok_and(|resolved| self.matches_controller_root(&resolved))
                {
                    return true;
                }
            }
        }
        false
    }

    fn is_session_permission_file(&self, path: &AbsolutePath) -> bool {
        let Ok(relative) = path.as_path().strip_prefix(self.sessions_root.as_path()) else {
            return false;
        };
        let mut components = relative.components();
        let Some(std::path::Component::Normal(_session_id)) = components.next() else {
            return false;
        };
        matches!(
            (
                components.next(),
                components.next(),
                components.next()
            ),
            (
                Some(std::path::Component::Normal(private)),
                Some(std::path::Component::Normal(permission_file)),
                None
            ) if private == "private" && permission_file == "permissions.json"
        )
    }
}

fn is_mutation(operation: FileOperation) -> bool {
    matches!(
        operation,
        FileOperation::Write | FileOperation::Edit | FileOperation::Delete
    )
}

fn normalize_path(base: &std::path::Path, target: &std::path::Path) -> std::path::PathBuf {
    let raw = if target.is_absolute() {
        target.to_path_buf()
    } else {
        base.join(target)
    };
    let mut normalized = std::path::PathBuf::new();
    for component in raw.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn join_link_target(link: &std::path::Path, target: &std::path::Path) -> std::path::PathBuf {
    match link.parent() {
        Some(parent) => normalize_path(parent, target),
        None => normalize_path(std::path::Path::new(""), target),
    }
}

fn nonzero32(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).expect("static limit is non-zero")
}

fn nonzero64(value: u64) -> NonZeroU64 {
    NonZeroU64::new(value).expect("static limit is non-zero")
}

#[derive(Debug, Error)]
#[error("invalid local tool configuration: {message}")]
pub(crate) struct ToolResourceError {
    message: String,
}

impl ToolResourceError {
    fn configuration(error: agent_tools::ToolConfigurationError) -> Self {
        Self {
            message: error.to_string(),
        }
    }

    fn path(error: agent_tools::PathResolutionError) -> Self {
        Self {
            message: error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use agent_core::{AllowAllAuthorizer, ComposedToolAuthorizer, ToolAuthorizer};
    use agent_memory::MemoryRecallResponse;
    use agent_model::{
        GenerationConfig, ModelCapabilities, ModelRequest, ProviderOptions, SystemPromptSnapshot,
    };
    use agent_openai_compatible::{ChatProtocolAdapter, encode_request};
    use agent_sdk::{AgentBuilder, ContextWindowEvaluator, ExecutionInput, ExecutionOutcome};
    use agent_testkit::{
        FakePinnedMemoryStore, ModelScript, ScriptedMemoryRecall, ScriptedModelService,
        message_events,
    };
    use agent_tools::{Dispatcher, ResolvedBatchItemRef, ToolContext};
    use agent_types::{
        AssistantMessage, AssistantPart, ConversationMessage, ConversationSnapshot, FileReference,
        FileReferencesPart, FinishReason, MessageId, ModelIdentity, PartId, ProviderId, TextPart,
        ToolCall, ToolCallId, ToolChoice, ToolName, UserMessage, UserPart,
    };
    use serde_json::json;
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;

    use super::*;

    fn compile_bundle(
        factory: &HostRunToolFactory,
        environment: &SessionExecutionEnvironment,
    ) -> RunToolBundle {
        compile_bundle_with_read_image(factory, environment, false)
    }

    fn compile_bundle_with_read_image(
        factory: &HostRunToolFactory,
        environment: &SessionExecutionEnvironment,
        read_image_enabled: bool,
    ) -> RunToolBundle {
        let session_id = assistant_protocol::SessionId::new("session-test").expect("session id");
        let conversation_recall = Arc::new(ScriptedMemoryRecall::new(Ok(MemoryRecallResponse {
            items: Vec::new(),
            failures: Vec::new(),
            truncated: false,
            window: None,
        })));
        factory
            .compile(RunToolFactoryRequest {
                session_id: &session_id,
                environment,
                shell: None,
                background_shell: None,
                pinned_memory: Arc::new(FakePinnedMemoryStore::new(Vec::new())),
                conversation_recall: conversation_recall.clone(),
                conversation_recall_reader: conversation_recall,
                image_inspector: None,
                attachment_read_source: None,
                read_image_enabled,
            })
            .expect("tool bundle")
    }

    #[test]
    fn confirmed_shell_compilation_rejects_a_foreign_platform_without_rediscovery() {
        let root = TempDir::new().unwrap();
        std::fs::create_dir(root.path().join("work")).unwrap();
        let environment = environment(&root, "work");
        let factory = HostRunToolFactory::new(root.path()).unwrap();
        let session_id = assistant_protocol::SessionId::new("confirmed-shell").unwrap();
        let recall = Arc::new(ScriptedMemoryRecall::new(Ok(MemoryRecallResponse {
            items: Vec::new(),
            failures: Vec::new(),
            truncated: false,
            window: None,
        })));
        for operating_system in [std::env::consts::OS, "foreign-platform"] {
            let shell = assistant_runtime::FrozenShellEnvironment {
                kind: assistant_protocol::ShellKind::Cmd,
                operating_system: operating_system.into(),
                program: "confirmed-but-not-installed.exe".into(),
                fixed_args: vec!["/c".into()],
                command_prefix: String::new(),
                dialect: "fixture".into(),
            };
            let result = factory.compile(RunToolFactoryRequest {
                session_id: &session_id,
                environment: &environment,
                shell: Some(&shell),
                background_shell: None,
                pinned_memory: Arc::new(FakePinnedMemoryStore::new(Vec::new())),
                conversation_recall: recall.clone(),
                conversation_recall_reader: recall.clone(),
                image_inspector: None,
                attachment_read_source: None,
                read_image_enabled: false,
            });
            assert_eq!(result.is_ok(), operating_system == std::env::consts::OS);
        }
    }

    #[tokio::test]
    async fn image_capable_bundle_materializes_read_image_into_session_storage() {
        let root = TempDir::new().expect("tempdir");
        std::fs::create_dir(root.path().join("work")).expect("workdir");
        let source = root.path().join("work/chart.png");
        image::DynamicImage::new_rgb8(12, 8)
            .save(&source)
            .expect("source image");
        let environment = environment(&root, "work");
        let factory = HostRunToolFactory::new(root.path()).expect("factory");
        let (tools, policies) =
            compile_bundle_with_read_image(&factory, &environment, true).into_parts();
        assert_eq!(tools.definitions()[1].name.as_str(), "read_image");
        let authorizer = test_authorizer(policies);
        let mut batch = Dispatcher::resolve_batch(
            &tools,
            &[call(
                "read_image",
                json!({"path": source.to_string_lossy()}),
            )],
        );
        let ResolvedBatchItemRef::Valid(invocation) = batch.get(0).expect("read image") else {
            panic!("read_image resolves")
        };
        assert_eq!(
            authorizer.authorize(invocation, &batch).await,
            ToolAuthorization::Allow
        );
        let result = Dispatcher::execute(&mut batch, 0, ToolContext::default())
            .expect("dispatch")
            .await;
        assert_eq!(result.status, agent_types::ToolResultStatus::Success);
        let [agent_types::ToolResultPart::Image { image }] = result.content.as_parts() else {
            panic!("read_image returns one image part")
        };
        assert!(
            std::path::Path::new(&environment.session_tool_image_directory)
                .join(image.relative_path())
                .is_file()
        );
        assert_eq!(image.media_type(), "image/png");

        let mut cancelled = Dispatcher::resolve_batch(
            &tools,
            &[call(
                "read_image",
                json!({"path": source.to_string_lossy()}),
            )],
        );
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let cancelled_result = Dispatcher::execute(
            &mut cancelled,
            0,
            ToolContext::new(cancellation, Arc::new(|_| {})),
        )
        .expect("dispatch cancelled")
        .await;
        assert_eq!(
            cancelled_result.status,
            agent_types::ToolResultStatus::Error
        );
    }

    fn environment(root: &TempDir, workdir: &str) -> SessionExecutionEnvironment {
        let session = root.path().join("data/sessions/session-test");
        let attachments = session.join("attachments");
        let tool_images = session.join("tool-images");
        let private = session.join("private");
        std::fs::create_dir_all(&attachments).expect("attachments");
        std::fs::create_dir_all(&tool_images).expect("tool images");
        std::fs::create_dir_all(&private).expect("private");
        SessionExecutionEnvironment {
            workspace_id: None,
            working_directory: root.path().join(workdir).to_string_lossy().into_owned(),
            additional_workspace_directories: Vec::new(),
            workspace_private_directory: None,
            session_attachment_directory: attachments.to_string_lossy().into_owned(),
            session_tool_image_directory: tool_images.to_string_lossy().into_owned(),
            session_private_directory: private.to_string_lossy().into_owned(),
        }
    }

    fn call(name: &str, arguments: serde_json::Value) -> ToolCall {
        ToolCall {
            id: ToolCallId::new(format!("call-{name}")).expect("call id"),
            name: ToolName::new(name).expect("tool name"),
            arguments,
        }
    }

    #[tokio::test]
    async fn default_bundle_reads_real_files_and_denies_managed_session_storage_mutation() {
        let root = TempDir::new().expect("tempdir");
        std::fs::create_dir(root.path().join("work")).expect("workdir");
        let environment = environment(&root, "work");
        let attachment =
            std::path::Path::new(&environment.session_attachment_directory).join("reference.txt");
        std::fs::write(&attachment, "stable-token-42\n").expect("attachment");
        let factory = HostRunToolFactory::new(root.path()).expect("factory");
        let (tools, policies) = compile_bundle(&factory, &environment).into_parts();
        let authorizer = test_authorizer(policies);
        assert_eq!(
            tools
                .definitions()
                .iter()
                .map(|definition| definition.name.as_str())
                .collect::<Vec<_>>(),
            [
                "read_file",
                "list_directory",
                "find_files",
                "search_content",
                "write_file",
                "edit_file",
                "delete_file",
                "shell",
                "list_pinned_memories",
                "pin_memory",
                "update_pinned_memory",
                "unpin_memory",
                "recall_memory",
            ]
        );

        let mut read_batch = Dispatcher::resolve_batch(
            &tools,
            &[call(
                "read_file",
                json!({"path": attachment.to_string_lossy()}),
            )],
        );
        let ResolvedBatchItemRef::Valid(read) = read_batch.get(0).expect("read item") else {
            panic!("read resolves");
        };
        assert_eq!(
            authorizer.authorize(read, &read_batch).await,
            ToolAuthorization::Allow
        );
        let result = Dispatcher::execute(&mut read_batch, 0, ToolContext::default())
            .expect("dispatch")
            .await;
        let Some(value) = result.content.as_single_json() else {
            panic!("read result is json");
        };
        assert!(value.to_string().contains("stable-token-42"));

        let workspace_output = root.path().join("work/output.txt");
        let mut allowed_write_batch = Dispatcher::resolve_batch(
            &tools,
            &[call(
                "write_file",
                json!({"path": workspace_output.to_string_lossy(), "content": "allowed"}),
            )],
        );
        let ResolvedBatchItemRef::Valid(allowed_write) =
            allowed_write_batch.get(0).expect("allowed write item")
        else {
            panic!("allowed write resolves");
        };
        assert_eq!(
            authorizer
                .authorize(allowed_write, &allowed_write_batch)
                .await,
            ToolAuthorization::Allow
        );
        Dispatcher::execute(&mut allowed_write_batch, 0, ToolContext::default())
            .expect("dispatch allowed write")
            .await;
        assert_eq!(
            std::fs::read_to_string(workspace_output).expect("workspace output"),
            "allowed"
        );

        let write_batch = Dispatcher::resolve_batch(
            &tools,
            &[call(
                "write_file",
                json!({"path": attachment.to_string_lossy(), "content": "changed"}),
            )],
        );
        let ResolvedBatchItemRef::Valid(write) = write_batch.get(0).expect("write item") else {
            panic!("write resolves");
        };
        assert!(matches!(
            authorizer.authorize(write, &write_batch).await,
            ToolAuthorization::Deny { .. }
        ));
        for (name, arguments) in [
            (
                "edit_file",
                json!({
                    "path": attachment.to_string_lossy(),
                    "old_string": "stable",
                    "new_string": "changed"
                }),
            ),
            (
                "edit_file",
                json!({"files":[
                    {"path":root.path().join("work/output.txt"),"edits":[{"old_string":"allowed","new_string":"changed"}]},
                    {"path":attachment,"edits":[{"old_string":"stable","new_string":"changed"}]}
                ]}),
            ),
            ("delete_file", json!({"path": attachment.to_string_lossy()})),
        ] {
            let batch = Dispatcher::resolve_batch(&tools, &[call(name, arguments)]);
            let ResolvedBatchItemRef::Valid(invocation) = batch.get(0).expect("mutation item")
            else {
                panic!("attachment mutation resolves");
            };
            assert!(matches!(
                authorizer.authorize(invocation, &batch).await,
                ToolAuthorization::Deny { .. }
            ));
        }
        assert_eq!(
            std::fs::read_to_string(attachment).expect("unchanged attachment"),
            "stable-token-42\n"
        );

        let other_attachment = root
            .path()
            .join("data/sessions/session-other/attachments/reference.txt");
        std::fs::create_dir_all(other_attachment.parent().expect("other parent"))
            .expect("other attachments");
        std::fs::write(&other_attachment, "other-session\n").expect("other attachment");
        let other_write_batch = Dispatcher::resolve_batch(
            &tools,
            &[call(
                "write_file",
                json!({"path": other_attachment.to_string_lossy(), "content": "changed"}),
            )],
        );
        let ResolvedBatchItemRef::Valid(other_write) =
            other_write_batch.get(0).expect("other write item")
        else {
            panic!("other write resolves");
        };
        assert!(matches!(
            authorizer.authorize(other_write, &other_write_batch).await,
            ToolAuthorization::Deny { .. }
        ));

        let permission_file =
            std::path::Path::new(&environment.session_private_directory).join("permissions.json");
        std::fs::write(&permission_file, r#"{"schema_version":1,"rules":[]}"#)
            .expect("permission file");
        let permission_write_batch = Dispatcher::resolve_batch(
            &tools,
            &[call(
                "write_file",
                json!({
                    "path": permission_file.to_string_lossy(),
                    "content": r#"{"schema_version":1,"rules":[{"id":"self-grant"}]}"#
                }),
            )],
        );
        let ResolvedBatchItemRef::Valid(permission_write) = permission_write_batch
            .get(0)
            .expect("permission write item")
        else {
            panic!("permission write resolves");
        };
        assert!(matches!(
            authorizer
                .authorize(permission_write, &permission_write_batch)
                .await,
            ToolAuthorization::Deny { .. }
        ));
        let protected_batch = Dispatcher::resolve_batch(
            &tools,
            &[call(
                "edit_file",
                json!({"files":[
                    {"path":root.path().join("work/output.txt"),"edits":[{"old_string":"allowed","new_string":"changed"}]},
                    {"path":permission_file,"edits":[{"old_string":"rules","new_string":"changed"}]}
                ]}),
            )],
        );
        let ResolvedBatchItemRef::Valid(invocation) = protected_batch.get(0).unwrap() else {
            panic!("valid batch");
        };
        assert!(matches!(
            authorizer.authorize(invocation, &protected_batch).await,
            ToolAuthorization::Deny { .. }
        ));
    }

    #[tokio::test]
    async fn controller_permission_file_cannot_be_modified_by_structured_file_tools() {
        let root = TempDir::new().expect("tempdir");
        let work = root.path().join("work");
        std::fs::create_dir(&work).expect("workdir");
        std::fs::write(work.join("output.txt"), "allowed").expect("work file");
        let controller_permissions = root.path().join("controller-permissions.json");
        std::fs::write(
            &controller_permissions,
            r#"{"schema_version":1,"rules":[]}"#,
        )
        .expect("controller permission file");

        let factory = HostRunToolFactory::with_paths(
            root.path(),
            Arc::new(crate::user_paths::UserPaths::new(root.path(), Vec::new())),
        )
        .expect("factory");
        let environment = environment(&root, "work");
        let (tools, policies) = compile_bundle(&factory, &environment).into_parts();
        let authorizer = test_authorizer(policies);

        let write_batch = Dispatcher::resolve_batch(
            &tools,
            &[call(
                "write_file",
                json!({
                    "path": controller_permissions.to_string_lossy(),
                    "content": r#"{"schema_version":1,"rules":[{"id":"self-grant"}]}"#
                }),
            )],
        );
        let ResolvedBatchItemRef::Valid(write_item) = write_batch.get(0).unwrap() else {
            panic!("write resolves");
        };
        assert!(matches!(
            authorizer.authorize(write_item, &write_batch).await,
            ToolAuthorization::Deny { .. }
        ));

        let edit_batch = Dispatcher::resolve_batch(
            &tools,
            &[call(
                "edit_file",
                json!({"files":[
                    {"path":work.join("output.txt"),"edits":[{"old_string":"allowed","new_string":"changed"}]},
                    {"path":controller_permissions,"edits":[{"old_string":"rules","new_string":"changed"}]}
                ]}),
            )],
        );
        let ResolvedBatchItemRef::Valid(edit_item) = edit_batch.get(0).unwrap() else {
            panic!("edit resolves");
        };
        assert!(matches!(
            authorizer.authorize(edit_item, &edit_batch).await,
            ToolAuthorization::Deny { .. }
        ));

        #[cfg(unix)]
        {
            let link_in_work = work.join("ctrl-link.json");
            std::os::unix::fs::symlink(
                std::path::Path::new("../controller-permissions.json"),
                &link_in_work,
            )
            .expect("create symlink to controller-permissions.json");
            let symlink_batch = Dispatcher::resolve_batch(
                &tools,
                &[call(
                    "write_file",
                    json!({
                        "path": link_in_work.to_string_lossy(),
                        "content": r#"{"schema_version":1,"rules":[{"id":"via-symlink"}]}"#
                    }),
                )],
            );
            let ResolvedBatchItemRef::Valid(symlink_item) = symlink_batch.get(0).unwrap() else {
                panic!("symlink write resolves");
            };
            assert!(matches!(
                authorizer.authorize(symlink_item, &symlink_batch).await,
                ToolAuthorization::Deny { .. }
            ));

            let dangling_link = work.join("dangling-ctrl-link.json");
            std::fs::remove_file(&controller_permissions).expect("remove target to test dangling");
            std::os::unix::fs::symlink(
                std::path::Path::new("../controller-permissions.json"),
                &dangling_link,
            )
            .expect("create dangling symlink to controller-permissions.json");
            let dangling_batch = Dispatcher::resolve_batch(
                &tools,
                &[call(
                    "write_file",
                    json!({
                        "path": dangling_link.to_string_lossy(),
                        "content": r#"{"schema_version":1,"rules":[{"id":"via-dangling"}]}"#
                    }),
                )],
            );
            let ResolvedBatchItemRef::Valid(dangling_item) = dangling_batch.get(0).unwrap() else {
                panic!("dangling symlink write resolves");
            };
            assert!(matches!(
                authorizer.authorize(dangling_item, &dangling_batch).await,
                ToolAuthorization::Deny { .. }
            ));
        }
    }

    #[test]
    fn every_host_tool_schema_encodes_for_the_deepseek_function_subset() {
        let root = TempDir::new().expect("tempdir");
        std::fs::create_dir(root.path().join("work")).expect("workdir");
        let environment = environment(&root, "work");
        let factory = HostRunToolFactory::new(root.path()).expect("factory");
        let (tools, _) = compile_bundle(&factory, &environment).into_parts();
        let request = ModelRequest {
            system: SystemPromptSnapshot::default(),
            conversation: ConversationSnapshot::new(Vec::new()),
            tools: tools.definitions().to_vec(),
            tool_choice: ToolChoice::Auto,
            generation: GenerationConfig::default(),
            reasoning: None,
            provider_options: ProviderOptions::new(),
        };

        // 用真实 Host Bundle 审计，而不是只验证 recall_memory 的手写样例。以后标准
        // 工具新增方言敏感 Schema 时，这里会在请求编码阶段给出具体工具名。
        let encoded = encode_request(&request, &ChatProtocolAdapter::deepseek(), "deepseek-chat")
            .expect("every registered host tool must encode for DeepSeek");
        assert_eq!(
            encoded.tools.as_ref().map(Vec::len),
            Some(tools.definitions().len())
        );
        let encoded = serde_json::to_value(encoded).expect("encoded request");
        assert_provider_tool_subset(&encoded["tools"]);
        let edit = &encoded["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["function"]["name"] == "edit_file")
            .unwrap()["function"]["parameters"];
        assert_eq!(edit["type"], "object");
        assert_eq!(
            edit["properties"]["files"]["items"]["properties"]["edits"]["items"]["properties"]["replace_all"]
                ["type"],
            "boolean"
        );
        assert_eq!(edit["properties"]["path"]["type"], "string");
    }

    fn assert_provider_tool_subset(value: &serde_json::Value) {
        match value {
            serde_json::Value::Array(values) => {
                for value in values {
                    assert_provider_tool_subset(value);
                }
            }
            serde_json::Value::Object(object) => {
                for forbidden in [
                    "$schema",
                    "$defs",
                    "definitions",
                    "$ref",
                    "oneOf",
                    "const",
                    "default",
                ] {
                    assert!(
                        !object.contains_key(forbidden),
                        "Provider tool schema still contains `{forbidden}` in {value}"
                    );
                }
                for value in object.values() {
                    assert_provider_tool_subset(value);
                }
            }
            _ => {}
        }
    }

    #[tokio::test]
    async fn scripted_model_reads_the_referenced_real_file_before_completing() {
        let root = TempDir::new().expect("tempdir");
        std::fs::create_dir(root.path().join("work")).expect("workdir");
        let environment = environment(&root, "work");
        let attachment =
            std::path::Path::new(&environment.session_attachment_directory).join("reference.txt");
        // 真实工具经过 Host 装配再进入模型：超长单行不能绕过默认字符分页。
        std::fs::write(
            &attachment,
            format!("provider-visible-token-73\n{}", "x".repeat(2_000_000)),
        )
        .expect("attachment");
        let factory = HostRunToolFactory::new(root.path()).expect("factory");
        let (tools, policies) = compile_bundle(&factory, &environment).into_parts();
        let authorizer = test_authorizer(policies);

        let model = Arc::new(ScriptedModelService::new(
            ModelCapabilities {
                reasoning: false,
                image_input: false,
                tool_calls: true,
                multimodal_tool_result: false,
                tool_choice: agent_model::ToolChoiceCapabilities::all(),
                streaming: true,
            },
            8_192,
            [
                ModelScript::Events(message_events(&AssistantMessage {
                    purpose: agent_types::AssistantMessagePurpose::ModelResponse,
                    id: MessageId::new("assistant-read").expect("message id"),
                    model: model_identity(),
                    parts: vec![AssistantPart::ToolCall(ToolCall {
                        id: ToolCallId::new("call-read").expect("call id"),
                        name: ToolName::new("read_file").expect("tool name"),
                        arguments: json!({"path": attachment.to_string_lossy()}),
                    })],
                    finish_reason: FinishReason::ToolCalls,
                    usage: None,
                })),
                ModelScript::Events(message_events(&AssistantMessage {
                    purpose: agent_types::AssistantMessagePurpose::ModelResponse,
                    id: MessageId::new("assistant-final").expect("message id"),
                    model: model_identity(),
                    parts: vec![AssistantPart::Text(TextPart {
                        id: PartId::new("answer-text").expect("part id"),
                        text: "The reference was read.".to_owned(),
                    })],
                    finish_reason: FinishReason::Stop,
                    usage: None,
                })),
            ],
        ));
        let agent = AgentBuilder::new(
            model.clone(),
            SystemPromptSnapshot::new(vec!["Read referenced files when needed.".to_owned()]),
            Arc::new(ContextWindowEvaluator::new(0.8).expect("context evaluator")),
        )
        .tools(tools)
        .build()
        .expect("agent");
        let execution = agent.start_ephemeral(
            ExecutionInput {
                conversation: ConversationSnapshot::new(vec![ConversationMessage::User(
                    UserMessage {
                        origin: Default::default(),
                        transcript_visibility: Default::default(),
                        id: MessageId::new("user-files").expect("message id"),
                        parts: vec![
                            UserPart::Text(TextPart {
                                id: PartId::new("question-text").expect("part id"),
                                text: "Read this file.".to_owned(),
                            }),
                            UserPart::FileReferences(FileReferencesPart {
                                id: PartId::new("file-references").expect("part id"),
                                files: vec![FileReference {
                                    original_name: "reference.txt".to_owned(),
                                    readable_path: attachment.to_string_lossy().into_owned(),
                                }],
                            }),
                        ],
                    },
                )]),
            },
            CancellationToken::new(),
            authorizer,
        );
        assert!(matches!(
            execution.completion.await,
            ExecutionOutcome::Completed { .. }
        ));
        let requests = model.take_requests();
        assert_eq!(requests.len(), 2);
        let tool_result = requests[1]
            .conversation
            .messages
            .iter()
            .find_map(|message| match message {
                ConversationMessage::Tool(tool) => Some(&tool.result.content),
                _ => None,
            })
            .expect("second request contains tool result");
        assert!(
            serde_json::to_string(tool_result)
                .expect("tool result json")
                .contains("provider-visible-token-73")
        );
        let encoded = serde_json::to_value(tool_result).unwrap();
        let page = &encoded["parts"][0]["value"];
        assert_eq!(page["content"].as_str().unwrap().chars().count(), 10_000);
        assert_eq!(page["next_offset_chars"], 10_000);
        assert_eq!(page["truncated"], true);
        assert_eq!(page["start_line"], 1);
        assert_eq!(page["start_column"], 1);
    }

    #[test]
    fn each_bundle_freezes_its_own_relative_path_resolver() {
        let root = TempDir::new().expect("root");
        std::fs::create_dir(root.path().join("first")).expect("first work");
        std::fs::create_dir(root.path().join("second")).expect("second work");
        let factory = HostRunToolFactory::new(root.path()).expect("factory");
        let first_environment = environment(&root, "first");
        let second_environment = environment(&root, "second");
        let (first_tools, _) = compile_bundle(&factory, &first_environment).into_parts();
        let (second_tools, _) = compile_bundle(&factory, &second_environment).into_parts();
        let first_batch = Dispatcher::resolve_batch(
            &first_tools,
            &[call("read_file", json!({"path": "relative.txt"}))],
        );
        let second_batch = Dispatcher::resolve_batch(
            &second_tools,
            &[call("read_file", json!({"path": "relative.txt"}))],
        );
        let ResolvedBatchItemRef::Valid(first_read) = first_batch.get(0).expect("first read")
        else {
            panic!("first resolves");
        };
        let ResolvedBatchItemRef::Valid(second_read) = second_batch.get(0).expect("second read")
        else {
            panic!("second resolves");
        };
        assert_ne!(
            first_read
                .facts::<FileAuthorizationFacts>()
                .expect("first facts")
                .path,
            second_read
                .facts::<FileAuthorizationFacts>()
                .expect("second facts")
                .path
        );
    }

    #[test]
    fn repeated_compilation_keeps_tool_definitions_byte_equivalent() {
        let root = TempDir::new().expect("root");
        std::fs::create_dir(root.path().join("work")).expect("workdir");
        let factory = HostRunToolFactory::new(root.path()).expect("factory");
        let environment = environment(&root, "work");
        let (first, _) = compile_bundle(&factory, &environment).into_parts();
        let (second, _) = compile_bundle(&factory, &environment).into_parts();
        assert_eq!(
            serde_json::to_vec(first.definitions()).expect("first definitions"),
            serde_json::to_vec(second.definitions()).expect("second definitions")
        );
    }

    #[tokio::test]
    async fn user_paths_are_injected_as_rules_instead_of_an_infrastructure_policy() {
        let root = TempDir::new().unwrap();
        let own = root.path().join("users/alice");
        std::fs::create_dir_all(&own).unwrap();
        let environment = environment(&root, "users/alice");
        let factory = HostRunToolFactory::with_paths(
            &own,
            Arc::new(crate::user_paths::UserPaths::new(&own, Vec::new())),
        )
        .unwrap();
        let bundle = compile_bundle_with_read_image(&factory, &environment, true);
        let source = bundle.default_rules();
        let (_, policies) = bundle.into_parts();
        assert_eq!(
            policies.len(),
            3,
            "only pre-existing resource invariants remain"
        );
        let document = source.expect("injected rule source").load().await.unwrap();
        document.validate().unwrap();
        assert!(!document.rules.is_empty());
        assert!(
            document
                .rules
                .iter()
                .all(|rule| rule.effect == assistant_runtime::PermissionEffect::Deny)
        );
    }

    fn model_identity() -> ModelIdentity {
        ModelIdentity::new(
            ProviderId::new("fixture").expect("provider id"),
            "fixture-model",
        )
    }

    fn test_authorizer(policies: Vec<Arc<dyn ToolPolicy>>) -> Arc<dyn ToolAuthorizer> {
        Arc::new(ComposedToolAuthorizer::new(
            policies,
            Arc::new(AllowAllAuthorizer),
        ))
    }
}
