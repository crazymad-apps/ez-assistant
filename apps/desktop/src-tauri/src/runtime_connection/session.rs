//! 桌面端当前登录会话的私有持久化，用于在应用更新或重启后恢复连接。
//!
//! 只保存可由服务端或企业中心撤销的 Host 会话 Token 及目标元数据，绝不保存用户明文密码。
//! 显式退出登录、Host 切换模式或服务端返回 401 失效时立即清除。

use std::{
    fs::{self, OpenOptions},
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use assistant_protocol::HostMode;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager as _};

use crate::runtime_bootstrap::RuntimeBootstrap;

const SESSION_VERSION: u32 = 1;
const SESSION_FILE: &str = "runtime-session.json";
const MAX_SESSION_BYTES: u64 = 16 * 1024;
const MAX_TOKEN_BYTES: usize = 512;

static SESSION_WRITE: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum SavedTarget {
    Local,
    Remote,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SavedSession {
    pub(super) version: u32,
    pub(super) target: SavedTarget,
    pub(super) mode: HostMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) access_token: Option<String>,
}

impl std::fmt::Debug for SavedSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SavedSession")
            .field("version", &self.version)
            .field("target", &self.target)
            .field("mode", &self.mode)
            .field("origin", &self.origin)
            .field("has_token", &self.access_token.is_some())
            .finish()
    }
}

impl SavedSession {
    pub(super) fn from_connection(bootstrap: &RuntimeBootstrap, local: bool) -> Option<Self> {
        let mode = bootstrap.capabilities.mode;
        if local {
            if mode == HostMode::Personal {
                return Some(Self {
                    version: SESSION_VERSION,
                    target: SavedTarget::Local,
                    mode,
                    origin: None,
                    access_token: None,
                });
            }
            let token = valid_token(&bootstrap.access_token)?;
            return Some(Self {
                version: SESSION_VERSION,
                target: SavedTarget::Local,
                mode,
                origin: None,
                access_token: Some(token.to_owned()),
            });
        }
        let origin = super::normalize_origin(&bootstrap.base_url).ok()?;
        let token = valid_token(&bootstrap.access_token)?;
        Some(Self {
            version: SESSION_VERSION,
            target: SavedTarget::Remote,
            mode,
            origin: Some(origin),
            access_token: Some(token.to_owned()),
        })
    }

    fn validate(self) -> Option<Self> {
        if self.version != SESSION_VERSION {
            return None;
        }
        match (self.target, self.mode) {
            (SavedTarget::Local, HostMode::Personal) => {
                if self.origin.is_some() || self.access_token.is_some() {
                    return None;
                }
                Some(self)
            }
            (SavedTarget::Local, HostMode::Enterprise) => {
                if self.origin.is_some() {
                    return None;
                }
                valid_token(self.access_token.as_deref()?)?;
                Some(self)
            }
            (SavedTarget::Remote, _) => {
                let normalized = super::normalize_origin(self.origin.as_deref()?).ok()?;
                valid_token(self.access_token.as_deref()?)?;
                Some(Self {
                    origin: Some(normalized),
                    ..self
                })
            }
        }
    }
}

fn valid_token(token: &str) -> Option<&str> {
    let trimmed = token.trim();
    if trimmed.is_empty()
        || trimmed != token
        || trimmed.len() > MAX_TOKEN_BYTES
        || trimmed.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return None;
    }
    Some(trimmed)
}

fn session_dir(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_config_dir().ok()
}

pub(super) fn save(app: &AppHandle, bootstrap: &RuntimeBootstrap, local: bool) {
    let Some(directory) = session_dir(app) else {
        return;
    };
    let Some(record) = SavedSession::from_connection(bootstrap, local) else {
        return;
    };
    if let Err(error) = save_in_dir(&directory, &record) {
        eprintln!("desktop session: failed to persist session: {error}");
    }
}

pub(super) fn load(app: &AppHandle) -> Option<SavedSession> {
    let directory = session_dir(app)?;
    load_from_dir(&directory)
}

pub(super) fn clear(app: &AppHandle) {
    let Some(directory) = session_dir(app) else {
        return;
    };
    let _ = clear_in_dir(&directory);
}

fn is_link_or_reparse(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

fn save_in_dir(directory: &Path, record: &SavedSession) -> std::io::Result<()> {
    let _guard = SESSION_WRITE
        .lock()
        .map_err(|_| std::io::Error::other("session write lock poisoned"))?;
    fs::create_dir_all(directory)?;
    let destination = directory.join(SESSION_FILE);
    if let Ok(metadata) = fs::symlink_metadata(&destination)
        && (!metadata.file_type().is_file() || is_link_or_reparse(&metadata))
    {
        return Err(std::io::Error::other(
            "session file path is not a regular file",
        ));
    }
    let bytes = serde_json::to_vec(record).map_err(std::io::Error::other)?;
    if bytes.len() as u64 > MAX_SESSION_BYTES {
        return Err(std::io::Error::other("session record exceeds size limit"));
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let staging = directory.join(format!(".{SESSION_FILE}.{}.{nonce}.tmp", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(&staging)?;
    let write_result = (|| -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        drop(file);
        let _ = fs::remove_file(&staging);
        return Err(error);
    }
    drop(file);
    if let Err(error) = fs::rename(&staging, &destination) {
        let _ = fs::remove_file(&staging);
        return Err(error);
    }
    #[cfg(unix)]
    if let Ok(dir) = fs::File::open(directory) {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn load_from_dir(directory: &Path) -> Option<SavedSession> {
    let path = directory.join(SESSION_FILE);
    let initial = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(_) => return None,
    };
    if !initial.file_type().is_file()
        || is_link_or_reparse(&initial)
        || initial.len() > MAX_SESSION_BYTES
    {
        let _ = clear_in_dir(directory);
        return None;
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let Ok(mut file) = options.open(&path) else {
        return None;
    };
    let Ok(opened) = file.metadata() else {
        return None;
    };
    if !opened.file_type().is_file() || opened.len() > MAX_SESSION_BYTES {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        if initial.dev() != opened.dev()
            || initial.ino() != opened.ino()
            || opened.permissions().mode() & 0o077 != 0
        {
            return None;
        }
    }
    let mut bytes = Vec::new();
    if std::io::Read::by_ref(&mut file)
        .take(MAX_SESSION_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > MAX_SESSION_BYTES
    {
        let _ = clear_in_dir(directory);
        return None;
    }
    let Some(valid) = serde_json::from_slice::<SavedSession>(&bytes)
        .ok()
        .and_then(SavedSession::validate)
    else {
        let _ = clear_in_dir(directory);
        return None;
    };
    Some(valid)
}

fn clear_in_dir(directory: &Path) -> std::io::Result<()> {
    let _guard = SESSION_WRITE
        .lock()
        .map_err(|_| std::io::Error::other("session write lock poisoned"))?;
    let path = directory.join(SESSION_FILE);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_file() && !is_link_or_reparse(&metadata) => {
            fs::remove_file(&path)?;
            #[cfg(unix)]
            if let Ok(dir) = fs::File::open(directory) {
                let _ = dir.sync_all();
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
    use assistant_protocol::{RuntimeHostCapabilities, RuntimeHostFeature};

    fn fixture_bootstrap(origin: &str, mode: HostMode, token: &str) -> RuntimeBootstrap {
        RuntimeBootstrap {
            base_url: origin.into(),
            instance_id: "inst-1".into(),
            access_token: token.into(),
            started_runtime: false,
            capabilities: RuntimeHostCapabilities {
                mode,
                platform: None,
                architecture: None,
                rg_on_path: None,
                min_compatible_version: assistant_protocol::MIN_COMPATIBLE_VERSION.into(),
                runtime_version: env!("CARGO_PKG_VERSION").into(),
                max_command_bytes: 1048576,
                max_attachment_bytes: None,
                sse: true,
                streaming_upload: true,
                features: vec![RuntimeHostFeature::WebLogin],
            },
        }
    }

    #[test]
    fn round_trips_local_and_remote_sessions_with_private_permissions() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_from_dir(dir.path()), None);

        // Local Personal does not persist any token.
        let local_personal =
            SavedSession::from_connection(&fixture_bootstrap("http://127.0.0.1:7240", HostMode::Personal, "bootstrap-secret"), true)
                .unwrap();
        assert_eq!(local_personal.access_token, None);
        save_in_dir(dir.path(), &local_personal).unwrap();
        assert_eq!(load_from_dir(dir.path()), Some(local_personal));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(dir.path().join(SESSION_FILE))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }

        // Local Enterprise persists the revocable user token without origin.
        let local_enterprise = SavedSession::from_connection(
            &fixture_bootstrap("http://127.0.0.1:7240", HostMode::Enterprise, "enterprise-token-123"),
            true,
        )
        .unwrap();
        assert_eq!(local_enterprise.origin, None);
        assert_eq!(
            local_enterprise.access_token.as_deref(),
            Some("enterprise-token-123")
        );
        assert!(!format!("{local_enterprise:?}").contains("enterprise-token-123"));
        save_in_dir(dir.path(), &local_enterprise).unwrap();
        assert_eq!(load_from_dir(dir.path()), Some(local_enterprise));

        // Remote Enterprise persists normalized origin and token.
        let remote = SavedSession::from_connection(
            &fixture_bootstrap("https://HOST.EXAMPLE:8443/", HostMode::Enterprise, "remote-token-456"),
            false,
        )
        .unwrap();
        assert_eq!(remote.origin.as_deref(), Some("https://host.example:8443"));
        save_in_dir(dir.path(), &remote).unwrap();
        assert_eq!(load_from_dir(dir.path()), Some(remote));

        clear_in_dir(dir.path()).unwrap();
        assert_eq!(load_from_dir(dir.path()), None);
        assert!(!dir.path().join(SESSION_FILE).exists());
    }

    #[test]
    fn corrupt_or_inconsistent_session_file_is_discarded_safely() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SESSION_FILE);
        fs::write(&path, b"{not json").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert_eq!(load_from_dir(dir.path()), None);
        assert!(!path.exists());

        // Remote session missing origin must be rejected and cleared.
        fs::write(
            &path,
            br#"{"version":1,"target":"remote","mode":"enterprise","access_token":"abc"}"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert_eq!(load_from_dir(dir.path()), None);
        assert!(!path.exists());
    }
}
