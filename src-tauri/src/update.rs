//! Báo có bản mới trên GitHub Releases, tải về, kiểm tra chữ ký rồi tự cài.
//! Địa chỉ và khoá công khai nằm ở `plugins.updater` trong `tauri.conf.json`.

use std::{sync::Mutex, time::Duration};

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_updater::{Error, Update, UpdaterExt};

use crate::{
    commands::{lock, AppState, Slot},
    error::{AppError, Result},
    pipeline::blocking,
};

const CHECK_TIMEOUT: Duration = Duration::from_secs(30);

/// Bản mới tìm thấy ở lần kiểm tra gần nhất.
#[derive(Default)]
pub struct PendingUpdate(Mutex<Option<Update>>);

#[derive(Serialize)]
pub struct Available {
    version: String,
    /// Các dòng thay đổi, do `scripts/release-notes.sh` ghi.
    notes: String,
}

#[derive(Clone, Serialize)]
struct Progress {
    done: u64,
    total: Option<u64>,
}

#[tauri::command]
pub async fn check_update(app: AppHandle, pending: State<'_, PendingUpdate>) -> Result<Option<Available>> {
    // Chưa có khoá công khai thì không kiểm tra được chữ ký, nên không cài được bản nào.
    let pubkey = app.config().plugins.0.get("updater").and_then(|updater| updater.get("pubkey")?.as_str());
    if pubkey.unwrap_or_default().is_empty() {
        return Err(AppError::new("update_off"));
    }
    let failed = |e: Error| AppError::new("update_check").detail(e);
    let updater = app.updater_builder().timeout(CHECK_TIMEOUT).build().map_err(failed)?;
    let found = match updater.check().await {
        Ok(found) => found,
        // Có bản mới nhưng không dành cho máy này (chỉ phát hành cho Windows).
        Err(Error::TargetNotFound(_) | Error::TargetsNotFound(_)) => None,
        Err(error) => return Err(failed(error)),
    };
    let available =
        found.as_ref().map(|u| Available { version: u.version.clone(), notes: u.body.clone().unwrap_or_default() });
    *lock(&pending.0) = found;
    Ok(available)
}

/// Tải và cài, xong app tự mở lại. Trên Windows app bị tắt ngay khi bộ cài bắt đầu chạy.
#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    state: State<'_, AppState>,
    pending: State<'_, PendingUpdate>,
) -> Result<()> {
    let update = lock(&pending.0).clone().ok_or_else(|| AppError::new("update_check"))?;
    // Giữ chỗ để không có câu hỏi hay lượt tải model nào bị cắt ngang.
    let _task = Slot::take(&state.task)?;
    let _download = Slot::take(&state.download)?;

    let mut done = 0;
    let on_chunk = |chunk: usize, total| {
        done += chunk as u64;
        let _ = app.emit("update-progress", Progress { done, total });
    };
    let bytes = update.download(on_chunk, || {}).await.map_err(|e| {
        // Tải xong mà sai chữ ký thì không phải lỗi mạng.
        let code = if matches!(e, Error::Reqwest(_) | Error::Network(_)) { "update_download" } else { "update_install" };
        AppError::new(code).detail(e)
    })?;

    // llama-server.exe đang chạy thì Windows khoá file, bộ cài không ghi đè được.
    let engine = state.engine.clone();
    let installed = blocking(move || {
        engine.stop();
        update.install(bytes).map_err(|e| AppError::new("update_install").detail(e))
    })
    .await;
    if let Err(error) = installed {
        if let Some(model) = state.models.locate() {
            state.engine.start(&model);
        }
        return Err(error);
    }
    app.restart()
}
