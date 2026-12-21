#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if std::env::args_os().any(|arg| arg == "--share-host") {
        if let Err(error) = lan_transfer_lib::run_share_host_worker() {
            eprintln!("[share-host] {error}");
            std::process::exit(2);
        }
        return;
    }
    lan_transfer_lib::run()
}
