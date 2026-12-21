//! 网页截图、URL 校验与页面退出的桌面平台边界。macOS 使用 WKWebView 公共接口。
//! objc2/block2 复用 Wry 的固定版本；只在本模块的 FFI 函数允许 unsafe。

/// tauri-runtime-wry 2.11.4 的 WithWebview 将三个 +1 引用 into_raw 后交给回调，
/// PlatformWebview 没有 Drop。集中接管这些引用，避免每次截图/URL 读取泄漏整个网页。
/// 上游修复：https://github.com/tauri-apps/tauri/pull/15224
/// Cargo 精确锁定该版本；升级到上游借用指针实现时必须同时移除此接管逻辑。
#[cfg(target_os = "macos")]
struct NativeView {
    view: objc2::rc::Retained<objc2_web_kit::WKWebView>,
    _controller: objc2::rc::Retained<objc2_web_kit::WKUserContentController>,
    _window: objc2::rc::Retained<objc2_app_kit::NSWindow>,
}

#[cfg(target_os = "macos")]
impl NativeView {
    #[allow(unsafe_code)]
    fn take(platform: tauri::webview::PlatformWebview) -> Option<Self> {
        use objc2::{MainThreadMarker, rc::Retained};
        MainThreadMarker::new()?;
        // SAFETY: 精确核查 tauri-runtime-wry 2.11.4 WithWebview 分支：三个字段各由
        // Retained::into_raw 产生且框架不会 release。此函数消费 PlatformWebview，
        // 每个字段恰好 from_raw 一次，不额外 retain；RAII 在主线程平衡框架转移的 +1。
        unsafe {
            Some(Self {
                view: Retained::from_raw(platform.inner().cast())?,
                _controller: Retained::from_raw(platform.controller().cast())?,
                _window: Retained::from_raw(platform.ns_window().cast())?,
            })
        }
    }
}

/// WKWebView 首次导航尚未提交或失败时 URL 可为 nil。Wry 0.55.1 的 url() 会 unwrap，
/// 因而 URL 轮询与截图校验都走同一空值安全路径；None 表示没有可读取的已提交地址。
#[cfg(target_os = "macos")]
pub(super) async fn current_url(view: &tauri::Webview) -> Result<Option<String>, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    view.with_webview(move |platform| {
        let _ = send.send(read_url(platform));
    })
    .map_err(|_| "browser_not_found".to_string())?;
    receive
        .await
        .map_err(|_| "browser_operation_cancelled".into())
}

#[cfg(not(target_os = "macos"))]
pub(super) async fn current_url(view: &tauri::Webview) -> Result<Option<String>, String> {
    view.url()
        .map(|url| Some(url.to_string()))
        .map_err(|error| error.to_string())
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn read_url(platform: tauri::webview::PlatformWebview) -> Option<String> {
    let native = NativeView::take(platform)?;
    // SAFETY: NativeView 持有主线程对象；nil URL 显式返回 None，不跨线程保留对象。
    unsafe { Some(native.view.URL()?.absoluteString()?.to_string()) }
}

#[cfg(target_os = "macos")]
pub(super) async fn preview(
    view: &tauri::Webview,
    permit: tokio::sync::OwnedSemaphorePermit,
) -> Option<String> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let (send, mut receive) = tokio::sync::mpsc::channel(1);
    view.with_webview(move |platform| start_snapshot(platform, send, permit))
        .ok()?;
    let bytes = tokio::time::timeout(std::time::Duration::from_secs(2), receive.recv())
        .await
        .ok()??;
    Some(format!("data:image/png;base64,{}", STANDARD.encode(bytes)))
}

#[cfg(not(target_os = "macos"))]
pub(super) async fn preview(
    _view: &tauri::Webview,
    _permit: tokio::sync::OwnedSemaphorePermit,
) -> Option<String> {
    None
}

#[derive(Clone, serde::Serialize)]
pub struct CapturedRectImage {
    pub media_type: String,
    pub base64: String,
}

const MAX_RECT_IMAGE_BYTES: usize = 560 * 1024;
const RECT_SNAPSHOT_TIMEOUT_SECS: u64 = 4;

#[cfg(target_os = "macos")]
pub(super) async fn preview_rect(
    view: &tauri::Webview,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    viewport: Option<(f64, f64)>,
    permit: tokio::sync::OwnedSemaphorePermit,
) -> Option<CapturedRectImage> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let (send, mut receive) = tokio::sync::mpsc::channel::<Result<Vec<u8>, String>>(1);
    view.with_webview(move |platform| {
        start_snapshot_rect(platform, x, y, width, height, viewport, send, permit)
    })
    .ok()?;
    let tiff_bytes = match tokio::time::timeout(
        std::time::Duration::from_secs(RECT_SNAPSHOT_TIMEOUT_SECS),
        receive.recv(),
    )
    .await
    {
        Ok(Some(Ok(bytes))) => bytes,
        Ok(Some(Err(reason))) => {
            eprintln!("[moki-screenshot] webview rect snapshot failed: {reason}");
            return None;
        }
        Ok(None) => {
            eprintln!("[moki-screenshot] webview rect snapshot channel closed without image");
            return None;
        }
        Err(_) => {
            eprintln!(
                "[moki-screenshot] webview rect snapshot timed out after {RECT_SNAPSHOT_TIMEOUT_SECS}s"
            );
            return None;
        }
    };
    let (media_type, bytes) = tokio::task::spawn_blocking(move || encode_snapshot_rect_tiff(&tiff_bytes))
        .await
        .ok()??;
    Some(CapturedRectImage {
        media_type: media_type.to_owned(),
        base64: STANDARD.encode(bytes),
    })
}

#[cfg(not(target_os = "macos"))]
pub(super) async fn preview_rect(
    _view: &tauri::Webview,
    _x: f64,
    _y: f64,
    _width: f64,
    _height: f64,
    _viewport: Option<(f64, f64)>,
    _permit: tokio::sync::OwnedSemaphorePermit,
) -> Option<CapturedRectImage> {
    None
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn encode_snapshot_rect_tiff(tiff_bytes: &[u8]) -> Option<(&'static str, Vec<u8>)> {
    use objc2::{AnyThread, rc::autoreleasepool, runtime::AnyObject};
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImageCompressionFactor};
    use objc2_foundation::{NSData, NSDictionary, NSNumber};

    const JPEG_QUALITY_LADDER: [f64; 5] = [0.78, 0.62, 0.46, 0.32, 0.20];

    autoreleasepool(|_| {
        let data = NSData::with_bytes(tiff_bytes);
        // SAFETY: `data` 是本次调用拥有的有效 TIFF 字节；NSBitmapImageRep 在独立 autoreleasepool
        // 中解码并仅传出 owned Vec<u8>，不共享主线程 UI 对象。
        let bitmap = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &data)?;
        for quality in JPEG_QUALITY_LADDER {
            let factor = NSNumber::new_f64(quality);
            let factor_obj: &AnyObject = factor.as_ref();
            let props =
                NSDictionary::from_slices(&[unsafe { NSImageCompressionFactor }], &[factor_obj]);
            let Some(jpeg) = (unsafe {
                bitmap.representationUsingType_properties(NSBitmapImageFileType::JPEG, &props)
            }) else {
                continue;
            };
            if jpeg.len() <= MAX_RECT_IMAGE_BYTES {
                return Some(("image/jpeg", jpeg.to_vec()));
            }
        }
        eprintln!("[moki-screenshot] encoded JPEG still exceeded {MAX_RECT_IMAGE_BYTES} bytes");
        None
    })
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn start_snapshot_rect(
    platform: tauri::webview::PlatformWebview,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    viewport: Option<(f64, f64)>,
    send: tokio::sync::mpsc::Sender<Result<Vec<u8>, String>>,
    permit: tokio::sync::OwnedSemaphorePermit,
) {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSImage;
    use objc2_foundation::{NSError, NSNumber};
    use objc2_web_kit::WKSnapshotConfiguration;

    let Some(main_thread) = MainThreadMarker::new() else {
        let _ = send.try_send(Err("not_main_thread".into()));
        return;
    };
    let Some(native) = NativeView::take(platform) else {
        let _ = send.try_send(Err("native_view_unavailable".into()));
        return;
    };
    let webview = &native.view;
    // SAFETY: NativeView 使对象在本次主线程调用期间有效；截图区域严格裁剪到当前 WKWebView bounds 内，
    // 主线程回调只拷贝原始 TIFF 字节后立刻返回，重度 JPEG 编码交给后台 blocking 线程池，避免卡住 WebKit IPC。
    unsafe {
        let bounds = webview.bounds();
        if !bounds.size.width.is_finite()
            || !bounds.size.height.is_finite()
            || bounds.size.width < 16.
            || bounds.size.height < 16.
        {
            let _ = send.try_send(Err("invalid_webview_bounds".into()));
            return;
        }
        let (zoom, top_inset) = match viewport {
            Some((vw, vh)) if vw.is_finite() && vh.is_finite() && vw >= 1.0 && vh >= 1.0 => {
                let z = bounds.size.width / vw;
                let inset = (bounds.size.height - vh * z).max(0.0);
                (z, inset)
            }
            _ => (1.0, 0.0),
        };
        let mapped_x = x * zoom;
        let mapped_y = top_inset + y * zoom;
        let mapped_w = width * zoom;
        let mapped_h = height * zoom;
        let bx = mapped_x.clamp(0.0, bounds.size.width);
        let by = mapped_y.clamp(0.0, bounds.size.height);
        let bw = mapped_w.clamp(0.0, (bounds.size.width - bx).max(0.0));
        let bh = mapped_h.clamp(0.0, (bounds.size.height - by).max(0.0));
        if !bw.is_finite() || !bh.is_finite() || bw < 16.0 || bh < 16.0 {
            let _ = send.try_send(Err("capture_rect_out_of_bounds".into()));
            return;
        }
        let mut capture_rect = bounds;
        capture_rect.origin.x = bounds.origin.x + bx;
        capture_rect.origin.y = bounds.origin.y + by;
        capture_rect.size.width = bw;
        capture_rect.size.height = bh;

        let configuration = WKSnapshotConfiguration::new(main_thread);
        configuration.setRect(capture_rect);
        // 限制长边 <= 640 逻辑像素（Retina 1280px），清晰度足够多模态识图且体积/耗时大幅下降。
        let target_width = bw * (640.0 / bw.max(bh)).min(1.0);
        configuration.setSnapshotWidth(Some(&NSNumber::new_f64(target_width)));
        configuration.setAfterScreenUpdates(false);
        let completion = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
            let _keep_permit = &permit;
            if send.is_closed() {
                return;
            }
            if let Some(err) = error.as_ref() {
                let _ = send.try_send(Err(err.localizedDescription().to_string()));
                return;
            }
            let Some(image) = image.as_ref() else {
                let _ = send.try_send(Err("snapshot_image_nil".into()));
                return;
            };
            let Some(tiff) = image.TIFFRepresentation() else {
                let _ = send.try_send(Err("snapshot_tiff_nil".into()));
                return;
            };
            let _ = send.try_send(Ok(tiff.to_vec()));
        });
        webview.takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &completion);
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn start_snapshot(
    platform: tauri::webview::PlatformWebview,
    send: tokio::sync::mpsc::Sender<Vec<u8>>,
    permit: tokio::sync::OwnedSemaphorePermit,
) {
    use block2::RcBlock;
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
    use objc2_foundation::{NSDictionary, NSError, NSNumber};
    use objc2_web_kit::WKSnapshotConfiguration;

    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let Some(native) = NativeView::take(platform) else {
        return;
    };
    let webview = &native.view;
    // SAFETY: NativeView 使对象在本次主线程调用期间有效；不从 IPC 接收指针，也不跨线程使用对象。
    // WebKit 复制 completion block 并提供在回调期间有效的 image/error；只借用非空 image。
    // 空的图片编码 properties 满足绑定的泛型约束。图片转为 owned Vec 后才跨线程发送。
    unsafe {
        let size = webview.bounds().size;
        if !size.width.is_finite()
            || !size.height.is_finite()
            || size.width < 1.
            || size.height < 1.
        {
            return;
        }
        let configuration = WKSnapshotConfiguration::new(main_thread);
        // 限制长边为 1024 个逻辑像素；Retina 最多 2048。最终编码再限制为 2 MiB。
        let width = size.width * (1024. / size.width.max(size.height)).min(1.);
        configuration.setSnapshotWidth(Some(&NSNumber::new_f64(width)));
        configuration.setAfterScreenUpdates(false);
        let completion = RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
            let _keep_permit = &permit;
            if send.is_closed() {
                return;
            }
            let Some(image) = image.as_ref() else {
                return;
            };
            let Some(tiff) = image.TIFFRepresentation() else {
                return;
            };
            let Some(bitmap) = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &tiff)
            else {
                return;
            };
            let Some(png) = bitmap.representationUsingType_properties(
                NSBitmapImageFileType::PNG,
                &NSDictionary::new(),
            ) else {
                return;
            };
            if png.len() <= 2 * 1024 * 1024 {
                let _ = send.try_send(png.to_vec());
            }
        });
        webview.takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &completion);
    }
}

/// 在 UI 线程先终止页面活动，再让 Tauri 移除子视图；hide 不走这条路径。
/// WKWebView 的原生资源释放可能晚于标签关闭，不能把移出视图树当成停播保证。
pub(super) fn close(view: &tauri::Webview) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let teardown = view
        .with_webview(stop_page)
        .map_err(|error| error.to_string());
    // 即使平台预清理调度失败，也必须尝试释放 Tauri 管理的句柄。
    let closed = view.close().map_err(|error| error.to_string());
    #[cfg(target_os = "macos")]
    teardown?;
    closed
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn stop_page(platform: tauri::webview::PlatformWebview) {
    use objc2::sel;
    use objc2_foundation::{NSObjectProtocol, NSString};

    let Some(native) = NativeView::take(platform) else {
        return;
    };
    let view = &native.view;
    // SAFETY: NativeView 持有存活的主线程 WKWebView。
    // 媒体接口是 macOS 12+ 公共 API，旧系统先检测 selector。只对即将销毁的页面调用，
    // 不在普通隐藏/遮挡时暂停。清除导航代理后载入无脚本空文档，不放宽用户导航协议校验。
    // 不访问私有 _close 或终止共享 WebKit 进程。
    unsafe {
        view.stopLoading();
        if view.respondsToSelector(sel!(setAllMediaPlaybackSuspended:completionHandler:)) {
            // 同时覆盖 HTML 音视频、子框架和 AudioContext，并阻止退出过程中被页面再次启动。
            view.setAllMediaPlaybackSuspended_completionHandler(true, None);
        }
        view.setNavigationDelegate(None);
        view.setUIDelegate(None);
        let _ = view.loadHTMLString_baseURL(&NSString::from_str(""), None);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    #[allow(unsafe_code)]
    fn encode_snapshot_rect_tiff_compresses_noisy_photo_within_budget() {
        use objc2::AnyThread;
        use objc2_app_kit::{NSBitmapFormat, NSBitmapImageRep, NSCalibratedRGBColorSpace};

        let width: isize = 1280;
        let height: isize = 960;
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        // 生成高熵伪随机彩色噪点图，模拟最坏情况的照片墙位图（PNG 远超 2 MiB）。
        let mut state: u32 = 0x1234_5678;
        for chunk in pixels.chunks_exact_mut(4) {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            chunk[0] = (state >> 24) as u8;
            chunk[1] = (state >> 16) as u8;
            chunk[2] = (state >> 8) as u8;
            chunk[3] = 255;
        }
        let tiff_bytes = unsafe {
            let mut planes = [pixels.as_mut_ptr()];
            let rep = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                planes.as_mut_ptr(),
                width,
                height,
                8,
                4,
                true,
                false,
                NSCalibratedRGBColorSpace,
                NSBitmapFormat::empty(),
                width * 4,
                32,
            )
            .expect("bitmap rep");
            rep.TIFFRepresentation().expect("tiff").to_vec()
        };

        let (media_type, jpeg) =
            encode_snapshot_rect_tiff(&tiff_bytes).expect("adaptive JPEG should succeed");
        assert_eq!(media_type, "image/jpeg");
        assert!(
            jpeg.len() <= MAX_RECT_IMAGE_BYTES,
            "encoded JPEG {} bytes exceeded {}",
            jpeg.len(),
            MAX_RECT_IMAGE_BYTES
        );
        assert!(jpeg.starts_with(&[0xff, 0xd8, 0xff]), "valid JPEG SOI header");
    }
}
