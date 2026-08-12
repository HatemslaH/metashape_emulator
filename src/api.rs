//! HTTP API matching `openapi.yaml`.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tower_http::cors::CorsLayer;
use uuid::Uuid;

use crate::job_manager::{JobManager, JobProgressSummary, JobState, StartParams};
use crate::metashape_worker::{FilterMode, QualityPreset};

#[derive(Clone)]
pub struct ApiState {
    pub jobs: JobManager,
}

#[derive(Debug, Deserialize)]
pub struct StartJobRequest {
    pub input_dir: String,
    pub output: String,
    #[serde(default = "default_quality")]
    pub quality: QualityPreset,
    #[serde(default = "default_filter")]
    pub filter_mode: FilterMode,
    #[serde(default = "default_true")]
    pub use_gpu: bool,
    #[serde(default)]
    pub cpu_enable: bool,
}

fn default_quality() -> QualityPreset {
    QualityPreset::Medium
}
fn default_filter() -> FilterMode {
    FilterMode::Mild
}
fn default_true() -> bool {
    true
}

#[derive(Serialize)]
struct StartJobResponse {
    job_id: String,
    status: JobState,
    photo_count: usize,
}

#[derive(Serialize)]
struct ProgressResponse {
    job_id: String,
    status: JobState,
    progress: f32,
    stage: String,
}

#[derive(Serialize)]
struct CancelJobResponse {
    job_id: String,
    status: JobState,
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
}

#[derive(Serialize)]
struct ErrorBody {
    error: String,
}

pub async fn serve(jobs: JobManager, port: u16) -> Result<(), String> {
    let state = ApiState { jobs };
    let app = Router::new()
        .route("/health", get(health))
        .route("/openapi.yaml", get(openapi_yaml))
        .route("/docs", get(swagger_ui))
        .route("/api/v1/jobs", get(list_jobs).post(start_job))
        .route("/api/v1/jobs/{job_id}", get(get_job))
        .route("/api/v1/jobs/{job_id}/progress", get(get_progress))
        .route("/api/v1/jobs/{job_id}/cancel", post(cancel_job))
        .layer(CorsLayer::permissive())
        .with_state(Arc::new(state));

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("bind {addr}: {e}"))?;
    axum::serve(listener, app)
        .await
        .map_err(|e| format!("http server: {e}"))
}

#[derive(Serialize)]
struct ListJobsResponse {
    jobs: Vec<JobProgressSummary>,
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse { status: "ok" })
}

async fn list_jobs(State(state): State<Arc<ApiState>>) -> Json<ListJobsResponse> {
    Json(ListJobsResponse {
        jobs: state.jobs.list_summaries(),
    })
}

async fn openapi_yaml() -> Response {
    let yaml = load_openapi_yaml();
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/yaml; charset=utf-8")],
        yaml,
    )
        .into_response()
}

async fn swagger_ui() -> Html<&'static str> {
    Html(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <title>Metashape Emulator API</title>
  <link rel="stylesheet" href="https://unpkg.com/swagger-ui-dist@5/swagger-ui.css" />
</head>
<body>
  <div id="swagger-ui"></div>
  <script src="https://unpkg.com/swagger-ui-dist@5/swagger-ui-bundle.js"></script>
  <script>
    window.ui = SwaggerUIBundle({
      url: '/openapi.yaml',
      dom_id: '#swagger-ui'
    });
  </script>
</body>
</html>"#,
    )
}

async fn start_job(
    State(state): State<Arc<ApiState>>,
    Json(body): Json<StartJobRequest>,
) -> Response {
    let params = StartParams {
        input_dir: body.input_dir,
        output: body.output,
        quality: body.quality,
        filter: body.filter_mode,
        use_gpu: body.use_gpu,
        cpu_enable: body.cpu_enable,
    };

    match state.jobs.start(params) {
        Ok(id) => {
            let snap = state.jobs.snapshot(id);
            let photo_count = snap.as_ref().map(|s| s.photo_count).unwrap_or(0);
            (
                StatusCode::ACCEPTED,
                Json(StartJobResponse {
                    job_id: id.to_string(),
                    status: JobState::Running,
                    photo_count,
                }),
            )
                .into_response()
        }
        Err(err) if err.contains("already running") => {
            (StatusCode::CONFLICT, Json(ErrorBody { error: err })).into_response()
        }
        Err(err) => (StatusCode::BAD_REQUEST, Json(ErrorBody { error: err })).into_response(),
    }
}

async fn get_job(State(state): State<Arc<ApiState>>, Path(job_id): Path<String>) -> Response {
    let Ok(id) = Uuid::parse_str(&job_id) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(ErrorBody {
                error: "invalid job_id".into(),
            }),
        )
            .into_response();
    };
    match state.jobs.snapshot(id) {
        Some(snap) => (StatusCode::OK, Json(snap)).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(ErrorBody {
                error: "job not found".into(),
            }),
        )
            .into_response(),
    }
}

async fn get_progress(State(state): State<Arc<ApiState>>, Path(job_id): Path<String>) -> Response {
    let Ok(id) = Uuid::parse_str(&job_id) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(ErrorBody {
                error: "invalid job_id".into(),
            }),
        )
            .into_response();
    };
    match state.jobs.snapshot(id) {
        Some(snap) => (
            StatusCode::OK,
            Json(ProgressResponse {
                job_id: snap.job_id,
                status: snap.status,
                progress: snap.progress,
                stage: snap.stage,
            }),
        )
            .into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(ErrorBody {
                error: "job not found".into(),
            }),
        )
            .into_response(),
    }
}

async fn cancel_job(State(state): State<Arc<ApiState>>, Path(job_id): Path<String>) -> Response {
    let Ok(id) = Uuid::parse_str(&job_id) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(ErrorBody {
                error: "invalid job_id".into(),
            }),
        )
            .into_response();
    };
    match state.jobs.cancel(id) {
        Ok(status) => (
            StatusCode::OK,
            Json(CancelJobResponse {
                job_id: id.to_string(),
                status,
            }),
        )
            .into_response(),
        Err(err) => (StatusCode::NOT_FOUND, Json(ErrorBody { error: err })).into_response(),
    }
}

fn load_openapi_yaml() -> String {
    if let Ok(manifest_dir) = std::env::var("CARGO_MANIFEST_DIR") {
        let path = std::path::Path::new(&manifest_dir).join("openapi.yaml");
        if let Ok(text) = std::fs::read_to_string(path) {
            return text;
        }
    }
    if let Ok(text) = std::fs::read_to_string("openapi.yaml") {
        return text;
    }
    "openapi: 3.0.3\ninfo:\n  title: Metashape Emulator API\n  version: 0.1.0\n".into()
}
