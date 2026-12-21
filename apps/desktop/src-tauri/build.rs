fn main() {
    // 公钥在构建时嵌入，WebView 和运行时环境不能替换更新信任根。
    println!("cargo:rerun-if-env-changed=EZ_DESKTOP_UPDATE_PUBLIC_KEY_FILE");
    println!("cargo:rerun-if-env-changed=EZ_ASSISTANT_BRAND");
    println!("cargo:rerun-if-env-changed=EZ_ASSISTANT_BRAND_CONFIG");
    println!("cargo:rerun-if-env-changed=EZ_ASSISTANT_BRAND_TITLE");
    println!("cargo:rerun-if-env-changed=EZ_ASSISTANT_BRAND_TRAY_ICON");
    println!("cargo:rerun-if-env-changed=EZ_ASSISTANT_BRAND_TRAY_TEMPLATE");
    println!("cargo:rerun-if-env-changed=TAURI_CONFIG");
    let key_path = std::env::var_os("EZ_DESKTOP_UPDATE_PUBLIC_KEY_FILE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            "../../../packages/assistant-protocol/resources/desktop-update.pub".into()
        });
    println!("cargo:rerun-if-changed={}", key_path.display());
    let key = match std::fs::read_to_string(&key_path) {
        Ok(key) => {
            assert!(key.len() <= 8192, "update public key is too large");
            key
        }
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                && std::env::var_os("EZ_DESKTOP_UPDATE_PUBLIC_KEY_FILE").is_none() =>
        {
            String::new()
        }
        Err(error) => panic!("cannot read update public key: {error}"),
    };
    let out_dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(out_dir.join("desktop-update.pub"), key).expect("embed update public key");

    // 托盘图标按品牌构建期嵌入 OUT_DIR，避免覆写仓库内置图标或跨品牌构建残留旧字节。
    let tray_icon_override = std::env::var_os("EZ_ASSISTANT_BRAND_TRAY_ICON")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from);
    let tray_icon_path =
        tray_icon_override.unwrap_or_else(|| std::path::PathBuf::from("icons/macos/tray-icon.png"));
    println!("cargo:rerun-if-changed={}", tray_icon_path.display());
    let tray_icon_bytes = std::fs::read(&tray_icon_path).unwrap_or_else(|error| {
        panic!(
            "cannot read tray icon {}: {error}",
            tray_icon_path.display()
        )
    });
    assert!(!tray_icon_bytes.is_empty(), "tray icon must not be empty");
    std::fs::write(out_dir.join("tray-icon.png"), tray_icon_bytes).expect("embed tray icon");

    let tray_template = match std::env::var("EZ_ASSISTANT_BRAND_TRAY_TEMPLATE")
        .ok()
        .as_deref()
    {
        Some("false") => "false",
        Some("true") | Some("") | None => "true",
        Some(other) => panic!("invalid EZ_ASSISTANT_BRAND_TRAY_TEMPLATE: {other}"),
    };
    println!("cargo:rustc-env=EZ_ASSISTANT_BRAND_TRAY_TEMPLATE={tray_template}");

    if std::env::var("CARGO_CFG_TARGET_OS").ok().as_deref() == Some("macos") {
        // The development binary embeds this icon through `generate_context!`.
        // Track it explicitly so icon updates cannot reuse a stale debug binary.
        println!("cargo:rerun-if-changed=icons/macos/icon.icns");
        let brand_macos_icon = std::path::Path::new("binaries/brand/icons/macos/icon.icns");
        if brand_macos_icon.is_file() {
            println!("cargo:rerun-if-changed={}", brand_macos_icon.display());
        }
    }

    if std::env::var("CARGO_CFG_TARGET_OS").ok().as_deref() == Some("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").ok().as_deref() == Some("msvc")
    {
        // Tauri 的资源仅链接到 bin；库测试也直接导入 TaskDialogIndirect，必须激活
        // Common Controls v6。统一交由链接器给 exe/DLL 嵌入对应 manifest，避免重复资源。
        tauri_build::try_build(
            tauri_build::Attributes::new()
                .windows_attributes(tauri_build::WindowsAttributes::new_without_app_manifest()),
        )
        .expect("build Tauri resources");
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    } else {
        tauri_build::build();
    }
}
