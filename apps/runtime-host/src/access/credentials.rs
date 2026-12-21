//! 有界密码计算与内存登录表；登录失效仅取消传输，不取消已接纳的 Runtime Run。

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use argon2::{
    Algorithm, Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier, Version,
    password_hash::SaltString,
};
use assistant_protocol::{ClientCompatibility, SecretValue};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use tokio::{sync::Semaphore, time::Instant};
use tokio_util::sync::CancellationToken;

use super::{
    AccessError,
    enterprise::{UserKey, UserState},
};

const LOGIN_LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);
pub(super) const MAX_SESSIONS: usize = 64;

#[derive(Clone)]
pub(crate) struct LoginSession {
    pub(super) id: [u8; 32],
    pub(crate) expires_at_ms: u64,
    pub(super) compatibility: ClientCompatibility,
    pub(super) deadline: Instant,
    pub(super) cancelled: CancellationToken,
    pub(super) user_key: Option<UserKey>,
    pub(super) changes: tokio::sync::watch::Sender<()>,
    pub(super) persistable: bool,
}

impl LoginSession {
    pub(crate) fn valid(&self) -> bool {
        !self.cancelled.is_cancelled() && Instant::now() < self.deadline
    }

    pub(crate) async fn ended(&self) {
        tokio::select! {
            () = self.cancelled.cancelled() => {},
            () = tokio::time::sleep_until(self.deadline) => {},
        }
    }
}

#[derive(Clone)]
pub(crate) struct AccessPermit {
    pub(crate) native: bool,
    session: Option<LoginSession>,
    listener: CancellationToken,
    pub(super) enterprise_access: Option<(CancellationToken, Arc<()>)>,
}

impl AccessPermit {
    pub(crate) fn user_key(&self) -> Option<&UserKey> {
        self.session
            .as_ref()
            .and_then(|session| session.user_key.as_ref())
    }
    pub(crate) fn login_context(&self) -> Option<String> {
        self.login_id()
            .map(|id| URL_SAFE_NO_PAD.encode(Sha256::digest(id)))
    }

    pub(crate) fn compatibility(&self) -> Option<&ClientCompatibility> {
        self.session.as_ref().map(|session| &session.compatibility)
    }

    /// 登录身份仅用于同一登录的连接限额，不暴露 token。None 是本机原生凭据域。
    pub(crate) fn login_id(&self) -> Option<[u8; 32]> {
        self.session.as_ref().map(|session| session.id)
    }

    pub(crate) fn expires_at_ms(&self) -> u64 {
        self.session
            .as_ref()
            .map_or(0, |session| session.expires_at_ms)
    }

    pub(crate) fn new(
        native: bool,
        session: Option<LoginSession>,
        listener: CancellationToken,
    ) -> Self {
        Self {
            native,
            session,
            listener,
            enterprise_access: None,
        }
    }

    pub(crate) fn check(&self) -> Result<(), AccessError> {
        if self.listener.is_cancelled()
            || self
                .session
                .as_ref()
                .is_some_and(|session| !session.valid())
        {
            return Err(AccessError::Unauthorized);
        }
        if self
            .enterprise_access
            .as_ref()
            .is_some_and(|(channel, _)| channel.is_cancelled())
        {
            return Err(super::enterprise::CenterError::InvalidCredentials.into());
        }
        Ok(())
    }

    pub(crate) async fn ended(&self) {
        let session_end = async {
            match &self.session {
                Some(session) => session.ended().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = self.listener.cancelled() => {},
            () = session_end => {},
            () = async { match &self.enterprise_access { Some((channel, _)) => channel.cancelled().await, None => std::future::pending().await } } => {},
        }
    }

    pub(crate) fn logout(&self) {
        if let Some(session) = &self.session {
            session.cancelled.cancel();
            session.changes.send_replace(());
        }
    }
}

pub(super) struct CredentialState {
    pub(super) changes: tokio::sync::watch::Sender<()>,
    pub(super) personal: CancellationToken,
    password_hash: Option<String>,
    pub(super) sessions: HashMap<[u8; 32], LoginSession>,
    pub(super) users: HashMap<UserKey, UserState>,
    pub(super) organization_selections: HashMap<[u8; 32], super::enterprise::OrganizationSelection>,
    pub(super) network_initializations: HashMap<UserKey, Arc<super::enterprise::Initialization>>,
    attempts: f64,
    refilled: Instant,
}

impl CredentialState {
    pub(super) fn password_hash(&self) -> Option<&str> {
        self.password_hash.as_deref()
    }
}

pub(crate) struct Credentials {
    pub(super) state: Mutex<CredentialState>,
    hashing: Arc<Semaphore>,
    persistence: Option<super::session_store::SessionStore>,
}

impl Credentials {
    #[cfg(test)]
    pub(crate) fn expire_for_test(&self, token: &str) {
        let mut state = self.state.lock().unwrap();
        state.sessions.get_mut(&digest(token)).unwrap().deadline = Instant::now();
        state.changes.send_replace(());
    }
    pub(crate) fn subscribe_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.state
            .lock()
            .expect("credential state poisoned")
            .changes
            .subscribe()
    }

    pub(crate) fn login_deadline(&self, key: Option<&UserKey>) -> Option<Instant> {
        self.state
            .lock()
            .expect("credential state poisoned")
            .sessions
            .values()
            .filter(|session| session.user_key.as_ref() == key && session.valid())
            .map(|session| session.deadline)
            .min()
    }

    pub(crate) fn next_login_deadline(&self) -> Option<Instant> {
        self.state
            .lock()
            .expect("credential state poisoned")
            .sessions
            .values()
            .filter(|session| session.valid())
            .map(|session| session.deadline)
            .min()
    }

    pub(crate) fn enterprise_users(&self) -> Vec<UserKey> {
        self.state
            .lock()
            .expect("credential state poisoned")
            .users
            .keys()
            .cloned()
            .collect()
    }

    pub(crate) fn end_personal_login(&self) {
        {
            let mut state = self.state.lock().expect("credential state poisoned");
            state.personal.cancel();
            state.sessions.retain(|_, session| {
                if session.user_key.is_none() {
                    session.cancelled.cancel();
                    false
                } else {
                    true
                }
            });
            state.changes.send_replace(());
        }
        self.persist_snapshot();
    }

    pub(crate) fn personal_transport(&self) -> CancellationToken {
        let mut state = self.state.lock().expect("credential state poisoned");
        if state.personal.is_cancelled() {
            state.personal = CancellationToken::new();
        }
        state.personal.clone()
    }

    pub(crate) fn new() -> Self {
        Self::with_persistence(None)
    }

    pub(super) fn with_session_store(runtime_home: &std::path::Path) -> Self {
        Self::with_persistence(Some(super::session_store::SessionStore::new(runtime_home)))
    }

    fn with_persistence(persistence: Option<super::session_store::SessionStore>) -> Self {
        Self {
            state: Mutex::new(CredentialState {
                changes: tokio::sync::watch::channel(()).0,
                personal: CancellationToken::new(),
                password_hash: None,
                sessions: HashMap::new(),
                users: HashMap::new(),
                organization_selections: HashMap::new(),
                network_initializations: HashMap::new(),
                attempts: 5.0,
                refilled: Instant::now(),
            }),
            hashing: Arc::new(Semaphore::new(2)),
            persistence,
        }
    }

    pub(super) fn restore_persisted(&self, policy: &super::session_store::RestorePolicy) -> usize {
        let Some(store) = self.persistence.as_ref() else {
            return 0;
        };
        let mut state = self.state.lock().expect("credential state poisoned");
        store.load_into(&mut state, policy)
    }

    pub(crate) fn persist_snapshot(&self) {
        let Some(store) = self.persistence.as_ref() else {
            return;
        };
        let (generation, document) = {
            let state = self.state.lock().expect("credential state poisoned");
            (store.next_generation(), store.snapshot(&state))
        };
        store.write_snapshot(generation, &document);
    }

    pub(crate) fn replace_password(&self, password_hash: Option<String>) {
        let revoked = {
            let mut state = self.state.lock().expect("credential state poisoned");
            if state.password_hash != password_hash {
                let before = state.sessions.len();
                state.sessions.retain(|_, session| {
                    if session.user_key.is_none() {
                        session.cancelled.cancel();
                        false
                    } else {
                        true
                    }
                });
                state.password_hash = password_hash;
                state.sessions.len() != before
            } else {
                false
            }
        };
        if revoked {
            self.persist_snapshot();
        }
    }

    pub(crate) async fn hash_password(&self, password: SecretValue) -> Result<String, AccessError> {
        validate_password(password.expose())?;
        let slot = self
            .hashing
            .clone()
            .try_acquire_owned()
            .map_err(|_| AccessError::Busy)?;
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            let mut bytes = [0_u8; 16];
            getrandom::fill(&mut bytes).map_err(|_| AccessError::Unavailable)?;
            let salt = SaltString::encode_b64(&bytes).map_err(|_| AccessError::Unavailable)?;
            password_hasher()
                .hash_password(password.expose().as_bytes(), &salt)
                .map(|hash| hash.to_string())
                .map_err(|_| AccessError::Unavailable)
        })
        .await
        .map_err(|_| AccessError::Unavailable)?
    }

    pub(crate) async fn login(
        &self,
        password: SecretValue,
        compatibility: ClientCompatibility,
    ) -> Result<(SecretValue, LoginSession), AccessError> {
        let expected = {
            let mut state = self.state.lock().expect("credential state poisoned");
            let now = Instant::now();
            state.attempts =
                (state.attempts + now.duration_since(state.refilled).as_secs_f64() * 0.5).min(5.0);
            state.refilled = now;
            if state.attempts < 1.0 {
                return Err(AccessError::Busy);
            }
            state.attempts -= 1.0;
            state
                .password_hash
                .clone()
                .ok_or(AccessError::Unauthorized)?
        };
        validate_password(password.expose()).map_err(|_| AccessError::Unauthorized)?;
        let slot = self
            .hashing
            .clone()
            .try_acquire_owned()
            .map_err(|_| AccessError::Busy)?;
        let verify_hash = expected.clone();
        let valid = tokio::task::spawn_blocking(move || {
            let _slot = slot;
            PasswordHash::new(&verify_hash).is_ok_and(|hash| {
                password_hasher()
                    .verify_password(password.expose().as_bytes(), &hash)
                    .is_ok()
            })
        })
        .await
        .map_err(|_| AccessError::Unavailable)?;
        let issued = {
            let mut state = self.state.lock().expect("credential state poisoned");
            // 散列完成后再次核对，禁止旧密码计算结果跨过改密提交边界。
            if !valid || state.password_hash.as_ref() != Some(&expected) {
                return Err(AccessError::Unauthorized);
            }
            issue(&mut state, compatibility, None)?
        };
        self.persist_snapshot();
        Ok(issued)
    }

    pub(crate) fn issue(
        &self,
        permit: &AccessPermit,
        compatibility: ClientCompatibility,
    ) -> Result<(SecretValue, LoginSession), AccessError> {
        let issued = {
            let mut state = self.state.lock().expect("credential state poisoned");
            permit.check()?;
            issue(&mut state, compatibility, permit.user_key().cloned())?
        };
        self.persist_snapshot();
        Ok(issued)
    }

    /// 快捷登录交换为当前页面版本的独立会话，不改原 token 的不可变声明。
    pub(crate) fn exchange(
        &self,
        token: &str,
        compatibility: ClientCompatibility,
    ) -> Result<(SecretValue, LoginSession), AccessError> {
        let issued = {
            let mut state = self.state.lock().expect("credential state poisoned");
            if token.len() != 43
                || !state
                    .sessions
                    .get(&digest(token))
                    .is_some_and(LoginSession::valid)
            {
                return Err(AccessError::Unauthorized);
            }
            let key = state
                .sessions
                .get(&digest(token))
                .and_then(|session| session.user_key.clone());
            issue(&mut state, compatibility, key)?
        };
        self.persist_snapshot();
        Ok(issued)
    }

    pub(crate) fn authenticate(&self, token: &str) -> Option<LoginSession> {
        if token.len() != 43 {
            return None;
        }
        let state = self.state.lock().expect("credential state poisoned");
        state
            .sessions
            .get(&digest(token))
            .filter(|session| session.valid())
            .cloned()
    }
}

pub(super) fn issue(
    state: &mut CredentialState,
    compatibility: ClientCompatibility,
    user_key: Option<UserKey>,
) -> Result<(SecretValue, LoginSession), AccessError> {
    issue_with_options(state, compatibility, user_key, None, true)
}

pub(super) fn issue_ephemeral(
    state: &mut CredentialState,
    compatibility: ClientCompatibility,
    user_key: Option<UserKey>,
) -> Result<(SecretValue, LoginSession), AccessError> {
    issue_with_options(state, compatibility, user_key, None, false)
}

fn issue_with_options(
    state: &mut CredentialState,
    compatibility: ClientCompatibility,
    user_key: Option<UserKey>,
    center_expiration: Option<u64>,
    persistable: bool,
) -> Result<(SecretValue, LoginSession), AccessError> {
    let expires_at_ms = match center_expiration {
        Some(expires) => Some(expires),
        None => user_key
            .as_ref()
            .map(|key| {
                state
                    .users
                    .get(key)
                    .map(|user| user.login.expires_at_ms)
                    .ok_or(AccessError::Unauthorized)
            })
            .transpose()?,
    };
    issue_with_expiration_and_persistence(state, compatibility, user_key, expires_at_ms, persistable)
}

pub(super) fn current_time_ms() -> Result<u64, super::enterprise::CenterError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
        .ok_or(super::enterprise::CenterError::Unavailable)
}

pub(super) fn issue_with_expiration(
    state: &mut CredentialState,
    compatibility: ClientCompatibility,
    user_key: Option<UserKey>,
    center_expiration: Option<u64>,
) -> Result<(SecretValue, LoginSession), AccessError> {
    issue_with_expiration_and_persistence(state, compatibility, user_key, center_expiration, true)
}

fn issue_with_expiration_and_persistence(
    state: &mut CredentialState,
    compatibility: ClientCompatibility,
    user_key: Option<UserKey>,
    center_expiration: Option<u64>,
    persistable: bool,
) -> Result<(SecretValue, LoginSession), AccessError> {
    if !compatibility.is_valid() {
        return Err(AccessError::Invalid("软件版本声明无效。"));
    }
    state.sessions.retain(|_, session| session.valid());
    if state.sessions.len() >= MAX_SESSIONS {
        return Err(AccessError::Busy);
    }
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| AccessError::Unavailable)?;
    let token = URL_SAFE_NO_PAD.encode(bytes);
    let now_ms = current_time_ms()?;
    let host_expiration = now_ms + LOGIN_LIFETIME.as_millis() as u64;
    let expires_at_ms =
        center_expiration.map_or(host_expiration, |center| center.min(host_expiration));
    if expires_at_ms <= now_ms {
        return Err(AccessError::Unauthorized);
    }
    let session = LoginSession {
        id: digest(&token),
        user_key,
        compatibility,
        expires_at_ms,
        deadline: Instant::now() + Duration::from_millis(expires_at_ms - now_ms),
        cancelled: CancellationToken::new(),
        changes: state.changes.clone(),
        persistable,
    };
    state.sessions.insert(digest(&token), session.clone());
    state.changes.send_replace(());
    Ok((SecretValue::new(token), session))
}

pub(crate) fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

fn password_hasher() -> Argon2<'static> {
    Argon2::new(
        Algorithm::Argon2id,
        Version::V0x13,
        Params::new(19 * 1024, 2, 1, Some(32)).expect("fixed parameters"),
    )
}

fn validate_password(password: &str) -> Result<(), AccessError> {
    if password.trim().is_empty() || password.len() > 1024 {
        return Err(AccessError::Invalid(
            "密码需为 1—1024 字节，且不能全部为空白。",
        ));
    }
    Ok(())
}

pub(super) fn validate_hash(hash: &str) -> Result<(), AccessError> {
    let hash = PasswordHash::new(hash).map_err(|_| AccessError::Invalid("密码配置无效。"))?;
    if hash.algorithm.as_str() != "argon2id"
        || hash.version != Some(19)
        || hash.params.get_decimal("m") != Some(19 * 1024)
        || hash.params.get_decimal("t") != Some(2)
        || hash.params.get_decimal("p") != Some(1)
        || hash.hash.as_ref().map(|value| value.len()) != Some(32)
        || hash.salt.is_none()
    {
        return Err(AccessError::Invalid("密码配置无效。"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn password_change_revokes_sessions_and_does_not_accept_old_password() {
        let credentials = Credentials::new();
        let first = credentials
            .hash_password(SecretValue::new("first password".into()))
            .await
            .unwrap();
        validate_hash(&first).unwrap();
        credentials.replace_password(Some(first));
        let (token, session) = credentials
            .login(
                SecretValue::new("first password".into()),
                ClientCompatibility::current(),
            )
            .await
            .unwrap();
        assert!(credentials.authenticate(token.expose()).is_some());
        let second = credentials
            .hash_password(SecretValue::new("second password".into()))
            .await
            .unwrap();
        credentials.replace_password(Some(second));
        assert!(!session.valid());
        assert!(credentials.authenticate(token.expose()).is_none());
        assert!(
            credentials
                .login(
                    SecretValue::new("first password".into()),
                    ClientCompatibility::current()
                )
                .await
                .is_err()
        );
        assert!(
            credentials
                .login(
                    SecretValue::new("second password".into()),
                    ClientCompatibility::current()
                )
                .await
                .is_ok()
        );
    }

    #[test]
    fn native_and_ordinary_login_lifetimes_are_separate_and_bounded() {
        let credentials = Credentials::new();
        let native = AccessPermit::new(true, None, CancellationToken::new());
        let (token, session) = credentials
            .issue(&native, ClientCompatibility::current())
            .unwrap();
        let ordinary = AccessPermit::new(false, Some(session), CancellationToken::new());
        let (browser_token, _) = credentials
            .issue(&ordinary, ClientCompatibility::current())
            .unwrap();
        ordinary.logout();
        assert!(credentials.authenticate(token.expose()).is_none());
        assert!(credentials.authenticate(browser_token.expose()).is_some());
        assert!(native.check().is_ok());
        for _ in 1..MAX_SESSIONS {
            credentials
                .issue(&native, ClientCompatibility::current())
                .unwrap();
        }
        assert!(matches!(
            credentials.issue(&native, ClientCompatibility::current()),
            Err(AccessError::Busy)
        ));
    }

    #[tokio::test]
    async fn login_attempts_and_expired_sessions_are_bounded() {
        let credentials = Credentials::new();
        for _ in 0..5 {
            assert!(matches!(
                credentials
                    .login(
                        SecretValue::new("test".into()),
                        ClientCompatibility::current()
                    )
                    .await,
                Err(AccessError::Unauthorized)
            ));
        }
        assert!(matches!(
            credentials
                .login(
                    SecretValue::new("test".into()),
                    ClientCompatibility::current()
                )
                .await,
            Err(AccessError::Busy)
        ));
        let native = AccessPermit::new(true, None, CancellationToken::new());
        let (token, _) = credentials
            .issue(&native, ClientCompatibility::current())
            .unwrap();
        credentials
            .state
            .lock()
            .unwrap()
            .sessions
            .get_mut(&digest(token.expose()))
            .unwrap()
            .deadline = Instant::now();
        assert!(credentials.authenticate(token.expose()).is_none());
        assert!(validate_password("   ").is_err());
        assert!(validate_password(&"x".repeat(1025)).is_err());
    }
}
