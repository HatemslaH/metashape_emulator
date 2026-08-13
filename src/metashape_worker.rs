//! Spawns Agisoft Metashape and streams structured progress from `worker.py`.
//!
//! IPC: Rust writes `job.json`, runs `metashape.exe -r worker.py <job.json>`,
//! then parses stdout lines: `STATUS:`, `PROGRESS:` (overall 0..100), `SUCCESS:`, `ERROR:`.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub type ProgressHook = Box<dyn FnMut(WorkerEvent) + Send>;

#[derive(Debug, Clone)]
pub enum WorkerEvent {
    Status(String),
    Progress(f32),
    Success(String),
    Error(String),
    Log(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QualityPreset {
    Lowest,
    Low,
    Medium,
    High,
    Ultra,
}

impl QualityPreset {
    pub const ALL: [QualityPreset; 5] = [
        Self::Lowest,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::Ultra,
    ];

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Lowest => "Самое низкое (быстро)",
            Self::Low => "Низкое",
            Self::Medium => "Среднее",
            Self::High => "Высокое",
            Self::Ultra => "Ультра (медленно)",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lowest => "lowest",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Ultra => "ultra",
        }
    }

    pub fn params(self) -> (u32, u32, u32) {
        match self {
            Self::Lowest => (8, 16, 20_000),
            Self::Low => (4, 8, 50_000),
            Self::Medium => (2, 4, 200_000),
            Self::High => (1, 2, 500_000),
            Self::Ultra => (0, 1, 1_000_000),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FilterMode {
    None,
    Mild,
    Moderate,
    Aggressive,
}

impl FilterMode {
    pub const ALL: [FilterMode; 4] = [Self::None, Self::Mild, Self::Moderate, Self::Aggressive];

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::None => "Без фильтра",
            Self::Mild => "Мягкий",
            Self::Moderate => "Средний",
            Self::Aggressive => "Агрессивный",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Mild => "mild",
            Self::Moderate => "moderate",
            Self::Aggressive => "aggressive",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct JobConfig {
    pub photos: Vec<String>,
    pub output: String,
    pub align_downscale: u32,
    pub depth_downscale: u32,
    pub face_count: u32,
    pub filter_mode: String,
    pub use_gpu: bool,
    pub cpu_enable: bool,
}

impl JobConfig {
    pub fn from_preset(
        photos: Vec<String>,
        output: String,
        quality: QualityPreset,
        filter: FilterMode,
        use_gpu: bool,
        cpu_enable: bool,
    ) -> Self {
        let (align_downscale, depth_downscale, face_count) = quality.params();
        Self {
            photos,
            output,
            align_downscale,
            depth_downscale,
            face_count,
            filter_mode: filter.as_str().to_string(),
            use_gpu,
            cpu_enable,
        }
    }
}

pub const CANCELLED_MSG: &str = "cancelled";

fn metashape_exe() -> PathBuf {
    env::var_os("METASHAPE_EXE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("metashape.exe"))
}

fn worker_script() -> Result<PathBuf, String> {
    if let Some(path) = env::var_os("METASHAPE_WORKER_SCRIPT") {
        return Ok(PathBuf::from(path));
    }
    if let Ok(manifest_dir) = env::var("CARGO_MANIFEST_DIR") {
        let candidate = Path::new(&manifest_dir).join("worker.py");
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    let candidate = PathBuf::from("worker.py");
    if candidate.is_file() {
        return Ok(candidate);
    }
    Err("worker.py not found. Set METASHAPE_WORKER_SCRIPT.".into())
}

fn write_job_file(config: &JobConfig) -> Result<PathBuf, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = env::temp_dir().join(format!("metashape_job_{nanos}.json"));
    let json = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| format!("failed to write job json: {e}"))?;
    Ok(path)
}

pub async fn create_3d_model_with_config(
    config: JobConfig,
    on_event: Option<ProgressHook>,
    cancel: CancellationToken,
) -> Result<String, String> {
    if config.photos.is_empty() {
        return Err("photos must not be empty".into());
    }
    if config.output.trim().is_empty() {
        return Err("output must not be empty".into());
    }

    let script = worker_script()?;
    let exe = metashape_exe();
    let job_path = write_job_file(&config)?;

    let mut child = Command::new(&exe)
        .arg("-r")
        .arg(&script)
        .arg(&job_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            let _ = std::fs::remove_file(&job_path);
            format!(
                "failed to spawn Metashape at '{}': {e}. Set METASHAPE_EXE if needed.",
                exe.display()
            )
        })?;

    let result = run_child_until_done(&mut child, on_event, cancel).await;
    let _ = std::fs::remove_file(&job_path);
    result
}

async fn run_child_until_done(
    child: &mut tokio::process::Child,
    mut on_event: Option<ProgressHook>,
    cancel: CancellationToken,
) -> Result<String, String> {
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "failed to capture Metashape stdout".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "failed to capture Metashape stderr".to_string())?;

    let mut stdout_lines = BufReader::new(stdout).lines();
    let (stderr_tx, mut stderr_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if stderr_tx.send(line).is_err() {
                break;
            }
        }
    });

    let mut final_path: Option<String> = None;
    let mut protocol_error: Option<String> = None;
    let mut stderr_buf = String::new();
    let mut stderr_done = false;

    loop {
        tokio::select! {
            biased;

            _ = cancel.cancelled() => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                if let Some(hook) = on_event.as_mut() {
                    hook(WorkerEvent::Status("Отменено".into()));
                    hook(WorkerEvent::Log("Задача отменена пользователем".into()));
                }
                return Err(CANCELLED_MSG.into());
            }

            line = stdout_lines.next_line() => {
                let line = match line {
                    Ok(Some(l)) => l,
                    Ok(None) => break,
                    Err(e) => return Err(format!("error reading Metashape stdout: {e}")),
                };
                let event = parse_protocol_line(&line);
                if let Some(hook) = on_event.as_mut() {
                    hook(event.clone());
                }
                match event {
                    WorkerEvent::Success(path) => final_path = Some(path),
                    WorkerEvent::Error(message) => protocol_error = Some(message),
                    _ => {}
                }
            }

            maybe_err = stderr_rx.recv(), if !stderr_done => {
                match maybe_err {
                    Some(line) => {
                        if !stderr_buf.is_empty() {
                            stderr_buf.push('\n');
                        }
                        stderr_buf.push_str(&line);
                        if let Some(hook) = on_event.as_mut() {
                            hook(WorkerEvent::Log(format!("stderr: {line}")));
                        }
                    }
                    None => stderr_done = true,
                }
            }
        }
    }

    // Drain remaining stderr
    while let Ok(line) = stderr_rx.try_recv() {
        if !stderr_buf.is_empty() {
            stderr_buf.push('\n');
        }
        stderr_buf.push_str(&line);
    }

    if cancel.is_cancelled() {
        return Err(CANCELLED_MSG.into());
    }

    let status = child
        .wait()
        .await
        .map_err(|e| format!("failed waiting for Metashape process: {e}"))?;

    if let Some(message) = protocol_error {
        return Err(format_failure(
            "worker reported ERROR",
            &message,
            &stderr_buf,
        ));
    }
    if !status.success() {
        if cancel.is_cancelled() {
            return Err(CANCELLED_MSG.into());
        }
        let code = status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".into());
        return Err(format_failure(
            &format!("Metashape exited with status {code}"),
            "no SUCCESS line received",
            &stderr_buf,
        ));
    }
    final_path.ok_or_else(|| {
        format_failure(
            "Metashape finished without SUCCESS",
            "stdout closed before SUCCESS:<path>",
            &stderr_buf,
        )
    })
}

fn parse_protocol_line(line: &str) -> WorkerEvent {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix("PROGRESS:") {
        WorkerEvent::Progress(rest.trim().parse::<f32>().unwrap_or(0.0))
    } else if let Some(rest) = line.strip_prefix("STATUS:") {
        WorkerEvent::Status(rest.to_string())
    } else if let Some(rest) = line.strip_prefix("SUCCESS:") {
        WorkerEvent::Success(rest.to_string())
    } else if let Some(rest) = line.strip_prefix("ERROR:") {
        WorkerEvent::Error(rest.to_string())
    } else {
        WorkerEvent::Log(line.to_string())
    }
}

fn format_failure(summary: &str, detail: &str, stderr: &str) -> String {
    if stderr.trim().is_empty() {
        format!("{summary}: {detail}")
    } else {
        format!("{summary}: {detail}\n--- stderr ---\n{stderr}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_protocol() {
        assert!(matches!(
            parse_protocol_line("PROGRESS:45.2"),
            WorkerEvent::Progress(v) if (v - 45.2).abs() < f32::EPSILON
        ));
        assert!(matches!(
            parse_protocol_line("STATUS:Построение карт глубины"),
            WorkerEvent::Status(s) if s == "Построение карт глубины"
        ));
    }

    #[test]
    fn medium_preset_params() {
        assert_eq!(QualityPreset::Medium.params(), (2, 4, 200_000));
    }
}
