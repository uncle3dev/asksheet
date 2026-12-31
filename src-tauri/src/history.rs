//! Lịch sử chat: mỗi đoạn chat là một file JSON trong thư mục dữ liệu của app.
//! Chỉ lưu câu hỏi, SQL, phần xem trước và đường dẫn; không sao chép file Excel.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::Value;

use crate::{
    error::{AppError, Result},
    excel,
};

pub struct History {
    dir: PathBuf,
}

impl History {
    pub fn new(app_data: &Path) -> Self {
        Self { dir: app_data.join("chats") }
    }

    /// File hỏng được bỏ qua để không làm mất cả danh sách.
    pub fn load(&self) -> Vec<Value> {
        let Ok(entries) = fs::read_dir(&self.dir) else { return Vec::new() };
        entries
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|e| e == "json"))
            .filter_map(|entry| serde_json::from_slice(&fs::read(entry.path()).ok()?).ok())
            .collect()
    }

    pub fn save(&self, id: &str, chat: &Value) -> Result<()> {
        let path = self.path(id)?;
        let temporary = path.with_extension("tmp");
        // Ghi ra file tạm rồi đổi tên: tắt máy giữa chừng cũng không hỏng đoạn chat cũ.
        fs::create_dir_all(&self.dir)
            .and_then(|()| fs::write(&temporary, chat.to_string()))
            .and_then(|()| fs::rename(&temporary, &path))
            .map_err(|e| AppError::new("history_failed").detail(e))
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        match fs::remove_file(self.path(id)?) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(AppError::new("history_failed").detail(e)),
            _ => Ok(()),
        }
    }

    /// Chỉ nhận UUID để `id` không thể trỏ ra ngoài thư mục lịch sử.
    fn path(&self, id: &str) -> Result<PathBuf> {
        let id = uuid::Uuid::parse_str(id).map_err(|e| AppError::new("history_failed").detail(e))?;
        Ok(self.dir.join(format!("{id}.json")))
    }
}

/// Các file Excel được nhắc tới trong đoạn chat, để mở lại được sau khi khởi động lại app.
pub fn excel_paths(chat: &Value) -> Vec<PathBuf> {
    match chat {
        Value::Array(items) => items.iter().flat_map(excel_paths).collect(),
        Value::Object(fields) => {
            let own = fields.get("path").and_then(Value::as_str).map(PathBuf::from);
            let own = own.filter(|path| excel::is_supported(path));
            own.into_iter().chain(fields.values().flat_map(excel_paths)).collect()
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "6f1c2f5e-3c1b-4b52-9d0e-0a4b6a1f7c11";

    #[test]
    fn saves_replaces_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let history = History::new(dir.path());
        assert!(history.load().is_empty());
        history.save(ID, &json!({"title": "cũ"})).unwrap();
        history.save(ID, &json!({"title": "Doanh thu"})).unwrap();
        fs::write(dir.path().join("chats/hong.json"), "{").unwrap();
        assert_eq!(history.load(), [json!({"title": "Doanh thu"})]);
        history.delete(ID).unwrap();
        history.delete(ID).unwrap();
        assert!(history.load().is_empty());
    }

    #[test]
    fn id_cannot_escape_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let history = History::new(dir.path());
        assert!(history.save("../settings", &json!({})).is_err());
        assert!(history.delete("../../x").is_err());
    }

    #[test]
    fn finds_only_excel_paths() {
        let chat = json!({
            "original": {"path": "/a/goc.xlsx", "sheets": [{"name": "S"}]},
            "turns": [{"result": {"file": {"path": "/a/kq.XLSX"}}}, {"path": "/bin/sh"}],
        });
        let mut paths = excel_paths(&chat);
        paths.sort();
        assert_eq!(paths, [PathBuf::from("/a/goc.xlsx"), PathBuf::from("/a/kq.XLSX")]);
    }
}
