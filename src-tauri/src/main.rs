#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod helpers;
mod state;
mod ui_plugin;

use state::AppState;

fn main() {
    // Must be the very first thing: on Linux the sandbox re-executes this
    // binary as its inner step (with `--sandbox-inner-step ...`) to apply
    // Landlock and then become the user's command.
    if let Err(error) = sakanacode_core::sandbox::enter() {
        eprintln!("sakanacode: sandbox inner step failed: {error}");
        std::process::exit(1);
    }
    let log_dir = helpers::sakana_home();
    let _ = std::fs::create_dir_all(&log_dir);
    let log_plugin = tauri_plugin_log::Builder::new()
        .targets([
            tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::Stdout),
            tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::Folder {
                path: log_dir,
                file_name: Some("application-log".into()),
            }),
        ])
        .level(log::LevelFilter::Info)
        .build();

    tauri::Builder::default()
        .plugin(log_plugin)
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::new())
        .setup(|_app| {
            let _ = helpers::ensure_data_dir();
            let _ = sakanacode_core::middleware::reload_user_middlewares();
            let _ = sakanacode_core::middleware::register_builtin_middleware(
                ui_plugin::UiPluginPromptMiddleware,
            );
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_defaults,
            commands::attachment_data_url,
            commands::auth_cancel_login,
            commands::auth_login,
            commands::auth_logout,
            commands::check_update,
            commands::clipboard_file_paths,
            commands::component_parameters_get,
            commands::component_parameters_reset,
            commands::component_parameters_set,
            commands::custom_css,
            commands::delete_session,
            commands::exit_startup,
            commands::ext_cmds,
            commands::fork_session,
            commands::inspect_attachment,
            commands::install_info,
            commands::interrupt_chat,
            commands::list_module_attachments,
            commands::load_app_state,
            commands::local_file_info,
            commands::middleware_parameter_configurations,
            commands::middleware_parameters_reset,
            commands::middleware_parameters_set,
            commands::open_chat_session,
            commands::open_local_file,
            commands::open_project_directory,
            commands::packages_view,
            commands::project_sessions,
            commands::provider_quota,
            commands::recent_logs,
            commands::recover_startup,
            commands::refresh_models,
            commands::remove_ui_plugin,
            commands::rename_session,
            commands::restart_startup,
            commands::reveal_local_file,
            commands::run_gui_command,
            commands::run_tool_module_auth_action,
            commands::runtime_options,
            commands::save_app_state,
            commands::send_chat_message,
            commands::send_feedback,
            commands::session_history,
            commands::set_api_key,
            commands::set_sleep_prevention,
            commands::set_tool_module_enabled,
            commands::set_tool_module_service,
            commands::set_ui_plugin,
            commands::set_usage_telemetry_enabled,
            commands::set_window_theme,
            commands::sidecar_app,
            commands::stage_existing_attachment,
            commands::stage_module_attachment,
            commands::stage_pasted_attachment,
            commands::start_steering_message,
            commands::startup_error,
            commands::stop_steering_message,
            commands::submit_contact,
            commands::tool_modules,
            commands::trust_project_prompts,
            commands::ui_plugin_export_session_file,
            commands::ui_plugin_list_session_dir,
            commands::ui_plugin_open_session_dir,
            commands::ui_plugin_open_session_file,
            commands::ui_plugin_open_url,
            commands::ui_plugin_read_asset,
            commands::ui_plugin_read_session_file,
            commands::ui_plugin_session_path,
            commands::ui_plugins_config,
            commands::usage_telemetry_choice,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Sakana Code");
}
