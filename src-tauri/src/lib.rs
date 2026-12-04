mod autopilot_commands;
mod commands;
mod diagnostic_commands;
mod elevated_launch;
mod extra_components_commands;
mod filezilla_commands;
mod https_commands;
mod log_viewer_commands;
mod log_viewer_state;
mod mailpit_commands;
mod mariadb_update_commands;
mod php_settings_commands;
mod php_update_commands;
mod phpmyadmin_update_commands;
mod power;
mod recovery_copy_commands;
mod servers_commands;
mod service_setup_commands;
mod settings_store;
mod sites_commands;
mod state;
mod sync_util;
mod tomcat_update_commands;

use state::{AppSettings, AppState};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    xampp_toolbox::platform::set_process_error_mode();
    xampp_toolbox::platform::ensure_windows();
    commands::note_elevated_relaunch_arg();
    let boot_work_root = elevated_launch::work_root_argument(std::env::args())
        .or_else(settings_store::load_last_work_root)
        .unwrap_or_else(|| AppSettings::default().work_root);
    // Applied before anything reads these vars, so a relaunch from the
    // Settings screen's "apply on restart" behaves exactly like setting
    // them in a shortcut/shell before launch would.
    for (key, value) in elevated_launch::set_env_arguments(std::env::args()) {
        std::env::set_var(key, value);
    }
    let initial = settings_store::load_or_create(&boot_work_root);
    state::sync_operator_settings_from_settings(&initial);
    xampp_toolbox::diagnostics::init(std::path::Path::new(&initial.work_root), "desktop");
    // A process check per leftover file; off the boot path.
    std::thread::spawn(xampp_toolbox::production_endpoints::sweep_stale_client_defaults);

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState {
            logs: Default::default(),
            settings: std::sync::Mutex::new(initial),
            authorization: std::sync::Mutex::new(None),
            validated_autopilot_production: std::sync::Mutex::new(None),
            current_job: std::sync::Mutex::new(None),
        })
        .setup(|app| {
            use tauri::Manager;
            log_viewer_state::Viewer::start_idle_cleanup(&app.state::<AppState>().logs)?;
            if let Some(window) = app.get_webview_window("main") {
                power::install(&window);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing ends the process and every job in it: a switch could stop
            // half-way with Apache or MariaDB down.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                use tauri::Manager;
                use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
                if window.state::<AppState>().lock_current_job().is_some() {
                    api.prevent_close();
                    xampp_toolbox::diagnostics::record("close_blocked", "window", "an operation was still running");
                    window
                        .dialog()
                        .message(
                            "An operation is still running, so XAMPP Toolbox can't close yet. Closing now \
                             could leave Apache or MariaDB stopped or an update half-done. Wait for it to \
                             finish, or press Cancel in the app first (steps that can't be stopped safely \
                             finish anyway).",
                        )
                        .title("Still working")
                        .kind(MessageDialogKind::Warning)
                        .show(|_| {});
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            log_viewer_commands::logs_open,
            log_viewer_commands::logs_query,
            log_viewer_commands::logs_copy,
            log_viewer_commands::logs_export,
            log_viewer_commands::logs_poll,
            log_viewer_commands::logs_approve,
            log_viewer_commands::logs_close,
            diagnostic_commands::app_version,
            diagnostic_commands::current_stack,
            diagnostic_commands::diagnostic_status,
            diagnostic_commands::diagnostic_event,
            diagnostic_commands::open_diagnostic_folder,
            diagnostic_commands::open_third_party_notices,
            diagnostic_commands::check_for_update,
            phpmyadmin_update_commands::phpmyadmin_check,
            phpmyadmin_update_commands::phpmyadmin_list_releases,
            phpmyadmin_update_commands::phpmyadmin_pin_release,
            phpmyadmin_update_commands::phpmyadmin_download,
            phpmyadmin_update_commands::phpmyadmin_prepare,
            phpmyadmin_update_commands::phpmyadmin_web_check,
            phpmyadmin_update_commands::phpmyadmin_storage_check,
            phpmyadmin_update_commands::phpmyadmin_status,
            phpmyadmin_update_commands::phpmyadmin_validate,
            phpmyadmin_update_commands::phpmyadmin_schema_review,
            phpmyadmin_update_commands::phpmyadmin_switch,
            phpmyadmin_update_commands::phpmyadmin_rollback,
            phpmyadmin_update_commands::phpmyadmin_finalize,
            phpmyadmin_update_commands::phpmyadmin_create_missing_tables,
            phpmyadmin_update_commands::phpmyadmin_repair_storage,
            phpmyadmin_update_commands::phpmyadmin_recover_storage,
            phpmyadmin_update_commands::phpmyadmin_storage_repair_status,
            phpmyadmin_update_commands::phpmyadmin_storage_repair_plan,
            phpmyadmin_update_commands::component_versions,
            mariadb_update_commands::mariadb_check,
            mariadb_update_commands::mariadb_status,
            mariadb_update_commands::mariadb_list_releases,
            mariadb_update_commands::mariadb_pin_release,
            mariadb_update_commands::mariadb_prepare,
            mariadb_update_commands::mariadb_prepared,
            mariadb_update_commands::mariadb_switch,
            mariadb_update_commands::mariadb_failed_exports,
            mariadb_update_commands::mariadb_check_repair_target,
            mariadb_update_commands::mariadb_resolve_failed_exports,
            mariadb_update_commands::mariadb_tablespace_plan,
            mariadb_update_commands::mariadb_tablespace_repair,
            mariadb_update_commands::mariadb_tablespace_recover,
            mariadb_update_commands::mariadb_rollback,
            mariadb_update_commands::mariadb_finalize,
            commands::get_settings,
            commands::get_operator_settings_status,
            commands::recovery_records,
            commands::set_settings,
            commands::pick_folder,
            commands::pick_zip_file,
            commands::list_xampp_services,
            commands::list_phases,
            commands::detect_install,
            commands::run_audit_cmd,
            commands::run_discover_and_audit_cmd,
            commands::run_plan_cmd,
            commands::run_rehearsal_cmd,
            commands::run_cutover_gates,
            commands::run_cutover_plan,
            commands::run_backup_cmd,
            commands::open_backup_folder,
            commands::run_latest_backup_path,
            commands::run_verify_cmd,
            commands::list_known_releases,
            commands::list_available_releases_online,
            commands::pin_release_cmd,
            commands::run_stage_cmd,
            commands::run_prepare_cmd,
            commands::run_isolate_cmd,
            commands::run_validate_cmd,
            commands::run_db_init_cmd,
            commands::run_db_start_cmd,
            commands::run_db_stop_cmd,
            commands::run_db_import_cmd,
            commands::run_apache_smoke_cmd,
            commands::run_wordpress_scan,
            commands::run_wordpress_readiness,
            commands::run_wordpress_init_catalog,
            commands::run_wordpress_configure_db,
            commands::run_wordpress_prepare_http,
            commands::run_config_package,
            commands::run_service_backup,
            commands::run_port_check,
            commands::cutover_automation_policy_cmd,
            commands::suggest_rollback_path,
            commands::cutover_wizard_get_health_probe_urls,
            commands::cutover_wizard_set_health_probe_urls,
            commands::cutover_wizard_acknowledge_weak_baseline,
            commands::cutover_wizard_run_step_forced,
            commands::cutover_wizard_repair_candidates,
            commands::cutover_wizard_check_repair_target,
            commands::cutover_wizard_stage_corrupt_db_actions,
            commands::cutover_wizard_list_service_registrations,
            commands::cutover_wizard_confirm_service_registrations,
            commands::cutover_wizard_list_steps,
            commands::cutover_wizard_get_session,
            commands::cutover_wizard_start,
            commands::cutover_wizard_run_current,
            commands::cutover_wizard_rollback_production,
            commands::cutover_wizard_write_profile,
            commands::get_elevation_status,
            commands::take_elevated_relaunch_notice,
            commands::cancel_job,
            commands::cutover_wizard_authorize,
            commands::cutover_wizard_revoke_authorization,
            commands::cutover_wizard_authorization_status,
            commands::relaunch_elevated,
            commands::relaunch_with_env_settings,
            commands::relaunch_with_db_password,
            commands::work_root_lock_status,
            commands::break_work_root_lock_cmd,
            autopilot_commands::autopilot_suggest_inputs,
            extra_components_commands::extra_components_detected,
            extra_components_commands::extra_components_check,
            extra_components_commands::extra_components_turn_off,
            extra_components_commands::extra_components_turn_on,
            filezilla_commands::filezilla_check,
            filezilla_commands::filezilla_guide,
            filezilla_commands::filezilla_save_copy,
            filezilla_commands::filezilla_verify,
            mailpit_commands::mailpit_status,
            servers_commands::servers_snapshot,
            servers_commands::servers_action,
            service_setup_commands::service_setup_status,
            service_setup_commands::service_setup_install,
            service_setup_commands::service_setup_remove,
            mailpit_commands::mailpit_pin_newest,
            mailpit_commands::mailpit_setup,
            mailpit_commands::mailpit_start,
            mailpit_commands::mailpit_stop,
            mailpit_commands::mailpit_task,
            mailpit_commands::mailpit_update,
            mailpit_commands::mailpit_finalize,
            mailpit_commands::mailpit_switch_back,
            mailpit_commands::mailpit_remove,
            mailpit_commands::mailpit_recover,
            tomcat_update_commands::tomcat_check,
            tomcat_update_commands::tomcat_list_versions,
            tomcat_update_commands::tomcat_download,
            tomcat_update_commands::tomcat_prepare,
            tomcat_update_commands::tomcat_update_status,
            tomcat_update_commands::tomcat_prepared_review,
            tomcat_update_commands::tomcat_switch,
            tomcat_update_commands::tomcat_rollback,
            tomcat_update_commands::tomcat_recover,
            tomcat_update_commands::tomcat_finalize,
            php_settings_commands::php_settings_read,
            php_settings_commands::php_settings_review,
            php_settings_commands::php_settings_apply,
            php_settings_commands::php_settings_status,
            php_settings_commands::php_settings_recover,
            php_settings_commands::php_xdebug_status,
            php_update_commands::php_check,
            php_update_commands::php_security_note,
            php_update_commands::php_update_status,
            php_update_commands::php_list_versions,
            php_update_commands::php_pin_release,
            php_update_commands::php_prepare,
            php_update_commands::php_switch,
            php_update_commands::php_rollback,
            php_update_commands::php_finalize,
            php_update_commands::php_versions_list,
            php_update_commands::php_kept_install,
            php_update_commands::php_kept_switch,
            php_update_commands::php_kept_remove,
            php_update_commands::php_extension_reconcile,
            php_update_commands::php_extension_apply,
            php_update_commands::php_extension_repair,
            recovery_copy_commands::recovery_copy_overview,
            recovery_copy_commands::recovery_copy_start,
            recovery_copy_commands::recovery_copy_export,
            recovery_copy_commands::recovery_copy_stop,
            recovery_copy_commands::recovery_copy_remove,
            recovery_copy_commands::recovery_copy_open_export,
            https_commands::https_status,
            https_commands::https_recover_configuration,
            https_commands::https_plan,
            https_commands::https_apply,
            https_commands::https_trust,
            https_commands::https_remove,
            sites_commands::sites_status,
            sites_commands::sites_check,
            sites_commands::sites_add,
            sites_commands::sites_remove,
            autopilot_commands::autopilot_validate_inputs,
            autopilot_commands::autopilot_list_databases,
            autopilot_commands::autopilot_list_wordpress_sites,
            autopilot_commands::autopilot_preflight,
            autopilot_commands::autopilot_list_tasks,
            autopilot_commands::autopilot_get_run,
            autopilot_commands::autopilot_run_folder_mismatch,
            autopilot_commands::autopilot_return_to_run_folder,
            autopilot_commands::autopilot_start_prepare,
            autopilot_commands::autopilot_resume,
            autopilot_commands::autopilot_continue_after_tests,
            autopilot_commands::autopilot_tests_to_redo,
            autopilot_commands::autopilot_start_test_site,
            autopilot_commands::autopilot_config_differences,
            autopilot_commands::autopilot_failed_exports,
            autopilot_commands::autopilot_standing_blockers,
            autopilot_commands::autopilot_check_repair_target,
            autopilot_commands::autopilot_resolve_failed_exports,
            autopilot_commands::autopilot_carry_plan,
            autopilot_commands::autopilot_carry_apply,
            autopilot_commands::cutover_wizard_carry_apply,
            autopilot_commands::autopilot_list_cutover_tasks,
            autopilot_commands::autopilot_rehearse_cutover,
            autopilot_commands::autopilot_upgrade,
            autopilot_commands::autopilot_recover,
            autopilot_commands::autopilot_accept_site_regressions,
            autopilot_commands::autopilot_finalize,
            autopilot_commands::autopilot_finalize_notice,
            autopilot_commands::autopilot_support_notes,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
