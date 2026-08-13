# Metashape Emulator

Локальное приложение для генерации 3D-модели из набора фото через **Agisoft Metashape Professional**.

- **Desktop UI** (Rust + egui): папки входа/выхода, качество, прогресс, лог, отмена
- **HTTP API** (тот же процесс): старт / прогресс / отмена / список jobs
- **Python worker** (`worker.py`): пайплайн Metashape + общий прогресс в stdout

```
UI / HTTP  →  Rust  →  metashape.exe -r worker.py job.json  →  модель (.obj)
                              ↑
                     STATUS: / PROGRESS: / SUCCESS:
```

## Требования

| Компонент | Зачем |
| ----------- | -------- |
| **Windows 10/11** | Текущая сборка рассчитана на Windows |
| **Agisoft Metashape Professional** | Обработка фото (нужна лицензия) |
| **Rust** (stable, edition 2024) | Сборка и запуск приложения |
| **GPU + драйверы** (CUDA/OpenCL) | Ускорение; по умолчанию включён режим GPU |

Отдельный Python **не нужен**: скрипт выполняется встроенным интерпретатором Metashape (`metashape.exe -r`).

## Установка

### 1. Rust

1. Установите [rustup](https://rustup.rs/)
2. Проверьте:

```powershell
rustc --version
cargo --version
```

### 2. Metashape Professional

1. Установите Agisoft Metashape Professional
2. Убедитесь, что `metashape.exe` доступен в `PATH`, **или** задайте переменную окружения:

```powershell
$env:METASHAPE_EXE = "C:\Program Files\Agisoft\Metashape Pro\metashape.exe"
```

Опционально путь к worker:

```powershell
$env:METASHAPE_WORKER_SCRIPT = "C:\Work\DST\metashape_emulator\worker.py"
```

### 3. Клонирование и сборка

```powershell
cd C:\Work\DST\metashape_emulator
cargo build --release
```

## Запуск

```powershell
cargo run --release
```

или

```powershell
.\target\release\metashape_emulator.exe
```

При старте открывается окно UI и поднимается HTTP API на **`http://127.0.0.1:8787`** (порт меняется в настройках; применяется после перезапуска).

Swagger UI: [http://127.0.0.1:8787/docs](http://127.0.0.1:8787/docs)  
OpenAPI: [http://127.0.0.1:8787/openapi.yaml](http://127.0.0.1:8787/openapi.yaml)

## Работа через UI

1. Укажите **папку с фото** и **папку библиотеки** (например `.\out`)
2. Выберите **качество** (Lowest … Ultra) и фильтр карт глубины
3. Оставьте **GPU** включённым (рекомендуется)
4. Нажмите **Запустить**
5. Смотрите прогресс-бар, текущий этап и лог
6. При необходимости — **Отменить**
7. Готовая модель попадает в **библиотеку** отдельной папкой `model_YYYYMMDD_HHMMSS_quality/` и не перезаписывает предыдущие
8. В списке библиотеки у каждой модели есть **Превью** (можно открыть несколько окон) и **Удалить**
9. Управление превью: ЛКМ — вращение, ПКМ/СКМ — панорама, скролл — масштаб, двойной клик — сброс
10. **Сохранить настройки** → `settings.json` (включая каталог моделей)

## Работа через HTTP API

Спецификация: [`openapi.yaml`](openapi.yaml).

| Метод | Путь | Описание |
| -------- | ------ | ---------- |
| `POST` | `/api/v1/jobs` | Старт задачи |
| `GET` | `/api/v1/jobs` | Список всех jobs + прогресс |
| `GET` | `/api/v1/jobs/{id}/progress` | Лёгкий опрос прогресса |
| `GET` | `/api/v1/jobs/{id}` | Полный статус + лог |
| `POST` | `/api/v1/jobs/{id}/cancel` | Отмена |
| `GET` | `/health` | Проверка живости |

### Пример (PowerShell)

В PowerShell лучше вызывать `curl.exe`, а для cancel — обязательно **POST**:

```powershell
# Старт
curl.exe -s -X POST http://127.0.0.1:8787/api/v1/jobs `
  -H "Content-Type: application/json" `
  -d "{\"input_dir\":\"C:\\Work\\DST\\metashape_emulator\\good\",\"output\":\"C:\\Work\\DST\\metashape_emulator\\out\\model.obj\",\"quality\":\"medium\",\"use_gpu\":true}"

# Прогресс
curl.exe -s http://127.0.0.1:8787/api/v1/jobs/<job_id>/progress

# Список
curl.exe -s http://127.0.0.1:8787/api/v1/jobs

# Отмена (POST!)
curl.exe -s -X POST http://127.0.0.1:8787/api/v1/jobs/<job_id>/cancel
```

Значения `quality`: `lowest`, `low`, `medium`, `high`, `ultra`.

## Протокол Python worker

Rust запускает:

```text
metashape.exe -r worker.py <job.json>
```

Скрипт пишет в **stdout** по одной строке (с `flush`):

| Строка | Смысл |
| -------- | -------- |
| `STATUS:<этап>` | Текущая фаза (текст для UI) |
| `PROGRESS:<0..100>` | **Общий** прогресс пайплайна |
| `SUCCESS:<путь>` | Готовая модель |
| `ERROR:<текст>` | Ошибка |

Прогресс считается в Python (`OverallProgress`): у каждого шага Metashape свой вес, callback операции 0…100 вписывается в общий бар.

Отмена с бэкенда: завершение процесса Metashape (hard cancel). Мягкая отмена через `return False` в progress-callback пока не используется.

Ручной запуск worker (отладка):

```powershell
& $env:METASHAPE_EXE -r .\worker.py C:\path\to\job.json
```

Пример `job.json`:

```json
{
  "photos": ["C:\\photos\\a.jpg", "C:\\photos\\b.jpg"],
  "output": "C:\\out\\model.obj",
  "align_downscale": 2,
  "depth_downscale": 4,
  "face_count": 200000,
  "filter_mode": "mild",
  "use_gpu": true,
  "cpu_enable": false
}
```

## Структура проекта

```
metashape_emulator/
├── worker.py              # пайплайн Metashape + прогресс
├── openapi.yaml           # контракт HTTP API
├── settings.json          # настройки UI (создаётся при сохранении)
├── src/
│   ├── main.rs            # UI + старт API
│   ├── ui.rs              # окно egui
│   ├── api.rs             # HTTP handlers
│   ├── job_manager.rs     # очередь/состояние jobs
│   ├── metashape_worker.rs# spawn Metashape, парсинг stdout
│   ├── library.rs         # каталог моделей (уникальные папки)
│   ├── preview.rs         # окна 3D-превью OBJ
│   ├── photos.rs          # сбор фото из папки
│   └── settings.rs        # persist настроек
└── Cargo.toml
```

## Частые проблемы

| Симптом | Что проверить |
| --------- | ---------------- |
| Не находится `metashape.exe` | `METASHAPE_EXE` или PATH |
| `face_count` / API ошибки | Актуальный `worker.py` рядом с проектом |
| Cancel «молчит» в PowerShell | Нужен `curl.exe -X POST .../cancel`, не голый `curl` (это GET) |
| Нет GPU | Драйверы; в логе должно быть `GPU: ... \| gpu_mask=...` |
| Долго | Понизьте качество в UI / `quality` в API |

## Лицензия / данные

Для работы нужна действующая лицензия Metashape Professional. Фото и выходные модели — ответственность пользователя.
