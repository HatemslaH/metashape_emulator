#!/usr/bin/env python3
"""
Metashape orchestration worker.

Invoked by Rust:
  metashape.exe -r worker.py <job.json>

job.json fields:
  photos, output, align_downscale, depth_downscale, face_count,
  filter_mode, use_gpu, cpu_enable

Stdout protocol (one line, always flushed):
  STATUS:<этап>
  PROGRESS:<0..100 overall>
  SUCCESS:<path>
  ERROR:<message>
"""

from __future__ import annotations

import json
import sys
from pathlib import Path
from typing import Any, Callable


def emit(prefix: str, payload: str) -> None:
    print(f"{prefix}:{payload}", flush=True)


def require_metashape():
    try:
        import Metashape  # type: ignore
    except ImportError as exc:
        raise RuntimeError(
            "Metashape Python module is unavailable. "
            "Run this script via metashape.exe -r worker.py ..."
        ) from exc
    return Metashape


def load_job(argv: list[str]) -> dict[str, Any]:
    if len(argv) != 2:
        raise ValueError("Usage: worker.py <job.json>")

    path = Path(argv[1])
    if not path.is_file():
        raise FileNotFoundError(f"job config not found: {path}")

    job = json.loads(path.read_text(encoding="utf-8"))
    photos = [str(p).strip() for p in job.get("photos", []) if str(p).strip()]
    output = str(job.get("output", "")).strip()
    if not photos:
        raise ValueError("job.photos must contain at least one image path")
    if not output:
        raise ValueError("job.output must not be empty")

    missing = [p for p in photos if not Path(p).is_file()]
    if missing:
        raise FileNotFoundError(f"Missing image files: {', '.join(missing[:5])}")

    job["photos"] = photos
    job["output"] = output
    job.setdefault("align_downscale", 2)
    job.setdefault("depth_downscale", 4)
    job.setdefault("face_count", 200_000)
    job.setdefault("filter_mode", "mild")
    job.setdefault("use_gpu", True)
    job.setdefault("cpu_enable", False)
    return job


def configure_compute(Metashape, use_gpu: bool, cpu_enable: bool) -> None:
    """Force GPU usage when requested; fail loudly if no devices are visible."""
    devices = list(Metashape.app.enumGPUDevices())
    names = []
    for i, device in enumerate(devices):
        # enumGPUDevices may return strings or objects depending on version
        name = device if isinstance(device, str) else getattr(device, "name", str(device))
        names.append(f"[{i}] {name}")

    if use_gpu:
        if not devices:
            raise RuntimeError(
                "GPU required, but Metashape reported 0 GPU devices. "
                "Check CUDA/OpenCL drivers and Metashape GPU preferences."
            )
        # Enable every detected device: bit0=GPU0, bit1=GPU1, ...
        Metashape.app.gpu_mask = (1 << len(devices)) - 1
        Metashape.app.cpu_enable = bool(cpu_enable)
        emit("STATUS", f"GPU: {', '.join(names)} | gpu_mask={Metashape.app.gpu_mask} | cpu={Metashape.app.cpu_enable}")
    else:
        Metashape.app.gpu_mask = 0
        Metashape.app.cpu_enable = True
        emit("STATUS", "GPU отключён, используется CPU")


def resolve_filter_mode(Metashape, name: str):
    mapping = {
        "none": Metashape.NoFiltering,
        "mild": Metashape.MildFiltering,
        "moderate": Metashape.ModerateFiltering,
        "aggressive": Metashape.AggressiveFiltering,
    }
    key = (name or "mild").strip().lower()
    if key not in mapping:
        raise ValueError(f"Unknown filter_mode: {name}")
    return mapping[key]


class OverallProgress:
    """Maps per-step Metashape 0..100 callbacks into one continuous 0..100 bar."""

    def __init__(self) -> None:
        self.base = 0.0
        self.weight = 0.0
        self.value = 0.0

    def begin(self, base: float, weight: float) -> None:
        self.base = base
        self.weight = weight
        self._publish(0.0)

    def callback(self, step_progress: float) -> bool:
        self._publish(float(step_progress))
        return True

    def complete(self) -> None:
        self._publish(100.0)

    def _publish(self, step_progress: float) -> None:
        step_progress = max(0.0, min(100.0, step_progress))
        self.value = self.base + (step_progress / 100.0) * self.weight
        emit("PROGRESS", f"{self.value:.1f}")


def run_pipeline(job: dict[str, Any]) -> str:
    Metashape = require_metashape()
    photos: list[str] = job["photos"]
    out = Path(job["output"])
    if out.parent and not out.parent.exists():
        out.parent.mkdir(parents=True, exist_ok=True)

    align_downscale = int(job["align_downscale"])
    depth_downscale = int(job["depth_downscale"])
    face_count = int(job["face_count"])
    filter_mode = resolve_filter_mode(Metashape, str(job["filter_mode"]))

    progress = OverallProgress()
    configure_compute(Metashape, bool(job["use_gpu"]), bool(job["cpu_enable"]))

    # Weighted stages → continuous overall progress.
    # (name, weight%, action factory)
    cursor = 0.0

    emit("STATUS", "Инициализация документа")
    progress.begin(cursor, 2.0)
    doc = Metashape.Document()
    chunk = doc.addChunk()
    progress.complete()
    cursor += 2.0

    emit("STATUS", "Добавление фотографий")
    progress.begin(cursor, 3.0)
    chunk.addPhotos(photos)
    if not chunk.cameras:
        raise RuntimeError("Не удалось создать камеры из списка фотографий")
    progress.complete()
    cursor += 3.0

    stages: list[tuple[str, float, Callable[[], None]]] = [
        (
            "Выравнивание фото — поиск связующих точек",
            25.0,
            lambda: chunk.matchPhotos(
                downscale=align_downscale,
                generic_preselection=True,
                reference_preselection=False,
                progress=progress.callback,
            ),
        ),
        (
            "Выравнивание фото — ориентация камер",
            15.0,
            lambda: chunk.alignCameras(progress=progress.callback),
        ),
        (
            "Построение карт глубины",
            35.0,
            lambda: chunk.buildDepthMaps(
                downscale=depth_downscale,
                filter_mode=filter_mode,
                progress=progress.callback,
            ),
        ),
        (
            "Построение 3D-меша",
            17.0,
            lambda: chunk.buildModel(
                surface_type=Metashape.Arbitrary,
                source_data=Metashape.DepthMapsData,
                interpolation=Metashape.EnabledInterpolation,
                # face_count must be FaceCount enum; numeric target goes to face_count_custom
                face_count=Metashape.CustomFaceCount,
                face_count_custom=face_count,
                progress=progress.callback,
            ),
        ),
        (
            "Экспорт модели",
            3.0,
            lambda: chunk.exportModel(path=str(out), progress=progress.callback),
        ),
    ]

    for name, weight, action in stages:
        emit("STATUS", name)
        progress.begin(cursor, weight)
        action()
        progress.complete()
        cursor += weight

    if not out.is_file():
        raise RuntimeError(f"Экспорт завершился, но файл не найден: {out}")

    final_path = str(out.resolve())
    emit("PROGRESS", "100.0")
    emit("SUCCESS", final_path)
    return final_path


def main() -> int:
    try:
        job = load_job(sys.argv)
        run_pipeline(job)
        return 0
    except Exception as exc:  # noqa: BLE001
        emit("ERROR", str(exc).replace("\n", " "))
        return 1


if __name__ == "__main__":
    sys.exit(main())
