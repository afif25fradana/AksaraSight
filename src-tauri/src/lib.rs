pub mod commands;
pub mod constants;
pub mod hardware;
pub mod ocr;
pub mod protocol;
pub mod runtime;
pub mod settings;

use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt().try_init();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(commands::AppState::new())
        .register_asynchronous_uri_scheme_protocol("aksara", protocol::handle_aksara_protocol)
        .setup(|app| {
            let handle = app.handle().clone();
            commands::server::spawn_server_status_monitor(handle.clone());
            commands::documents::spawn_extraction_worker(handle);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::settings::get_settings,
            commands::settings::save_settings,
            commands::settings::detect_hardware_default,
            commands::settings::open_logs_folder,
            commands::settings::open_data_folder,
            commands::downloads::get_download_status,
            commands::downloads::download_runtime,
            commands::downloads::download_vlm_model,
            commands::downloads::download_layout_model,
            commands::downloads::cancel_download,
            commands::server::get_server_status,
            commands::server::start_server,
            commands::server::stop_server,
            commands::documents::register_documents,
            commands::documents::list_documents,
            commands::documents::remove_document,
            commands::documents::clear_finished_documents,
            commands::documents::enqueue_extraction,
            commands::documents::cancel_extraction,
            commands::export::export_document,
        ])
        .build(tauri::generate_context!())
        .expect("error while building AksaraSight");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            app_handle.state::<commands::AppState>().shutdown();
        }
    });
}
