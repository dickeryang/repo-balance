mod commands;
mod dto;
mod error;
mod report_pdf;
mod state;

use commands::{
    cancel_scan, check_ignore_rules, export_custom_rules, export_report, export_scan_history,
    ignore_defaults, import_custom_rules, import_plugin, import_scan_history, import_vuln_index,
    list_plugins, load_scan_history, read_ignore_rules, remove_plugin, repo_info,
    save_scan_history, scan_estimate, select_directories, select_directory, set_plugin_enabled,
    start_remote_scan, start_scan, vuln_index_info, write_ignore_rules,
};
use state::ScanState;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        // 更新检查是唯一的出站网络通道，且只在用户点击「检查更新」时触发；
        // process 仅提供安装完成后的自身重启。
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(ScanState::new())
        .invoke_handler(tauri::generate_handler![
            select_directory,
            select_directories,
            repo_info,
            scan_estimate,
            start_scan,
            start_remote_scan,
            cancel_scan,
            export_report,
            load_scan_history,
            save_scan_history,
            import_scan_history,
            export_scan_history,
            import_custom_rules,
            export_custom_rules,
            import_vuln_index,
            vuln_index_info,
            list_plugins,
            import_plugin,
            remove_plugin,
            set_plugin_enabled,
            read_ignore_rules,
            write_ignore_rules,
            check_ignore_rules,
            ignore_defaults
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
