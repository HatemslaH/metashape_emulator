//! Catalog of generated models. Each reconstruction is stored in its own folder
//! so later runs never overwrite previous `.obj` files.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::metashape_worker::QualityPreset;
use crate::photos::library_dir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    pub name: String,
    pub path: String,
    pub created_at: String,
    pub photo_count: usize,
    pub quality: QualityPreset,
}

/// `{library}/model_YYYYMMDD_HHMMSS_{quality}/model.obj`
pub fn allocate_unique_model_path(library: &str, quality: QualityPreset) -> PathBuf {
    let base = library_dir(library);
    let _ = std::fs::create_dir_all(&base);
    let stamp = Local::now().format("%Y%m%d_%H%M%S");
    let mut dir = base.join(format!("model_{stamp}_{}", quality.as_str()));
    let mut n = 2u32;
    while dir.exists() {
        dir = base.join(format!("model_{stamp}_{}_{n}", quality.as_str()));
        n += 1;
    }
    let _ = std::fs::create_dir_all(&dir);
    dir.join("model.obj")
}

pub fn register_model(
    models: &mut Vec<ModelEntry>,
    obj_path: &Path,
    photo_count: usize,
    quality: QualityPreset,
) {
    let path = obj_path.to_string_lossy().into_owned();
    if models.iter().any(|m| m.path == path) {
        return;
    }
    models.insert(
        0,
        ModelEntry {
            id: Uuid::new_v4().to_string(),
            name: display_name(obj_path),
            path,
            created_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            photo_count,
            quality,
        },
    );
}

pub fn prune_missing(models: &mut Vec<ModelEntry>) {
    models.retain(|m| Path::new(&m.path).is_file());
}

/// Pick up OBJ files already on disk (including older `model.obj` at the library root).
pub fn discover_into(models: &mut Vec<ModelEntry>, library: &str) {
    let base = library_dir(library);
    if !base.is_dir() {
        return;
    }
    let mut found = Vec::new();
    collect_obj_files(&base, &mut found);
    found.sort();
    for obj in found {
        if models.iter().any(|m| Path::new(&m.path) == obj.as_path()) {
            continue;
        }
        let created_at = obj
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .map(format_system_time)
            .unwrap_or_else(|| "неизвестно".into());
        models.push(ModelEntry {
            id: Uuid::new_v4().to_string(),
            name: display_name(&obj),
            path: obj.to_string_lossy().into_owned(),
            created_at,
            photo_count: 0,
            quality: infer_quality_from_path(&obj).unwrap_or(QualityPreset::Medium),
        });
    }
    models.sort_by(|a, b| b.created_at.cmp(&a.created_at));
}

pub fn delete_model(models: &mut Vec<ModelEntry>, id: &str) -> Result<(), String> {
    let Some(idx) = models.iter().position(|m| m.id == id) else {
        return Err("модель не найдена в библиотеке".into());
    };
    let entry = models.remove(idx);
    let obj = PathBuf::from(&entry.path);
    if obj.is_file() {
        let _ = std::fs::remove_file(&obj);
        let mtl = obj.with_extension("mtl");
        if mtl.is_file() {
            let _ = std::fs::remove_file(mtl);
        }
        if let Some(dir) = obj.parent()
            && dir
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|n| n.starts_with("model_"))
        {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
    Ok(())
}

fn collect_obj_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && is_obj(&path) {
            out.push(path);
        } else if path.is_dir() {
            let Ok(nested) = std::fs::read_dir(&path) else {
                continue;
            };
            for child in nested.flatten() {
                let child_path = child.path();
                if child_path.is_file() && is_obj(&child_path) {
                    out.push(child_path);
                }
            }
        }
    }
}

fn is_obj(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("obj"))
}

fn display_name(obj: &Path) -> String {
    if obj
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("model.obj"))
        && let Some(folder) = obj
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
    {
        return folder.to_string();
    }
    obj.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model")
        .to_string()
}

fn infer_quality_from_path(obj: &Path) -> Option<QualityPreset> {
    let name = obj.parent()?.file_name()?.to_str()?.to_ascii_lowercase();
    QualityPreset::ALL
        .into_iter()
        .find(|q| name.contains(q.as_str()))
}

fn format_system_time(time: SystemTime) -> String {
    DateTime::<Local>::from(time)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}
