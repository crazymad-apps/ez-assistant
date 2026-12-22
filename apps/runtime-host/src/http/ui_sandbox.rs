//! 无用户服务的固定静态代理；网络响应 CSP 强制 opaque origin，不能改成同源 Blob/srcdoc。

use axum::{
    body::Body,
    http::{Request, StatusCode},
    response::{IntoResponse, Response},
};

const PROXY_SCRIPT: &str = include_str!("ui_sandbox/proxy.js");
const HTML_PREVIEW_SCRIPT: &str = include_str!("ui_sandbox/html_preview.js");
// 响应提供加载上界；每份插件 HTML 的前置 meta 必须再按声明收紧。
// sandbox 不授予 allow-same-origin，因此即使 URL 同源也不能访问主应用 DOM/Cookie。
const CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline' https:; style-src 'unsafe-inline' https:; img-src data: blob: https:; media-src data: blob: https:; font-src data: https:; connect-src https: wss:; frame-src blob: data: https:; object-src 'none'; base-uri https:; form-action 'none'; frame-ancestors 'self' tauri://localhost http://tauri.localhost https://tauri.localhost";
// 纯预览沙箱（聊天气泡与侧边栏 HTML/3D 场景）：独立 CSP 允许内联脚本、Three.js/CDN 模块与 WebGL Worker，
// 同时严格锁定 opaque origin（无 allow-same-origin）且禁止访问 http:// 本机接口。
const HTML_PREVIEW_CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval' https: blob: data:; style-src 'unsafe-inline' https: data: blob:; img-src data: blob: https:; media-src data: blob: https:; font-src data: https: blob:; connect-src https: wss: data: blob:; worker-src blob: data:; child-src blob: data:; frame-src blob: data: https:; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'self' tauri://localhost http://tauri.localhost https://tauri.localhost";

fn serve_proxy_document(request: Request<Body>, title: &str, script: &str, base_csp: &str) -> Response {
    if request.uri().query().is_some() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let html = format!(
        "<!doctype html><meta charset=utf-8><title>{title}</title><style>html,body,iframe{{margin:0;width:100%;height:100%;border:0;overflow:hidden;display:block}}</style><script>{script}</script>"
    );
    let mut response = Response::new(Body::from(html));
    let headers = response.headers_mut();
    let policy = if cfg!(debug_assertions) {
        format!("{base_csp} http://localhost:1420 http://127.0.0.1:1420")
    } else {
        base_csp.to_owned()
    };
    headers.insert(
        "content-type",
        "text/html; charset=utf-8".parse().expect("static MIME"),
    );
    headers.insert(
        "content-security-policy",
        policy.parse().expect("static CSP"),
    );
    headers.insert("cache-control", "no-store".parse().expect("static policy"));
    headers.insert(
        "referrer-policy",
        "no-referrer".parse().expect("static policy"),
    );
    headers.insert(
        "x-content-type-options",
        "nosniff".parse().expect("static policy"),
    );
    headers.insert(
        "permissions-policy",
        "camera=(), microphone=(), geolocation=(), payment=(), usb=()"
            .parse()
            .expect("static policy"),
    );
    response
}

pub(super) async fn serve(request: Request<Body>) -> Response {
    serve_proxy_document(request, "应用沙箱", PROXY_SCRIPT, CSP)
}

pub(super) async fn serve_html_preview(request: Request<Body>) -> Response {
    serve_proxy_document(request, "HTML 沙箱预览", HTML_PREVIEW_SCRIPT, HTML_PREVIEW_CSP)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn html_preview_proxy_isolates_origin_and_permits_webgl_scripts() {
        let req = Request::builder()
            .uri("/ui/html-preview-proxy")
            .body(Body::empty())
            .expect("request");
        let resp = serve_html_preview(req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let csp = resp
            .headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .expect("csp header");
        assert!(csp.contains("sandbox allow-scripts;"));
        assert!(!csp.contains("allow-same-origin"));
        assert!(csp.contains("script-src 'unsafe-inline' 'unsafe-eval' https: blob: data:"));
        assert!(csp.contains("worker-src blob: data:"));
        assert!(csp.contains("connect-src https: wss: data: blob:"));
        assert!(!HTML_PREVIEW_SCRIPT.to_ascii_lowercase().contains("</script"));
    }

    #[tokio::test]
    async fn html_preview_proxy_rejects_query_strings() {
        let req = Request::builder()
            .uri("/ui/html-preview-proxy?x=1")
            .body(Body::empty())
            .expect("request");
        let resp = serve_html_preview(req).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }
}
