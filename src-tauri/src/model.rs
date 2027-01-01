//! Tìm, tải và kiểm tra file model `.gguf`.

use std::{
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use futures_util::StreamExt;
use reqwest::{header, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::error::{AppError, Result};

pub const FILE_NAME: &str = "gemma-4-E4B-it-Q4_K_M.gguf";
/// Gemma 4 E4B của Google, bản nén của Unsloth. Ghim theo commit để file không đổi ngoài ý muốn.
pub const SOURCE: Source = Source {
    url: "https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/bfc15c382204943c3a8fff0c750b94ae2364d7a3/gemma-4-E4B-it-Q4_K_M.gguf",
    size: 4_977_171_584,
    sha256: "85a896a047553e842f25297ee5b031d64ff30147d9c4af17b1e4b394cd1fab87",
};
/// Trang của model, để hiển thị cho người dùng.
const SOURCE_PAGE: &str = "https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF";
/// Số lần mất mạng liên tiếp (không tải thêm được byte nào) trước khi báo lỗi.
const MAX_STALLS: u32 = 5;

#[derive(Clone, Copy)]
pub struct Source {
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub phase: Phase,
    pub done: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Downloading,
    Reconnecting,
    Verifying,
}

/// Model đang dùng, để hiện trong Cài đặt.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ModelInfo {
    pub name: String,
    size: u64,
    path: PathBuf,
    /// Nơi app đã tải về; `None` nếu là file có sẵn trên máy.
    source: Option<&'static str>,
    /// Người dùng đã tự chọn file này thay cho model mặc định.
    chosen: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Settings {
    model_path: Option<PathBuf>,
}

pub struct ModelStore {
    dir: PathBuf,
}

impl ModelStore {
    pub fn new(app_data: &Path) -> Self {
        Self { dir: app_data.join("models") }
    }

    pub fn download_path(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    fn settings_path(&self) -> PathBuf {
        self.dir.join("settings.json")
    }

    /// Thứ tự ưu tiên: file người dùng tự chọn → file đã tải → file đặt cạnh ứng dụng.
    pub fn locate(&self) -> Option<PathBuf> {
        let mut places = vec![self.dir.clone()];
        places.extend(beside_app());
        self.chosen()
            .into_iter()
            .chain(places.iter().filter_map(|dir| find_in(dir)))
            .find(|path| check_header(path).is_ok())
    }

    fn chosen(&self) -> Option<PathBuf> {
        let bytes = std::fs::read(self.settings_path()).ok()?;
        serde_json::from_slice::<Settings>(&bytes).ok()?.model_path
    }

    /// Bỏ file tự chọn, quay về model mặc định. Không xoá file nào của người dùng.
    pub fn use_default(&self) -> Result<()> {
        match std::fs::remove_file(self.settings_path()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(AppError::io("download_disk", &e)),
            _ => Ok(()),
        }
    }

    pub fn current(&self) -> Option<ModelInfo> {
        let path = self.locate()?;
        Some(ModelInfo {
            name: path.file_stem()?.to_string_lossy().into_owned(),
            size: std::fs::metadata(&path).ok()?.len(),
            source: (path == self.download_path()).then_some(SOURCE_PAGE),
            chosen: self.chosen().as_ref() == Some(&path),
            path,
        })
    }

    /// Ghi nhớ file `.gguf` có sẵn, không sao chép.
    pub fn choose(&self, path: &Path) -> Result<()> {
        check_header(path)?;
        let settings = Settings { model_path: Some(path.to_path_buf()) };
        let bytes = serde_json::to_vec_pretty(&settings).map_err(|e| AppError::new("model_invalid").detail(e))?;
        std::fs::create_dir_all(&self.dir)
            .and_then(|()| std::fs::write(self.settings_path(), bytes))
            .map_err(|e| AppError::io("download_failed", &e))
    }
}

/// Thư mục chứa ứng dụng (và thư mục con `models`). Trên macOS còn tính cả nơi đặt file .app.
fn beside_app() -> Vec<PathBuf> {
    let Ok(exe) = std::env::current_exe() else { return Vec::new() };
    let bundle = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app"));
    [exe.parent(), bundle.and_then(Path::parent)]
        .into_iter()
        .flatten()
        .flat_map(|dir| [dir.to_path_buf(), dir.join("models")])
        .collect()
}

/// Ưu tiên đúng tên model; nếu không có thì nhận bất kỳ file `.gguf` nào trong thư mục.
fn find_in(dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gguf")))
        .collect();
    found.sort_by_key(|path| {
        let expected = path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(FILE_NAME));
        (!expected, path.clone())
    });
    found.into_iter().next()
}

fn check_header(path: &Path) -> Result<()> {
    let mut magic = [0; 4];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .map_err(|e| AppError::io("model_invalid", &e))?;
    if &magic == b"GGUF" { Ok(()) } else { Err(AppError::new("model_invalid")) }
}

/// Tải model, tự nối lại khi rớt mạng và tải tiếp phần còn thiếu ở lần sau.
pub async fn download(
    source: Source,
    target: &Path,
    cancel: &CancellationToken,
    progress: impl Fn(Progress) + Send + Sync + 'static,
) -> Result<()> {
    let part = target.with_extension("gguf.part");
    if let Some(dir) = target.parent() {
        tokio::fs::create_dir_all(dir).await.map_err(|e| AppError::io("download_failed", &e))?;
    }
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| AppError::new("download_failed").detail(e))?;

    let mut stalls = 0;
    loop {
        let before = part_size(&part).await;
        if before >= source.size {
            break;
        }
        let attempt = tokio::select! {
            () = cancel.cancelled() => return Err(AppError::new("cancelled")),
            attempt = fetch(&client, source, &part, before, &progress) => attempt,
        };
        let Err(error) = attempt else { continue };
        if error.code != "download_failed" {
            return Err(error);
        }
        let done = part_size(&part).await;
        stalls = if done > before { 1 } else { stalls + 1 };
        if stalls >= MAX_STALLS {
            return Err(error);
        }
        progress(Progress { phase: Phase::Reconnecting, done, total: source.size });
        tokio::select! {
            () = cancel.cancelled() => return Err(AppError::new("cancelled")),
            () = tokio::time::sleep(Duration::from_secs(u64::from(stalls) * 2)) => {}
        }
    }

    let checked = part.clone();
    let matches = tokio::task::spawn_blocking(move || verify(&checked, source, &progress))
        .await
        .map_err(|e| AppError::new("download_failed").detail(e))?
        .map_err(|e| AppError::io("download_failed", &e))?;
    if !matches {
        // File hỏng thì tải tiếp cũng vô ích: xoá để lần sau tải lại từ đầu.
        let _ = tokio::fs::remove_file(&part).await;
        return Err(AppError::new("download_corrupt"));
    }
    tokio::fs::rename(&part, target).await.map_err(|e| AppError::io("download_failed", &e))
}

async fn part_size(part: &Path) -> u64 {
    tokio::fs::metadata(part).await.map_or(0, |meta| meta.len())
}

async fn fetch(
    client: &reqwest::Client,
    source: Source,
    part: &Path,
    offset: u64,
    progress: &impl Fn(Progress),
) -> Result<()> {
    let network = |e: reqwest::Error| AppError::new("download_failed").detail(format!("{e:?}"));
    let disk = |e: std::io::Error| AppError::io("download_disk", &e);

    let mut request = client.get(source.url);
    if offset > 0 {
        request = request.header(header::RANGE, format!("bytes={offset}-"));
    }
    let response = request.send().await.and_then(|r| r.error_for_status()).map_err(network)?;
    let resumed = response.status() == StatusCode::PARTIAL_CONTENT;
    let mut done = if resumed { offset } else { 0 };
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(resumed)
        .truncate(!resumed)
        .open(part)
        .await
        .map_err(disk)?;

    let mut body = response.bytes_stream();
    let mut reported: Option<Instant> = None;
    let mut outcome = Ok(());
    while let Some(chunk) = body.next().await {
        match chunk {
            Ok(chunk) => {
                file.write_all(&chunk).await.map_err(disk)?;
                done += chunk.len() as u64;
            }
            Err(error) => {
                outcome = Err(network(error));
                break;
            }
        }
        if reported.is_none_or(|at| at.elapsed() > Duration::from_millis(250)) {
            reported = Some(Instant::now());
            progress(Progress { phase: Phase::Downloading, done, total: source.size });
        }
    }
    file.flush().await.map_err(disk)?;
    if outcome.is_ok() && done < source.size {
        outcome = Err(AppError::new("download_failed").detail("Kết nối bị ngắt giữa chừng"));
    }
    outcome
}

fn verify(path: &Path, source: Source, progress: &impl Fn(Progress)) -> std::io::Result<bool> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 4 << 20];
    let (mut done, mut reported) = (0u64, 0u64);
    progress(Progress { phase: Phase::Verifying, done, total: source.size });
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        done += read as u64;
        if done - reported > 64 << 20 {
            reported = done;
            progress(Progress { phase: Phase::Verifying, done, total: source.size });
        }
    }
    let hex: String = hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(done == source.size && hex == source.sha256)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::{io::AsyncReadExt, net::TcpListener};

    const BODY: &[u8] = b"GGUF0123456789";
    const BODY_SHA: &str = "9c2f58908c1053288aaf85cc74080487daa42b811916e5cf6275a6512afc5779";

    /// Máy chủ giả: lần đầu ngắt kết nối giữa chừng, các lần sau trả đúng phần được yêu cầu.
    async fn flaky_server(ranges: Arc<Mutex<Vec<Option<usize>>>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/m.gguf", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 4096];
                let n = socket.read(&mut request).await.unwrap();
                let text = String::from_utf8_lossy(&request[..n]).to_lowercase();
                let start = text
                    .split("range: bytes=")
                    .nth(1)
                    .and_then(|rest| rest.split('-').next()?.parse::<usize>().ok());
                let first = ranges.lock().unwrap().is_empty();
                ranges.lock().unwrap().push(start);
                let rest = &BODY[start.unwrap_or(0)..];
                let status = if start.is_some() { "206 Partial Content" } else { "200 OK" };
                let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", rest.len());
                socket.write_all(head.as_bytes()).await.unwrap();
                socket.write_all(if first { &rest[..6] } else { rest }).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });
        url
    }

    fn source(url: String, sha256: &'static str) -> Source {
        Source { url: url.leak(), size: BODY.len() as u64, sha256 }
    }

    #[tokio::test]
    async fn resumes_after_connection_drops() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("models").join(FILE_NAME);
        let ranges = Arc::new(Mutex::new(Vec::new()));
        let url = flaky_server(ranges.clone()).await;
        download(source(url, BODY_SHA), &target, &CancellationToken::new(), |_| {}).await.unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), BODY);
        assert_eq!(*ranges.lock().unwrap(), [None, Some(6)]);
        assert_eq!(ModelStore::new(dir.path()).locate(), Some(target));
    }

    #[tokio::test]
    async fn rejects_corrupt_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join(FILE_NAME);
        let url = flaky_server(Arc::default()).await;
        let error = download(source(url, "00"), &target, &CancellationToken::new(), |_| {}).await.unwrap_err();
        assert_eq!(error.code, "download_corrupt");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn prefers_expected_model_and_ignores_fakes() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: &[u8]| std::fs::write(dir.path().join(name), bytes).unwrap();
        write("a.gguf", b"GGUFxxxx");
        write(&FILE_NAME.to_lowercase(), b"GGUFxxxx");
        assert_eq!(find_in(dir.path()).unwrap(), dir.path().join(FILE_NAME.to_lowercase()));
        write("fake.gguf", b"<html>");
        assert_eq!(check_header(&dir.path().join("fake.gguf")).unwrap_err().code, "model_invalid");
    }

    #[test]
    fn switches_to_another_model_and_back() {
        let dir = tempfile::tempdir().unwrap();
        let store = ModelStore::new(dir.path());
        std::fs::create_dir_all(dir.path().join("models")).unwrap();
        std::fs::write(store.download_path(), b"GGUF default").unwrap();
        let other = dir.path().join("Khac-3B.gguf");
        std::fs::write(&other, b"GGUFx").unwrap();
        assert_eq!(store.current().unwrap().source, Some(SOURCE_PAGE));

        store.choose(&other).unwrap();
        let info = store.current().unwrap();
        assert_eq!((info.name.as_str(), info.size, info.source, info.chosen), ("Khac-3B", 5, None, true));
        store.use_default().unwrap();
        store.use_default().unwrap();
        assert_eq!(store.locate(), Some(store.download_path()));
        assert!(other.exists());
    }
}
