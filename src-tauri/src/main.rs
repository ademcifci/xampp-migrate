// Prevents additional console window on Windows in release
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(target_os = "windows"))]
compile_error!("xampp-toolbox supports Windows only");

fn main() {
    xampp_toolbox_gui_lib::run();
}
