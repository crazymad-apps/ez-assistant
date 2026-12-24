//! 中心插件目录与精确包下载；网络错误不变成静默版本替换。

use std::time::Duration;

use assistant_protocol::{
    PluginArchiveFormat, PluginMarketEntry, PluginMarketSnapshot, PluginPackageOrigin,
    PluginPackageSelection, SecretValue,
};
use reqwest::{Response, StatusCode};
use serde::Deserialize;

use super::CenterClient;

const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

#[derive(Debug, thiserror::Error)]
pub(crate) enum PluginCenterError {
    #[error("center plugin catalog is unavailable")]
    Unavailable,
    #[error("center plugin package changed")]
    Changed,
    #[error("center plugin package is not listed")]
    NotListed,
    #[error("center plugin was not found")]
    NotFound,
    #[error("center plugin does not support current platform")]
    PlatformUnsupported,
    #[error("center plugin requires a newer host version")]
    HostVersionUnsupported,
    #[error("center plugin does not provide required capabilities")]
    CapabilityMissing,
    #[error("center plugin selection is invalid")]
    Invalid,
}

impl PluginCenterError {
    pub(crate) fn user_message(&self) -> String {
        match self {
            Self::PlatformUnsupported => {
                format!("当前平台（{}）暂不支持该插件。", current_platform_label())
            }
            Self::HostVersionUnsupported => format!(
                "当前客户端版本（{}）低于该插件要求的最低版本，请先升级客户端。",
                env!("CARGO_PKG_VERSION")
            ),
            Self::CapabilityMissing => "企业中心没有包含所需能力的插件版本。".to_owned(),
            Self::NotListed => "该插件已下架或尚未上架。".to_owned(),
            Self::NotFound => "企业中心未找到该插件。".to_owned(),
            Self::Changed => "插件版本已变化，请刷新后重试。".to_owned(),
            Self::Invalid => "企业中心返回的插件信息无效。".to_owned(),
            Self::Unavailable => "企业中心插件服务暂时不可用，请稍后重试。".to_owned(),
        }
    }
}

#[derive(Deserialize)]
struct CenterErrorEnvelope {
    error: Option<CenterErrorBody>,
}

#[derive(Deserialize)]
struct CenterErrorBody {
    code: Option<String>,
}

#[derive(Deserialize)]
struct Resolution {
    package: ResolvedPackage,
}

#[derive(Deserialize)]
struct ResolvedPackage {
    name: String,
    version: String,
    archive_format: PluginArchiveFormat,
    sha256: String,
    size_bytes: u64,
}

impl CenterClient {
    pub(crate) async fn list_plugins(
        &self,
        token: &SecretValue,
    ) -> Result<PluginMarketSnapshot, PluginCenterError> {
        let url = self.plugin_url(&[])?;
        let response = self
            .client
            .get(url)
            .bearer_auth(token.expose())
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|_| PluginCenterError::Unavailable)?;
        if !response.status().is_success() {
            return Err(PluginCenterError::Unavailable);
        }
        if response
            .content_length()
            .is_some_and(|size| size > 16 * 1024 * 1024)
        {
            return Err(PluginCenterError::Invalid);
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|_| PluginCenterError::Unavailable)?;
        if bytes.len() > 16 * 1024 * 1024 {
            return Err(PluginCenterError::Invalid);
        }
        let plugins: Vec<PluginMarketEntry> =
            serde_json::from_slice(&bytes).map_err(|_| PluginCenterError::Invalid)?;
        Ok(PluginMarketSnapshot { plugins })
    }

    /// 按内容摘要拉取企业中心受保护的插件图标（限制 256 KiB，仅接受安全图片 MIME）。
    pub(crate) async fn fetch_plugin_icon(
        &self,
        token: &SecretValue,
        name: &str,
        sha: Option<&str>,
    ) -> Result<(Vec<u8>, &'static str), PluginCenterError> {
        let mut url = self.plugin_url(&[name, "icon"])?;
        if let Some(sha) = sha {
            url.query_pairs_mut().append_pair("sha", sha);
        }
        let response = self
            .client
            .get(url)
            .bearer_auth(token.expose())
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|_| PluginCenterError::Unavailable)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(PluginCenterError::NotFound);
        }
        if !response.status().is_success() {
            return Err(PluginCenterError::Unavailable);
        }
        let mime = match response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("image/png") => "image/png",
            Some("image/webp") => "image/webp",
            Some("image/svg+xml") => "image/svg+xml",
            _ => return Err(PluginCenterError::Invalid),
        };
        if response
            .content_length()
            .is_some_and(|size| size == 0 || size > 256 * 1024)
        {
            return Err(PluginCenterError::Invalid);
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|_| PluginCenterError::Unavailable)?;
        if bytes.is_empty() || bytes.len() > 256 * 1024 {
            return Err(PluginCenterError::Invalid);
        }
        Ok((bytes.to_vec(), mime))
    }
    fn plugin_url(&self, segments: &[&str]) -> Result<reqwest::Url, PluginCenterError> {
        let mut url = reqwest::Url::parse(&self.url).map_err(|_| PluginCenterError::Unavailable)?;
        {
            let mut path = url
                .path_segments_mut()
                .map_err(|_| PluginCenterError::Unavailable)?;
            path.pop_if_empty();
            path.extend(["api", "runtime", "plugins"]);
            path.extend(segments.iter().copied());
        }
        Ok(url)
    }

    pub(crate) async fn resolve_plugin(
        &self,
        token: &SecretValue,
        key: &crate::access::enterprise::UserKey,
        name: &str,
        expected: Option<String>,
    ) -> Result<PluginPackageSelection, PluginCenterError> {
        self.resolve_plugin_with_requirements(token, key, name, expected, &[], &[])
            .await
    }

    pub(crate) async fn resolve_plugin_with_requirements(
        &self,
        token: &SecretValue,
        key: &crate::access::enterprise::UserKey,
        name: &str,
        expected: Option<String>,
        required_skills: &[String],
        required_mcp: &[String],
    ) -> Result<PluginPackageSelection, PluginCenterError> {
        let url = self.plugin_url(&[name, "resolve"])?;
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86_64" => "x64",
            _ => return Err(PluginCenterError::Invalid),
        };
        let response = self.client.post(url).bearer_auth(token.expose()).timeout(Duration::from_secs(15))
            .json(&serde_json::json!({"os": std::env::consts::OS, "arch": arch, "host_version": env!("CARGO_PKG_VERSION"), "required_skills": required_skills, "required_mcp": required_mcp}))
            .send().await.map_err(|_| PluginCenterError::Unavailable)?;
        if !response.status().is_success() {
            return Err(classify_center_error(response).await);
        }
        if response
            .content_length()
            .is_some_and(|size| size > 16 * 1024 * 1024)
        {
            return Err(PluginCenterError::Invalid);
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|_| PluginCenterError::Unavailable)?;
        if bytes.len() > 16 * 1024 * 1024 {
            return Err(PluginCenterError::Invalid);
        }
        let result: Resolution =
            serde_json::from_slice(&bytes).map_err(|_| PluginCenterError::Invalid)?;
        if result.package.name != name
            || result.package.size_bytes == 0
            || result.package.size_bytes > 2 * 1024 * 1024 * 1024
        {
            return Err(PluginCenterError::Invalid);
        }
        Ok(PluginPackageSelection {
            name: result.package.name,
            version: result.package.version,
            sha256: result.package.sha256,
            size_bytes: result.package.size_bytes,
            format: result.package.archive_format,
            origin: PluginPackageOrigin::Center {
                center_id: key.center_id.clone(),
                organization_id: Some(key.organization_id.clone()),
            },
            expected_active_sha256: expected,
        })
    }

    pub(crate) async fn download_plugin(
        &self,
        token: &SecretValue,
        choice: &PluginPackageSelection,
    ) -> Result<Response, PluginCenterError> {
        let url = self.plugin_url(&[&choice.name, "versions", &choice.version, "package"])?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(3))
            .build()
            .map_err(|_| PluginCenterError::Unavailable)?;
        let response = client
            .get(url)
            .bearer_auth(token.expose())
            .header(reqwest::header::IF_MATCH, format!("\"{}\"", choice.sha256))
            .timeout(Duration::from_secs(30 * 60))
            .send()
            .await
            .map_err(|_| PluginCenterError::Unavailable)?;
        match response.status() {
            StatusCode::PRECONDITION_FAILED => return Err(PluginCenterError::Changed),
            StatusCode::GONE => return Err(PluginCenterError::NotListed),
            status if !status.is_success() => return Err(PluginCenterError::Unavailable),
            _ => {}
        }
        if response.content_length() != Some(choice.size_bytes)
            || response
                .headers()
                .get("x-plugin-sha256")
                .and_then(|value| value.to_str().ok())
                != Some(&choice.sha256)
            || response
                .headers()
                .get(reqwest::header::ETAG)
                .and_then(|value| value.to_str().ok())
                != Some(format!("\"{}\"", choice.sha256).as_str())
        {
            return Err(PluginCenterError::Changed);
        }
        Ok(response)
    }
}

fn current_platform_label() -> String {
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    format!("{}/{}", std::env::consts::OS, arch)
}

async fn classify_center_error(response: Response) -> PluginCenterError {
    let status = response.status();
    let code = if response
        .content_length()
        .is_none_or(|size| size <= MAX_ERROR_BODY_BYTES as u64)
    {
        response
            .bytes()
            .await
            .ok()
            .filter(|bytes| bytes.len() <= MAX_ERROR_BODY_BYTES)
            .and_then(|bytes| serde_json::from_slice::<CenterErrorEnvelope>(&bytes).ok())
            .and_then(|envelope| envelope.error)
            .and_then(|error| error.code)
    } else {
        None
    };
    match (status, code.as_deref()) {
        (_, Some("PLATFORM_UNSUPPORTED")) => PluginCenterError::PlatformUnsupported,
        (_, Some("HOST_VERSION_UNSUPPORTED")) => PluginCenterError::HostVersionUnsupported,
        (_, Some("CAPABILITY_MISSING")) => PluginCenterError::CapabilityMissing,
        (StatusCode::GONE, _) | (_, Some("PLUGIN_DEPRECATED" | "PLUGIN_UNPUBLISHED")) => {
            PluginCenterError::NotListed
        }
        (StatusCode::NOT_FOUND, _) | (_, Some("PLUGIN_NOT_FOUND")) => PluginCenterError::NotFound,
        _ => PluginCenterError::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode, header},
        response::IntoResponse,
        routing::{get, post},
    };

    #[tokio::test]
    async fn market_resolve_and_conditional_download_use_exact_center_package() {
        let sha = "a".repeat(64);
        let market_sha = sha.clone();
        let resolve_sha = sha.clone();
        let download_sha = sha.clone();
        let router = Router::new()
            .route(
                "/api/runtime/plugins",
                get(move || {
                    let market_sha = market_sha.clone();
                    async move { Json(serde_json::json!([{
                        "name":"document-tools", "display_name":"Document Tools", "description":"",
                        "versions":[{"version":"1.0.0", "sha256":market_sha,
                            "platforms":[{"os":"macos","arch":"arm64"},{"os":"linux","arch":"x64"}],
                            "min_host_version":"0.34.0",
                            "size_bytes":7, "archive_format":"tar_gzip", "skills":["document-review"], "mcp":[]}]
                    }])) }
                }),
            )
            .route(
                "/api/runtime/plugins/document-tools/resolve",
                post(move |Json(request): Json<serde_json::Value>| {
                    let resolve_sha = resolve_sha.clone();
                    async move {
                    assert_eq!(request["os"], std::env::consts::OS);
                    assert_eq!(request["host_version"], env!("CARGO_PKG_VERSION"));
                    assert_eq!(request["required_skills"], serde_json::json!(["document-review"]));
                    assert_eq!(request["required_mcp"], serde_json::json!(["review-server"]));
                    Json(serde_json::json!({"package":{
                        "name":"document-tools", "version":"1.0.0", "sha256":resolve_sha,
                        "size_bytes":7, "archive_format":"tar_gzip"
                    }}))
                    }
                }),
            )
            .route(
                "/api/runtime/plugins/document-tools/versions/1.0.0/package",
                get(move |headers: HeaderMap| {
                    let download_sha = download_sha.clone();
                    async move {
                    if headers.get(header::IF_MATCH).and_then(|value| value.to_str().ok())
                        != Some(format!("\"{download_sha}\"").as_str())
                    {
                        return StatusCode::PRECONDITION_FAILED.into_response();
                    }
                    (
                        [
                            (header::ETAG, format!("\"{download_sha}\"")),
                            (header::CONTENT_LENGTH, "7".into()),
                            (header::HeaderName::from_static("x-plugin-sha256"), download_sha),
                        ],
                        "archive",
                    )
                        .into_response()
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = CenterClient::new(format!("http://{address}")).unwrap();
        let token = SecretValue::new("test-token".into());
        let market = client.list_plugins(&token).await.unwrap();
        assert_eq!(market.plugins[0].name, "document-tools");
        let platforms = market.plugins[0].versions[0].platforms.as_ref().unwrap();
        assert_eq!(platforms.len(), 2);
        assert_eq!(platforms[1].os, "linux");
        assert_eq!(
            market.plugins[0].versions[0].min_host_version.as_deref(),
            Some("0.34.0")
        );
        let selection = client
            .resolve_plugin_with_requirements(
                &token,
                &crate::access::enterprise::UserKey {
                    center_id: "center-test".into(),
                    organization_id: "org-test".into(),
                    user_id: 1,
                },
                "document-tools",
                None,
                &["document-review".into()],
                &["review-server".into()],
            )
            .await
            .unwrap();
        assert_eq!(selection.sha256, sha);
        assert_eq!(
            selection.origin,
            PluginPackageOrigin::Center {
                center_id: "center-test".into(),
                organization_id: Some("org-test".into()),
            }
        );
        let response = client.download_plugin(&token, &selection).await.unwrap();
        assert_eq!(response.bytes().await.unwrap().as_ref(), b"archive");
        let mut stale = selection;
        stale.sha256 = "b".repeat(64);
        assert!(matches!(
            client.download_plugin(&token, &stale).await,
            Err(PluginCenterError::Changed)
        ));
        task.abort();
    }

    #[tokio::test]
    async fn resolve_plugin_classifies_center_rejection_codes() {
        let router = Router::new()
            .route(
                "/api/runtime/plugins/no-linux/resolve",
                post(|| async {
                    (
                        StatusCode::CONFLICT,
                        Json(serde_json::json!({"error":{"code":"PLATFORM_UNSUPPORTED","message":"没有支持目标平台的版本。"}})),
                    )
                }),
            )
            .route(
                "/api/runtime/plugins/too-new/resolve",
                post(|| async {
                    (
                        StatusCode::CONFLICT,
                        Json(serde_json::json!({"error":{"code":"HOST_VERSION_UNSUPPORTED","message":"没有兼容目标 Host 版本的插件包。"}})),
                    )
                }),
            )
            .route(
                "/api/runtime/plugins/missing-cap/resolve",
                post(|| async {
                    (
                        StatusCode::CONFLICT,
                        Json(serde_json::json!({"error":{"code":"CAPABILITY_MISSING","message":"没有包含所需能力的插件包。"}})),
                    )
                }),
            )
            .route(
                "/api/runtime/plugins/gone/resolve",
                post(|| async {
                    (
                        StatusCode::GONE,
                        Json(serde_json::json!({"error":{"code":"PLUGIN_DEPRECATED","message":"插件已下架。"}})),
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = CenterClient::new(format!("http://{address}")).unwrap();
        let token = SecretValue::new("test-token".into());
        let user = crate::access::enterprise::UserKey {
            center_id: "center-test".into(),
            organization_id: "org-test".into(),
            user_id: 1,
        };
        let platform_err = client
            .resolve_plugin(&token, &user, "no-linux", None)
            .await
            .unwrap_err();
        assert!(matches!(
            platform_err,
            PluginCenterError::PlatformUnsupported
        ));
        assert!(platform_err.user_message().contains("暂不支持该插件"));
        let version_err = client
            .resolve_plugin(&token, &user, "too-new", None)
            .await
            .unwrap_err();
        assert!(matches!(
            version_err,
            PluginCenterError::HostVersionUnsupported
        ));
        assert!(
            version_err
                .user_message()
                .contains("低于该插件要求的最低版本")
        );
        let cap_err = client
            .resolve_plugin(&token, &user, "missing-cap", None)
            .await
            .unwrap_err();
        assert!(matches!(cap_err, PluginCenterError::CapabilityMissing));
        let gone_err = client
            .resolve_plugin(&token, &user, "gone", None)
            .await
            .unwrap_err();
        assert!(matches!(gone_err, PluginCenterError::NotListed));
        task.abort();
    }
}
