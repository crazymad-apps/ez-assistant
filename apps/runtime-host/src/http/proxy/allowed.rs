//! 两端 Host 共用准入；中心不读取 Command 正文。
use super::super::commands::{CommandRequest, HostCommand};
use assistant_protocol::{PermissionDocumentScope, RuntimeCommand::*, SessionCommand};
pub(super) fn allowed(request: &CommandRequest) -> bool {
    let HostCommand::Runtime(command) = &request.command else {
        return false;
    };
    match command {
        RegisterWorkspace(_)
        | UpdateWorkspace(_)
        | GetWorkspace(_)
        | ListWorkspaces(_)
        | ListSchedules(_)
        | GetSchedule(_)
        | CreateSchedule(_)
        | UpdateSchedule(_)
        | SetScheduleEnabled(_)
        | PreviewSchedule(_)
        | GetScheduleBackground(_)
        | ReadScheduleBackgroundOutput(_)
        | StopScheduleBackground(_)
        | RetryScheduleResult(_)
        | DeleteSchedule(_)
        | RunScheduleNow(_)
        | ListScheduleExecutions(_)
        | GetScheduleExecution(_)
        | StopScheduleExecution(_)
        | MoveSidebarItem(_)
        | ResetSidebarOrder(_)
        | RemoveWorkspace(_)
        | RestoreWorkspace(_)
        | GetApplicationSnapshot(_)
        | GetSessionView(_)
        | GetChildTaskView(_)
        | ListConversationPage(_)
        | ListConversationNavigation(_)
        | GetConversationMessagePreview(_)
        | GetConversationPageAroundRun(_)
        | GetConversationPageAroundMessage(_)
        | SearchConversationHistory(_)
        | GetConversationRecallWindow(_)
        | GetToolDetail(_)
        | GetAttachment(_)
        | ListAttachments(_)
        | ListArtifacts(_)
        | CreateSession(_)
        | ForkSession(_)
        | PrepareDeleteSession(_)
        | DeleteSession(_)
        | ClearSession(_)
        | CompactSession(_)
        | CancelSessionCompaction(_)
        | ListSessions(_)
        | GetSession(_)
        | GetSessionMaterialization(_)
        | SubmitInput(_)
        | ArchiveSession(_)
        | RestoreSession(_)
        | RenameSession(_)
        | GenerateSessionTitle(_)
        | SetMessageFeedback(_)
        | GetUserMessageEdit(_)
        | ReenterFromUserMessage(_)
        | PrioritizeQueuedInput(_)
        | InterveneQueuedInput(_)
        | InterruptRun(_)
        | ResumeQueuedInput(_)
        | RejectApprovalAndStopRun(_)
        | CancelQueuedInput(_)
        | ResumeSession(_)
        | RetryRun(_)
        | GetRun(_)
        | ListRuns(_)
        | ListBackgroundRuns(_)
        | ReadBackgroundOutput(_)
        | StopBackgroundRun(_)
        | ListChildTasks(_)
        | GetChildTask(_)
        | CancelChildTask(_)
        | CancelRun(_)
        | ClearWorkPlan(_)
        | StopGoal(_)
        | ResumeGoal(_)
        | ClearGoal(_)
        | ListPendingApprovals(_)
        | DecideApproval(_)
        | ListFeedbackRequests(_)
        | AnswerFeedback(_)
        | CancelFeedback(_)
        | SetSessionModel(_)
        | SetSessionReasoningEffort(_)
        | SetSessionVariant(_)
        | SetSessionApprovalMode(_)
        | ReloadPermissions(_)
        | ListProviders(_)
        | ListProviderModels(_)
        | GetModelSettings(_)
        | GetModelConfiguration(_)
        | ListFixedModelConfigs(_)
        | GetAgentShellSettings { .. }
        | ListCustomAgents { .. }
        | PrepareCustomAgent(_)
        | ListSkills(_)
        | GetSkillDetail(_)
        | ListMcpServerOptions(_)
        | ListMcpUiResources(_)
        | ListUiApps
        | ReadUiApp(_)
        | UiTool(_)
        | SyncSessionUiApps(_)
        | UpdateUiAppModelContext(_)
        | RegisterUiAppActions(_)
        | RespondUiAppInspect(_)
        | RespondUiAppAct(_)
        | PublishAgentNotification(_)
        | ListMessageCards(_)
        | MountMessageCard(_)
        | ReleaseMessageCard(_)
        | SaveMessageCardSnapshot(_)
        | ResolveCardInteraction(_)
        | ReadMcpUiResource(_) => true,
        SubmitSessionCommand(request) => matches!(
            request.command,
            SessionCommand::AgentShellSwitch { .. }
                | SessionCommand::SkillRefresh
                | SessionCommand::McpRefresh { .. }
        ),
        GetPermissionDocument(request) => !matches!(
            request.scope,
            PermissionDocumentScope::Global | PermissionDocumentScope::Controller
        ),
        ReplacePermissionDocument(request) => !matches!(
            request.scope,
            PermissionDocumentScope::Global | PermissionDocumentScope::Controller
        ),
        _ => false,
    }
}
