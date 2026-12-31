//! Vòng đời của sidecar `llama-server`: chạy ngầm, kiểm tra sức khoẻ, dọn khi thoát.

use std::{
    fs,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use serde::Serialize;
use sysinfo::{Pid, ProcessesToUpdate, System};
use tauri::{AppHandle, Emitter};
use tauri_plugin_shell::ShellExt;
use tokio::sync::watch;

use crate::{
    error::{AppError, Result},
    llm::{self, Endpoint},
};

/// Windows: không hiện cửa sổ CMD.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// 8192 cho cấu trúc file, câu hỏi và câu trả lời, cộng phần suy nghĩ.
const CONTEXT_TOKENS: &str = "9216";
/// Ổ đĩa chậm có thể mất vài phút để nạp ~4,7GB lần đầu.
const LOAD_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Status {
    Stopped,
    Starting,
    Ready,
    Failed { detail: String },
}

pub struct Engine {
    app: AppHandle,
    pid_file: PathBuf,
    log_file: PathBuf,
    running: Mutex<Option<Running>>,
    status: watch::Sender<Status>,
}

struct Running {
    child: Child,
    endpoint: Endpoint,
}

impl Engine {
    pub fn new(app: AppHandle, app_data: &Path) -> Arc<Self> {
        Arc::new(Self {
            app,
            pid_file: app_data.join("llama-server.pid"),
            log_file: app_data.join("llama-server.log"),
            running: Mutex::new(None),
            status: watch::Sender::new(Status::Stopped),
        })
    }

    pub fn status(&self) -> Status {
        self.status.borrow().clone()
    }

    pub fn start(self: &Arc<Self>, model: &Path) {
        self.stop();
        self.kill_leftover();
        self.set_status(Status::Starting);
        match self.spawn(model) {
            Ok(running) => {
                let (pid, endpoint) = (running.child.id(), running.endpoint.clone());
                *self.lock() = Some(running);
                let engine = self.clone();
                tauri::async_runtime::spawn(async move { engine.supervise(pid, endpoint).await });
            }
            Err(error) => self.set_status(Status::Failed { detail: error.to_string() }),
        }
    }

    /// Dừng hẳn và đợi tiến trình kết thúc để RAM được trả lại ngay.
    pub fn stop(&self) {
        if let Some(mut running) = self.lock().take() {
            let _ = running.child.kill();
            let _ = running.child.wait();
            let _ = fs::remove_file(&self.pid_file);
        }
        self.set_status(Status::Stopped);
    }

    /// Địa chỉ của AI, đợi nếu model còn đang nạp.
    pub async fn endpoint(&self) -> Result<Endpoint> {
        let mut status = self.status.subscribe();
        let settled = status
            .wait_for(|status| *status != Status::Starting)
            .await
            .map_err(|e| AppError::new("engine_failed").detail(e))?
            .clone();
        match settled {
            Status::Ready => {
                let running = self.lock();
                running.as_ref().map(|r| r.endpoint.clone()).ok_or_else(|| AppError::new("engine_stopped"))
            }
            Status::Failed { detail } => Err(AppError::new("engine_failed").detail(detail)),
            _ => Err(AppError::new("engine_stopped")),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Running>> {
        self.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn set_status(&self, status: Status) {
        let changed = self.status.send_if_modified(|current| {
            let changed = *current != status;
            current.clone_from(&status);
            changed
        });
        if changed {
            let _ = self.app.emit("engine-status", status);
        }
    }

    fn spawn(&self, model: &Path) -> std::result::Result<Running, Box<dyn std::error::Error>> {
        // Hỏi hệ điều hành một port trống thay vì đặt cứng, tránh đụng ứng dụng khác.
        let port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
        let endpoint = Endpoint::new(port);
        if let Some(dir) = self.log_file.parent() {
            fs::create_dir_all(dir)?;
        }
        let log = fs::File::create(&self.log_file)?;

        let mut command: Command = self.app.shell().sidecar("llama-server")?.into();
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("LLAMA_") {
                command.env_remove(name);
            }
        }
        command
            .arg("--model")
            .arg(model)
            .args(["--host", "127.0.0.1", "--port", &port.to_string()])
            .args(["--ctx-size", CONTEXT_TOKENS, "--parallel", "1"])
            // Mặc định cache prompt chiếm tới 8GB RAM.
            .args(["--cache-ram", "0", "--no-ui", "--offline"])
            .args(["--reasoning-budget", llm::THINKING_TOKENS])
            // Qua biến môi trường để khoá không lộ trong danh sách tiến trình.
            .env("LLAMA_API_KEY", &endpoint.api_key)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);

        let child = command.spawn()?;
        let _ = fs::write(&self.pid_file, child.id().to_string());
        Ok(Running { child, endpoint })
    }

    /// Đợi model nạp xong rồi canh chừng: tiến trình chết lúc nào thì báo lúc đó.
    async fn supervise(self: Arc<Self>, pid: u32, endpoint: Endpoint) {
        let started = Instant::now();
        let mut ready = false;
        loop {
            {
                let mut running = self.lock();
                let Some(current) = running.as_mut().filter(|r| r.child.id() == pid) else { return };
                if let Ok(Some(exit)) = current.child.try_wait() {
                    *running = None;
                    drop(running);
                    let _ = fs::remove_file(&self.pid_file);
                    self.set_status(Status::Failed { detail: format!("{exit}\n{}", self.log_tail()) });
                    return;
                }
            }
            if !ready && endpoint.is_healthy().await {
                ready = true;
                // stop() có thể vừa chạy trong lúc chờ phản hồi.
                if self.lock().as_ref().is_some_and(|r| r.child.id() == pid) {
                    self.set_status(Status::Ready);
                }
            }
            if !ready && started.elapsed() > LOAD_TIMEOUT {
                self.stop();
                self.set_status(Status::Failed { detail: format!("Timed out loading the model\n{}", self.log_tail()) });
                return;
            }
            tokio::time::sleep(Duration::from_millis(if ready { 2000 } else { 400 })).await;
        }
    }

    fn log_tail(&self) -> String {
        let log = fs::read(&self.log_file).unwrap_or_default();
        let log = String::from_utf8_lossy(&log);
        let lines: Vec<&str> = log.lines().collect();
        lines[lines.len().saturating_sub(15)..].join("\n")
    }

    /// Lần trước app bị tắt đột ngột (mất điện, bị kill) thì `llama-server` cũ có thể
    /// vẫn chiếm vài GB RAM. Chỉ kill khi đúng là tiến trình đó.
    fn kill_leftover(&self) {
        let Some(pid) = fs::read_to_string(&self.pid_file).ok().and_then(|text| text.trim().parse().ok()) else {
            return;
        };
        let pid = Pid::from_u32(pid);
        let Ok(mut system) = System::new() else { return };
        system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
        if let Some(process) = system.process(pid) {
            if process.name().to_string_lossy().starts_with("llama-server") {
                process.kill();
                process.wait();
            }
        }
        let _ = fs::remove_file(&self.pid_file);
    }
}
