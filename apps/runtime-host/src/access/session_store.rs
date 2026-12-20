//! 受保护的本机登录会话持久化；用于 Host 重启与桌面更新后保留尚未过期且未被撤销的登录。
//!
//! 仅保存 Host 会话的 SHA-256 摘要与有效企业中心凭据，绝不落盘任何用户明文密码或原始
//! Host Bearer Token。文件置于 `Runtime Home/run/`（0700 且受 `user_paths` 拒绝保护），
//! 读写统一复用平台私有文件原语与原子替换。

use std::{
    fs::{self, OpenOptions},
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use assistant_protocol::{ClientCompatibility, HostMode, HostUserIdentity, SecretValue};
use sha2::{Digest as _, Sha256};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{
    credentials::{CredentialState, LoginSession, MAX_SESSIONS, current_time_ms},
    enterprise::{CenterClient, CenterLogin, UserKey, UserState, client},
};
use crate::{config_source::prepare_private_directory, platform};

const SESSION_FILE_VERSION: u32 = 1;
const SESSION_FILE_NAME: &str = "auth-sessions.json";
const MAX_SESSION_STORE_BYTES: u64 = 256 * 1024;
const MAX_SESSION_LIFETIME_MS: u64 = 7 * 24 * 60 * 60 * 1000 + 5 * 60 * 1000;

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PersistedAuthState {
    version: u32,
    mode: HostMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    center_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password_hash_digest: Option<String>,
    #[serde(default)]
    sessions: Vec<PersistedSession>,
    #[serde(default)]
    users: Vec<PersistedEnterpriseUser>,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct PersistedSession {
    id_hex: String,
    expires_at_ms: u64,
    compatibility: ClientCompatibility,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_key: Option<PersistedUserKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct PersistedUserKey {
    center_id: String,
    organization_id: String,
    user_id: i32,
}

impl From<&UserKey> for PersistedUserKey {
    fn from(key: &UserKey) -> Self {
        Self {
            center_id: key.center_id.clone(),
            organization_id: key.organization_id.clone(),
            user_id: key.user_id,
        }
    }
}

impl From<PersistedUserKey> for UserKey {
    fn from(key: PersistedUserKey) -> Self {
        Self {
            center_id: key.center_id,
            organization_id: key.organization_id,
            user_id: key.user_id,
        }
    }
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct PersistedEnterpriseUser {
    key: PersistedUserKey,
    identity: HostUserIdentity,
    center_url: String,
    token: SecretValue,
    llm_key: SecretValue,
    expires_at_ms: u64,
    legacy_organization_id: String,
}

#[derive(Clone)]
pub(super) struct RestorePolicy {
    pub(super) mode: HostMode,
    pub(super) center_client: Option<CenterClient>,
    pub(super) bound_center_id: Option<String>,
    pub(super) password_hash: Option<String>,
}

pub(super) struct SessionStore {
    path: PathBuf,
    write_lock: Mutex<()>,
    next_generation: AtomicU64,
    written_generation: AtomicU64,
    active_mode: Mutex<(HostMode, Option<String>)>,
}

impl SessionStore {
    pub(super) fn new(runtime_home: &Path) -> Self {
        Self {
            path: runtime_home.join("run").join(SESSION_FILE_NAME),
            write_lock: Mutex::new(()),
            next_generation: AtomicU64::new(0),
            written_generation: AtomicU64::new(0),
            active_mode: Mutex::new((HostMode::Personal, None)),
        }
    }

    pub(super) fn set_active_mode(&self, mode: HostMode, center_url: Option<String>) {
        if let Ok(mut active) = self.active_mode.lock() {
            *active = (mode, center_url);
        }
    }

    pub(super) fn next_generation(&self) -> u64 {
        self.next_generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(super) fn snapshot(&self, state: &CredentialState) -> PersistedAuthState {
        let (mode, center_url) = self
            .active_mode
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or((HostMode::Personal, None));
        let now_ms = current_time_ms().unwrap_or(u64::MAX);
        let sessions: Vec<PersistedSession> = state
            .sessions
            .values()
            .filter(|session| {
                session.persistable
                    && session.valid()
                    && session.expires_at_ms > now_ms
                    && match mode {
                        HostMode::Enterprise => session.user_key.as_ref().is_some_and(|key| {
                            state.users.get(key).is_some_and(|user| {
                                !user.connections.is_cancelled()
                                    && user.login.expires_at_ms > now_ms
                            })
                        }),
                        HostMode::Personal => session.user_key.is_none(),
                    }
            })
            .take(MAX_SESSIONS)
            .map(|session| PersistedSession {
                id_hex: encode_hex(&session.id),
                expires_at_ms: session.expires_at_ms,
                compatibility: session.compatibility.clone(),
                user_key: session.user_key.as_ref().map(PersistedUserKey::from),
            })
            .collect();

        let users: Vec<PersistedEnterpriseUser> = if mode == HostMode::Enterprise {
            state
                .users
                .iter()
                .filter(|(key, user)| {
                    !user.connections.is_cancelled()
                        && user.login.expires_at_ms > now_ms
                        && sessions.iter().any(|session| {
                            session
                                .user_key
                                .as_ref()
                                .is_some_and(|session_key| {
                                    session_key.center_id == key.center_id
                                        && session_key.organization_id == key.organization_id
                                        && session_key.user_id == key.user_id
                                })
                        })
                })
                .map(|(key, user)| PersistedEnterpriseUser {
                    key: PersistedUserKey::from(key),
                    identity: user.identity.clone(),
                    center_url: user.login.center_url().to_owned(),
                    token: user.login.token.clone(),
                    llm_key: user.login.llm_key.clone(),
                    expires_at_ms: user.login.expires_at_ms,
                    legacy_organization_id: user.login.legacy_organization_id.clone(),
                })
                .collect()
        } else {
            Vec::new()
        };

        let password_hash_digest = if mode == HostMode::Personal {
            state.password_hash().map(password_hash_digest)
        } else {
            None
        };

        PersistedAuthState {
            version: SESSION_FILE_VERSION,
            mode,
            center_url: (mode == HostMode::Enterprise).then_some(center_url).flatten(),
            password_hash_digest,
            sessions,
            users,
        }
    }

    pub(super) fn write_snapshot(&self, generation: u64, document: &PersistedAuthState) {
        let Ok(_guard) = self.write_lock.lock() else {
            return;
        };
        if generation < self.written_generation.load(Ordering::SeqCst) {
            return;
        }
        let result = if document.sessions.is_empty() && document.users.is_empty() {
            remove_if_exists(&self.path)
        } else {
            write_atomic(&self.path, document)
        };
        if result.is_ok() {
            self.written_generation.store(generation, Ordering::SeqCst);
        }
    }

    /// 启动时恢复仍有效且与当前 Host 模式/中心/密码一致的登录。
    /// 损坏、不安全或过期的快照仅忽略并清理，绝不阻塞 Host 启动。
    pub(super) fn load_into(
        &self,
        state: &mut CredentialState,
        policy: &RestorePolicy,
    ) -> usize {
        self.set_active_mode(
            policy.mode,
            policy.center_client.as_ref().map(|c| c.url.clone()),
        );
        let Some(document) = read_private(&self.path) else {
            return 0;
        };
        if document.version != SESSION_FILE_VERSION || document.mode != policy.mode {
            let _ = remove_if_exists(&self.path);
            return 0;
        }
        let Ok(now_ms) = current_time_ms() else {
            return 0;
        };
        let max_expires_at_ms = now_ms.saturating_add(MAX_SESSION_LIFETIME_MS);
        let mut restored_sessions = 0usize;

        match policy.mode {
            HostMode::Enterprise => {
                let Some(center_client) = policy.center_client.as_ref() else {
                    let _ = remove_if_exists(&self.path);
                    return 0;
                };
                if document.center_url.as_deref() != Some(center_client.url.as_str()) {
                    let _ = remove_if_exists(&self.path);
                    return 0;
                }
                let mut valid_users = std::collections::HashMap::new();
                for persisted in document.users {
                    if persisted.center_url != center_client.url
                        || persisted.expires_at_ms <= now_ms
                        || persisted.expires_at_ms > max_expires_at_ms
                        || !client::valid_jwt(&persisted.token)
                        || !client::valid_secret(&persisted.llm_key, "cl_")
                        || !client::valid_center_id(&persisted.key.center_id)
                        || !client::valid_center_id(&persisted.key.organization_id)
                        || !client::valid_center_id(&persisted.legacy_organization_id)
                        || persisted.key.user_id <= 0
                    {
                        continue;
                    }
                    if policy
                        .bound_center_id
                        .as_deref()
                        .is_some_and(|bound| bound != persisted.key.center_id)
                    {
                        continue;
                    }
                    let key = UserKey::from(persisted.key);
                    if UserKey::from(&persisted.identity) != key {
                        continue;
                    }
                    valid_users.insert(
                        key,
                        (
                            persisted.identity,
                            persisted.token,
                            persisted.llm_key,
                            persisted.expires_at_ms,
                            persisted.legacy_organization_id,
                        ),
                    );
                }

                let mut referenced_users = std::collections::HashSet::new();
                let mut sessions_to_insert = Vec::new();
                for persisted in document.sessions {
                    if sessions_to_insert.len() >= MAX_SESSIONS {
                        break;
                    }
                    let Some(id) = decode_hex_32(&persisted.id_hex) else {
                        continue;
                    };
                    if !persisted.compatibility.is_valid() {
                        continue;
                    }
                    let Some(raw_key) = persisted.user_key else {
                        continue;
                    };
                    let key = UserKey::from(raw_key);
                    let Some((_, _, _, user_expires_at_ms, _)) = valid_users.get(&key) else {
                        continue;
                    };
                    let expires_at_ms = persisted
                        .expires_at_ms
                        .min(*user_expires_at_ms)
                        .min(max_expires_at_ms);
                    if expires_at_ms <= now_ms {
                        continue;
                    }
                    referenced_users.insert(key.clone());
                    sessions_to_insert.push(LoginSession {
                        id,
                        expires_at_ms,
                        compatibility: persisted.compatibility,
                        deadline: Instant::now() + Duration::from_millis(expires_at_ms - now_ms),
                        cancelled: CancellationToken::new(),
                        user_key: Some(key),
                        changes: state.changes.clone(),
                        persistable: true,
                    });
                }

                for key in referenced_users {
                    let Some((identity, token, llm_key, expires_at_ms, legacy_organization_id)) =
                        valid_users.remove(&key)
                    else {
                        continue;
                    };
                    let login = std::sync::Arc::new(CenterLogin {
                        client: center_client.clone(),
                        token,
                        llm_key,
                        expires_at_ms,
                        legacy_organization_id,
                        checking: Mutex::new(None),
                    });
                    state.users.insert(
                        key,
                        UserState {
                            login,
                            identity,
                            connections: CancellationToken::new(),
                            activity: std::sync::Arc::new(()),
                            center_available: tokio::sync::watch::channel(true).0,
                            verified_this_boot: AtomicBool::new(false),
                        },
                    );
                }
                for session in sessions_to_insert {
                    state.sessions.insert(session.id, session);
                    restored_sessions += 1;
                }
            }
            HostMode::Personal => {
                let expected_digest = policy.password_hash.as_deref().map(password_hash_digest);
                if expected_digest.is_none() || document.password_hash_digest != expected_digest {
                    let _ = remove_if_exists(&self.path);
                    return 0;
                }
                for persisted in document.sessions {
                    if restored_sessions >= MAX_SESSIONS {
                        break;
                    }
                    if persisted.user_key.is_some() || !persisted.compatibility.is_valid() {
                        continue;
                    }
                    let Some(id) = decode_hex_32(&persisted.id_hex) else {
                        continue;
                    };
                    let expires_at_ms = persisted.expires_at_ms.min(max_expires_at_ms);
                    if expires_at_ms <= now_ms {
                        continue;
                    }
                    state.sessions.insert(
                        id,
                        LoginSession {
                            id,
                            expires_at_ms,
                            compatibility: persisted.compatibility,
                            deadline: Instant::now()
                                + Duration::from_millis(expires_at_ms - now_ms),
                            cancelled: CancellationToken::new(),
                            user_key: None,
                            changes: state.changes.clone(),
                            persistable: true,
                        },
                    );
                    restored_sessions += 1;
                }
            }
        }

        if restored_sessions == 0 {
            let _ = remove_if_exists(&self.path);
        } else {
            state.changes.send_replace(());
        }
        restored_sessions
    }
}

fn password_hash_digest(hash: &str) -> String {
    let digest: [u8; 32] = Sha256::digest(hash.as_bytes()).into();
    encode_hex(&digest)
}

fn encode_hex(bytes: &[u8; 32]) -> String {
    let mut output = String::with_capacity(64);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(output, "{byte:02x}");
    }
    output
}

fn decode_hex_32(input: &str) -> Option<[u8; 32]> {
    if input.len() != 64 {
        return None;
    }
    let mut bytes = [0u8; 32];
    for (index, slot) in bytes.iter_mut().enumerate() {
        let pair = input.get(index * 2..index * 2 + 2)?;
        *slot = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(bytes)
}

fn read_private(path: &Path) -> Option<PersistedAuthState> {
    let initial = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(_) => return None,
    };
    if !initial.file_type().is_file()
        || platform::is_reparse_or_link(&initial)
        || !platform::owned_by_current_user(path, &initial)
        || initial.len() > MAX_SESSION_STORE_BYTES
    {
        return None;
    }
    let mut options = OpenOptions::new();
    options.read(true);
    platform::apply_read_no_follow(&mut options);
    let mut file = options.open(path).ok()?;
    let opened = file.metadata().ok()?;
    if !opened.file_type().is_file()
        || !platform::same_file_identity(&initial, &opened)
        || !platform::private_file_mode_is_secured(&opened)
        || opened.len() > MAX_SESSION_STORE_BYTES
    {
        return None;
    }
    let mut bytes = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take(MAX_SESSION_STORE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_SESSION_STORE_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn write_atomic(path: &Path, document: &PersistedAuthState) -> std::io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("session store missing parent directory"))?;
    prepare_private_directory(parent)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    if let Ok(metadata) = fs::symlink_metadata(path)
        && (!metadata.file_type().is_file()
            || platform::is_reparse_or_link(&metadata)
            || !platform::owned_by_current_user(path, &metadata))
    {
        return Err(std::io::Error::other(
            "session store destination is not a safe regular file",
        ));
    }
    let bytes = serde_json::to_vec(document).map_err(std::io::Error::other)?;
    if bytes.len() as u64 > MAX_SESSION_STORE_BYTES {
        return Err(std::io::Error::other("session store exceeds size limit"));
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp_path = parent.join(format!(
        ".{SESSION_FILE_NAME}.{}.{nonce}.tmp",
        std::process::id()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    platform::apply_private_open_options(&mut options);
    let mut temp_file = options.open(&temp_path)?;
    let write_result = (|| -> std::io::Result<()> {
        platform::tighten_private_file(&temp_file)?;
        temp_file.write_all(&bytes)?;
        temp_file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        drop(temp_file);
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    drop(temp_file);
    if let Err(error) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    platform::sync_directory(parent)?;
    platform::verify_replacement_contents(path, &bytes)?;
    Ok(())
}

fn remove_if_exists(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata)
            if metadata.file_type().is_file()
                && !platform::is_reparse_or_link(&metadata)
                && platform::owned_by_current_user(path, &metadata) =>
        {
            fs::remove_file(path)?;
            if let Some(parent) = path.parent() {
                let _ = platform::sync_directory(parent);
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{access::HostAccessService, config_source::LocalConfigSource};
    use axum::{
        Json, Router,
        extract::State,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::{get, post},
    };
    use serde_json::{Value, json};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    const CENTER_ID: &str = "01234567-89ab-4cde-8f01-23456789abcd";
    const ORG_ID: &str = "01234567-89ab-4cde-8f01-23456789abce";

    fn tempdir(prefix: &str) -> tempfile::TempDir {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&root).unwrap();
        tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in(root.canonicalize().unwrap())
            .unwrap()
    }

    fn org_scope() -> Value {
        json!({
            "kind": "organization",
            "organization_id": ORG_ID,
            "name": "Moki Org",
            "enabled": true,
            "member_role": "member"
        })
    }

    fn center_identity() -> Value {
        let expires_at = (time::OffsetDateTime::now_utc() + time::Duration::hours(2))
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();
        json!({
            "center_id": CENTER_ID,
            "legacy_organization_id": ORG_ID,
            "scope": org_scope(),
            "expires_at": expires_at,
            "user": {
                "id": 7,
                "username": "alice",
                "display_name": "Alice",
                "role": "user",
                "is_super_admin": false,
                "enabled": true
            }
        })
    }

    #[derive(Default)]
    struct MockCenter {
        revoked: AtomicBool,
        unavailable: AtomicBool,
        me_calls: AtomicU64,
    }

    async fn start_mock_center(mock: Arc<MockCenter>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new()
            .route(
                "/api/info",
                get(|| async {
                    Json(json!({"protocol_version": 6, "min_protocol_version": 6}))
                }),
            )
            .route(
                "/api/auth/login",
                post(|| async {
                    let mut reply = center_identity();
                    reply["token"] = json!(format!("pending.{:064x}.sig", 1));
                    reply["scope"] = json!({"kind": "unselected"});
                    Json(reply)
                }),
            )
            .route(
                "/api/auth/scopes",
                get(|| async { Json(json!([org_scope()])) }),
            )
            .route(
                "/api/auth/scope",
                post(|| async {
                    let mut reply = center_identity();
                    reply["token"] = json!(format!("jwt.{:064x}.sig", 2));
                    reply["llm_key"] = json!(format!("cl_{:064x}", 2));
                    Json(reply)
                }),
            )
            .route(
                "/api/auth/me",
                get(
                    |State(mock): State<Arc<MockCenter>>, _headers: HeaderMap| async move {
                        mock.me_calls.fetch_add(1, Ordering::SeqCst);
                        if mock.unavailable.load(Ordering::SeqCst) {
                            return StatusCode::SERVICE_UNAVAILABLE.into_response();
                        }
                        if mock.revoked.load(Ordering::SeqCst) {
                            return (
                                StatusCode::UNAUTHORIZED,
                                Json(json!({"error": {"code": "TOKEN_INVALID"}})),
                            )
                                .into_response();
                        }
                        Json(center_identity()).into_response()
                    },
                ),
            )
            .route(
                "/api/auth/logout",
                post(|| async { StatusCode::NO_CONTENT }),
            )
            .with_state(mock);
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        (url, task)
    }

    #[tokio::test]
    async fn enterprise_session_survives_host_restart_and_respects_revocation_and_center_change() {
        let mock = Arc::new(MockCenter::default());
        let (center_url, center_task) = start_mock_center(mock.clone()).await;
        let home = tempdir("session-enterprise-");
        let host_toml = home.path().join("host.toml");
        fs::write(
            &host_toml,
            format!(
                "version='0.27.0'\nmode='enterprise'\n[enterprise]\ncenter_url='{center_url}'\n[host_access]\nport=7240\nremote_enabled=false\n"
            ),
        )
        .unwrap();

        let source = Arc::new(LocalConfigSource::new(host_toml.clone()));
        let (mut service, access) = HostAccessService::new(source);
        service.prepare().await.unwrap();
        let shutdown = CancellationToken::new();
        let service_task = tokio::spawn(service.run_until(
            crate::http::HttpState::starting(
                crate::http::HttpEndpointState::new(
                    "bootstrap-secret",
                    "127.0.0.1:0".into(),
                    "http://127.0.0.1:0".into(),
                    "inst-1".into(),
                ),
                shutdown.clone(),
                access.clone(),
                crate::user_terminal::UserTerminalService::new().handle,
            ),
            shutdown.clone(),
        ));

        let client = access.center().unwrap();
        let selection = access
            .credentials
            .begin_enterprise_login(
                &client,
                "alice".into(),
                SecretValue::new("password1".into()),
                true,
            )
            .await
            .unwrap();
        let (token, _, _) = access
            .credentials
            .select_enterprise_organization(
                &access,
                selection.selection_token,
                ORG_ID.into(),
                ClientCompatibility::current(),
                &shutdown,
            )
            .await
            .unwrap();
        let session_file = home.path().join("run").join(SESSION_FILE_NAME);
        assert!(session_file.exists());
        let raw = fs::read_to_string(&session_file).unwrap();
        assert!(
            !raw.contains(token.expose()),
            "raw host bearer token must never be written to disk"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(&session_file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        // Simulate Host shutdown & fresh restart with the same Runtime Home.
        shutdown.cancel();
        service_task.await.unwrap().unwrap();

        let source2 = Arc::new(LocalConfigSource::new(host_toml.clone()));
        let (mut service2, access2) = HostAccessService::new(source2);
        service2.prepare().await.unwrap();
        let restored = access2
            .credentials
            .authenticate(token.expose())
            .expect("session must be restored after Host restart");
        let mut permit = super::super::AccessPermit::new(
            false,
            Some(restored),
            CancellationToken::new(),
        );
        access2
            .credentials
            .bind_enterprise_access(&mut permit)
            .unwrap();

        // While Center is temporarily unavailable, restored session stays usable offline.
        mock.unavailable.store(true, Ordering::SeqCst);
        access2
            .credentials
            .verify_restored_enterprise(&mut permit)
            .await
            .expect("offline center must not revoke restored session");
        assert_eq!(mock.me_calls.load(Ordering::SeqCst), 1);

        // Once Center comes back online, live verification succeeds and marks boot verified.
        mock.unavailable.store(false, Ordering::SeqCst);
        access2
            .credentials
            .verify_restored_enterprise(&mut permit)
            .await
            .unwrap();
        assert_eq!(mock.me_calls.load(Ordering::SeqCst), 2);
        // Subsequent session checks do not hit Center again.
        access2
            .credentials
            .verify_restored_enterprise(&mut permit)
            .await
            .unwrap();
        assert_eq!(mock.me_calls.load(Ordering::SeqCst), 2);

        // Simulate another restart where Center has revoked the token in the meantime.
        let source3 = Arc::new(LocalConfigSource::new(host_toml.clone()));
        let (mut service3, access3) = HostAccessService::new(source3);
        service3.prepare().await.unwrap();
        let restored3 = access3.credentials.authenticate(token.expose()).unwrap();
        let mut permit3 = super::super::AccessPermit::new(
            false,
            Some(restored3),
            CancellationToken::new(),
        );
        access3
            .credentials
            .bind_enterprise_access(&mut permit3)
            .unwrap();
        mock.revoked.store(true, Ordering::SeqCst);
        assert!(
            access3
                .credentials
                .verify_restored_enterprise(&mut permit3)
                .await
                .is_err()
        );
        assert!(access3.credentials.authenticate(token.expose()).is_none());
        assert!(!session_file.exists());

        center_task.abort();
    }

    #[tokio::test]
    async fn personal_session_survives_restart_until_password_change_or_logout() {
        let home = tempdir("session-personal-");
        let host_toml = home.path().join("host.toml");
        fs::write(
            &host_toml,
            crate::host_configuration::personal_document().to_string(),
        )
        .unwrap();

        let source = Arc::new(LocalConfigSource::new(host_toml.clone()));
        let (mut service, access) = HostAccessService::new(source);
        service
            .initialize_password(SecretValue::new("secret-pass-1".into()))
            .await
            .unwrap();
        service.prepare().await.unwrap();
        let (token, _) = access
            .credentials
            .login(
                SecretValue::new("secret-pass-1".into()),
                ClientCompatibility::current(),
            )
            .await
            .unwrap();
        let session_file = home.path().join("run").join(SESSION_FILE_NAME);
        assert!(session_file.exists());

        // Restart with same password -> session survives!
        let source2 = Arc::new(LocalConfigSource::new(host_toml.clone()));
        let (mut service2, access2) = HostAccessService::new(source2);
        service2.prepare().await.unwrap();
        assert!(access2.credentials.authenticate(token.expose()).is_some());

        // Change password on disk while stopped -> session must be discarded on next start!
        service2
            .initialize_password(SecretValue::new("secret-pass-2".into()))
            .await
            .unwrap();
        let source3 = Arc::new(LocalConfigSource::new(host_toml.clone()));
        let (mut service3, access3) = HostAccessService::new(source3);
        service3.prepare().await.unwrap();
        assert!(access3.credentials.authenticate(token.expose()).is_none());
        assert!(!session_file.exists());

        // Login with new password, then explicit logout clears disk file.
        let (token2, _) = access3
            .credentials
            .login(
                SecretValue::new("secret-pass-2".into()),
                ClientCompatibility::current(),
            )
            .await
            .unwrap();
        assert!(session_file.exists());
        access3.credentials.end_personal_login();
        assert!(access3.credentials.authenticate(token2.expose()).is_none());
        assert!(!session_file.exists());
    }

    #[tokio::test]
    async fn ephemeral_sessions_are_not_persisted() {
        let home = tempdir("session-ephemeral-");
        let credentials = super::super::Credentials::with_session_store(home.path());
        let session_file = home.path().join("run").join(SESSION_FILE_NAME);
        {
            let mut state = credentials.state.lock().unwrap();
            super::super::credentials::issue_ephemeral(
                &mut state,
                ClientCompatibility::current(),
                None,
            )
            .unwrap();
        }
        credentials.persist_snapshot();
        assert!(!session_file.exists());
    }
}
