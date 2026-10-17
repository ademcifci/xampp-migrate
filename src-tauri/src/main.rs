// Prevents additional console window on Windows in release
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(target_os = "windows"))]
compile_error!("xampp-migrate supports Windows only");

fn main() {
    xampp_migrate_gui_lib::run();
}
