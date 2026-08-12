//! Simple egui window for Metashape job control.

use eframe::egui;
use uuid::Uuid;

use crate::job_manager::{JobManager, JobState, StartParams};
use crate::metashape_worker::{FilterMode, QualityPreset};
use crate::photos::list_images_in_dir;
use crate::settings::AppSettings;

pub struct MetashapeApp {
    jobs: JobManager,
    settings: AppSettings,
    api_base: String,
    current_job: Option<Uuid>,
    photo_count: usize,
    log_view: String,
    result_message: String,
    settings_dirty: bool,
}

impl MetashapeApp {
    pub fn new(jobs: JobManager, settings: AppSettings, api_port: u16) -> Self {
        let mut app = Self {
            jobs,
            settings,
            api_base: format!("http://127.0.0.1:{api_port}"),
            current_job: None,
            photo_count: 0,
            log_view: String::new(),
            result_message: String::new(),
            settings_dirty: false,
        };
        app.refresh_photo_count();
        app
    }

    fn refresh_photo_count(&mut self) {
        self.photo_count = list_images_in_dir(std::path::Path::new(&self.settings.input_dir))
            .map(|p| p.len())
            .unwrap_or(0);
    }

    fn mark_dirty(&mut self) {
        self.settings_dirty = true;
    }

    fn save_settings(&mut self) {
        match self.settings.save() {
            Ok(()) => {
                self.settings_dirty = false;
                self.result_message =
                    format!("Настройки сохранены: {}", AppSettings::path().display());
            }
            Err(e) => self.result_message = e,
        }
    }

    fn start_job(&mut self) {
        if self.current_job_running() {
            return;
        }
        self.result_message.clear();
        self.log_view.clear();

        let params = StartParams {
            input_dir: self.settings.input_dir.clone(),
            output: self.settings.output_path.clone(),
            quality: self.settings.quality,
            filter: self.settings.filter,
            use_gpu: self.settings.use_gpu,
            cpu_enable: self.settings.cpu_enable,
        };

        match self.jobs.start(params) {
            Ok(id) => {
                self.current_job = Some(id);
                self.refresh_photo_count();
                let _ = self.settings.save();
                self.settings_dirty = false;
            }
            Err(e) => self.result_message = e,
        }
    }

    fn cancel_job(&mut self) {
        if let Some(id) = self.current_job {
            match self.jobs.cancel(id) {
                Ok(_) => self.result_message = "Отмена запрошена…".into(),
                Err(e) => self.result_message = e,
            }
        }
    }

    fn current_job_running(&self) -> bool {
        self.current_job
            .and_then(|id| self.jobs.snapshot(id))
            .is_some_and(|s| {
                matches!(
                    s.status,
                    JobState::Queued | JobState::Running | JobState::Cancelling
                )
            })
    }

    fn sync_from_job(&mut self) {
        let Some(id) = self.current_job else {
            return;
        };
        let Some(snap) = self.jobs.snapshot(id) else {
            return;
        };

        self.photo_count = snap.photo_count.max(self.photo_count);
        self.log_view = snap.log.join("\n");

        match snap.status {
            JobState::Succeeded => {
                self.result_message =
                    format!("Модель сохранена: {}", snap.result_path.unwrap_or_default());
            }
            JobState::Failed => {
                self.result_message = snap.error.unwrap_or_else(|| "Ошибка".into());
            }
            JobState::Cancelled => {
                self.result_message = "Задача отменена".into();
            }
            _ => {}
        }
    }
}

impl eframe::App for MetashapeApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.sync_from_job();
        let running = self.current_job_running();
        if running {
            ctx.request_repaint();
        }

        let (progress, stage) = self
            .current_job
            .and_then(|id| self.jobs.snapshot(id))
            .map(|s| (s.progress, s.stage))
            .unwrap_or((0.0, "Ожидание запуска".into()));

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Metashape — генерация 3D модели");
            ui.label(format!(
                "HTTP API: {}  |  Swagger: {}/docs",
                self.api_base, self.api_base
            ));
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                ui.label("Папка с фото:");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.settings.input_dir)
                            .desired_width(340.0)
                            .hint_text(r"C:\photos"),
                    )
                    .changed()
                {
                    self.mark_dirty();
                    self.refresh_photo_count();
                }
                if ui.button("Обзор…").clicked()
                    && let Some(path) = rfd::FileDialog::new().pick_folder()
                {
                    self.settings.input_dir = path.display().to_string();
                    self.mark_dirty();
                    self.refresh_photo_count();
                }
            });
            if self.photo_count > 0 {
                ui.label(format!("Найдено фото: {}", self.photo_count));
            }

            ui.horizontal(|ui| {
                ui.label("Путь выхода:");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.settings.output_path)
                            .desired_width(340.0)
                            .hint_text(r"C:\out\model.obj"),
                    )
                    .changed()
                {
                    self.mark_dirty();
                }
                if ui.button("Обзор…").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .set_file_name("model.obj")
                        .save_file()
                {
                    self.settings.output_path = path.display().to_string();
                    self.mark_dirty();
                }
            });

            ui.add_space(6.0);
            ui.separator();
            ui.label("Параметры Metashape");

            ui.horizontal(|ui| {
                ui.label("Качество:");
                let mut quality = self.settings.quality;
                egui::ComboBox::from_id_salt("quality")
                    .selected_text(quality.label_ru())
                    .show_ui(ui, |ui| {
                        for preset in QualityPreset::ALL {
                            ui.selectable_value(&mut quality, preset, preset.label_ru());
                        }
                    });
                if quality != self.settings.quality {
                    self.settings.quality = quality;
                    self.mark_dirty();
                }
            });

            let (align, depth, faces) = self.settings.quality.params();
            ui.label(format!(
                "downscale align={align}, depth={depth}, faces≈{faces}"
            ));

            ui.horizontal(|ui| {
                ui.label("Фильтр карт глубины:");
                let mut filter = self.settings.filter;
                egui::ComboBox::from_id_salt("filter")
                    .selected_text(filter.label_ru())
                    .show_ui(ui, |ui| {
                        for mode in FilterMode::ALL {
                            ui.selectable_value(&mut filter, mode, mode.label_ru());
                        }
                    });
                if filter != self.settings.filter {
                    self.settings.filter = filter;
                    self.mark_dirty();
                }
            });

            if ui
                .checkbox(
                    &mut self.settings.use_gpu,
                    "Использовать GPU (обязательно для ускорения)",
                )
                .changed()
            {
                self.mark_dirty();
            }
            if ui
                .add_enabled(
                    self.settings.use_gpu,
                    egui::Checkbox::new(
                        &mut self.settings.cpu_enable,
                        "Разрешить CPU как дополнение к GPU",
                    ),
                )
                .changed()
            {
                self.mark_dirty();
            }

            ui.horizontal(|ui| {
                ui.label("API порт:");
                let mut port_text = self.settings.api_port.to_string();
                if ui
                    .add(egui::TextEdit::singleline(&mut port_text).desired_width(60.0))
                    .changed()
                {
                    if let Ok(p) = port_text.parse::<u16>() {
                        self.settings.api_port = p;
                        self.mark_dirty();
                    }
                }
                ui.label("(применяется при следующем запуске приложения)");
            });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!running, |ui| {
                    if ui
                        .add_sized([200.0, 32.0], egui::Button::new("▶ Запустить"))
                        .clicked()
                    {
                        self.start_job();
                    }
                });
                ui.add_enabled_ui(running, |ui| {
                    if ui
                        .add_sized([140.0, 32.0], egui::Button::new("■ Отменить"))
                        .clicked()
                    {
                        self.cancel_job();
                    }
                });
                if ui.button("💾 Сохранить настройки").clicked() {
                    self.save_settings();
                }
                if self.settings_dirty {
                    ui.colored_label(egui::Color32::YELLOW, "есть несохранённые изменения");
                }
            });

            ui.add_space(8.0);
            ui.add(
                egui::ProgressBar::new(progress / 100.0)
                    .show_percentage()
                    .animate(running),
            );
            ui.label(format!("Этап: {stage}"));

            if !self.result_message.is_empty() {
                ui.label(&self.result_message);
            }

            ui.add_space(6.0);
            ui.label("Лог:");
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .max_height(180.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.log_view)
                            .desired_width(f32::INFINITY)
                            .interactive(false)
                            .font(egui::TextStyle::Monospace),
                    );
                });
        });
    }
}
