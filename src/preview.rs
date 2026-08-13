//! Separate native window with an orbit-camera OBJ preview (glow / OpenGL).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use eframe::egui::{self, PointerButton};
use eframe::egui_glow;
use eframe::glow::{self, HasContext};
use glam::{Mat4, Vec3};

const VERTEX_SHADER: &str = r#"
    layout(location = 0) in vec3 a_pos;
    layout(location = 1) in vec3 a_normal;
    uniform mat4 u_mvp;
    uniform mat4 u_model;
    out vec3 v_normal;
    out vec3 v_world;
    void main() {
        vec4 world = u_model * vec4(a_pos, 1.0);
        v_world = world.xyz;
        v_normal = mat3(u_model) * a_normal;
        gl_Position = u_mvp * vec4(a_pos, 1.0);
    }
"#;

const FRAGMENT_SHADER: &str = r#"
    precision mediump float;
    in vec3 v_normal;
    in vec3 v_world;
    uniform vec3 u_eye;
    out vec4 out_color;
    void main() {
        vec3 n = normalize(v_normal);
        vec3 l = normalize(vec3(0.35, 0.85, 0.45));
        vec3 v = normalize(u_eye - v_world);
        float ndl = max(dot(n, l), 0.0);
        float spec = pow(max(dot(reflect(-l, n), v), 0.0), 28.0);
        vec3 albedo = vec3(0.84, 0.81, 0.76);
        vec3 color = albedo * (0.18 + 0.82 * ndl) + vec3(0.22) * spec;
        out_color = vec4(color, 1.0);
    }
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    pos: [f32; 3],
    normal: [f32; 3],
}

pub struct CpuMesh {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    radius: f32,
}

struct BoundGpu {
    cpu_id: usize,
    mesh: GpuMesh,
}

struct GpuMesh {
    program: glow::Program,
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    ebo: glow::Buffer,
    index_count: i32,
}

#[derive(Clone, Copy)]
struct OrbitCamera {
    yaw: f32,
    pitch: f32,
    distance: f32,
    target: Vec3,
    default_distance: f32,
}

impl OrbitCamera {
    fn for_radius(radius: f32) -> Self {
        let distance = (radius * 2.6).max(0.5);
        Self {
            yaw: 0.7,
            pitch: 0.45,
            distance,
            target: Vec3::ZERO,
            default_distance: distance,
        }
    }

    fn eye(&self) -> Vec3 {
        let cp = self.pitch.cos();
        Vec3::new(
            self.distance * cp * self.yaw.cos(),
            self.distance * self.pitch.sin(),
            self.distance * cp * self.yaw.sin(),
        ) + self.target
    }

    fn handle_input(&mut self, response: &egui::Response, ui: &egui::Ui) {
        let drag = response.drag_delta();
        if response.dragged_by(PointerButton::Primary) {
            self.yaw += drag.x * 0.008;
            self.pitch = (self.pitch - drag.y * 0.008).clamp(-1.45, 1.45);
        }
        if response.dragged_by(PointerButton::Secondary)
            || response.dragged_by(PointerButton::Middle)
        {
            let eye = self.eye();
            let forward = (self.target - eye).normalize_or_zero();
            let right = forward.cross(Vec3::Y).normalize_or_zero();
            let up = right.cross(forward).normalize_or_zero();
            let scale = self.distance * 0.0025;
            self.target += (-right * drag.x + up * drag.y) * scale;
        }
        if response.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > f32::EPSILON {
                let factor = (1.0 - scroll * 0.0015).clamp(0.85, 1.15);
                self.distance = (self.distance * factor)
                    .clamp(self.default_distance * 0.05, self.default_distance * 20.0);
            }
        }
        if response.double_clicked() {
            let radius = self.default_distance / 2.6;
            *self = Self::for_radius(radius);
        }
    }
}

enum LoadState {
    Idle,
    Loading,
    Ready(Arc<CpuMesh>),
    Failed(String),
}

pub struct PreviewWindow {
    open: bool,
    path: Option<PathBuf>,
    load: LoadState,
    load_rx: Option<Receiver<Result<CpuMesh, String>>>,
    gpu: Arc<std::sync::Mutex<Option<BoundGpu>>>,
    camera: OrbitCamera,
}

impl Default for PreviewWindow {
    fn default() -> Self {
        Self {
            open: false,
            path: None,
            load: LoadState::Idle,
            load_rx: None,
            gpu: Arc::new(std::sync::Mutex::new(None)),
            camera: OrbitCamera::for_radius(1.0),
        }
    }
}

impl PreviewWindow {
    pub fn open_file(&mut self, path: PathBuf) {
        self.open = true;
        if self.path.as_ref() == Some(&path) && matches!(self.load, LoadState::Ready(_)) {
            return;
        }
        self.path = Some(path.clone());
        self.load = LoadState::Loading;
        let (tx, rx) = mpsc::channel();
        self.load_rx = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(load_obj_mesh(&path));
        });
    }

    pub fn poll_load(&mut self) {
        if let Some(rx) = self.load_rx.as_ref()
            && let Ok(result) = rx.try_recv()
        {
            self.load_rx = None;
            match result {
                Ok(mesh) => {
                    self.camera = OrbitCamera::for_radius(mesh.radius);
                    self.load = LoadState::Ready(Arc::new(mesh));
                }
                Err(err) => self.load = LoadState::Failed(err),
            }
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        self.poll_load();
        if matches!(self.load, LoadState::Loading) {
            ctx.request_repaint();
        }

        let mut open = self.open;
        let viewport_id = egui::ViewportId::from_hash_of(format!(
            "model_preview:{}",
            self.path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
        ));
        let help_id = format!(
            "preview_help:{}",
            self.path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
        );
        ctx.show_viewport_immediate(
            viewport_id,
            egui::ViewportBuilder::default()
                .with_title(preview_title(self.path.as_deref()))
                .with_inner_size([960.0, 720.0])
                .with_min_inner_size([480.0, 360.0]),
            |ui, class| {
                if class == egui::ViewportClass::EmbeddedWindow {
                    ui.label("Превью встроено в главное окно (вложенные viewport).");
                    return;
                }

                egui::Panel::bottom(help_id.clone()).show(ui, |ui| {
                    ui.label(
                        "ЛКМ — вращение   ·   ПКМ / СКМ — панорама   ·   скролл — масштаб   ·   двойной клик — сброс камеры",
                    );
                    match &self.load {
                        LoadState::Ready(mesh) => {
                            ui.label(format!(
                                "Вершин: {}   Треугольников: {}",
                                mesh.vertices.len(),
                                mesh.indices.len() / 3
                            ));
                        }
                        LoadState::Loading => {
                            ui.label("Загрузка OBJ…");
                        }
                        LoadState::Failed(err) => {
                            ui.colored_label(egui::Color32::RED, err);
                        }
                        LoadState::Idle => {}
                    }
                });

                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(egui::Color32::from_rgb(18, 20, 24)))
                    .show(ui, |ui| {
                        self.paint_scene(ui);
                    });

                if ui.ctx().input(|i| i.viewport().close_requested()) {
                    open = false;
                }
            },
        );
        self.open = open;
    }

    fn paint_scene(&mut self, ui: &mut egui::Ui) {
        let (rect, response) =
            ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
        if matches!(self.load, LoadState::Ready(_)) {
            self.camera.handle_input(&response, ui);
        }

        let LoadState::Ready(cpu) = &self.load else {
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                ui.centered_and_justified(|ui| match &self.load {
                    LoadState::Loading => {
                        ui.spinner();
                    }
                    LoadState::Failed(err) => {
                        ui.colored_label(egui::Color32::RED, err);
                    }
                    _ => {
                        ui.label("Нет модели");
                    }
                });
            });
            return;
        };

        let cpu = Arc::clone(cpu);
        let cpu_id = Arc::as_ptr(&cpu) as usize;
        let eye = self.camera.eye();
        let target = self.camera.target;
        let aspect = (rect.width() / rect.height()).max(0.1);
        let near = (self.camera.distance * 0.01).max(0.001);
        let far = (self.camera.distance * 30.0).max(near + 1.0);
        let proj =
            glam::camera::rh::proj::opengl::perspective(45_f32.to_radians(), aspect, near, far);
        let view = glam::camera::rh::view::look_at_mat4(eye, target, Vec3::Y);
        let model = Mat4::IDENTITY;
        let mvp = proj * view * model;

        let gpu = Arc::clone(&self.gpu);
        let callback = egui::PaintCallback {
            rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
                let gl = painter.gl();
                let mut slot = gpu.lock().expect("preview gpu lock");
                let needs_upload = slot.as_ref().is_none_or(|g| g.cpu_id != cpu_id);
                if needs_upload {
                    if let Some(old) = slot.take() {
                        old.mesh.destroy(gl);
                    }
                    match GpuMesh::new(gl, &cpu) {
                        Ok(mesh) => *slot = Some(BoundGpu { cpu_id, mesh }),
                        Err(err) => {
                            eprintln!("preview GPU upload failed: {err}");
                            return;
                        }
                    }
                }
                if let Some(bound) = slot.as_ref() {
                    bound.mesh.paint(gl, &info, mvp, model, eye);
                }
            })),
        };
        ui.painter().add(callback);
    }

    pub fn destroy_gl(&mut self, gl: &glow::Context) {
        if let Ok(mut slot) = self.gpu.lock()
            && let Some(bound) = slot.take()
        {
            bound.mesh.destroy(gl);
        }
    }

    fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
}

/// Several independent preview windows (one per model path).
#[derive(Default)]
pub struct PreviewHost {
    windows: Vec<PreviewWindow>,
}

impl PreviewHost {
    pub fn open(&mut self, path: PathBuf) {
        if let Some(existing) = self
            .windows
            .iter_mut()
            .find(|w| w.path() == Some(path.as_path()))
        {
            existing.open_file(path);
            return;
        }
        let mut window = PreviewWindow::default();
        window.open_file(path);
        self.windows.push(window);
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        for window in &mut self.windows {
            window.show(ctx);
        }
        self.windows.retain(|w| w.open);
    }

    pub fn destroy_gl(&mut self, gl: &glow::Context) {
        for window in &mut self.windows {
            window.destroy_gl(gl);
        }
    }
}

fn preview_title(path: Option<&Path>) -> String {
    let Some(path) = path else {
        return "3D превью".into();
    };
    if path
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("model.obj"))
        && let Some(folder) = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
    {
        return format!("3D превью — {folder}");
    }
    match path.file_name().and_then(|s| s.to_str()) {
        Some(name) => format!("3D превью — {name}"),
        None => "3D превью".into(),
    }
}

fn load_obj_mesh(path: &Path) -> Result<CpuMesh, String> {
    if !path.is_file() {
        return Err(format!("файл не найден: {}", path.display()));
    }

    let (models, _materials) = tobj::load_obj(
        path,
        &tobj::LoadOptions {
            triangulate: true,
            single_index: true,
            ignore_points: true,
            ignore_lines: true,
        },
    )
    .map_err(|e| format!("не удалось прочитать OBJ: {e}"))?;

    if models.is_empty() {
        return Err("OBJ не содержит мешей".into());
    }

    let mut positions: Vec<Vec3> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();

    for model in &models {
        let mesh = &model.mesh;
        let base = positions.len() as u32;
        if mesh.positions.len() % 3 != 0 {
            continue;
        }
        for p in mesh.positions.chunks_exact(3) {
            positions.push(Vec3::new(p[0], p[1], p[2]));
        }
        for idx in &mesh.indices {
            indices.push(base + *idx);
        }
    }

    if positions.is_empty() || indices.is_empty() {
        return Err("в OBJ нет треугольников".into());
    }

    let mut min = Vec3::splat(f32::MAX);
    let mut max = Vec3::splat(f32::MIN);
    for p in &positions {
        min = min.min(*p);
        max = max.max(*p);
    }
    let center = (min + max) * 0.5;
    let radius = positions
        .iter()
        .map(|p| (*p - center).length())
        .fold(0.0_f32, f32::max)
        .max(0.001);

    for p in &mut positions {
        *p -= center;
    }

    let normals = compute_normals(&positions, &indices);
    let vertices = positions
        .into_iter()
        .zip(normals)
        .map(|(pos, normal)| Vertex {
            pos: pos.to_array(),
            normal: normal.to_array(),
        })
        .collect();

    Ok(CpuMesh {
        vertices,
        indices,
        radius,
    })
}

fn compute_normals(positions: &[Vec3], indices: &[u32]) -> Vec<Vec3> {
    let mut normals = vec![Vec3::ZERO; positions.len()];
    for tri in indices.chunks_exact(3) {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        if i0 >= positions.len() || i1 >= positions.len() || i2 >= positions.len() {
            continue;
        }
        let n = (positions[i1] - positions[i0])
            .cross(positions[i2] - positions[i0])
            .normalize_or_zero();
        normals[i0] += n;
        normals[i1] += n;
        normals[i2] += n;
    }
    for n in &mut normals {
        *n = n.normalize_or_zero();
        if n.length_squared() < 1e-8 {
            *n = Vec3::Y;
        }
    }
    normals
}

impl GpuMesh {
    fn new(gl: &glow::Context, cpu: &CpuMesh) -> Result<Self, String> {
        let shader_version = if cfg!(target_arch = "wasm32") {
            "#version 300 es"
        } else {
            "#version 330"
        };

        // SAFETY: glow calls require an active GL context owned by eframe.
        unsafe {
            let program = compile_program(gl, shader_version, VERTEX_SHADER, FRAGMENT_SHADER)?;
            let vao = gl.create_vertex_array().map_err(|e| format!("vao: {e}"))?;
            let vbo = gl.create_buffer().map_err(|e| format!("vbo: {e}"))?;
            let ebo = gl.create_buffer().map_err(|e| format!("ebo: {e}"))?;

            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            gl.buffer_data_u8_slice(
                glow::ARRAY_BUFFER,
                vertices_as_bytes(&cpu.vertices),
                glow::STATIC_DRAW,
            );
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
            gl.buffer_data_u8_slice(
                glow::ELEMENT_ARRAY_BUFFER,
                u32_as_bytes(&cpu.indices),
                glow::STATIC_DRAW,
            );

            let stride = std::mem::size_of::<Vertex>() as i32;
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, stride, 0);
            gl.enable_vertex_attrib_array(1);
            gl.vertex_attrib_pointer_f32(
                1,
                3,
                glow::FLOAT,
                false,
                stride,
                (3 * std::mem::size_of::<f32>()) as i32,
            );

            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);

            Ok(Self {
                program,
                vao,
                vbo,
                ebo,
                index_count: cpu.indices.len() as i32,
            })
        }
    }

    fn paint(
        &self,
        gl: &glow::Context,
        info: &egui::PaintCallbackInfo,
        mvp: Mat4,
        model: Mat4,
        eye: Vec3,
    ) {
        let vp = info.viewport_in_pixels();
        let clip = info.clip_rect_in_pixels();
        // SAFETY: painter callback runs with a current GL context; we restore flags after draw.
        unsafe {
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LESS);
            gl.disable(glow::CULL_FACE);
            gl.enable(glow::SCISSOR_TEST);
            gl.viewport(vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px);
            gl.scissor(
                clip.left_px,
                clip.from_bottom_px,
                clip.width_px,
                clip.height_px,
            );
            gl.clear(glow::DEPTH_BUFFER_BIT);

            gl.use_program(Some(self.program));
            if let Some(loc) = gl.get_uniform_location(self.program, "u_mvp") {
                gl.uniform_matrix_4_f32_slice(Some(&loc), false, &mvp.to_cols_array());
            }
            if let Some(loc) = gl.get_uniform_location(self.program, "u_model") {
                gl.uniform_matrix_4_f32_slice(Some(&loc), false, &model.to_cols_array());
            }
            if let Some(loc) = gl.get_uniform_location(self.program, "u_eye") {
                gl.uniform_3_f32(Some(&loc), eye.x, eye.y, eye.z);
            }

            gl.bind_vertex_array(Some(self.vao));
            gl.draw_elements(glow::TRIANGLES, self.index_count, glow::UNSIGNED_INT, 0);
            gl.bind_vertex_array(None);

            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::SCISSOR_TEST);
        }
    }

    fn destroy(self, gl: &glow::Context) {
        // SAFETY: same GL context that created these objects.
        unsafe {
            gl.delete_program(self.program);
            gl.delete_vertex_array(self.vao);
            gl.delete_buffer(self.vbo);
            gl.delete_buffer(self.ebo);
        }
    }
}

unsafe fn compile_program(
    gl: &glow::Context,
    version: &str,
    vs_src: &str,
    fs_src: &str,
) -> Result<glow::Program, String> {
    unsafe {
        let program = gl.create_program().map_err(|e| e.to_string())?;
        let vs = compile_shader(gl, glow::VERTEX_SHADER, &format!("{version}\n{vs_src}"))?;
        let fs = compile_shader(gl, glow::FRAGMENT_SHADER, &format!("{version}\n{fs_src}"))?;
        gl.attach_shader(program, vs);
        gl.attach_shader(program, fs);
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            let log = gl.get_program_info_log(program);
            gl.delete_program(program);
            return Err(format!("link: {log}"));
        }
        gl.detach_shader(program, vs);
        gl.detach_shader(program, fs);
        gl.delete_shader(vs);
        gl.delete_shader(fs);
        Ok(program)
    }
}

unsafe fn compile_shader(
    gl: &glow::Context,
    kind: u32,
    source: &str,
) -> Result<glow::Shader, String> {
    unsafe {
        let shader = gl.create_shader(kind).map_err(|e| e.to_string())?;
        gl.shader_source(shader, source);
        gl.compile_shader(shader);
        if !gl.get_shader_compile_status(shader) {
            let log = gl.get_shader_info_log(shader);
            gl.delete_shader(shader);
            return Err(format!("shader: {log}"));
        }
        Ok(shader)
    }
}

fn vertices_as_bytes(vertices: &[Vertex]) -> &[u8] {
    let len = std::mem::size_of_val(vertices);
    // SAFETY: Vertex is repr(C) of packed f32s; used only as a GL buffer upload.
    unsafe { std::slice::from_raw_parts(vertices.as_ptr().cast::<u8>(), len) }
}

fn u32_as_bytes(indices: &[u32]) -> &[u8] {
    let len = std::mem::size_of_val(indices);
    unsafe { std::slice::from_raw_parts(indices.as_ptr().cast::<u8>(), len) }
}
