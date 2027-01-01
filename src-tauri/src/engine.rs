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
    diagnostics::{self, Device},
    error::{AppError, Result},
    llm::{self, Endpoint, Speed},
};

/// Windows: không hiện cửa sổ CMD.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// 8192 cho cấu trúc file, câu hỏi và câu trả lời, cộng phần suy nghĩ.
const CONTEXT_TOKENS: &str = "9216";
/// Nhớ phần cấu trúc file đã đọc để câu hỏi sau khỏi đọc lại: trên file nhiều Sheet, M1 giảm từ 14,6 xuống 3,1 giây.
/// Mặc định của llama-server lên tới 8GB RAM.
const PROMPT_CACHE_MB: &str = "1024";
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Compute {
    /// llama-server tự chọn GPU nếu máy có.
    Auto,
    Cpu,
}

pub struct Engine {
    app: AppHandle,
    pid_file: PathBuf,
    log_file: PathBuf,
    running: Mutex<Option<Running>>,
    status: watch::Sender<Status>,
    /// Lý do kỹ thuật khi GPU hỏng và app phải chuyển sang CPU.
    gpu_problem: Mutex<Option<String>>,
    speed: Mutex<Option<Speed>>,
}

struct Running {
    child: Child,
    endpoint: Endpoint,
    compute: Compute,
}

impl Engine {
    pub fn new(app: AppHandle, app_data: &Path) -> Arc<Self> {
        Arc::new(Self {
            app,
            pid_file: app_data.join("llama-server.pid"),
            log_file: app_data.join("llama-server.log"),
            running: Mutex::new(None),
            status: watch::Sender::new(Status::Stopped),
            gpu_problem: Mutex::default(),
            speed: Mutex::default(),
        })
    }

    pub fn status(&self) -> Status {
        self.status.borrow().clone()
    }

    /// Lần nào cũng thử GPU trước: driver có thể đã được cập nhật.
    pub fn start(self: &Arc<Self>, model: &Path) {
        self.stop();
        self.kill_leftover();
        *lock(&self.gpu_problem) = None;
        *lock(&self.speed) = None;
        self.set_status(Status::Starting);
        match self.spawn(model, Compute::Auto) {
            Ok(running) => {
                let (pid, endpoint) = (running.child.id(), running.endpoint.clone());
                *self.lock() = Some(running);
                let (engine, model) = (self.clone(), model.to_path_buf());
                tauri::async_runtime::spawn(async move { engine.supervise(pid, endpoint, model).await });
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

    /// Dùng model của bên thứ ba: tắt AI trên máy để trả lại RAM và GPU, app vẫn sẵn sàng nhận câu hỏi.
    pub fn unload(&self) {
        self.stop();
        self.kill_leftover();
        self.set_status(Status::Ready);
    }

    /// AI đang chạy bằng gì; chưa biết khi model còn đang nạp.
    pub fn device(&self) -> Option<Device> {
        if self.status() != Status::Ready || self.lock().is_none() {
            return None;
        }
        let log = fs::read(&self.log_file).unwrap_or_default();
        let gpu = diagnostics::gpu_name(&String::from_utf8_lossy(&log));
        Some(Device { gpu, gpu_problem: lock(&self.gpu_problem).clone() })
    }

    pub async fn measure(&self) -> Result<Speed> {
        let speed = self.endpoint().await?.measure().await?;
        *lock(&self.speed) = Some(speed);
        Ok(speed)
    }

    /// Gọi khi AI vừa trả lỗi: GPU hỏng mà tiến trình còn sống thì tắt nó đi để `supervise` chạy lại bằng CPU.
    pub async fn recover(&self) {
        let current = self.lock().as_ref().map(|r| (r.child.id(), r.endpoint.clone(), r.compute));
        let Some((pid, endpoint, Compute::Auto)) = current else { return };
        if self.status() != Status::Ready || endpoint.can_answer().await {
            return;
        }
        if let Some(running) = self.lock().as_mut().filter(|r| r.child.id() == pid) {
            let _ = running.child.kill();
        }
    }

    pub fn speed(&self) -> Option<Speed> {
        *lock(&self.speed)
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
        lock(&self.running)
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

    fn spawn(&self, model: &Path, compute: Compute) -> std::result::Result<Running, Box<dyn std::error::Error>> {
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
            .args(["--cache-ram", PROMPT_CACHE_MB, "--no-ui", "--offline"])
            // Mức 4 mới ghi tên GPU đang dùng; không mức nào dưới 5 ghi nội dung câu hỏi.
            .args(["--log-verbosity", "4"])
            .args(["--reasoning-budget", llm::THINKING_TOKENS])
            // Qua biến môi trường để khoá không lộ trong danh sách tiến trình.
            .env("LLAMA_API_KEY", &endpoint.api_key)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        if compute == Compute::Cpu {
            command.args(["--device", "none"]);
        }
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);

        let child = command.spawn()?;
        let _ = fs::write(&self.pid_file, child.id().to_string());
        Ok(Running { child, endpoint, compute })
    }

    /// Đợi model nạp xong rồi canh chừng: GPU làm chết tiến trình thì chạy lại bằng CPU, CPU cũng chết thì báo lỗi.
    async fn supervise(self: Arc<Self>, mut pid: u32, mut endpoint: Endpoint, model: PathBuf) {
        let mut started = Instant::now();
        let mut ready = false;
        loop {
            {
                let mut running = self.lock();
                let Some(current) = running.as_mut().filter(|r| r.child.id() == pid) else { return };
                let problem = match current.child.try_wait() {
                    Ok(Some(exit)) => Some(exit.to_string()),
                    _ if !ready && started.elapsed() > LOAD_TIMEOUT => {
                        let _ = current.child.kill();
                        let _ = current.child.wait();
                        Some("Timed out loading the model".to_string())
                    }
                    _ => None,
                };
                if let Some(problem) = problem {
                    let compute = current.compute;
                    let detail = format!("{problem}\n{}", self.log_tail());
                    *running = None;
                    let _ = fs::remove_file(&self.pid_file);
                    // Vẫn giữ khoá `running` để stop() không chen vào giữa rồi bỏ sót tiến trình mới.
                    let retried = (compute == Compute::Auto).then(|| self.spawn(&model, Compute::Cpu));
                    let Some(Ok(next)) = retried else {
                        self.set_status(Status::Failed { detail });
                        return;
                    };
                    *lock(&self.gpu_problem) = Some(detail);
                    *lock(&self.speed) = None;
                    (pid, endpoint) = (next.child.id(), next.endpoint.clone());
                    (started, ready) = (Instant::now(), false);
                    *running = Some(next);
                    self.set_status(Status::Starting);
                }
            }
            if !ready && endpoint.is_healthy().await {
                ready = true;
                // stop() có thể vừa chạy trong lúc chờ phản hồi.
                if self.lock().as_ref().is_some_and(|r| r.child.id() == pid) {
                    self.set_status(Status::Ready);
                }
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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}
