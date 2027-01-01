//! Các lệnh giao diện gọi được, cùng trạng thái dùng chung.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;
use tokio_util::sync::CancellationToken;

use crate::{
    db::{Cell, OutputColumn, WorkbookDb},
    delivery::Mode,
    diagnostics::{self, Device},
    engine::{Engine, Status},
    error::{AppError, Result},
    history::{self, History},
    llm::{Previous, Speed},
    model::{self, ModelStore},
    pipeline::{self, blocking, Request, Step},
    text::Language,
};

const PREVIEW_ROWS: usize = 50;
/// File gốc + file kết quả mới nhất, dư một chỗ.
const CACHED_WORKBOOKS: usize = 3;

pub struct AppState {
    pub engine: Arc<Engine>,
    pub models: ModelStore,
    pub history: History,
    pub output_dir: PathBuf,
    pub workbooks: Mutex<Vec<Arc<WorkbookDb>>>,
    /// Chỉ những file người dùng đưa vào hoặc app tạo ra mới mở được từ giao diện.
    pub known_files: Mutex<HashSet<PathBuf>>,
    pub language: Mutex<Language>,
    pub thinking: Mutex<bool>,
    pub task: Mutex<Option<CancellationToken>>,
    pub download: Mutex<Option<CancellationToken>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelStatus {
    /// Dung lượng của model app sẽ tải.
    size: u64,
    current: Option<model::ModelInfo>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileInfo {
    path: PathBuf,
    name: String,
    sheets: Vec<SheetInfo>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SheetInfo {
    name: String,
    columns: Vec<String>,
    row_count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResult {
    sql: String,
    repaired: bool,
    analyzed_sheet: Option<String>,
    comments: Vec<String>,
    tables: Vec<TablePreview>,
    /// Sheet đã bị bỏ dòng tổng cộng trước khi tính.
    trimmed_sheets: Vec<String>,
    /// Sheet đã lấy số liệu; để trống khi file chỉ có một Sheet.
    source_sheets: Vec<String>,
    file: Option<FileInfo>,
}

/// Phần xem trước của một bảng; dữ liệu đầy đủ nằm trong file Excel.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TablePreview {
    title: Option<String>,
    columns: Vec<OutputColumn>,
    rows: Vec<Vec<Cell>>,
    row_count: usize,
}

#[derive(Serialize)]
pub struct EngineReport {
    /// Không có khi AI chưa chạy.
    device: Option<Device>,
    speed: Option<Speed>,
    /// Để người dùng chép gửi đi.
    text: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskProgress {
    task_id: String,
    step: Step,
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Chỉ cho một việc chạy tại một thời điểm; tự nhả khi xong hoặc lỗi.
pub struct Slot<'a> {
    slot: &'a Mutex<Option<CancellationToken>>,
    token: CancellationToken,
}

impl<'a> Slot<'a> {
    pub fn take(slot: &'a Mutex<Option<CancellationToken>>) -> Result<Self> {
        let mut current = lock(slot);
        if current.is_some() {
            return Err(AppError::new("busy"));
        }
        let token = CancellationToken::new();
        *current = Some(token.clone());
        Ok(Self { slot, token })
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        *lock(self.slot) = None;
    }
}

impl AppState {
    async fn workbook(&self, path: PathBuf) -> Result<Arc<WorkbookDb>> {
        let language = *lock(&self.language);
        let cached = {
            let mut workbooks = lock(&self.workbooks);
            workbooks.retain(|workbook| workbook.path != path || workbook.is_fresh());
            workbooks.iter().find(|workbook| workbook.path == path && workbook.language == language).cloned()
        };
        if let Some(workbook) = cached {
            return Ok(workbook);
        }
        let workbook = blocking(move || WorkbookDb::load(&path, language)).await.map(Arc::new)?;
        let mut workbooks = lock(&self.workbooks);
        workbooks.insert(0, workbook.clone());
        workbooks.truncate(CACHED_WORKBOOKS);
        Ok(workbook)
    }

    fn describe(&self, workbook: &WorkbookDb) -> FileInfo {
        lock(&self.known_files).insert(workbook.path.clone());
        FileInfo {
            path: workbook.path.clone(),
            name: file_name(&workbook.path),
            sheets: workbook
                .tables
                .iter()
                .map(|table| SheetInfo {
                    name: table.name.clone(),
                    columns: table.columns.iter().map(|column| column.name.clone()).collect(),
                    row_count: table.row_count,
                })
                .collect(),
        }
    }

    fn known(&self, path: PathBuf) -> Result<PathBuf> {
        if !lock(&self.known_files).contains(&path) {
            return Err(AppError::new("open_failed"));
        }
        if !path.exists() {
            return Err(AppError::new("file_missing"));
        }
        Ok(path)
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Đổi menu của hệ điều hành và ngôn ngữ cho các yêu cầu sau đó.
#[tauri::command]
pub fn set_language(app: AppHandle, state: State<'_, AppState>, language: Language) -> Result<()> {
    *lock(&state.language) = language;
    #[cfg(target_os = "macos")]
    crate::menu::build(&app, language)
        .and_then(|menu| app.set_menu(menu))
        .map_err(|e| AppError::new("internal").detail(e))?;
    #[cfg(not(target_os = "macos"))]
    let _ = app;
    Ok(())
}

#[tauri::command]
pub fn set_thinking(state: State<'_, AppState>, enabled: bool) {
    *lock(&state.thinking) = enabled;
}

#[tauri::command]
pub fn engine_status(state: State<'_, AppState>) -> Status {
    state.engine.status()
}

#[tauri::command]
pub fn model_status(state: State<'_, AppState>) -> ModelStatus {
    ModelStatus { size: model::SOURCE.size, current: state.models.current() }
}

#[tauri::command]
pub async fn start_engine(state: State<'_, AppState>) -> Result<()> {
    let path = state.models.locate().ok_or_else(|| AppError::new("model_missing"))?;
    let engine = state.engine.clone();
    blocking(move || {
        engine.start(&path);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn engine_report(app: AppHandle, state: State<'_, AppState>) -> Result<EngineReport> {
    let (engine, model) = (state.engine.clone(), state.models.current());
    let version = app.package_info().version.to_string();
    let home = app.path().home_dir().unwrap_or_default();
    blocking(move || {
        let (device, speed) = (engine.device(), engine.speed());
        let problem = match engine.status() {
            Status::Failed { detail } => Some(detail),
            _ => device.as_ref().and_then(|device| device.gpu_problem.clone()),
        };
        let model = model.as_ref().map(|model| model.name.as_str());
        let text = diagnostics::report(&version, model, device.as_ref(), speed, problem.as_deref());
        let text = diagnostics::hide_home(&text, &home.to_string_lossy());
        Ok(EngineReport { device, speed, text })
    })
    .await
}

/// Giữ chỗ như một câu hỏi, vì hai việc cùng lúc sẽ làm sai số đo.
#[tauri::command]
pub async fn measure_speed(state: State<'_, AppState>) -> Result<Speed> {
    let _slot = Slot::take(&state.task)?;
    state.engine.measure().await
}

#[tauri::command]
pub async fn download_model(app: AppHandle, state: State<'_, AppState>) -> Result<()> {
    let slot = Slot::take(&state.download)?;
    let target = state.models.download_path();
    model::download(model::SOURCE, &target, &slot.token, move |progress| {
        let _ = app.emit("model-progress", progress);
    })
    .await
}

#[tauri::command]
pub fn cancel_download(state: State<'_, AppState>) {
    if let Some(token) = &*lock(&state.download) {
        token.cancel();
    }
}

#[tauri::command]
pub fn choose_model(state: State<'_, AppState>, path: PathBuf) -> Result<()> {
    state.models.choose(&path)
}

#[tauri::command]
pub fn use_default_model(state: State<'_, AppState>) -> Result<()> {
    state.models.use_default()
}

/// Chỉ đọc từ đường dẫn gốc, không sao chép file vào thư mục app.
#[tauri::command]
pub async fn inspect_file(state: State<'_, AppState>, path: PathBuf) -> Result<FileInfo> {
    let workbook = state.workbook(path).await?;
    Ok(state.describe(&workbook))
}

#[tauri::command]
pub async fn run_query(
    app: AppHandle,
    state: State<'_, AppState>,
    task_id: String,
    path: PathBuf,
    question: String,
    previous: Vec<Previous>,
    mode: Mode,
) -> Result<QueryResult> {
    let slot = Slot::take(&state.task)?;
    let progress = |step| {
        let _ = app.emit("task-progress", TaskProgress { task_id: task_id.clone(), step });
    };
    progress(Step::Reading);
    let workbook = state.workbook(path).await?;
    let mut endpoint = tokio::select! {
        () = slot.token.cancelled() => return Err(AppError::new("cancelled")),
        endpoint = state.engine.endpoint() => endpoint?,
    };
    endpoint.thinking = *lock(&state.thinking);
    let request = Request { question: &question, previous: &previous, mode };
    let answer =
        pipeline::run(workbook.clone(), request, &endpoint, &state.output_dir, &slot.token, progress).await?;

    let file = match answer.file {
        Some(path) => Some(state.describe(&*state.workbook(path).await?)),
        None => None,
    };
    let source_sheets = match workbook.tables.len() {
        0 | 1 => Vec::new(),
        _ => workbook.used_tables(&answer.sql).iter().map(|table| table.name.clone()).collect(),
    };
    let tables = answer.tables.into_iter().map(|table| {
        let row_count = table.output.rows.len();
        let mut rows = table.output.rows;
        rows.truncate(PREVIEW_ROWS);
        TablePreview { title: table.title, columns: table.output.columns, rows, row_count }
    });
    Ok(QueryResult {
        trimmed_sheets: workbook.trimmed_sheets(&answer.sql),
        source_sheets,
        sql: answer.sql,
        repaired: answer.repaired,
        analyzed_sheet: answer.analyzed_sheet,
        comments: answer.comments,
        tables: tables.collect(),
        file,
    })
}

/// Tạo file Excel cho một câu đã trả lời trong chat.
#[tauri::command]
pub async fn export_answer(
    state: State<'_, AppState>,
    path: PathBuf,
    question: String,
    sql: String,
    comments: Vec<String>,
    analyzed: bool,
) -> Result<FileInfo> {
    let _slot = Slot::take(&state.task)?;
    let workbook = state.workbook(path).await?;
    let file = pipeline::export_answer(workbook, question, sql, comments, analyzed, &state.output_dir).await?;
    Ok(state.describe(&*state.workbook(file).await?))
}

#[tauri::command]
pub fn cancel_query(state: State<'_, AppState>) {
    if let Some(token) = &*lock(&state.task) {
        token.cancel();
    }
}

#[tauri::command]
pub fn open_file(app: AppHandle, state: State<'_, AppState>, path: PathBuf) -> Result<()> {
    let path = state.known(path)?;
    let opened = app.opener().open_path(path.to_string_lossy(), None::<&str>);
    opened.map_err(|e| AppError::new("open_failed").detail(e))
}

#[tauri::command]
pub fn reveal_file(app: AppHandle, state: State<'_, AppState>, path: PathBuf) -> Result<()> {
    let path = state.known(path)?;
    app.opener().reveal_item_in_dir(path).map_err(|e| AppError::new("open_failed").detail(e))
}

// Ba lệnh lịch sử cố ý không async: Tauri chạy chúng lần lượt nên bản lưu cũ không đè bản mới.

#[tauri::command]
pub fn load_chats(state: State<'_, AppState>) -> Vec<serde_json::Value> {
    let chats = state.history.load();
    lock(&state.known_files).extend(chats.iter().flat_map(history::excel_paths));
    chats
}

#[tauri::command]
pub fn save_chat(state: State<'_, AppState>, id: String, chat: serde_json::Value) -> Result<()> {
    state.history.save(&id, &chat)
}

#[tauri::command]
pub fn delete_chat(state: State<'_, AppState>, id: String) -> Result<()> {
    state.history.delete(&id)
}
