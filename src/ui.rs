//! Simple egui window for Metashape job control.

use std::path::PathBuf;

use eframe::egui;
use uuid::Uuid;

use crate::job_manager::{JobManager, JobState, StartParams};
use crate::library::{self, ModelEntry};
use crate::metashape_worker::{FilterMode, QualityPreset};
use crate::photos::list_images_in_dir;
use crate::preview::PreviewHost;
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
    job_quality: QualityPreset,
    registered_job: Option<Uuid>,
    preview: PreviewHost,
}

impl MetashapeApp {
    pub fn new(jobs: JobManager, settings: AppSettings, api_port: u16) -> Self {
        let mut app = Self {
            jobs,
            job_quality: settings.quality,
            settings,
            api_base: format!("http://127.0.0.1:{api_port}"),
            current_job: None,
            photo_count: 0,
            log_view: String::new(),
            result_message: String::new(),
            settings_dirty: false,
            preview: PreviewHost::default(),
            registered_job: None,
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
        self.job_quality = self.settings.quality;
        self.registered_job = None;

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
                let path = snap.result_path.unwrap_or_default();
                if self.registered_job != Some(id) && !path.is_empty() {
                    library::register_model(
                        &mut self.settings.models,
                        std::path::Path::new(&path),
                        snap.photo_count,
                        self.job_quality,
                    );
                    let _ = self.settings.save();
                    self.registered_job = Some(id);
                }
                self.result_message = format!("Модель сохранена: {path}");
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

    fn open_preview_path(&mut self, path: PathBuf) {
        if path.is_file() {
            self.preview.open(path);
        } else {
            self.result_message = "Файл модели не найден".into();
        }
    }

    fn delete_model(&mut self, id: String) {
        match library::delete_model(&mut self.settings.models, &id) {
            Ok(()) => {
                let _ = self.settings.save();
                self.result_message = "Модель удалена из библиотеки".into();
            }
            Err(e) => self.result_message = e,
        }
    }
}

impl eframe::App for MetashapeApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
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

        egui::CentralPanel::default().show(ui, |ui| {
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
                ui.label("Папка библиотеки:");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.settings.output_path)
                            .desired_width(340.0)
                            .hint_text(r"C:\out"),
                    )
                    .changed()
                {
                    self.mark_dirty();
                }
                if ui.button("Обзор…").clicked()
                    && let Some(path) = rfd::FileDialog::new().pick_folder()
                {
                    self.settings.output_path = path.display().to_string();
                    self.mark_dirty();
                }
            });
            ui.weak("Каждый запуск пишет в новую папку model_YYYYMMDD_HHMMSS_quality/model.obj");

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

            ui.add_space(8.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.heading("Библиотека моделей");
                ui.label(format!("({})", self.settings.models.len()));
            });

            let mut preview_id: Option<String> = None;
            let mut delete_id: Option<String> = None;
            let mut renamed = false;

            egui::ScrollArea::vertical()
                .max_height(220.0)
                .show(ui, |ui| {
                    if self.settings.models.is_empty() {
                        ui.weak(
                            "Пока нет сохранённых моделей. После генерации они появятся здесь.",
                        );
                        return;
                    }
                    let models: Vec<ModelEntry> = self.settings.models.clone();
                    for model in &models {
                        ui.group(|ui| {
                            ui.horizontal(|ui| {
                                if let Some(entry) =
                                    self.settings.models.iter_mut().find(|m| m.id == model.id)
                                {
                                    if ui
                                        .add(
                                            egui::TextEdit::singleline(&mut entry.name)
                                                .desired_width(220.0),
                                        )
                                        .changed()
                                    {
                                        renamed = true;
                                    }
                                }
                                ui.label(format!(
                                    "{} · {} · фото: {}",
                                    model.created_at,
                                    model.quality.label_ru(),
                                    model.photo_count
                                ));
                            });
                            ui.horizontal(|ui| {
                                ui.weak(&model.path);
                            });
                            ui.horizontal(|ui| {
                                if ui.button("🖼 Превью").clicked() {
                                    preview_id = Some(model.id.clone());
                                }
                                if ui.button("🗑 Удалить").clicked() {
                                    delete_id = Some(model.id.clone());
                                }
                            });
                        });
                    }
                });

            if renamed {
                let _ = self.settings.save();
            }
            if let Some(id) = preview_id
                && let Some(path) = self
                    .settings
                    .models
                    .iter()
                    .find(|m| m.id == id)
                    .map(|m| PathBuf::from(&m.path))
            {
                self.open_preview_path(path);
            }
            if let Some(id) = delete_id {
                self.delete_model(id);
            }

            ui.add_space(6.0);
            ui.label("Лог:");
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .max_height(140.0)
                .id_salt("job_log")
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.log_view)
                            .desired_width(f32::INFINITY)
                            .interactive(false)
                            .font(egui::TextStyle::Monospace),
                    );
                });
        });

        self.preview.show(&ctx);
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let Some(gl) = gl {
            self.preview.destroy_gl(gl);
        }
    }
}
