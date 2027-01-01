//! Cho biết AI chạy bằng GPU hay CPU và soạn báo cáo kỹ thuật để người dùng gửi khi cần hỗ trợ.
//! Báo cáo chỉ nói về máy và AI, không có câu hỏi hay dữ liệu trong file.

use std::fmt::Write;

use serde::Serialize;
use sysinfo::{CpuRefreshKind, System};

use crate::llm::Speed;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Device {
    /// Tên GPU; không có nghĩa là đang chạy bằng CPU.
    pub gpu: Option<String>,
    /// Vì sao app phải bỏ GPU để chạy bằng CPU.
    pub gpu_problem: Option<String>,
}

/// Đọc tên GPU từ nhật ký của llama-server, vd
/// "using device Vulkan0 (Intel(R) Arc(TM) 130T GPU (16GB)) (0000:00:02.0) - 17000 MiB free".
pub fn gpu_name(log: &str) -> Option<String> {
    let names: Vec<&str> = log
        .lines()
        .filter_map(|line| {
            let (_, device) = line.split_once("using device ")?;
            let (_, name) = device.split_once(" (")?;
            Some(name.rsplit_once(") (")?.0)
        })
        .collect();
    (!names.is_empty()).then(|| names.join(" + "))
}

/// Viết bằng tiếng Anh vì báo cáo thường được dán vào GitHub.
/// `device` không có nghĩa là AI chưa chạy; `problem` là lỗi kỹ thuật gần nhất.
pub fn report(
    version: &str,
    model: Option<&str>,
    device: Option<&Device>,
    speed: Option<Speed>,
    problem: Option<&str>,
) -> String {
    let mut text = format!("AskSheet {version}\nOS: {}\n", System::long_os_version().unwrap_or_default());
    if let Ok(mut system) = System::new() {
        system.refresh_cpu_list(CpuRefreshKind::nothing());
        system.refresh_memory();
        let cpus = system.cpus();
        let brand = cpus.first().map(|cpu| cpu.brand().trim()).unwrap_or_default();
        let _ = writeln!(text, "CPU: {brand} ({} threads)", cpus.len());
        let gb = |bytes: u64| bytes as f64 / f64::from(1 << 30);
        let (total, free) = (gb(system.total_memory()), gb(system.available_memory()));
        let _ = writeln!(text, "RAM: {total:.1} GB, {free:.1} GB available");
    }
    let runs_on = device.map_or("nothing, it is not running", |device| device.gpu.as_deref().unwrap_or("CPU"));
    let _ = writeln!(text, "AI runs on: {runs_on}");
    if let Some(model) = model {
        let _ = writeln!(text, "Model: {model}");
    }
    if let Some(Speed { read, write }) = speed {
        let _ = writeln!(text, "Speed: reads {read:.0} tokens/s, writes {write:.1} tokens/s");
    }
    if let Some(problem) = problem {
        let _ = writeln!(text, "Problem:\n{problem}");
    }
    text.trim_end().to_string()
}

/// Nhật ký có đường dẫn chứa tên người dùng của máy.
pub fn hide_home(text: &str, home: &str) -> String {
    if home.len() < 2 {
        return text.to_string();
    }
    text.replace(home, "~")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_gpu_name() {
        let intel = "0.00.4 I load: x\n0.00.5 I llama_prepare_model_devices: using device Vulkan0 (Intel(R) Arc(TM) 130T GPU (16GB)) (0000:00:02.0) - 17000 MiB free\n";
        assert_eq!(gpu_name(intel).as_deref(), Some("Intel(R) Arc(TM) 130T GPU (16GB)"));
        let mac = "using device MTL0 (Apple M1) (unknown id) - 12123 MiB free";
        assert_eq!(gpu_name(mac).as_deref(), Some("Apple M1"));
        assert_eq!(gpu_name("load_tensors: offloaded 43/43 layers to GPU"), None);
    }

    #[test]
    fn report_covers_the_machine_and_the_ai() {
        let device = Device { gpu: None, gpu_problem: None };
        let speed = Speed { read: 245.4, write: 12.34 };
        let text = report("0.1.9", Some("gemma"), Some(&device), Some(speed), Some("exit code 1"));
        for part in ["AskSheet 0.1.9", "RAM: ", "AI runs on: CPU", "reads 245 tokens/s, writes 12.3 tokens/s", "exit code 1"] {
            assert!(text.contains(part), "{part}\n{text}");
        }
        assert_eq!(hide_home(r"C:\Users\Lan\AppData\x.gguf", r"C:\Users\Lan"), r"~\AppData\x.gguf");
    }
}
