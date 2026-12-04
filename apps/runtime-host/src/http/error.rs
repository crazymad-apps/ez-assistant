//! HTTP transport 错误与 Runtime 业务错误状态码的集中映射。

use assistant_protocol::RuntimeErrorCode;
use axum::{Json, http::StatusCode, response::IntoResponse};
use serde::Serialize;

#[derive(Debug)]
pub(super) struct HttpError {
    status: StatusCode,
    info: TransportErrorInfo,
}

#[derive(Debug, Serialize)]
struct TransportErrorInfo {
    code: TransportErrorCode,
    message: String,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum TransportErrorCode {
    InvalidRequest,
    AuthenticationRequired,
    Forbidden,
    RuntimeUnavailable,
}

#[derive(Serialize)]
struct ErrorBody {
    error: TransportErrorInfo,
}

impl HttpError {
    pub(super) fn from_domain(error: crate::user_domain::DomainError) -> Self {
        use crate::user_domain::DomainError;
        match error {
            DomainError::Access(crate::access::AccessError::Unauthorized) => Self::unauthorized(),
            error => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                TransportErrorCode::RuntimeUnavailable,
                error.to_string(),
            ),
        }
    }

    pub(super) fn unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            TransportErrorCode::RuntimeUnavailable,
            "Host 尚未就绪，请查看启动状态。",
        )
    }
    pub(super) fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            TransportErrorCode::InvalidRequest,
            message,
        )
    }

    pub(super) fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            TransportErrorCode::AuthenticationRequired,
            "runtime access token is missing or invalid",
        )
    }

    pub(super) fn forbidden(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            TransportErrorCode::Forbidden,
            message,
        )
    }

    fn new(status: StatusCode, code: TransportErrorCode, message: impl Into<String>) -> Self {
        Self {
            status,
            info: TransportErrorInfo {
                code,
                message: message.into(),
            },
        }
    }
}

impl IntoResponse for HttpError {
    fn into_response(self) -> axum::response::Response {
        (self.status, Json(ErrorBody { error: self.info })).into_response()
    }
}

pub(super) fn runtime_status(code: RuntimeErrorCode) -> StatusCode {
    match code {
        RuntimeErrorCode::InvalidRequest
        | RuntimeErrorCode::AssistantAvatarInvalid
        | RuntimeErrorCode::AssistantChatReferenceInvalid
        | RuntimeErrorCode::AssistantChannelCredentialsInvalid
        | RuntimeErrorCode::SkillNameInvalid
        | RuntimeErrorCode::McpConfigInvalid => StatusCode::BAD_REQUEST,
        RuntimeErrorCode::ScheduleExecutionNotFound
        | RuntimeErrorCode::AssistantNotFound
        | RuntimeErrorCode::ScheduleNotFound
        | RuntimeErrorCode::SessionNotFound
        | RuntimeErrorCode::RunNotFound
        | RuntimeErrorCode::BackgroundRunNotFound
        | RuntimeErrorCode::ChildTaskNotFound
        | RuntimeErrorCode::InputNotFound
        | RuntimeErrorCode::ModelNotFound
        | RuntimeErrorCode::WorkspaceNotFound
        | RuntimeErrorCode::AttachmentNotFound
        | RuntimeErrorCode::SkillNotFound => StatusCode::NOT_FOUND,
        RuntimeErrorCode::PluginOperationNotFound => StatusCode::NOT_FOUND,
        RuntimeErrorCode::GoalNotFound => StatusCode::NOT_FOUND,
        RuntimeErrorCode::ApprovalNotFound => StatusCode::NOT_FOUND,
        RuntimeErrorCode::AssistantDeleting
        | RuntimeErrorCode::ScheduleBusy
        | RuntimeErrorCode::SessionBusy
        | RuntimeErrorCode::SessionArchived
        | RuntimeErrorCode::UserMessageNotEditable
        | RuntimeErrorCode::SessionNotIdle
        | RuntimeErrorCode::SessionRoleRestricted
        | RuntimeErrorCode::RunNotRetryable
        | RuntimeErrorCode::GoalAlreadyExists
        | RuntimeErrorCode::GoalGenerationConflict
        | RuntimeErrorCode::GoalNotResumable
        | RuntimeErrorCode::GoalRunRequiresResume
        | RuntimeErrorCode::WorkPlanRevisionConflict
        | RuntimeErrorCode::WorkspaceRemoved
        | RuntimeErrorCode::WorkspaceUnavailable
        | RuntimeErrorCode::AttachmentUnavailable
        | RuntimeErrorCode::PermissionFileConflict
        | RuntimeErrorCode::ApprovalExpired
        | RuntimeErrorCode::ApprovalNotHead
        | RuntimeErrorCode::ApprovalAlreadyResolved
        | RuntimeErrorCode::PermissionScopeUnavailable
        | RuntimeErrorCode::Conflict
        | RuntimeErrorCode::ConfigurationConflict
        | RuntimeErrorCode::McpConfigConflict
        | RuntimeErrorCode::McpImportConflict
        | RuntimeErrorCode::McpServerUnavailable
        | RuntimeErrorCode::QueueConflict
        | RuntimeErrorCode::SnapshotStale
        | RuntimeErrorCode::SessionCompactionInProgress
        | RuntimeErrorCode::SessionCompactionNotFound
        | RuntimeErrorCode::OperationNotAllowed => StatusCode::CONFLICT,
        RuntimeErrorCode::PluginBusy => StatusCode::CONFLICT,
        RuntimeErrorCode::SkillNotUserInvocable => StatusCode::UNPROCESSABLE_ENTITY,
        RuntimeErrorCode::GoalUnsupportedByModel => StatusCode::UNPROCESSABLE_ENTITY,
        RuntimeErrorCode::AttachmentTooLarge | RuntimeErrorCode::ResourceTooLarge => {
            StatusCode::PAYLOAD_TOO_LARGE
        }
        RuntimeErrorCode::AttachmentUploadInvalid => StatusCode::BAD_REQUEST,
        RuntimeErrorCode::ControllerUnavailable
        | RuntimeErrorCode::StorageUnavailable
        | RuntimeErrorCode::RuntimeShuttingDown
        | RuntimeErrorCode::ConfigurationUnavailable
        | RuntimeErrorCode::ModelUnavailable
        | RuntimeErrorCode::PermissionReloadFailed
        | RuntimeErrorCode::PermissionPersistenceFailed
        | RuntimeErrorCode::SkillCatalogUnavailable
        | RuntimeErrorCode::SnapshotBusy
        | RuntimeErrorCode::SessionHistoryCleanupPending => StatusCode::SERVICE_UNAVAILABLE,
        RuntimeErrorCode::BackgroundOutputUnavailable
        | RuntimeErrorCode::BackgroundCleanupUnconfirmed => StatusCode::SERVICE_UNAVAILABLE,
        RuntimeErrorCode::PluginPackageUnavailable => StatusCode::SERVICE_UNAVAILABLE,
        RuntimeErrorCode::AssistantChannelUnreachable => StatusCode::BAD_GATEWAY,
        RuntimeErrorCode::PermissionFileInvalid | RuntimeErrorCode::ResourceNotPreviewable => {
            StatusCode::UNPROCESSABLE_ENTITY
        }
        RuntimeErrorCode::AgentBuildFailed
        | RuntimeErrorCode::ModelBuildFailed
        | RuntimeErrorCode::ContextCompactionFailed
        | RuntimeErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        RuntimeErrorCode::ModelExecutionFailed => StatusCode::BAD_GATEWAY,
        RuntimeErrorCode::Timeout => StatusCode::REQUEST_TIMEOUT,
        RuntimeErrorCode::Cancelled | RuntimeErrorCode::McpTestCancelled => StatusCode::CONFLICT,
        RuntimeErrorCode::McpTestFailed => StatusCode::BAD_GATEWAY,
    }
}

impl From<assistant_runtime::RuntimeError> for HttpError {
    fn from(_: assistant_runtime::RuntimeError) -> Self {
        Self::unavailable()
    }
}
