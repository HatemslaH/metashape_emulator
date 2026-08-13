//! In-memory job registry shared by UI and HTTP API.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::library::allocate_unique_model_path;
use crate::metashape_worker::{
    CANCELLED_MSG, FilterMode, JobConfig, QualityPreset, WorkerEvent, create_3d_model_with_config,
};
use crate::photos::list_images_in_dir;

const MAX_LOG_LINES: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
#[allow(dead_code)] // `queued` reserved for future multi-job queue / OpenAPI parity
pub enum JobState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelling,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobSnapshot {
    pub job_id: String,
    pub status: JobState,
    pub progress: f32,
    pub stage: String,
    pub log: Vec<String>,
    pub result_path: Option<String>,
    pub error: Option<String>,
    pub photo_count: usize,
}

/// Lightweight row for listing all jobs (no log buffer).
#[derive(Debug, Clone, Serialize)]
pub struct JobProgressSummary {
    pub job_id: String,
    pub status: JobState,
    pub progress: f32,
    pub stage: String,
    pub photo_count: usize,
    pub result_path: Option<String>,
    pub error: Option<String>,
}

struct JobRecord {
    status: JobState,
    progress: f32,
    stage: String,
    log: Vec<String>,
    result_path: Option<String>,
    error: Option<String>,
    photo_count: usize,
    cancel: CancellationToken,
}

#[derive(Clone, Default)]
pub struct JobManager {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    jobs: HashMap<Uuid, JobRecord>,
    active: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct StartParams {
    pub input_dir: String,
    pub output: String,
    pub quality: QualityPreset,
    pub filter: FilterMode,
    pub use_gpu: bool,
    pub cpu_enable: bool,
}

impl JobManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn start(&self, params: StartParams) -> Result<Uuid, String> {
        let photos = list_images_in_dir(std::path::Path::new(&params.input_dir))?;
        let photo_count = photos.len();
        let output = allocate_unique_model_path(&params.output, params.quality);
        let config = JobConfig::from_preset(
            photos
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            output.to_string_lossy().into_owned(),
            params.quality,
            params.filter,
            params.use_gpu,
            params.cpu_enable,
        );

        let job_id = Uuid::new_v4();
        let cancel = CancellationToken::new();

        {
            let mut guard = self.inner.lock().map_err(|_| "job lock poisoned")?;
            if let Some(active) = guard.active {
                if let Some(rec) = guard.jobs.get(&active) {
                    if matches!(
                        rec.status,
                        JobState::Queued | JobState::Running | JobState::Cancelling
                    ) {
                        return Err("another job is already running".into());
                    }
                }
            }
            guard.jobs.insert(
                job_id,
                JobRecord {
                    status: JobState::Running,
                    progress: 0.0,
                    stage: "Подготовка...".into(),
                    log: vec![format!("job {job_id} started, photos={photo_count}")],
                    result_path: None,
                    error: None,
                    photo_count,
                    cancel: cancel.clone(),
                },
            );
            guard.active = Some(job_id);
        }

        let manager = self.clone();
        std::thread::spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    manager.finish_err(job_id, format!("tokio runtime: {e}"));
                    return;
                }
            };

            let mgr_events = manager.clone();
            let result = rt.block_on(create_3d_model_with_config(
                config,
                Some(Box::new(move |event| {
                    mgr_events.apply_event(job_id, event);
                })),
                cancel,
            ));

            match result {
                Ok(path) => manager.finish_ok(job_id, path),
                Err(err) if err == CANCELLED_MSG => manager.finish_cancelled(job_id),
                Err(err) => manager.finish_err(job_id, err),
            }
        });

        Ok(job_id)
    }

    pub fn cancel(&self, job_id: Uuid) -> Result<JobState, String> {
        let mut guard = self.inner.lock().map_err(|_| "job lock poisoned")?;
        let rec = guard.jobs.get_mut(&job_id).ok_or("job not found")?;
        match rec.status {
            JobState::Succeeded | JobState::Failed | JobState::Cancelled => Ok(rec.status),
            JobState::Cancelling => Ok(JobState::Cancelling),
            JobState::Queued | JobState::Running => {
                rec.status = JobState::Cancelling;
                rec.stage = "Отмена...".into();
                push_log(&mut rec.log, "cancel requested");
                rec.cancel.cancel();
                Ok(JobState::Cancelling)
            }
        }
    }

    pub fn snapshot(&self, job_id: Uuid) -> Option<JobSnapshot> {
        let guard = self.inner.lock().ok()?;
        let rec = guard.jobs.get(&job_id)?;
        Some(JobSnapshot {
            job_id: job_id.to_string(),
            status: rec.status,
            progress: rec.progress,
            stage: rec.stage.clone(),
            log: rec.log.clone(),
            result_path: rec.result_path.clone(),
            error: rec.error.clone(),
            photo_count: rec.photo_count,
        })
    }

    pub fn list_summaries(&self) -> Vec<JobProgressSummary> {
        let Ok(guard) = self.inner.lock() else {
            return Vec::new();
        };
        let mut rows: Vec<JobProgressSummary> = guard
            .jobs
            .iter()
            .map(|(id, rec)| JobProgressSummary {
                job_id: id.to_string(),
                status: rec.status,
                progress: rec.progress,
                stage: rec.stage.clone(),
                photo_count: rec.photo_count,
                result_path: rec.result_path.clone(),
                error: rec.error.clone(),
            })
            .collect();
        rows.sort_by(|a, b| a.job_id.cmp(&b.job_id));
        rows
    }

    fn apply_event(&self, job_id: Uuid, event: WorkerEvent) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        let Some(rec) = guard.jobs.get_mut(&job_id) else {
            return;
        };
        match event {
            WorkerEvent::Progress(p) => {
                rec.progress = p.clamp(0.0, 100.0);
            }
            WorkerEvent::Status(s) => {
                rec.stage = s.clone();
                push_log(&mut rec.log, format!("STATUS: {s}"));
            }
            WorkerEvent::Success(path) => {
                rec.result_path = Some(path.clone());
                push_log(&mut rec.log, format!("SUCCESS: {path}"));
            }
            WorkerEvent::Error(e) => {
                rec.error = Some(e.clone());
                push_log(&mut rec.log, format!("ERROR: {e}"));
            }
            WorkerEvent::Log(line) => {
                if !line.trim().is_empty() {
                    push_log(&mut rec.log, line);
                }
            }
        }
    }

    fn finish_ok(&self, job_id: Uuid, path: String) {
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(rec) = guard.jobs.get_mut(&job_id) {
                rec.status = JobState::Succeeded;
                rec.progress = 100.0;
                rec.stage = "Завершено".into();
                rec.result_path = Some(path.clone());
                push_log(&mut rec.log, format!("finished: {path}"));
            }
            if guard.active == Some(job_id) {
                guard.active = None;
            }
        }
    }

    fn finish_err(&self, job_id: Uuid, err: String) {
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(rec) = guard.jobs.get_mut(&job_id) {
                if rec.status == JobState::Cancelling || rec.cancel.is_cancelled() {
                    rec.status = JobState::Cancelled;
                    rec.stage = "Отменено".into();
                    push_log(&mut rec.log, "cancelled");
                } else {
                    rec.status = JobState::Failed;
                    rec.stage = "Ошибка".into();
                    rec.error = Some(err.clone());
                    push_log(&mut rec.log, format!("failed: {err}"));
                }
            }
            if guard.active == Some(job_id) {
                guard.active = None;
            }
        }
    }

    fn finish_cancelled(&self, job_id: Uuid) {
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(rec) = guard.jobs.get_mut(&job_id) {
                rec.status = JobState::Cancelled;
                rec.stage = "Отменено".into();
                push_log(&mut rec.log, "cancelled");
            }
            if guard.active == Some(job_id) {
                guard.active = None;
            }
        }
    }
}

fn push_log(log: &mut Vec<String>, line: impl Into<String>) {
    log.push(line.into());
    if log.len() > MAX_LOG_LINES {
        let skip = log.len() - MAX_LOG_LINES;
        log.drain(0..skip);
    }
}
