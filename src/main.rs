mod api;
mod job_manager;
mod metashape_worker;
mod photos;
mod settings;
mod ui;

use eframe::egui;
use job_manager::JobManager;
use settings::AppSettings;
use ui::MetashapeApp;

fn main() -> eframe::Result<()> {
    let settings = AppSettings::load();
    let api_port = settings.api_port;
    let jobs = JobManager::new();

    // Background HTTP API (OpenAPI at /openapi.yaml, Swagger UI at /docs).
    {
        let jobs_api = jobs.clone();
        std::thread::spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    eprintln!("API runtime error: {e}");
                    return;
                }
            };
            if let Err(e) = rt.block_on(api::serve(jobs_api, api_port)) {
                eprintln!("API server error: {e}");
            }
        });
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([720.0, 640.0])
            .with_min_inner_size([560.0, 520.0])
            .with_title("Metashape Emulator"),
        ..Default::default()
    };

    eframe::run_native(
        "Metashape Emulator",
        options,
        Box::new(move |_cc| Ok(Box::new(MetashapeApp::new(jobs, settings, api_port)))),
    )
}
