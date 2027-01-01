mod analysis;
mod commands;
mod csv_file;
mod db;
mod delivery;
mod diagnostics;
mod engine;
mod error;
mod excel;
mod export;
mod external;
mod formula;
mod guard;
mod history;
mod llm;
#[cfg(target_os = "macos")]
mod menu;
mod model;
mod names;
mod pipeline;
mod provider;
mod report;
mod sheets;
mod spec;
mod text;
mod update;

use tauri::{Manager, RunEvent};

use commands::AppState;
use engine::Engine;
use history::History;
use model::ModelStore;
use provider::ProviderStore;

pub fn run() {
    let builder = tauri::Builder::default()
        // Phải đăng ký đầu tiên: mở app lần hai thì chỉ đưa cửa sổ cũ lên, không nạp thêm model.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(update::PendingUpdate::default())
        .setup(|app| {
            // Thư mục Local (không phải Roaming): model vài GB không nên đồng bộ theo tài khoản.
            let app_data = app.path().app_local_data_dir()?;
            let engine = Engine::new(app.handle().clone(), &app_data);
            let models = ModelStore::new(&app_data);
            let providers = ProviderStore::new(&app_data);
            let remote = providers.active().is_some();
            if let Some(model) = models.locate().filter(|_| !remote) {
                let engine = engine.clone();
                std::thread::spawn(move || engine.start(&model));
            } else if remote {
                engine.unload();
            }
            app.manage(AppState {
                engine,
                providers,
                models,
                history: History::new(&app_data),
                output_dir: app.path().document_dir()?.join("AskSheet"),
                workbooks: Default::default(),
                known_files: Default::default(),
                language: Default::default(),
                thinking: Default::default(),
                task: Default::default(),
                download: Default::default(),
                warming: Default::default(),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::set_language,
            commands::set_thinking,
            commands::engine_status,
            commands::model_status,
            commands::start_engine,
            commands::engine_report,
            commands::measure_speed,
            commands::download_model,
            commands::cancel_download,
            commands::choose_model,
            commands::use_default_model,
            commands::provider_status,
            commands::provider_models,
            commands::use_provider,
            commands::use_local_model,
            commands::inspect_file,
            commands::run_query,
            commands::cancel_query,
            commands::export_answer,
            commands::open_file,
            commands::reveal_file,
            commands::load_chats,
            commands::save_chat,
            commands::delete_chat,
            update::check_update,
            update::install_update,
        ]);
    #[cfg(target_os = "macos")]
    let builder = builder.menu(|app| menu::build(app, Default::default()));

    builder
        .build(tauri::generate_context!())
        .expect("không khởi động được AskSheet")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                app.state::<AppState>().engine.stop();
            }
        });
}
