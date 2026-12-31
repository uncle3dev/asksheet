//! Lỗi trả về cho giao diện: chỉ gồm mã lỗi + tham số + chi tiết kỹ thuật.
//! Câu chữ tiếng Việt nằm ở `src/i18n/vi.ts`.

use std::collections::BTreeMap;

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct AppError {
    pub code: &'static str,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<&'static str, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

pub type Result<T> = std::result::Result<T, AppError>;

impl AppError {
    pub fn new(code: &'static str) -> Self {
        Self { code, params: BTreeMap::new(), detail: None }
    }

    pub fn detail(mut self, detail: impl ToString) -> Self {
        self.detail = Some(detail.to_string());
        self
    }

    pub fn param(mut self, key: &'static str, value: impl ToString) -> Self {
        self.params.insert(key, value.to_string());
        self
    }

    /// Lỗi khi đọc/ghi file, tách riêng các trường hợp người dùng tự xử lý được.
    pub fn io(code: &'static str, error: &std::io::Error) -> Self {
        use std::io::ErrorKind::*;
        let code = match error.kind() {
            NotFound => "file_missing",
            StorageFull => "disk_full",
            // 32/33: file đang bị chương trình khác khoá (Windows).
            _ if cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33)) => "file_locked",
            PermissionDenied => "file_permission",
            _ => code,
        };
        Self::new(code).detail(error)
    }
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.code)?;
        if let Some(detail) = &self.detail {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

impl std::error::Error for AppError {}

/// Dịch lỗi DuckDB sang mã lỗi, giữ lại tên cột/bảng để hiện cho người dùng.
pub fn from_duckdb(message: &str) -> AppError {
    let lower = message.to_lowercase();
    let quoted = || message.split('"').nth(1).unwrap_or_default().to_string();
    let error = if lower.contains("interrupt") {
        AppError::new("cancelled")
    } else if lower.contains("out of memory") || lower.contains("could not allocate") {
        AppError::new("out_of_memory")
    } else if lower.contains("referenced column") || lower.contains("does not have a column") {
        AppError::new("sql_column").param("name", quoted())
    } else if lower.contains("catalog error") && lower.contains("table with name") {
        AppError::new("sql_table")
    } else if lower.contains("conversion error") || lower.contains("could not convert") {
        AppError::new("sql_conversion")
    } else {
        AppError::new("sql_failed")
    };
    error.detail(message)
}
