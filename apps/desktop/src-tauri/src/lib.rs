//! EZ Assistant 桌面进程入口。
//!
//! 本 crate 只负责 Tauri/WebView 与桌面平台适配；Session、Run 和 Agent 权威状态属于
//! 独立 Assistant Runtime Host。

mod browser_resource;
mod desktop_lifecycle;
mod desktop_preferences;
mod desktop_update;
mod external_link;
mod native_resource;
mod runtime_bootstrap;
mod runtime_compatibility;
mod runtime_connection;
mod runtime_source;
mod system_notification;
mod workspace_directory;

use tauri::Manager as _;

#[tauri::command]
fn health() -> &'static str {
    "Rust runtime connected"
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut context = tauri::generate_context!();
    // MSI 临时 EXE 只执行同步进程交接；在任何插件、窗口及 Host 初始化之前分流。
    #[cfg(windows)]
    if let Some(code) = runtime_bootstrap::installation::run_if_requested(context.config()) {
        std::process::exit(code);
    }
    #[cfg(target_os = "macos")]
    if let Some(code) = runtime_bootstrap::installation_macos::run_if_requested(context.config()) {
        std::process::exit(code);
    }
    desktop_preferences::appearance::defer_main_window(context.config_mut());
    let development = context.config().identifier == "com.ez-assistant.desktop.dev";
    let native_resources = native_resource::NativeResourceBridge::new();
    let desktop_lifecycle = desktop_lifecycle::DesktopLifecycleCoordinator::new();
    #[cfg(windows)]
    let startup = desktop_update::windows::StartupGuard::acquire(&context.config().identifier)
        .expect("failed to serialize desktop startup");
    let builder = tauri::Builder::default();
    #[cfg(windows)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
        let _ = desktop_lifecycle::show_desktop_window(app.clone());
    }));
    let app = builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags({
                    let flags = tauri_plugin_window_state::StateFlags::all();
                    // Windows 与 Linux 的自绘标题栏由配置决定，旧窗口状态不得恢复原生边框。
                    if cfg!(any(windows, target_os = "linux")) {
                        flags.difference(tauri_plugin_window_state::StateFlags::DECORATIONS)
                    } else {
                        flags
                    }
                })
                .build(),
        )
        .manage(runtime_connection::RuntimeConnection::default())
        .manage(native_resources)
        .manage(browser_resource::BrowserResourceManager::default())
        .manage(desktop_lifecycle)
        .manage(system_notification::SystemNotifications::default())
        .manage(desktop_update::DesktopUpdater::default())
        .setup(move |app| {
            let app_handle = app.handle().clone();
            let runtime_bootstrap =
                runtime_bootstrap::RuntimeBootstrapCoordinator::for_application(development)
                    .with_update_home(desktop_update::DesktopUpdater::startup_home(&app_handle));
            app.manage(runtime_bootstrap);
            desktop_preferences::appearance::create_main_window(&app_handle)?;
            let coordinator = app.state::<desktop_lifecycle::DesktopLifecycleCoordinator>();
            coordinator.install(&app_handle)?;
            app.state::<desktop_update::DesktopUpdater>()
                .initialize(&app_handle);
            Ok(())
        })
        .on_page_load(|view, payload| {
            if view.label() == "main"
                && matches!(payload.event(), tauri::webview::PageLoadEvent::Started)
            {
                view.state::<system_notification::SystemNotifications>()
                    .cancel_all();
                view.state::<browser_resource::BrowserResourceManager>()
                    .close_all();
            }
        })
        .on_window_event(|window, event| {
            if window.label() == "main"
                && matches!(
                    event,
                    tauri::WindowEvent::Resized(_) | tauri::WindowEvent::ScaleFactorChanged { .. }
                )
                && let Err(error) = window
                    .state::<browser_resource::BrowserResourceManager>()
                    .hide_all()
            {
                eprintln!("failed to hide browser during resize: {error}");
            }
            let coordinator = window.state::<desktop_lifecycle::DesktopLifecycleCoordinator>();
            coordinator.handle_window_event(window.app_handle(), window, event);
        })
        .invoke_handler(|invoke| {
            // Capabilities protect plugin APIs; also guard every application command by caller identity.
            if invoke.message.webview_ref().label() != "main" {
                invoke.resolver.reject("application_command_forbidden");
                return true;
            }
            let handler: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool = tauri::generate_handler![
                browser_resource::create_resource_browser,
                browser_resource::navigate_resource_browser,
                browser_resource::act_on_resource_browser,
                browser_resource::layout_resource_browser,
                browser_resource::capture_resource_browser,
                browser_resource::capture_main_webview_rect,
                browser_resource::resource_browser_url,
                browser_resource::close_resource_browser,
                health,
                desktop_update::desktop_update_state,
                desktop_update::start_desktop_update,
                desktop_update::cancel_desktop_update,
                runtime_connection::prepare_desktop_update,
                system_notification::system_notification_permission,
                system_notification::system_notification_focused,
                system_notification::show_system_notification,
                system_notification::close_system_notification,
                desktop_lifecycle::desktop_platform,
                desktop_lifecycle::is_desktop_window_fullscreen,
                desktop_lifecycle::is_desktop_window_maximized,
                desktop_lifecycle::minimize_desktop_window,
                desktop_lifecycle::quit_desktop,
                desktop_lifecycle::request_desktop_close,
                desktop_lifecycle::show_desktop_window,
                desktop_lifecycle::take_pending_desktop_lifecycle_intent,
                desktop_lifecycle::toggle_maximize_desktop_window,
                desktop_lifecycle::update_native_runtime_state,
                desktop_preferences::load_desktop_preferences,
                desktop_preferences::save_desktop_preferences,
                desktop_preferences::load_desktop_theme,
                desktop_preferences::save_desktop_theme,
                desktop_preferences::load_desktop_appearance,
                desktop_preferences::save_desktop_appearance,
                desktop_preferences::appearance::apply_desktop_theme,
                external_link::open_external_http_url,
                external_link::open_session_workspace_directory,
                external_link::open_skill_directory,
                external_link::open_workspace_directory,
                external_link::skill_directory_path,
                native_resource::cancel_resource_operation,
                native_resource::choose_attachment_files,
                native_resource::copy_attachment_path,
                native_resource::copy_local_resource_path,
                native_resource::copy_session_resource_path,
                native_resource::copy_tool_file_path,
                native_resource::export_session_markdown,
                native_resource::download_runtime_resource,
                native_resource::list_session_resource_files,
                native_resource::list_local_resource_siblings,
                native_resource::materialize_new_session,
                native_resource::open_attachment_in_system,
                native_resource::open_local_resource_in_system,
                native_resource::open_session_resource_in_system,
                native_resource::open_tool_file_in_system,
                native_resource::preview_attachment,
                native_resource::preview_attachment_selection,
                native_resource::preview_session_resource_file,
                native_resource::preview_local_resource,
                native_resource::register_local_file_uri,
                native_resource::register_local_resource_sibling,
                native_resource::register_relative_local_resource,
                native_resource::thumbnail_attachment,
                native_resource::preview_tool_file,
                native_resource::reveal_attachment_in_directory,
                native_resource::reveal_local_resource_in_directory,
                native_resource::reveal_session_resource_in_directory,
                native_resource::reveal_tool_file_in_directory,
                native_resource::release_attachment_selection,
                native_resource::stage_clipboard_image,
                native_resource::upload_selected_attachment,
                runtime_bootstrap::bootstrap_runtime,
                runtime_bootstrap::upgrade::upgrade_runtime,
                runtime_connection::begin_runtime_connection,
                runtime_connection::connect_runtime_target,
                runtime_connection::switch_runtime_organization,
                runtime_connection::probe_runtime_target,
                runtime_connection::manage_local_host,
                runtime_connection::registration::manage_host_registration,
                runtime_connection::registration::watch_host_registration,
                runtime_connection::registration::local_computer_name,
                runtime_connection::restore_runtime_connection,
                runtime_connection::refresh_runtime_connection,
                runtime_connection::remembered_runtime_password,
                runtime_connection::open_runtime_web,
                runtime_bootstrap::restart_runtime,
                runtime_bootstrap::stop_runtime,
                runtime_bootstrap::open_runtime_home,
                workspace_directory::choose_workspace_directory
            ];
            handler(invoke)
        })
        .build(context)
        .expect("failed to build EZ Assistant");
    #[cfg(windows)]
    drop(startup);
    app.run(|app, event| {
        // 系统重开只恢复现有窗口；不重建 WebView 或触发 Runtime bootstrap。
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Reopen { .. } = event {
            let _ = desktop_lifecycle::show_desktop_window(app.clone());
        }
        if let tauri::RunEvent::ExitRequested { api, .. } = event {
            let coordinator = app.state::<desktop_lifecycle::DesktopLifecycleCoordinator>();
            if coordinator.should_prevent_exit() {
                api.prevent_exit();
                desktop_lifecycle::request_intent(
                    app,
                    desktop_lifecycle::DesktopLifecycleIntent::QuitDesktop,
                );
            }
        }
    });
}
