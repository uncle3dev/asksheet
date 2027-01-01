//! Model của bên thứ ba qua API kiểu OpenAI: địa chỉ, khoá, danh sách model. Mặc định tắt; khi bật thì câu hỏi,
//! cấu trúc file và bảng kết quả được gửi tới địa chỉ người dùng đã nhập.
//! Khoá nằm trong kho mật khẩu của hệ điều hành, không bao giờ ghi ra file hay gửi lại cho giao diện.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::{
    commands::lock,
    error::{AppError, Result},
    llm::{self, Endpoint},
};

/// Tên mục trong kho mật khẩu. Trình gỡ cài đặt trên Windows xoá mục này theo đúng tên (`windows/hooks.nsh`, `windows/cleanup.wxs`).
const VAULT: &str = "AskSheet-API-key";
/// Model ít ngữ cảnh hơn mức này thì không đủ chỗ cho cấu trúc file và câu trả lời.
const MIN_CONTEXT: u64 = 8_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub base_url: String,
    pub model: String,
    /// Số token model đọc được, nếu nhà cung cấp có cho biết.
    #[serde(default)]
    pub context: Option<u64>,
    /// Đang dùng model này thay cho model trên máy.
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RemoteModel {
    pub id: String,
    pub context: Option<u64>,
    /// USD cho một triệu token đọc vào và viết ra.
    pub price: Option<(f64, f64)>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    /// Địa chỉ đã chuẩn hoá.
    pub base_url: String,
    pub models: Vec<RemoteModel>,
}

pub struct ProviderStore {
    file: PathBuf,
    saved: Mutex<Option<Provider>>,
    /// Chỉ hỏi kho mật khẩu một lần mỗi lần mở app.
    key: Mutex<Option<String>>,
}

impl ProviderStore {
    pub fn new(app_data: &Path) -> Self {
        let file = app_data.join("provider.json");
        let saved = fs::read(&file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Self { file, saved: Mutex::new(saved), key: Mutex::default() }
    }

    pub fn saved(&self) -> Option<Provider> {
        lock(&self.saved).clone()
    }

    pub fn active(&self) -> Option<Provider> {
        self.saved().filter(|provider| provider.active)
    }

    /// Nơi trả lời câu hỏi khi đang dùng model của bên thứ ba.
    pub fn endpoint(&self) -> Result<Option<Endpoint>> {
        let Some(provider) = self.active() else { return Ok(None) };
        Ok(Some(Endpoint::remote(&provider.base_url, self.key()?, &provider.model, provider.context)))
    }

    /// Khoá người dùng vừa gõ, hoặc khoá đã lưu nếu vẫn là địa chỉ cũ: không gửi khoá sang nơi khác.
    pub fn key_for(&self, base_url: &str, typed: Option<String>) -> Result<String> {
        if let Some(typed) = typed.map(|key| key.trim().to_string()).filter(|key| !key.is_empty()) {
            return Ok(typed);
        }
        match self.saved() {
            Some(saved) if saved.base_url == base_url => self.key(),
            // LM Studio, Ollama... chạy ngay trên máy này thì không có khoá.
            _ if is_local(base_url) => Ok(String::new()),
            _ => Err(AppError::new("provider_key")),
        }
    }

    fn key(&self) -> Result<String> {
        let mut key = lock(&self.key);
        if key.is_none() {
            let local = self.saved().is_some_and(|provider| is_local(&provider.base_url));
            *key = Some(match entry().and_then(|entry| entry.get_password()) {
                Err(keyring::Error::NoEntry) if local => String::new(),
                found => found.map_err(|e| AppError::new("provider_key").detail(e))?,
            });
        }
        Ok(key.clone().unwrap_or_default())
    }

    pub fn choose(&self, provider: Provider, key: String) -> Result<()> {
        if lock(&self.key).as_ref() != Some(&key) {
            // Không có khoá thì xoá khoá của nơi cũ, kẻo lần mở app sau lại gửi nhầm sang đây.
            if key.is_empty() {
                erase_key()?;
            } else {
                let stored = entry().and_then(|entry| entry.set_password(&key));
                stored.map_err(|e| AppError::new("provider_vault").detail(e))?;
            }
            *lock(&self.key) = Some(key);
        }
        self.write(Some(provider))
    }

    /// Quay về model trên máy nhưng vẫn nhớ địa chỉ và khoá để lần sau bật lại.
    pub fn pause(&self) -> Result<()> {
        let saved = self.saved().map(|provider| Provider { active: false, ..provider });
        self.write(saved)
    }

    pub fn forget(&self) -> Result<()> {
        erase_key()?;
        *lock(&self.key) = None;
        self.write(None)
    }

    fn write(&self, provider: Option<Provider>) -> Result<()> {
        let failed = |e: std::io::Error| AppError::io("internal", &e);
        match &provider {
            Some(provider) => {
                if let Some(dir) = self.file.parent() {
                    fs::create_dir_all(dir).map_err(failed)?;
                }
                fs::write(&self.file, serde_json::to_vec_pretty(provider).unwrap_or_default()).map_err(failed)?;
            }
            None if self.file.exists() => fs::remove_file(&self.file).map_err(failed)?,
            None => {}
        }
        *lock(&self.saved) = provider;
        Ok(())
    }
}

fn entry() -> keyring::Result<keyring::Entry> {
    // Windows đặt tên mục theo tham số đầu, để trình gỡ cài đặt tìm được.
    #[cfg(windows)]
    return keyring::Entry::new_with_target(VAULT, "AskSheet", "api-key");
    #[cfg(not(windows))]
    keyring::Entry::new(VAULT, "api-key")
}

fn erase_key() -> Result<()> {
    match entry().and_then(|entry| entry.delete_credential()) {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(AppError::new("provider_vault").detail(error)),
    }
}

/// Máy chủ chạy ngay trên máy này.
fn is_local(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| ["localhost", "127.0.0.1", "[::1]"].contains(&url.host_str().unwrap_or_default()))
}

/// "https://host/v1/chat/completions" → "https://host/v1". Chỉ nhận https, trừ máy chủ chạy ngay trên máy này.
pub fn clean_url(text: &str) -> Result<String> {
    let invalid = || AppError::new("provider_url");
    let text = text.trim();
    let text = if text.contains("://") { text.to_string() } else { format!("https://{text}") };
    let mut url = Url::parse(&text).map_err(|e| invalid().detail(e))?;
    let host = url.host_str().unwrap_or_default().to_string();
    if host.is_empty() || !(url.scheme() == "https" || url.scheme() == "http" && is_local(url.as_str())) || !url.username().is_empty() {
        return Err(invalid());
    }
    url.set_query(None);
    url.set_fragment(None);
    let path = url.path().trim_end_matches('/');
    let path = ["/chat/completions", "/completions", "/models"].iter().find_map(|end| path.strip_suffix(end)).unwrap_or(path).to_string();
    url.set_path(&path);
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// Hỏi nhà cung cấp có những model nào. Người dùng hay quên "/v1" nên thử thêm.
pub async fn list(base_url: &str, key: &str) -> Result<Catalog> {
    let base = clean_url(base_url)?;
    let mut tried = vec![base.clone()];
    if !base.ends_with("/v1") {
        tried.push(format!("{base}/v1"));
    }
    let mut problem = None;
    for base_url in tried {
        match fetch(&base_url, key).await {
            Ok(models) => return Ok(Catalog { base_url, models }),
            // Sai khoá hay mất mạng thì thử địa chỉ khác cũng vậy.
            Err(error) if error.code != "provider_list" => return Err(error),
            Err(error) => problem = problem.or(Some(error)),
        }
    }
    Err(problem.unwrap_or_else(|| AppError::new("provider_list")))
}

async fn fetch(base_url: &str, key: &str) -> Result<Vec<RemoteModel>> {
    let client = reqwest::Client::new();
    let request = client.get(format!("{base_url}/models")).bearer_auth(key).timeout(Duration::from_secs(20));
    let response = request.send().await.map_err(llm::unreachable)?;
    let status = response.status();
    let body = response.text().await.map_err(llm::unreachable)?;
    if !status.is_success() {
        let error = llm::refused(status.as_u16(), &body);
        return Err(if ["provider_key", "provider_limit", "provider_credit"].contains(&error.code) { error } else { AppError::new("provider_list").detail(body) });
    }
    let models = read_models(&body);
    if models.is_empty() { Err(AppError::new("provider_list").detail(body.chars().take(500).collect::<String>())) } else { Ok(models) }
}

fn read_models(body: &str) -> Vec<RemoteModel> {
    let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let Some(list) = parsed["data"].as_array().or_else(|| parsed["models"].as_array()).or_else(|| parsed.as_array()) else {
        return Vec::new();
    };
    let price = |value: &serde_json::Value| value.as_str().and_then(|text| text.parse::<f64>().ok()).or_else(|| value.as_f64()).map(|v| v * 1e6);
    let mut models: Vec<RemoteModel> = list
        .iter()
        .filter_map(|model| {
            let id = model["id"].as_str().or_else(|| model["name"].as_str())?.to_string();
            let context = ["context_length", "context_window", "max_model_len"].iter().find_map(|name| model[*name].as_u64());
            let price = price(&model["pricing"]["prompt"]).zip(price(&model["pricing"]["completion"]));
            // Model làm hình, tiếng nói, tìm kiếm... không trả lời câu hỏi được.
            let output = model["architecture"]["output_modalities"].as_array();
            let writes = output.is_none_or(|kinds| kinds.iter().any(|kind| kind == "text"));
            let other = ["embed", "rerank", "whisper", "tts", "moderation", "dall-e", "image"].iter().any(|word| id.to_lowercase().contains(word));
            let enough = context.is_none_or(|context| context >= MIN_CONTEXT);
            (writes && !other && enough).then_some(RemoteModel { id, context, price })
        })
        .collect();
    models.sort_by_key(|model| model.id.to_lowercase());
    models.dedup_by(|a, b| a.id == b.id);
    models
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_addresses() {
        for (typed, clean) in [
            ("https://token-api.example.com/v1/chat/completions", "https://token-api.example.com/v1"),
            (" api.example.com/v1/ ", "https://api.example.com/v1"),
            ("https://api.example.com", "https://api.example.com"),
            ("http://localhost:1234/v1", "http://localhost:1234/v1"),
        ] {
            assert_eq!(clean_url(typed).unwrap(), clean);
        }
        // Khoá không được đi qua đường không mã hoá.
        for bad in ["http://api.example.com/v1", "ftp://a.com", "", "https://user:pass@a.com"] {
            assert_eq!(clean_url(bad).unwrap_err().code, "provider_url", "{bad}");
        }
    }

    #[test]
    fn reads_model_lists() {
        let models = read_models(
            r#"{"data":[{"id":"b","context_length":128000,"pricing":{"prompt":"0.00000028","completion":"0.0000012"}},
                {"id":"a"},{"id":"text-embedding-3"},{"id":"tiny","context_length":4096},
                {"id":"draw","architecture":{"output_modalities":["image"]}}]}"#,
        );
        assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        let (read, write) = models[1].price.unwrap();
        assert!((read - 0.28).abs() < 1e-9 && (write - 1.2).abs() < 1e-9 && models[1].context == Some(128_000));
        assert!(read_models("<html>").is_empty());
    }

    /// Đổi địa chỉ mà không gõ khoá mới thì không được gửi khoá cũ sang địa chỉ đó.
    #[test]
    fn never_sends_a_saved_key_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProviderStore::new(dir.path());
        *lock(&store.key) = Some("cu".into());
        let provider = Provider { base_url: "https://a.com/v1".into(), model: "m".into(), context: None, active: true };
        store.write(Some(provider.clone())).unwrap();
        assert_eq!(store.key_for("https://a.com/v1", None).unwrap(), "cu");
        assert_eq!(store.key_for("https://b.com/v1", Some(" ".into())).unwrap_err().code, "provider_key");
        assert_eq!(store.key_for("https://b.com/v1", Some("moi".into())).unwrap(), "moi");
        // Máy chủ trên máy này không cần khoá, và cũng không nhận khoá của nơi khác.
        assert_eq!(store.key_for("http://localhost:1234/v1", None).unwrap(), "");
        assert!(store.key_for("https://localhost.b.com/v1", None).is_err());
        // Khoá không nằm trong file cấu hình, và mở lại app vẫn nhớ lựa chọn.
        assert!(!fs::read_to_string(dir.path().join("provider.json")).unwrap().contains("cu\""));
        assert_eq!(ProviderStore::new(dir.path()).active(), Some(provider));
        store.pause().unwrap();
        assert!(store.active().is_none() && store.saved().is_some());
    }
}
