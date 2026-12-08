use crate::icons::{Icon, paint_icon};
use crate::markdown::{
    ParsedMarkdown, ThemePalette, parse_markdown, render_diff_view, render_parsed_markdown,
};
use codex_rust::platform;
use codex_rust::protocol::{
    ChatItem, CodexBridge, MessageKind, ModelOption, PageStage, PendingApproval, PendingUserInput,
    PlanStep, ServerEvent, ThreadSummary,
};
use egui::{
    Align, Color32, ColorImage, CornerRadius, FontData, FontDefinitions, FontFamily, Frame, Key,
    Layout, Margin, Modifiers, RichText, ScrollArea, Sense, Stroke, TextEdit, TextureHandle,
    TextureOptions, Ui, Vec2,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use sysinfo::{Pid, System};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarGrouping {
    Time,
    Project,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenPopover {
    None,
    Model,
    Plus,
    Policy,
    Profile,
    ThreadCtx,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingDangerConfirm {
    None,
    AutoApproveAll,
    FullAccessSandbox,
}

enum UiAsyncMsg {
    Server {
        epoch: u64,
        event: ServerEvent,
    },
    Ram {
        rust_mb: u64,
        backend_mb: u64,
        total_mb: u64,
    },
    FolderPicked(String),
    ImagesPicked(Vec<String>),
    ImageDecoded {
        path: String,
        image: Option<ColorImage>,
    },
    AsyncError(String),
}

struct PendingPrompt {
    start_request_id: u64,
    text: String,
    images: Vec<String>,
}

enum TextureState {
    Loading,
    Loaded(TextureHandle),
    Failed(Instant),
}

struct CachedMarkdown {
    dark: bool,
    version: u64,
    parsed: ParsedMarkdown,
}

pub struct CodexNativeApp {
    ctx_ref: egui::Context,
    tx: Sender<UiAsyncMsg>,
    rx: Receiver<UiAsyncMsg>,
    bridge: Option<CodexBridge>,
    bridge_epoch: u64,

    // Theme & layout state
    dark_mode: bool,
    dwm_applied_dark: Option<bool>,
    visuals_applied_dark: Option<bool>,
    sidebar_open: bool,
    grouping: SidebarGrouping,
    open_popover: OpenPopover,
    popover_pos: egui::Pos2,
    danger_confirm: PendingDangerConfirm,

    // Connection & account
    connected: bool,
    disconnect_reason: String,
    account_name: String,
    account_plan: String,
    account_raw: String,

    // Honest process-tree RSS telemetry & timing
    boot_instant: Instant,
    boot_connected_ms: Option<u64>,
    boot_threads_ms: Option<u64>,
    ram_rust_mb: u64,
    ram_backend_mb: u64,
    ram_total_mb: u64,
    last_load_ms: Option<u64>,
    last_load_kb: Option<f64>,

    // Workspace, models & policies
    cwd: String,
    models: Vec<ModelOption>,
    selected_model: String,
    effort: String,
    approval_policy: String,
    sandbox: String,

    // Threads & active conversation
    threads: Vec<ThreadSummary>,
    threads_version: u64,
    cached_sidebar_version: u64,
    cached_sidebar_grouping: SidebarGrouping,
    cached_sidebar_built_at: Instant,
    cached_sidebar_groups: Vec<(String, Vec<usize>)>,

    active_thread_id: Option<String>,
    active_turn_id: Option<String>,
    running_turns: HashMap<String, String>,
    pending_thread_req_id: Option<u64>,
    thread_load_gen: u64,
    is_streaming: bool,
    items: Vec<ChatItem>,
    local_seq: u64,
    older_cursor: Option<String>,
    loading_older: bool,
    stick_to_bottom: bool,
    expanded_cmd_outputs: HashSet<String>,

    // Composer & media
    composer_text: String,
    attached_images: Vec<String>,
    pending_prompt: Option<PendingPrompt>,
    last_text_paste: Option<Instant>,

    // Plan, diffs, approvals & interactive questions
    plan_explanation: String,
    plan_steps: Vec<PlanStep>,
    diff_text: String,
    diff_adds: usize,
    diff_dels: usize,
    diff_open: bool,
    total_tokens: u64,
    approvals: Vec<PendingApproval>,
    questions: Vec<PendingUserInput>,

    // Modals & inline rename
    search_open: bool,
    search_query: String,
    search_last_sent: String,
    search_changed_at: Instant,
    search_results: Vec<ThreadSummary>,
    ctx_thread_id: Option<String>,
    renaming_thread_id: Option<String>,
    rename_buf: String,
    lightbox_path: Option<String>,

    // True LRU texture cache + Markdown AST cache
    textures: HashMap<String, TextureState>,
    texture_order: VecDeque<String>,
    md_cache: HashMap<String, CachedMarkdown>,

    // Optional E2E visual self-test harness (compiled only with `--features self-test`)
    #[cfg(feature = "self-test")]
    self_test_dir: Option<PathBuf>,
    #[cfg(feature = "self-test")]
    self_test_step: usize,
    #[cfg(feature = "self-test")]
    self_test_timer: Instant,
    #[cfg(feature = "self-test")]
    self_test_waiting_shot: Option<String>,
    #[cfg(feature = "self-test")]
    self_test_giant_ms: Option<u64>,
    #[cfg(feature = "self-test")]
    self_test_giant_kb: Option<f64>,
    #[cfg(feature = "self-test")]
    self_test_older_count_before: usize,
    #[cfg(feature = "self-test")]
    self_test_older_count_after: usize,
}

fn configure_native_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let load_if = |paths: &[&str]| -> Option<Vec<u8>> {
        for p in paths {
            if let Ok(bytes) = fs::read(p) {
                return Some(bytes);
            }
        }
        None
    };

    if let Some(regular) = load_if(&[
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
    ]) {
        fonts
            .font_data
            .insert("segoe_regular".into(), FontData::from_owned(regular).into());
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe_regular".into());
    }

    if let Some(semibold) = load_if(&[
        r"C:\Windows\Fonts\seguisb.ttf",
        r"C:\Windows\Fonts\segoeuib.ttf",
    ]) {
        fonts.font_data.insert(
            "segoe_semibold".into(),
            FontData::from_owned(semibold).into(),
        );
        fonts.families.insert(
            FontFamily::Name("semibold".into()),
            vec!["segoe_semibold".into(), "segoe_regular".into()],
        );
    } else {
        fonts.families.insert(
            FontFamily::Name("semibold".into()),
            fonts
                .families
                .get(&FontFamily::Proportional)
                .cloned()
                .unwrap_or_default(),
        );
    }

    if let Some(mono) = load_if(&[
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\CascadiaCode.ttf",
        r"C:\Windows\Fonts\consola.ttf",
    ]) {
        fonts
            .font_data
            .insert("win_mono".into(), FontData::from_owned(mono).into());
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "win_mono".into());
    }

    ctx.set_fonts(fonts);
}

fn short_path(p: &str) -> String {
    if p.trim().is_empty() {
        return "Workspace".to_string();
    }
    Path::new(p)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| p.to_string())
}

fn time_bucket(now_secs: i64, updated_at: i64) -> &'static str {
    if updated_at <= 0 {
        return "Anteriores";
    }
    let diff = now_secs - updated_at;
    if diff < 86_400 {
        "Hoje"
    } else if diff < 2 * 86_400 {
        "Ontem"
    } else if diff < 7 * 86_400 {
        "Últimos 7 dias"
    } else if diff < 30 * 86_400 {
        "Últimos 30 dias"
    } else {
        "Anteriores"
    }
}

fn spawn_bridge(tx: &Sender<UiAsyncMsg>, ctx: &egui::Context, epoch: u64) -> Option<CodexBridge> {
    let ev_tx = tx.clone();
    let ev_ctx = ctx.clone();
    match CodexBridge::spawn(move |ev| {
        let _ = ev_tx.send(UiAsyncMsg::Server { epoch, event: ev });
        ev_ctx.request_repaint();
    }) {
        Ok(b) => Some(b),
        Err(e) => {
            let _ = tx.send(UiAsyncMsg::Server {
                epoch,
                event: ServerEvent::Error {
                    request_id: None,
                    thread_id: None,
                    is_turn_error: true,
                    is_page_error: false,
                    message: e.to_string(),
                },
            });
            None
        }
    }
}

impl CodexNativeApp {
    pub fn new(cc: &eframe::CreationContext<'_>, _self_test_dir: Option<PathBuf>) -> Self {
        configure_native_fonts(&cc.egui_ctx);

        let (tx, rx) = mpsc::channel::<UiAsyncMsg>();
        let bridge_epoch = 1u64;
        let bridge = spawn_bridge(&tx, &cc.egui_ctx, bridge_epoch);

        // Background O(n) process-tree RSS sampler (UI process + Codex backend)
        let ram_tx = tx.clone();
        let ram_ctx = cc.egui_ctx.clone();
        thread::Builder::new()
            .name("codex-rss-sampler".into())
            .spawn(move || {
                let self_pid = Pid::from_u32(std::process::id());
                let mut sys = System::new();
                loop {
                    let (r, _w, b) = platform::sample_process_tree_mb(&mut sys, self_pid, false);
                    if ram_tx
                        .send(UiAsyncMsg::Ram {
                            rust_mb: r,
                            backend_mb: b,
                            total_mb: r + b,
                        })
                        .is_err()
                    {
                        break;
                    }
                    ram_ctx.request_repaint();
                    thread::sleep(Duration::from_millis(3000));
                }
            })
            .ok();

        let default_cwd = platform::safe_default_cwd();

        Self {
            ctx_ref: cc.egui_ctx.clone(),
            tx,
            rx,
            bridge,
            bridge_epoch,
            dark_mode: true,
            dwm_applied_dark: None,
            visuals_applied_dark: None,
            sidebar_open: true,
            grouping: SidebarGrouping::Time,
            open_popover: OpenPopover::None,
            popover_pos: egui::pos2(0.0, 0.0),
            danger_confirm: PendingDangerConfirm::None,
            connected: false,
            disconnect_reason: String::new(),
            account_name: "Conectando...".into(),
            account_plan: "Codex".into(),
            account_raw: "Conectando...".into(),
            boot_instant: Instant::now(),
            boot_connected_ms: None,
            boot_threads_ms: None,
            ram_rust_mb: 0,
            ram_backend_mb: 0,
            ram_total_mb: 0,
            last_load_ms: None,
            last_load_kb: None,
            cwd: default_cwd,
            models: Vec::new(),
            selected_model: String::new(),
            effort: "medium".into(),
            approval_policy: "on-request".into(),
            sandbox: "workspace-write".into(),
            threads: Vec::new(),
            threads_version: 0,
            cached_sidebar_version: u64::MAX,
            cached_sidebar_grouping: SidebarGrouping::Time,
            cached_sidebar_built_at: Instant::now(),
            cached_sidebar_groups: Vec::new(),
            active_thread_id: None,
            active_turn_id: None,
            running_turns: HashMap::new(),
            pending_thread_req_id: None,
            thread_load_gen: 0,
            is_streaming: false,
            items: Vec::new(),
            local_seq: 1,
            older_cursor: None,
            loading_older: false,
            stick_to_bottom: false,
            expanded_cmd_outputs: HashSet::new(),
            composer_text: String::new(),
            attached_images: Vec::new(),
            pending_prompt: None,
            last_text_paste: None,
            plan_explanation: String::new(),
            plan_steps: Vec::new(),
            diff_text: String::new(),
            diff_adds: 0,
            diff_dels: 0,
            diff_open: false,
            total_tokens: 0,
            approvals: Vec::new(),
            questions: Vec::new(),
            search_open: false,
            search_query: String::new(),
            search_last_sent: String::new(),
            search_changed_at: Instant::now(),
            search_results: Vec::new(),
            ctx_thread_id: None,
            renaming_thread_id: None,
            rename_buf: String::new(),
            lightbox_path: None,
            textures: HashMap::new(),
            texture_order: VecDeque::new(),
            md_cache: HashMap::new(),
            #[cfg(feature = "self-test")]
            self_test_dir: _self_test_dir,
            #[cfg(feature = "self-test")]
            self_test_step: 0,
            #[cfg(feature = "self-test")]
            self_test_timer: Instant::now(),
            #[cfg(feature = "self-test")]
            self_test_waiting_shot: None,
            #[cfg(feature = "self-test")]
            self_test_giant_ms: None,
            #[cfg(feature = "self-test")]
            self_test_giant_kb: None,
            #[cfg(feature = "self-test")]
            self_test_older_count_before: 0,
            #[cfg(feature = "self-test")]
            self_test_older_count_after: 0,
        }
    }

    fn next_local_id(&mut self, prefix: &str) -> String {
        let seq = self.local_seq;
        self.local_seq += 1;
        format!("{}-{}", prefix, seq)
    }

    fn push_system_error(&mut self, msg: String) {
        let id = self.next_local_id("err");
        self.items.push(ChatItem {
            id,
            turn_id: None,
            kind: MessageKind::System,
            title: String::new(),
            text: msg,
            status: "failed".into(),
            image_paths: Vec::new(),
            version: 0,
        });
        self.stick_to_bottom = true;
    }

    fn report_bridge_result(&mut self, action: &str, res: anyhow::Result<()>) -> bool {
        if let Err(e) = res {
            self.push_system_error(format!("Falha ao {}: {}", action, e));
            false
        } else {
            true
        }
    }

    fn reconnect_bridge(&mut self) {
        self.bridge = None;
        self.bridge_epoch = self.bridge_epoch.wrapping_add(1);
        self.connected = false;
        self.disconnect_reason.clear();
        self.account_name = "Reconectando...".into();
        self.is_streaming = false;
        self.active_turn_id = None;
        self.running_turns.clear();
        self.loading_older = false;
        self.pending_prompt = None;
        self.pending_thread_req_id = None;
        self.approvals.clear();
        self.questions.clear();
        self.bridge = spawn_bridge(&self.tx, &self.ctx_ref, self.bridge_epoch);
    }

    fn palette(&self) -> ThemePalette {
        if self.dark_mode {
            ThemePalette::dark()
        } else {
            ThemePalette::light()
        }
    }

    fn apply_egui_visuals(&self, ctx: &egui::Context, pal: &ThemePalette) {
        let mut visuals = if pal.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        visuals.panel_fill = pal.bg_main;
        visuals.window_fill = pal.bg_popover;
        visuals.extreme_bg_color = pal.bg_surface;
        visuals.faint_bg_color = pal.bg_row_hover;
        visuals.window_stroke = Stroke::new(1.0_f32, pal.border);
        visuals.window_corner_radius = CornerRadius::same(14);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.border);
        visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
        visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
        visuals.widgets.hovered.bg_fill = pal.bg_row_hover;
        visuals.widgets.hovered.weak_bg_fill = pal.bg_row_hover;
        visuals.widgets.hovered.bg_stroke = Stroke::NONE;
        visuals.widgets.active.bg_fill = pal.bg_row_active;
        visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(96, 165, 250, 70);
        ctx.set_visuals(visuals);
    }

    /// True LRU texture cache backed by async background file reading + bounded decoding.
    /// Never blocks the UI thread on disk I/O or image decoding.
    fn get_or_request_texture(&mut self, path: &str) -> Option<TextureHandle> {
        // Touch LRU order on hit
        if let Some(state) = self.textures.get(path) {
            match state {
                TextureState::Loaded(tex) => {
                    let tex = tex.clone();
                    if let Some(pos) = self.texture_order.iter().position(|k| k == path) {
                        self.texture_order.remove(pos);
                    }
                    self.texture_order.push_back(path.to_string());
                    return Some(tex);
                }
                TextureState::Loading => return None,
                TextureState::Failed(when) => {
                    // Retry transient failures after 5 seconds instead of caching forever
                    if when.elapsed() < Duration::from_secs(5) {
                        return None;
                    }
                }
            }
        }

        // Reject unsafe/UNC/non-image paths before even spawning a decode thread
        if platform::is_unsafe_remote_or_device_path(path) {
            self.textures
                .insert(path.to_string(), TextureState::Failed(Instant::now()));
            return None;
        }

        self.textures
            .insert(path.to_string(), TextureState::Loading);
        let path_owned = path.to_string();
        let tx = self.tx.clone();
        let ctx = self.ctx_ref.clone();
        thread::spawn(move || {
            let decoded = platform::read_validated_image_bytes(&path_owned)
                .ok()
                .and_then(|(_, bytes)| platform::decode_raster_image_bounded(&bytes).ok())
                .map(|dyn_img| {
                    let resized = if dyn_img.width() > 1400 || dyn_img.height() > 1400 {
                        dyn_img.thumbnail(1400, 1400)
                    } else {
                        dyn_img
                    };
                    let rgba = resized.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())
                });
            let _ = tx.send(UiAsyncMsg::ImageDecoded {
                path: path_owned,
                image: decoded,
            });
            ctx.request_repaint();
        });
        None
    }

    fn insert_decoded_texture(&mut self, path: String, image: Option<ColorImage>) {
        if let Some(color_img) = image {
            // Evict least-recently-used texture if at capacity (24 textures)
            while self.texture_order.len() >= 24 {
                if let Some(old) = self.texture_order.pop_front() {
                    self.textures.remove(&old);
                }
            }
            let handle = self.ctx_ref.load_texture(
                format!("img_{}", path),
                color_img,
                TextureOptions::LINEAR,
            );
            if let Some(pos) = self.texture_order.iter().position(|k| k == &path) {
                self.texture_order.remove(pos);
            }
            self.texture_order.push_back(path.clone());
            self.textures.insert(path, TextureState::Loaded(handle));
        } else {
            self.textures
                .insert(path, TextureState::Failed(Instant::now()));
        }
    }

    fn paste_clipboard_image_async(&self) {
        let tx = self.tx.clone();
        let ctx = self.ctx_ref.clone();
        thread::spawn(move || {
            let Ok(mut clipboard) = arboard::Clipboard::new() else {
                return;
            };
            let Ok(img) = clipboard.get_image() else {
                return;
            };
            let Some(rgba) = image::RgbaImage::from_raw(
                img.width as u32,
                img.height as u32,
                img.bytes.into_owned(),
            ) else {
                return;
            };
            let mut png_bytes = Vec::new();
            if rgba
                .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
                .is_err()
            {
                return;
            }
            match platform::write_atomic_image("uploads", "paste", "png", &png_bytes) {
                Ok(path) => {
                    let _ = tx.send(UiAsyncMsg::ImagesPicked(vec![
                        path.to_string_lossy().to_string(),
                    ]));
                    ctx.request_repaint();
                }
                Err(e) => {
                    let _ = tx.send(UiAsyncMsg::AsyncError(format!(
                        "Falha ao salvar imagem da área de transferência: {}",
                        e
                    )));
                    ctx.request_repaint();
                }
            }
        });
    }

    fn pump_events(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                UiAsyncMsg::Ram {
                    rust_mb,
                    backend_mb,
                    total_mb,
                } => {
                    self.ram_rust_mb = rust_mb;
                    self.ram_backend_mb = backend_mb;
                    self.ram_total_mb = total_mb;
                }
                UiAsyncMsg::FolderPicked(folder) => {
                    self.cwd = folder;
                }
                UiAsyncMsg::ImagesPicked(paths) => {
                    for p in paths {
                        if let Some(valid) = platform::validate_local_raster_image(&p) {
                            self.attached_images
                                .push(valid.to_string_lossy().to_string());
                        }
                    }
                }
                UiAsyncMsg::ImageDecoded { path, image } => {
                    self.insert_decoded_texture(path, image);
                }
                UiAsyncMsg::AsyncError(msg) => {
                    self.push_system_error(msg);
                }
                UiAsyncMsg::Server { epoch, event } => {
                    if epoch == self.bridge_epoch {
                        self.handle_server_event(event);
                    }
                }
            }
        }
    }

    fn matches_active_thread(&self, event_tid: &Option<String>) -> bool {
        match event_tid {
            Some(tid) => self.active_thread_id.as_deref() == Some(tid.as_str()),
            None => self.active_thread_id.is_some(),
        }
    }

    fn handle_server_event(&mut self, ev: ServerEvent) {
        match ev {
            ServerEvent::Connected { .. } => {
                self.connected = true;
                self.disconnect_reason.clear();
                if self.boot_connected_ms.is_none() {
                    self.boot_connected_ms = Some(self.boot_instant.elapsed().as_millis() as u64);
                }
                let mut errs = Vec::new();
                if let Some(b) = &self.bridge {
                    if let Err(e) = b.read_account() {
                        errs.push(e);
                    }
                    if let Err(e) = b.list_models() {
                        errs.push(e);
                    }
                    if let Err(e) = b.list_threads(80) {
                        errs.push(e);
                    }
                    // After a reconnect, re-attach the currently open thread on the new server
                    if let Some(tid) = self.active_thread_id.clone() {
                        self.thread_load_gen = self.thread_load_gen.wrapping_add(1);
                        if let Err(e) = b.resume_thread(&tid, self.thread_load_gen) {
                            errs.push(e);
                        }
                    }
                }
                for e in errs {
                    self.push_system_error(format!("Falha na inicialização: {}", e));
                }
            }
            ServerEvent::AccountLoaded { label } => {
                self.account_raw = label.clone();
                if let Some((left, right)) = label.split_once('(') {
                    self.account_name = left.trim().to_string();
                    self.account_plan = format!("Codex {}", right.trim_end_matches(')').trim());
                } else {
                    self.account_name = label;
                    self.account_plan = "Codex".into();
                }
            }
            ServerEvent::ModelsLoaded { models } => {
                self.models = models;
                if self.selected_model.is_empty() {
                    if let Some(first) = self.models.first() {
                        self.selected_model = first.id.clone();
                    }
                }
            }
            ServerEvent::ThreadsLoaded { threads } => {
                if self.boot_threads_ms.is_none() && !threads.is_empty() {
                    self.boot_threads_ms = Some(self.boot_instant.elapsed().as_millis() as u64);
                }
                self.threads = threads;
                self.threads_version = self.threads_version.wrapping_add(1);
            }
            ServerEvent::SearchResultsLoaded { query, threads } => {
                if query == self.search_query.trim() {
                    self.search_results = threads;
                }
            }
            ServerEvent::ThreadActivated {
                request_id,
                is_new_or_fork,
                thread_id,
                cwd,
                model,
                sandbox,
                approval_policy,
                items,
            } => {
                // Guard C2 (strict):
                // - `thread/start` and `thread/fork` (`is_new_or_fork == true`) are accepted ONLY
                //   if `request_id` matches `self.pending_thread_req_id`! If the user navigated
                //   away via `open_thread` or `start_new_thread`, `pending_thread_req_id` was
                //   cleared and the delayed response is dropped.
                // - `thread/read` and `thread/resume` (`is_new_or_fork == false`) are accepted
                //   ONLY if they match the currently viewed `active_thread_id`.
                if is_new_or_fork {
                    if self.pending_thread_req_id != Some(request_id) {
                        return;
                    }
                    self.pending_thread_req_id = None;
                } else if self.active_thread_id.as_deref() != Some(thread_id.as_str()) {
                    return;
                }

                let matches_pending_start = self
                    .pending_prompt
                    .as_ref()
                    .map(|p| is_new_or_fork && p.start_request_id == request_id)
                    .unwrap_or(false);

                let same_thread = self.active_thread_id.as_deref() == Some(thread_id.as_str());
                self.active_thread_id = Some(thread_id.clone());
                if !cwd.is_empty() {
                    self.cwd = cwd;
                }
                if !model.is_empty() {
                    self.selected_model = model;
                }
                if let Some(sb) = sandbox {
                    self.sandbox = sb;
                }
                if let Some(ap) = approval_policy {
                    self.approval_policy = ap;
                }
                if !items.is_empty() {
                    self.items = items;
                    self.md_cache.clear();
                    if is_new_or_fork {
                        // Fork/start carries its own history; never inherit source pagination cursor
                        self.older_cursor = None;
                        self.loading_older = false;
                    }
                } else if !same_thread && !matches_pending_start {
                    self.items.clear();
                    self.md_cache.clear();
                    self.older_cursor = None;
                    self.loading_older = false;
                }
                if !same_thread {
                    self.plan_explanation.clear();
                    self.plan_steps.clear();
                    self.diff_text.clear();
                    self.diff_adds = 0;
                    self.diff_dels = 0;
                    self.diff_open = false;
                    if let Some(running_turn) = self.running_turns.get(&thread_id).cloned() {
                        self.active_turn_id = Some(running_turn);
                        self.is_streaming = true;
                    }
                }
                self.stick_to_bottom = true;

                if matches_pending_start {
                    if let Some(p) = self.pending_prompt.take() {
                        let send_res = if let Some(b) = &self.bridge {
                            b.start_turn(
                                &thread_id,
                                &p.text,
                                &p.images,
                                &self.cwd,
                                Some(&self.selected_model),
                                Some(&self.effort),
                                &self.approval_policy,
                                &self.sandbox,
                            )
                        } else {
                            Err(anyhow::anyhow!("Sem conexão com codex app-server"))
                        };
                        if let Err(e) = send_res {
                            self.is_streaming = false;
                            self.push_system_error(format!("Falha ao iniciar turno: {}", e));
                        }
                    }
                }
                if let Some(b) = &self.bridge {
                    let _ = b.list_threads(80);
                }
            }
            ServerEvent::TurnsPageLoaded {
                thread_id,
                request_gen,
                stage,
                items,
                next_cursor,
                latency_ms,
                payload_bytes,
            } => {
                // Guard H4: drop responses from previous threads or stale load generations
                if self.active_thread_id.as_deref() != Some(thread_id.as_str())
                    || request_gen != self.thread_load_gen
                {
                    return;
                }
                self.last_load_ms = Some(latency_ms);
                self.last_load_kb = Some(payload_bytes as f64 / 1024.0);

                match stage {
                    PageStage::Older => {
                        self.loading_older = false;
                        self.older_cursor = next_cursor;
                        let existing: HashSet<String> =
                            self.items.iter().map(|x| x.id.clone()).collect();
                        let mut merged: Vec<ChatItem> = items
                            .into_iter()
                            .filter(|x| !existing.contains(&x.id))
                            .collect();
                        merged.append(&mut self.items);
                        self.items = merged;
                    }
                    PageStage::Summary => {
                        self.older_cursor = next_cursor;
                        if self.items.is_empty() {
                            self.items = items;
                        } else {
                            // Stage 2 (`Full`) or a local turn arrived first: prepend only turns
                            // not already hydrated by `Full` so exact intra-turn order is preserved.
                            let existing_ids: HashSet<String> =
                                self.items.iter().map(|x| x.id.clone()).collect();
                            let existing_turns: HashSet<String> = self
                                .items
                                .iter()
                                .filter_map(|x| x.turn_id.clone())
                                .collect();
                            let mut prefix: Vec<ChatItem> = items
                                .into_iter()
                                .filter(|x| {
                                    !existing_ids.contains(&x.id)
                                        && x.turn_id
                                            .as_ref()
                                            .map(|tid| !existing_turns.contains(tid))
                                            .unwrap_or(true)
                                })
                                .collect();
                            prefix.append(&mut self.items);
                            self.items = prefix;
                        }
                        self.stick_to_bottom = true;
                    }
                    PageStage::Full => {
                        if items.is_empty() {
                            return;
                        }
                        if self.items.is_empty() {
                            self.items = items;
                        } else {
                            // Turn-preserving chronological merge:
                            // `Full` contains the exact ordered items (user -> reasoning -> commands ->
                            // diffs -> images -> agent) for the 4 most recent turns. Replace those turns
                            // as a contiguous block while keeping:
                            //   1) `older_prefix`: turns 5..8 from Stage 1 `Summary`
                            //   2) `items`: exact server-ordered Stage 2 `Full` turns
                            //   3) `newer_tail`: any `local-*` or live-streamed items appended after Stage 1
                            let full_ids: HashSet<String> =
                                items.iter().map(|x| x.id.clone()).collect();
                            let full_turns: HashSet<String> =
                                items.iter().filter_map(|x| x.turn_id.clone()).collect();

                            let is_in_full_range = |x: &ChatItem| -> bool {
                                full_ids.contains(&x.id)
                                    || x.turn_id
                                        .as_ref()
                                        .map(|tid| full_turns.contains(tid))
                                        .unwrap_or(false)
                            };

                            let first_overlap = self
                                .items
                                .iter()
                                .position(is_in_full_range)
                                .unwrap_or_else(|| {
                                    self.items
                                        .iter()
                                        .position(|x| x.id.starts_with("local-"))
                                        .unwrap_or(self.items.len())
                                });

                            let mut older_prefix = Vec::with_capacity(first_overlap);
                            let mut newer_tail = Vec::new();
                            for (i, existing) in self.items.drain(..).enumerate() {
                                if is_in_full_range(&existing) {
                                    self.md_cache.remove(&existing.id);
                                    continue;
                                }
                                if i < first_overlap && !existing.id.starts_with("local-") {
                                    older_prefix.push(existing);
                                } else {
                                    newer_tail.push(existing);
                                }
                            }

                            let mut rebuilt = Vec::with_capacity(
                                older_prefix.len() + items.len() + newer_tail.len(),
                            );
                            rebuilt.extend(older_prefix);
                            rebuilt.extend(items);
                            rebuilt.extend(newer_tail);
                            self.items = rebuilt;
                        }
                        self.stick_to_bottom = true;
                    }
                }
            }
            ServerEvent::TurnStarted { thread_id, turn_id } => {
                if let Some(tid) = &thread_id {
                    self.running_turns.insert(tid.clone(), turn_id.clone());
                }
                if !self.matches_active_thread(&thread_id) {
                    return;
                }
                self.active_turn_id = Some(turn_id);
                self.is_streaming = true;
                self.stick_to_bottom = true;
            }
            ServerEvent::TurnCompleted { thread_id, .. } => {
                if let Some(tid) = &thread_id {
                    self.running_turns.remove(tid);
                }
                if self.matches_active_thread(&thread_id) {
                    self.is_streaming = false;
                    self.active_turn_id = None;
                }
                if let Some(b) = &self.bridge {
                    let _ = b.list_threads(80);
                }
            }
            ServerEvent::ItemStarted { thread_id, item }
            | ServerEvent::ItemCompleted { thread_id, item } => {
                if !self.matches_active_thread(&thread_id) {
                    return;
                }
                self.upsert_item(item);
                self.stick_to_bottom = true;
            }
            ServerEvent::AgentDelta {
                thread_id,
                item_id,
                delta,
            } => {
                if self.matches_active_thread(&thread_id) {
                    self.append_delta(&item_id, MessageKind::Agent, &delta);
                }
            }
            ServerEvent::PlanDelta {
                thread_id,
                item_id,
                delta,
            } => {
                if self.matches_active_thread(&thread_id) {
                    self.append_delta(&item_id, MessageKind::Plan, &delta);
                }
            }
            ServerEvent::ReasoningDelta {
                thread_id,
                item_id,
                delta,
            } => {
                if self.matches_active_thread(&thread_id) {
                    self.append_delta(&item_id, MessageKind::Reasoning, &delta);
                }
            }
            ServerEvent::CommandOutputDelta {
                thread_id,
                item_id,
                delta,
            } => {
                if self.matches_active_thread(&thread_id) {
                    self.append_delta(&item_id, MessageKind::Command, &delta);
                }
            }
            ServerEvent::DiffUpdated { thread_id, diff } => {
                if self.matches_active_thread(&thread_id) {
                    self.diff_adds = diff
                        .lines()
                        .filter(|l| l.starts_with('+') && !l.starts_with("+++"))
                        .count();
                    self.diff_dels = diff
                        .lines()
                        .filter(|l| l.starts_with('-') && !l.starts_with("---"))
                        .count();
                    self.diff_text = diff;
                }
            }
            ServerEvent::PlanUpdated {
                thread_id,
                explanation,
                steps,
            } => {
                if self.matches_active_thread(&thread_id) {
                    self.plan_explanation = explanation;
                    self.plan_steps = steps;
                }
            }
            ServerEvent::TokenUsageUpdated {
                thread_id,
                total_tokens,
            } => {
                if self.matches_active_thread(&thread_id) {
                    self.total_tokens = total_tokens;
                }
            }
            ServerEvent::ApprovalRequested { approval } => {
                // Keep approvals across threads so no server turn is silently orphaned!
                self.approvals.push(approval);
            }
            ServerEvent::UserInputRequested { request } => {
                self.questions.push(request);
            }
            ServerEvent::Error {
                request_id,
                thread_id,
                is_turn_error,
                is_page_error,
                message,
            } => {
                let is_matching_start_err = match (request_id, self.pending_prompt.as_ref()) {
                    (Some(rid), Some(p)) => p.start_request_id == rid,
                    _ => false,
                };
                if let Some(rid) = request_id {
                    if self.pending_thread_req_id == Some(rid) {
                        self.pending_thread_req_id = None;
                    }
                    if is_matching_start_err {
                        self.pending_prompt = None;
                        self.is_streaming = false;
                    }
                }
                if is_page_error && (thread_id.is_none() || self.matches_active_thread(&thread_id))
                {
                    self.loading_older = false;
                }
                if is_turn_error {
                    if let Some(tid) = &thread_id {
                        self.running_turns.remove(tid);
                    }
                    let affects_active = match &thread_id {
                        Some(_) => self.matches_active_thread(&thread_id),
                        None => request_id.is_none() || is_matching_start_err,
                    };
                    if affects_active {
                        self.is_streaming = false;
                        self.active_turn_id = None;
                    }
                }
                // Only display thread-scoped errors inside their own thread
                if thread_id.is_none() || self.matches_active_thread(&thread_id) {
                    self.push_system_error(message);
                }
            }
            ServerEvent::Disconnected { reason } => {
                self.connected = false;
                self.is_streaming = false;
                self.active_turn_id = None;
                self.running_turns.clear();
                self.loading_older = false;
                self.pending_prompt = None;
                self.pending_thread_req_id = None;
                self.approvals.clear();
                self.questions.clear();
                self.disconnect_reason = reason.clone();
                self.account_name = "Desconectado".into();
                self.push_system_error(format!("Conexão encerrada: {}", reason));
            }
        }
    }

    fn upsert_item(&mut self, mut item: ChatItem) {
        if let Some(existing) = self.items.iter_mut().find(|x| x.id == item.id) {
            if item.text.is_empty() {
                item.text = existing.text.clone();
            }
            if item.image_paths.is_empty() {
                item.image_paths = existing.image_paths.clone();
            }
            if item.turn_id.is_none() {
                item.turn_id = existing.turn_id.clone();
            }
            item.version = existing.version.wrapping_add(1);
            *existing = item;
            return;
        }
        if item.kind == MessageKind::User {
            if let Some(pos) = self.items.iter().position(|x| {
                x.id.starts_with("local-") && x.kind == MessageKind::User && x.text == item.text
            }) {
                self.items[pos] = item;
                return;
            }
        }
        self.items.push(item);
    }

    fn append_delta(&mut self, item_id: &str, kind: MessageKind, delta: &str) {
        if let Some(it) = self.items.iter_mut().find(|x| x.id == item_id) {
            it.text.push_str(delta);
            it.version = it.version.wrapping_add(1);
        } else {
            self.items.push(ChatItem {
                id: item_id.to_string(),
                turn_id: self.active_turn_id.clone(),
                kind,
                title: String::new(),
                text: delta.to_string(),
                status: "inProgress".into(),
                image_paths: Vec::new(),
                version: 1,
            });
        }
        self.stick_to_bottom = true;
    }

    fn open_thread(&mut self, tid: String) {
        self.open_popover = OpenPopover::None;
        self.danger_confirm = PendingDangerConfirm::None;
        self.pending_prompt = None;
        self.pending_thread_req_id = None;
        self.thread_load_gen = self.thread_load_gen.wrapping_add(1);
        let load_gen = self.thread_load_gen;
        self.active_thread_id = Some(tid.clone());
        // Restore active turn controls if this thread has an in-progress turn
        if let Some(running_turn) = self.running_turns.get(&tid).cloned() {
            self.active_turn_id = Some(running_turn);
            self.is_streaming = true;
        } else {
            self.active_turn_id = None;
            self.is_streaming = false;
        }
        self.items.clear();
        self.md_cache.clear();
        self.expanded_cmd_outputs.clear();
        self.older_cursor = None;
        self.loading_older = false;
        self.plan_explanation.clear();
        self.plan_steps.clear();
        self.diff_text.clear();
        self.diff_adds = 0;
        self.diff_dels = 0;
        self.diff_open = false;
        self.stick_to_bottom = true;

        let res = match &self.bridge {
            Some(b) => b.resume_thread(&tid, load_gen),
            None => Err(anyhow::anyhow!("Sem conexão com codex app-server")),
        };
        self.report_bridge_result("abrir conversa", res);
    }

    fn start_new_thread(&mut self, custom_cwd: Option<String>) {
        self.open_popover = OpenPopover::None;
        self.danger_confirm = PendingDangerConfirm::None;
        self.pending_prompt = None;
        self.pending_thread_req_id = None;
        self.thread_load_gen = self.thread_load_gen.wrapping_add(1);
        if let Some(c) = custom_cwd {
            self.cwd = c;
        }
        self.active_thread_id = None;
        self.active_turn_id = None;
        self.items.clear();
        self.md_cache.clear();
        self.expanded_cmd_outputs.clear();
        self.older_cursor = None;
        self.loading_older = false;
        self.plan_explanation.clear();
        self.plan_steps.clear();
        self.diff_text.clear();
        self.diff_adds = 0;
        self.diff_dels = 0;
        self.diff_open = false;
        self.total_tokens = 0;
        self.is_streaming = false;
    }

    fn send_message(
        &mut self,
        override_text: Option<String>,
        override_images: Option<Vec<String>>,
    ) {
        let text = match override_text {
            Some(t) => t.trim().to_string(),
            None => {
                let t = self.composer_text.trim().to_string();
                self.composer_text.clear();
                t
            }
        };
        let images = match override_images {
            Some(imgs) => imgs,
            None => std::mem::take(&mut self.attached_images),
        };
        if text.is_empty() && images.is_empty() {
            return;
        }

        if self.bridge.is_none() || !self.connected {
            self.push_system_error(
                "Desconectado do codex app-server. Clique em Reconectar na barra superior.".into(),
            );
            return;
        }

        if self.active_thread_id.is_none() {
            let start_res = self.bridge.as_ref().unwrap().start_thread(
                &self.cwd,
                Some(&self.selected_model),
                &self.approval_policy,
                &self.sandbox,
            );
            match start_res {
                Ok(start_request_id) => {
                    self.pending_thread_req_id = Some(start_request_id);
                    self.pending_prompt = Some(PendingPrompt {
                        start_request_id,
                        text: text.clone(),
                        images: images.clone(),
                    });
                    self.is_streaming = true;
                    let local_id = self.next_local_id("local");
                    self.items.push(ChatItem {
                        id: local_id,
                        turn_id: None,
                        kind: MessageKind::User,
                        title: String::new(),
                        text,
                        status: "completed".into(),
                        image_paths: images,
                        version: 0,
                    });
                    self.stick_to_bottom = true;
                }
                Err(e) => {
                    self.push_system_error(format!("Falha ao iniciar conversa: {}", e));
                }
            }
            return;
        }

        let tid = self.active_thread_id.clone().unwrap();
        let res = self.bridge.as_ref().unwrap().start_turn(
            &tid,
            &text,
            &images,
            &self.cwd,
            Some(&self.selected_model),
            Some(&self.effort),
            &self.approval_policy,
            &self.sandbox,
        );
        if self.report_bridge_result("enviar mensagem", res) {
            self.is_streaming = true;
            self.stick_to_bottom = true;
        }
    }

    fn pick_folder_async(&self) {
        let start = self.cwd.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx_ref.clone();
        thread::spawn(move || {
            if let Some(folder) = rfd::FileDialog::new().set_directory(&start).pick_folder() {
                let _ = tx.send(UiAsyncMsg::FolderPicked(
                    folder.to_string_lossy().to_string(),
                ));
                ctx.request_repaint();
            }
        });
    }

    fn pick_images_async(&self) {
        let tx = self.tx.clone();
        let ctx = self.ctx_ref.clone();
        thread::spawn(move || {
            if let Some(files) = rfd::FileDialog::new()
                .add_filter("Imagens", &["png", "jpg", "jpeg", "webp", "gif"])
                .pick_files()
            {
                let paths = files
                    .into_iter()
                    .map(|f| f.to_string_lossy().to_string())
                    .collect();
                let _ = tx.send(UiAsyncMsg::ImagesPicked(paths));
                ctx.request_repaint();
            }
        });
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        // Drag-and-drop validated local raster images
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        for p in dropped {
            if let Some(valid) = platform::validate_local_raster_image(&p.to_string_lossy()) {
                self.attached_images
                    .push(valid.to_string_lossy().to_string());
            }
        }

        // Fix M6: egui-winit intercepts Ctrl+V press for text and emits Event::Paste(text)
        // when text is in clipboard, or nothing on press when an image is in clipboard —
        // while still emitting Key::V release AND Ctrl+Shift+V press!
        let (saw_text_paste, saw_ctrl_v_release) = ctx.input(|i| {
            let mut pasted = false;
            let mut v_rel = false;
            for ev in &i.events {
                match ev {
                    egui::Event::Paste(s) if !s.is_empty() => pasted = true,
                    egui::Event::Key {
                        key: Key::V,
                        pressed: false,
                        modifiers,
                        ..
                    } if modifiers.command && !modifiers.shift => v_rel = true,
                    _ => {}
                }
            }
            (pasted, v_rel)
        });
        if saw_text_paste {
            self.last_text_paste = Some(Instant::now());
        }
        let recent_text_paste = self
            .last_text_paste
            .map(|t| t.elapsed() < Duration::from_millis(450))
            .unwrap_or(false);
        let ctrl_shift_v =
            ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::V));
        if ctrl_shift_v || (saw_ctrl_v_release && !recent_text_paste) {
            self.paste_clipboard_image_async();
        }

        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::N)) {
            self.start_new_thread(None);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::B)) {
            self.sidebar_open = !self.sidebar_open;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::K)) {
            self.search_open = !self.search_open;
            self.search_query.clear();
            self.search_last_sent.clear();
            self.open_popover = OpenPopover::None;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::D))
            && !self.diff_text.is_empty()
        {
            self.diff_open = !self.diff_open;
        }
        // Only consume Escape globally when no inline rename needs to handle it directly
        if self.renaming_thread_id.is_none()
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.open_popover = OpenPopover::None;
            self.danger_confirm = PendingDangerConfirm::None;
            self.search_open = false;
            self.lightbox_path = None;
        }
    }

    fn ensure_sidebar_groups_cached(&mut self) {
        let stale_buckets = self.grouping == SidebarGrouping::Time
            && self.cached_sidebar_built_at.elapsed() >= Duration::from_secs(60);
        if self.cached_sidebar_version == self.threads_version
            && self.cached_sidebar_grouping == self.grouping
            && !stale_buckets
        {
            return;
        }

        self.cached_sidebar_groups.clear();
        match self.grouping {
            SidebarGrouping::Time => {
                let now_secs = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                let buckets = [
                    "Hoje",
                    "Ontem",
                    "Últimos 7 dias",
                    "Últimos 30 dias",
                    "Anteriores",
                ];
                let mut grouped: [Vec<usize>; 5] = Default::default();
                for (idx, t) in self.threads.iter().enumerate() {
                    let b = time_bucket(now_secs, t.updated_at);
                    let bi = match b {
                        "Hoje" => 0,
                        "Ontem" => 1,
                        "Últimos 7 dias" => 2,
                        "Últimos 30 dias" => 3,
                        _ => 4,
                    };
                    grouped[bi].push(idx);
                }
                for (b, list) in buckets.iter().zip(grouped) {
                    if !list.is_empty() {
                        self.cached_sidebar_groups.push(((*b).to_string(), list));
                    }
                }
            }
            SidebarGrouping::Project => {
                let mut map: HashMap<String, Vec<usize>> = HashMap::new();
                let mut order: Vec<String> = Vec::new();
                for (idx, t) in self.threads.iter().enumerate() {
                    let key = if t.cwd.is_empty() {
                        "Sem projeto".into()
                    } else {
                        t.cwd.clone()
                    };
                    if !map.contains_key(&key) {
                        order.push(key.clone());
                    }
                    map.entry(key).or_default().push(idx);
                }
                for key in order {
                    if let Some(list) = map.remove(&key) {
                        self.cached_sidebar_groups.push((key, list));
                    }
                }
            }
        }
        self.cached_sidebar_version = self.threads_version;
        self.cached_sidebar_grouping = self.grouping;
        self.cached_sidebar_built_at = Instant::now();
    }

    /* ===== SIDEBAR ===== */
    fn render_sidebar(&mut self, ctx: &egui::Context, pal: &ThemePalette) {
        self.ensure_sidebar_groups_cached();

        egui::SidePanel::left("sidebar_panel")
            .exact_width(260.0)
            .resizable(false)
            .frame(Frame::NONE.fill(pal.bg_sidebar).inner_margin(Margin::ZERO))
            .show(ctx, |ui| {
                // Header
                Frame::NONE
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (b_rect, b_resp) =
                                ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                            if b_resp.hovered() {
                                ui.painter().rect_filled(b_rect, 9.0_f32, pal.bg_row_hover);
                            }
                            paint_icon(
                                ui.painter(),
                                b_rect.shrink(6.0),
                                Icon::Brand,
                                pal.text_primary,
                            );
                            if b_resp.on_hover_text("Novo chat (Ctrl+N)").clicked() {
                                self.start_new_thread(None);
                            }

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let (c_rect, c_resp) =
                                    ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                                if c_resp.hovered() {
                                    ui.painter().rect_filled(c_rect, 9.0_f32, pal.bg_row_hover);
                                }
                                paint_icon(
                                    ui.painter(),
                                    c_rect.shrink(7.0),
                                    Icon::Sidebar,
                                    pal.text_secondary,
                                );
                                if c_resp
                                    .on_hover_text("Fechar barra lateral (Ctrl+B)")
                                    .clicked()
                                {
                                    self.sidebar_open = false;
                                }
                            });
                        });
                    });

                // Primary nav
                Frame::NONE
                    .inner_margin(Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        let nav_btn =
                            |ui: &mut Ui, icon: Icon, label: &str, right: Option<&str>| {
                                let desired = Vec2::new(ui.available_width(), 36.0);
                                let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
                                if resp.hovered() {
                                    ui.painter().rect_filled(rect, 9.0_f32, pal.bg_row_hover);
                                }
                                let icon_rect = egui::Rect::from_center_size(
                                    egui::pos2(rect.left() + 18.0, rect.center().y),
                                    Vec2::splat(17.0),
                                );
                                paint_icon(ui.painter(), icon_rect, icon, pal.text_primary);
                                ui.painter().text(
                                    egui::pos2(rect.left() + 36.0, rect.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    label,
                                    egui::FontId::proportional(13.5),
                                    pal.text_primary,
                                );
                                if let Some(sub) = right {
                                    ui.painter().text(
                                        egui::pos2(rect.right() - 10.0, rect.center().y),
                                        egui::Align2::RIGHT_CENTER,
                                        sub,
                                        egui::FontId::proportional(11.5),
                                        pal.text_muted,
                                    );
                                }
                                resp
                            };

                        if nav_btn(ui, Icon::NewChat, "Novo chat", None).clicked() {
                            self.start_new_thread(None);
                        }
                        if nav_btn(ui, Icon::Search, "Buscar em chats", Some("Ctrl+K")).clicked() {
                            self.search_open = true;
                            self.search_query.clear();
                            self.search_last_sent.clear();
                        }
                        let short_cwd = short_path(&self.cwd);
                        if nav_btn(ui, Icon::Folder, "Projeto", Some(&short_cwd)).clicked() {
                            self.pick_folder_async();
                        }
                    });

                ui.add_space(6.0);

                // Section header
                Frame::NONE
                    .inner_margin(Margin::symmetric(16, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Conversas")
                                    .size(11.5)
                                    .strong()
                                    .color(pal.text_muted),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let lbl = match self.grouping {
                                    SidebarGrouping::Time => "Por data",
                                    SidebarGrouping::Project => "Por projeto",
                                };
                                let btn = egui::Button::new(
                                    RichText::new(lbl).size(11.0).color(pal.text_muted),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(6));
                                if ui.add(btn).clicked() {
                                    self.grouping = match self.grouping {
                                        SidebarGrouping::Time => SidebarGrouping::Project,
                                        SidebarGrouping::Project => SidebarGrouping::Time,
                                    };
                                }
                            });
                        });
                    });

                // Scrollable threads
                let list_h = (ui.available_height() - 62.0).max(80.0);
                ScrollArea::vertical()
                    .id_salt("sidebar_threads_scroll")
                    .max_height(list_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        Frame::NONE
                            .inner_margin(Margin::symmetric(8, 2))
                            .show(ui, |ui| {
                                self.render_thread_groups(ui, pal);
                            });
                    });

                // Footer: Account + Honest RSS Telemetry
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    Frame::NONE
                        .stroke(Stroke::new(1.0_f32, pal.border))
                        .inner_margin(Margin::symmetric(8, 8))
                        .show(ui, |ui| {
                            let desired = Vec2::new(ui.available_width(), 44.0);
                            let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
                            if resp.hovered() {
                                ui.painter().rect_filled(rect, 10.0, pal.bg_row_hover);
                            }

                            let av_center = egui::pos2(rect.left() + 22.0, rect.center().y);
                            ui.painter().circle_filled(
                                av_center,
                                14.0,
                                Color32::from_rgb(59, 130, 246),
                            );
                            let initial = self
                                .account_name
                                .chars()
                                .next()
                                .map(|c| c.to_uppercase().to_string())
                                .unwrap_or_else(|| "U".into());
                            ui.painter().text(
                                av_center,
                                egui::Align2::CENTER_CENTER,
                                initial,
                                egui::FontId::proportional(13.0),
                                Color32::WHITE,
                            );

                            let dot_color = if self.is_streaming {
                                pal.amber
                            } else if self.connected {
                                pal.accent
                            } else {
                                pal.red
                            };
                            ui.painter().circle_filled(
                                egui::pos2(av_center.x + 10.0, av_center.y + 10.0),
                                4.5,
                                dot_color,
                            );

                            let name_trunc: String = self.account_name.chars().take(22).collect();
                            ui.painter().text(
                                egui::pos2(rect.left() + 44.0, rect.center().y - 7.0),
                                egui::Align2::LEFT_CENTER,
                                name_trunc,
                                egui::FontId::new(13.0, FontFamily::Name("semibold".into())),
                                pal.text_primary,
                            );
                            let sub =
                                format!("{} · {} MB RSS", self.account_plan, self.ram_rust_mb);
                            ui.painter().text(
                                egui::pos2(rect.left() + 44.0, rect.center().y + 8.0),
                                egui::Align2::LEFT_CENTER,
                                sub,
                                egui::FontId::proportional(11.0),
                                pal.text_muted,
                            );

                            if resp.clicked() {
                                if self.open_popover == OpenPopover::Profile {
                                    self.open_popover = OpenPopover::None;
                                } else {
                                    self.open_popover = OpenPopover::Profile;
                                    self.popover_pos = egui::pos2(rect.left(), rect.top() - 220.0);
                                }
                            }
                        });
                });
            });
    }

    fn render_thread_groups(&mut self, ui: &mut Ui, pal: &ThemePalette) {
        if self.threads.is_empty() {
            ui.add_space(16.0);
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("Nenhuma conversa ainda.")
                        .size(12.5)
                        .color(pal.text_muted),
                );
            });
            return;
        }

        let mut clicked_resume: Option<String> = None;
        let mut clicked_new_in_cwd: Option<String> = None;
        let mut commit_rename: Option<(String, String)> = None;
        let mut cancel_rename = false;
        let mut open_ctx: Option<(String, egui::Pos2)> = None;

        for g_idx in 0..self.cached_sidebar_groups.len() {
            let group_key = self.cached_sidebar_groups[g_idx].0.clone();
            let label = if self.grouping == SidebarGrouping::Project {
                short_path(&group_key)
            } else {
                group_key.clone()
            };

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(&label)
                        .size(11.5)
                        .strong()
                        .color(pal.text_muted),
                );
                if self.grouping == SidebarGrouping::Project {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let add =
                            egui::Button::new(RichText::new("+").size(13.0).color(pal.text_muted))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .min_size(Vec2::splat(20.0));
                        if ui
                            .add(add)
                            .on_hover_text("Novo chat neste projeto")
                            .clicked()
                        {
                            clicked_new_in_cwd = Some(group_key.clone());
                        }
                    });
                }
            });

            let row_count = self.cached_sidebar_groups[g_idx].1.len();
            for r_i in 0..row_count {
                let t_idx = self.cached_sidebar_groups[g_idx].1[r_i];
                let Some(t) = self.threads.get(t_idx) else {
                    continue;
                };
                let tid = t.id.clone();
                let is_active = self.active_thread_id.as_deref() == Some(tid.as_str());
                let is_renaming = self.renaming_thread_id.as_deref() == Some(tid.as_str());
                let has_pending_approval = self
                    .approvals
                    .iter()
                    .any(|a| a.thread_id.as_deref() == Some(tid.as_str()));

                if is_renaming {
                    let resp = ui.add(
                        TextEdit::singleline(&mut self.rename_buf)
                            .desired_width(ui.available_width() - 8.0),
                    );
                    resp.request_focus();
                    if ui.input(|i| i.key_pressed(Key::Enter)) {
                        commit_rename = Some((tid, self.rename_buf.trim().to_string()));
                    } else if ui.input(|i| i.key_pressed(Key::Escape)) {
                        cancel_rename = true;
                    }
                    continue;
                }

                let desired = Vec2::new(ui.available_width(), 34.0);
                let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
                let menu_rect = egui::Rect::from_min_max(
                    egui::pos2(rect.right() - 28.0, rect.top() + 4.0),
                    egui::pos2(rect.right() - 4.0, rect.bottom() - 4.0),
                );
                let pointer_over_menu = resp
                    .hover_pos()
                    .map(|p| menu_rect.contains(p))
                    .unwrap_or(false);

                if is_active {
                    ui.painter().rect_filled(rect, 9.0, pal.bg_row_active);
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 9.0, pal.bg_row_hover);
                }

                let title_trunc: String = if t.title.chars().count() > 26 {
                    format!("{}…", t.title.chars().take(25).collect::<String>())
                } else {
                    t.title.clone()
                };
                ui.painter().text(
                    egui::pos2(rect.left() + 10.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    title_trunc,
                    egui::FontId::proportional(13.2),
                    pal.text_primary,
                );

                if has_pending_approval {
                    ui.painter().circle_filled(
                        egui::pos2(rect.right() - 34.0, rect.center().y),
                        4.0,
                        pal.amber,
                    );
                }

                if resp.hovered() || is_active {
                    if pointer_over_menu {
                        ui.painter()
                            .rect_filled(menu_rect, 6.0_f32, pal.bg_surface_hover);
                    }
                    paint_icon(
                        ui.painter(),
                        menu_rect.shrink(4.0),
                        Icon::Dots,
                        pal.text_secondary,
                    );
                }

                if resp.clicked() {
                    if pointer_over_menu {
                        open_ctx = Some((tid, egui::pos2(rect.left() + 60.0, rect.bottom() + 4.0)));
                    } else {
                        clicked_resume = Some(tid);
                    }
                } else if resp.secondary_clicked() {
                    let pos = resp
                        .interact_pointer_pos()
                        .unwrap_or_else(|| egui::pos2(rect.left() + 60.0, rect.bottom() + 4.0));
                    open_ctx = Some((tid, pos));
                }
            }
        }

        if let Some((tid, pos)) = open_ctx {
            self.ctx_thread_id = Some(tid);
            self.open_popover = OpenPopover::ThreadCtx;
            self.popover_pos = pos;
        }
        if let Some(cwd) = clicked_new_in_cwd {
            self.start_new_thread(Some(cwd));
        }
        if let Some(tid) = clicked_resume {
            self.open_thread(tid);
        }
        if let Some((tid, new_name)) = commit_rename {
            self.renaming_thread_id = None;
            if !new_name.is_empty() {
                let res = match &self.bridge {
                    Some(b) => b
                        .rename_thread(&tid, &new_name)
                        .and_then(|_| b.list_threads(80)),
                    None => Err(anyhow::anyhow!("Desconectado")),
                };
                self.report_bridge_result("renomear conversa", res);
            }
        }
        if cancel_rename {
            self.renaming_thread_id = None;
        }
    }

    /* ===== TOPBAR ===== */
    fn render_topbar(&mut self, ui: &mut Ui, pal: &ThemePalette) {
        Frame::NONE
            .fill(pal.bg_main)
            .inner_margin(Margin::symmetric(14, 8))
            .show(ui, |ui| {
                ui.set_min_height(36.0);
                ui.horizontal(|ui| {
                    if !self.sidebar_open {
                        let (s_rect, s_resp) =
                            ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                        if s_resp.hovered() {
                            ui.painter().rect_filled(s_rect, 9.0_f32, pal.bg_row_hover);
                        }
                        paint_icon(
                            ui.painter(),
                            s_rect.shrink(7.0),
                            Icon::Sidebar,
                            pal.text_secondary,
                        );
                        if s_resp
                            .on_hover_text("Abrir barra lateral (Ctrl+B)")
                            .clicked()
                        {
                            self.sidebar_open = true;
                        }

                        let (n_rect, n_resp) =
                            ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                        if n_resp.hovered() {
                            ui.painter().rect_filled(n_rect, 9.0_f32, pal.bg_row_hover);
                        }
                        paint_icon(
                            ui.painter(),
                            n_rect.shrink(7.0),
                            Icon::NewChat,
                            pal.text_secondary,
                        );
                        if n_resp.on_hover_text("Novo chat (Ctrl+N)").clicked() {
                            self.start_new_thread(None);
                        }
                    }

                    // Neutral Codex Rust + Model selector
                    let model_disp = self
                        .models
                        .iter()
                        .find(|m| m.id == self.selected_model)
                        .map(|m| m.display_name.as_str())
                        .unwrap_or("");

                    let mut job = egui::text::LayoutJob::default();
                    job.append(
                        "Codex Rust",
                        0.0,
                        egui::TextFormat::simple(
                            egui::FontId::new(16.5, FontFamily::Name("semibold".into())),
                            pal.text_primary,
                        ),
                    );
                    if !model_disp.is_empty() {
                        job.append(
                            &format!("  {}", model_disp),
                            0.0,
                            egui::TextFormat::simple(
                                egui::FontId::proportional(14.5),
                                pal.text_muted,
                            ),
                        );
                    }
                    let galley = ui.painter().layout_job(job);
                    let m_size = Vec2::new(galley.size().x + 36.0, 34.0);
                    let (m_rect, m_resp) = ui.allocate_exact_size(m_size, Sense::click());
                    if m_resp.hovered() {
                        ui.painter().rect_filled(m_rect, 10.0_f32, pal.bg_row_hover);
                    }
                    ui.painter().galley(
                        egui::pos2(
                            m_rect.left() + 10.0,
                            m_rect.center().y - galley.size().y * 0.5,
                        ),
                        galley,
                        pal.text_primary,
                    );
                    let chev_rect = egui::Rect::from_center_size(
                        egui::pos2(m_rect.right() - 14.0, m_rect.center().y + 1.0),
                        Vec2::splat(13.0),
                    );
                    paint_icon(ui.painter(), chev_rect, Icon::ChevronDown, pal.text_muted);
                    if m_resp.clicked() {
                        if self.open_popover == OpenPopover::Model {
                            self.open_popover = OpenPopover::None;
                        } else {
                            self.open_popover = OpenPopover::Model;
                            self.popover_pos = egui::pos2(m_rect.left(), m_rect.bottom() + 6.0);
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !self.connected {
                            let rec_btn = egui::Button::new(
                                RichText::new("Reconectar")
                                    .size(12.0)
                                    .color(pal.btn_primary_fg),
                            )
                            .fill(pal.amber)
                            .corner_radius(CornerRadius::same(99));
                            if ui.add(rec_btn).clicked() {
                                self.reconnect_bridge();
                            }
                        }

                        let (r_rect, r_resp) =
                            ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                        if r_resp.hovered() {
                            ui.painter().rect_filled(r_rect, 9.0_f32, pal.bg_row_hover);
                        }
                        paint_icon(
                            ui.painter(),
                            r_rect.shrink(7.0),
                            Icon::Refresh,
                            pal.text_secondary,
                        );
                        if r_resp.on_hover_text("Recarregar conversas").clicked() {
                            let res = match &self.bridge {
                                Some(b) => b.list_threads(80),
                                None => Err(anyhow::anyhow!("Desconectado")),
                            };
                            self.report_bridge_result("recarregar conversas", res);
                        }

                        if !self.diff_text.trim().is_empty() {
                            let mut djob = egui::text::LayoutJob::default();
                            djob.append(
                                "Diff ",
                                0.0,
                                egui::TextFormat::simple(
                                    egui::FontId::proportional(12.5),
                                    pal.text_primary,
                                ),
                            );
                            if self.diff_adds > 0 {
                                djob.append(
                                    &format!("+{} ", self.diff_adds),
                                    0.0,
                                    egui::TextFormat::simple(
                                        egui::FontId::monospace(11.5),
                                        Color32::from_rgb(74, 222, 128),
                                    ),
                                );
                            }
                            if self.diff_dels > 0 {
                                djob.append(
                                    &format!("-{}", self.diff_dels),
                                    0.0,
                                    egui::TextFormat::simple(
                                        egui::FontId::monospace(11.5),
                                        Color32::from_rgb(248, 113, 113),
                                    ),
                                );
                            }
                            let d_btn = egui::Button::new(djob)
                                .fill(pal.bg_surface)
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .corner_radius(CornerRadius::same(99))
                                .min_size(Vec2::new(64.0, 30.0));
                            if ui.add(d_btn).on_hover_text("Alterações (Ctrl+D)").clicked() {
                                self.diff_open = !self.diff_open;
                            }
                        }
                    });
                });
            });
    }

    /* ===== COMPOSER ===== */
    fn render_composer(
        &mut self,
        ui: &mut Ui,
        pal: &ThemePalette,
        centered_width: f32,
        show_disclaimer: bool,
    ) {
        let mut trigger_send = false;
        let mut trigger_stop = false;

        ui.vertical_centered(|ui| {
            ui.set_max_width(centered_width);

            self.render_approvals_and_questions(ui, pal);

            Frame::NONE
                .fill(pal.bg_surface)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .corner_radius(CornerRadius::same(24))
                .inner_margin(Margin {
                    left: 16,
                    right: 12,
                    top: 12,
                    bottom: 10,
                })
                .show(ui, |ui| {
                    ui.set_width(centered_width - 28.0);

                    // Attached image previews
                    if !self.attached_images.is_empty() {
                        let mut remove_idx: Option<usize> = None;
                        ui.horizontal_wrapped(|ui| {
                            let count = self.attached_images.len();
                            for idx in 0..count {
                                let p = self.attached_images[idx].clone();
                                let tex = self.get_or_request_texture(&p);
                                Frame::NONE
                                    .fill(pal.bg_code)
                                    .stroke(Stroke::new(1.0_f32, pal.border_strong))
                                    .corner_radius(CornerRadius::same(10))
                                    .inner_margin(Margin::same(3))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            if let Some(t) = tex {
                                                ui.add(
                                                    egui::Image::new(&t)
                                                        .fit_to_exact_size(Vec2::splat(44.0))
                                                        .corner_radius(CornerRadius::same(8)),
                                                );
                                            } else {
                                                ui.label(
                                                    RichText::new(short_path(&p))
                                                        .size(11.5)
                                                        .color(pal.text_secondary),
                                                );
                                            }
                                            let rm = egui::Button::new(
                                                RichText::new("×")
                                                    .size(13.0)
                                                    .color(pal.text_secondary),
                                            )
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::NONE)
                                            .min_size(Vec2::splat(18.0));
                                            if ui.add(rm).clicked() {
                                                remove_idx = Some(idx);
                                            }
                                        });
                                    });
                            }
                        });
                        if let Some(idx) = remove_idx {
                            self.attached_images.remove(idx);
                        }
                        ui.add_space(6.0);
                    }

                    // Fix M12: consume Enter BEFORE TextEdit processes it when focused,
                    // so Shift+Enter inserts a newline cleanly anywhere and Enter never
                    // corrupts text by popping an unrelated trailing newline.
                    let composer_id = egui::Id::new("codex_composer_input");
                    let had_focus = ui.memory(|m| m.has_focus(composer_id));
                    let enter_to_send = had_focus
                        && ui.input_mut(|i| {
                            !i.modifiers.shift
                                && !i.modifiers.ctrl
                                && !i.modifiers.alt
                                && i.consume_key(Modifiers::NONE, Key::Enter)
                        });
                    if enter_to_send && !self.is_streaming {
                        trigger_send = true;
                    }

                    ui.add(
                        TextEdit::multiline(&mut self.composer_text)
                            .id(composer_id)
                            .hint_text(
                                RichText::new("Pergunte alguma coisa (Enter envia, Shift+Enter quebra linha)")
                                    .size(15.0)
                                    .color(pal.text_muted),
                            )
                            .frame(false)
                            .desired_rows(1)
                            .desired_width(ui.available_width())
                            .font(egui::FontId::proportional(15.0)),
                    );

                    ui.add_space(8.0);

                    ui.horizontal(|ui| {
                        let (p_rect, p_resp) =
                            ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                        if p_resp.hovered() {
                            ui.painter().rect_filled(p_rect, 16.0_f32, pal.bg_row_hover);
                        }
                        paint_icon(ui.painter(), p_rect.shrink(6.0), Icon::Plus, pal.text_primary);
                        if p_resp
                            .on_hover_text("Adicionar imagem, print (Ctrl+V / Ctrl+Shift+V) ou projeto")
                            .clicked()
                        {
                            if self.open_popover == OpenPopover::Plus {
                                self.open_popover = OpenPopover::None;
                            } else {
                                self.open_popover = OpenPopover::Plus;
                                self.popover_pos = egui::pos2(p_rect.left(), p_rect.top() - 165.0);
                            }
                        }

                        // Workspace folder chip
                        let short_c = short_path(&self.cwd);
                        let cg = ui.painter().layout_no_wrap(
                            short_c,
                            egui::FontId::proportional(12.2),
                            pal.text_secondary,
                        );
                        let (c_rect, c_resp) = ui
                            .allocate_exact_size(Vec2::new(cg.size().x + 34.0, 30.0), Sense::click());
                        if c_resp.hovered() {
                            ui.painter().rect_filled(c_rect, 15.0_f32, pal.bg_row_hover);
                        }
                        paint_icon(
                            ui.painter(),
                            egui::Rect::from_center_size(
                                egui::pos2(c_rect.left() + 14.0, c_rect.center().y),
                                Vec2::splat(14.0),
                            ),
                            Icon::Folder,
                            pal.text_secondary,
                        );
                        ui.painter().galley(
                            egui::pos2(
                                c_rect.left() + 26.0,
                                c_rect.center().y - cg.size().y * 0.5,
                            ),
                            cg,
                            pal.text_secondary,
                        );
                        if c_resp.on_hover_text(&self.cwd).clicked() {
                            self.pick_folder_async();
                        }

                        // Permissions & Sandbox chip (reflects real active policy)
                        let (pol_lbl, pol_color) = if self.sandbox == "danger-full-access" {
                            ("Acesso total", pal.red)
                        } else if self.approval_policy == "never" {
                            ("Auto-aprovar", pal.amber)
                        } else if self.sandbox == "read-only" {
                            ("Somente leitura", pal.blue)
                        } else {
                            ("Workspace", pal.text_secondary)
                        };
                        let pg = ui.painter().layout_no_wrap(
                            pol_lbl.to_string(),
                            egui::FontId::proportional(12.2),
                            pol_color,
                        );
                        let (pol_rect, pol_resp) = ui
                            .allocate_exact_size(Vec2::new(pg.size().x + 34.0, 30.0), Sense::click());
                        if pol_resp.hovered() {
                            ui.painter()
                                .rect_filled(pol_rect, 15.0_f32, pal.bg_row_hover);
                        }
                        paint_icon(
                            ui.painter(),
                            egui::Rect::from_center_size(
                                egui::pos2(pol_rect.left() + 14.0, pol_rect.center().y),
                                Vec2::splat(14.0),
                            ),
                            Icon::Shield,
                            pol_color,
                        );
                        ui.painter().galley(
                            egui::pos2(
                                pol_rect.left() + 26.0,
                                pol_rect.center().y - pg.size().y * 0.5,
                            ),
                            pg,
                            pol_color,
                        );
                        if pol_resp.on_hover_text("Permissões e Sandbox").clicked() {
                            if self.open_popover == OpenPopover::Policy {
                                self.open_popover = OpenPopover::None;
                                self.danger_confirm = PendingDangerConfirm::None;
                            } else {
                                self.open_popover = OpenPopover::Policy;
                                self.danger_confirm = PendingDangerConfirm::None;
                                self.popover_pos =
                                    egui::pos2(pol_rect.left(), pol_rect.top() - 280.0);
                            }
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let has_content = !self.composer_text.trim().is_empty()
                                || !self.attached_images.is_empty();
                            let (bg, fg, icon) = if self.is_streaming {
                                (pal.btn_primary_bg, pal.btn_primary_fg, Icon::StopSquare)
                            } else if has_content && self.connected {
                                (pal.btn_primary_bg, pal.btn_primary_fg, Icon::ArrowUp)
                            } else {
                                (
                                    if pal.dark {
                                        Color32::from_rgb(82, 82, 82)
                                    } else {
                                        Color32::from_rgb(215, 215, 215)
                                    },
                                    if pal.dark {
                                        Color32::from_rgb(33, 33, 33)
                                    } else {
                                        Color32::WHITE
                                    },
                                    Icon::ArrowUp,
                                )
                            };
                            let (s_rect, s_resp) =
                                ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                            ui.painter().circle_filled(s_rect.center(), 17.0, bg);
                            paint_icon(ui.painter(), s_rect.shrink(7.0), icon, fg);
                            if s_resp.clicked() {
                                if self.is_streaming {
                                    trigger_stop = true;
                                } else if has_content {
                                    trigger_send = true;
                                }
                            }

                            if self.total_tokens > 0 {
                                ui.label(
                                    RichText::new(format!(
                                        "{:.1}k tokens",
                                        self.total_tokens as f64 / 1000.0
                                    ))
                                    .size(11.5)
                                    .color(pal.text_muted),
                                );
                            }
                        });
                    });
                });

            if show_disclaimer {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Codex Rust — cliente desktop nativo para Codex CLI local. Revise comandos e alterações.",
                    )
                    .size(11.2)
                    .color(pal.text_muted),
                );
            }
        });

        if trigger_stop {
            if let (Some(b), Some(tid), Some(turn_id)) =
                (&self.bridge, &self.active_thread_id, &self.active_turn_id)
            {
                let res = b.interrupt_turn(tid, turn_id);
                self.report_bridge_result("interromper turno", res);
            } else {
                // Allow escaping a stalled streaming state if no turn_id was assigned yet
                self.is_streaming = false;
                self.pending_prompt = None;
            }
        } else if trigger_send {
            self.send_message(None, None);
        }
    }

    fn thread_label_for(&self, tid: &str) -> String {
        self.threads
            .iter()
            .find(|t| t.id == tid)
            .map(|t| t.title.chars().take(36).collect())
            .unwrap_or_else(|| tid.chars().take(10).collect())
    }

    fn render_approvals_and_questions(&mut self, ui: &mut Ui, pal: &ThemePalette) {
        let mut ap_action: Option<(usize, &str)> = None;
        let mut jump_to_thread: Option<String> = None;

        for idx in 0..self.approvals.len() {
            let ap = &self.approvals[idx];
            let belongs_other = ap
                .thread_id
                .as_deref()
                .map(|t| self.active_thread_id.as_deref() != Some(t))
                .unwrap_or(false);
            let thread_badge = ap
                .thread_id
                .as_deref()
                .map(|t| self.thread_label_for(t))
                .unwrap_or_else(|| "thread atual".into());

            // Look up associated fileChange diff when item_id matches
            let associated_diff: Option<String> = ap.item_id.as_deref().and_then(|iid| {
                self.items
                    .iter()
                    .find(|it| {
                        it.id == iid && it.kind == MessageKind::FileChange && !it.text.is_empty()
                    })
                    .map(|it| it.text.clone())
            });

            Frame::NONE
                .fill(pal.bg_popover)
                .stroke(Stroke::new(
                    1.2_f32,
                    if belongs_other {
                        pal.amber
                    } else {
                        pal.border_strong
                    },
                ))
                .corner_radius(CornerRadius::same(16))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(&ap.title)
                                .size(13.5)
                                .strong()
                                .color(pal.amber),
                        );
                        ui.label(
                            RichText::new(format!("· Thread: {}", thread_badge))
                                .size(11.5)
                                .color(if belongs_other {
                                    pal.amber
                                } else {
                                    pal.text_muted
                                }),
                        );
                        if belongs_other {
                            if let Some(tid) = ap.thread_id.clone() {
                                if ui.small_button("Abrir thread").clicked() {
                                    jump_to_thread = Some(tid);
                                }
                            }
                        }
                    });
                    if let Some(cwd) = &ap.cwd {
                        ui.label(
                            RichText::new(format!("Diretório: {}", cwd))
                                .monospace()
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                    }
                    if !ap.reason.is_empty() {
                        ui.label(
                            RichText::new(&ap.reason)
                                .size(12.5)
                                .color(pal.text_secondary),
                        );
                    }
                    if !ap.detail.is_empty() {
                        ui.add_space(4.0);
                        Frame::NONE
                            .fill(pal.bg_code)
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&ap.detail)
                                            .monospace()
                                            .size(12.0)
                                            .color(pal.text_primary),
                                    )
                                    .wrap()
                                    .selectable(true),
                                );
                            });
                    }
                    if let Some(diff_preview) = associated_diff {
                        ui.add_space(4.0);
                        render_diff_view(ui, &diff_preview, pal, &format!("ap_diff_{}", idx));
                    }
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        let ok = egui::Button::new(
                            RichText::new("Permitir")
                                .size(12.5)
                                .color(pal.btn_primary_fg),
                        )
                        .fill(pal.btn_primary_bg)
                        .corner_radius(CornerRadius::same(99));
                        if ui.add(ok).clicked() {
                            ap_action = Some((idx, "accept"));
                        }
                        let sess = egui::Button::new(
                            RichText::new("Permitir nesta sessão")
                                .size(12.5)
                                .color(pal.text_primary),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::new(1.0_f32, pal.border_strong))
                        .corner_radius(CornerRadius::same(99));
                        if ui.add(sess).clicked() {
                            ap_action = Some((idx, "acceptForSession"));
                        }
                        let dec =
                            egui::Button::new(RichText::new("Recusar").size(12.5).color(pal.red))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::new(1.0_f32, pal.red))
                                .corner_radius(CornerRadius::same(99));
                        if ui.add(dec).clicked() {
                            ap_action = Some((idx, "decline"));
                        }
                        let cancel = egui::Button::new(
                            RichText::new("Cancelar turno")
                                .size(12.0)
                                .color(pal.text_muted),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::new(1.0_f32, pal.border))
                        .corner_radius(CornerRadius::same(99));
                        if ui.add(cancel).clicked() {
                            ap_action = Some((idx, "cancel"));
                        }
                    });
                });
            ui.add_space(6.0);
        }
        if let Some(tid) = jump_to_thread {
            self.open_thread(tid);
        }
        if let Some((idx, decision)) = ap_action {
            let ap = self.approvals.remove(idx);
            let res = match &self.bridge {
                Some(b) => b.respond_approval(
                    ap.rpc_id,
                    decision,
                    ap.is_permissions,
                    ap.requested_permissions,
                ),
                None => Err(anyhow::anyhow!("Desconectado")),
            };
            self.report_bridge_result("responder aprovação", res);
        }

        let mut submit_q: Option<usize> = None;
        for (r_idx, req) in self.questions.iter_mut().enumerate() {
            Frame::NONE
                .fill(pal.bg_popover)
                .stroke(Stroke::new(1.0_f32, pal.border_strong))
                .corner_radius(CornerRadius::same(16))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("Pergunta do assistente")
                            .size(13.5)
                            .strong()
                            .color(pal.blue),
                    );
                    for q in &mut req.questions {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(&q.question)
                                .size(13.0)
                                .color(pal.text_primary),
                        );
                        if !q.options.is_empty() {
                            ui.horizontal_wrapped(|ui| {
                                for opt in &q.options {
                                    let b = egui::Button::new(
                                        RichText::new(opt).size(12.0).color(pal.text_primary),
                                    )
                                    .fill(pal.bg_surface)
                                    .corner_radius(CornerRadius::same(99));
                                    if ui.add(b).clicked() {
                                        q.answer_text = opt.clone();
                                    }
                                }
                            });
                        }
                        ui.add(
                            TextEdit::singleline(&mut q.answer_text)
                                .desired_width(ui.available_width()),
                        );
                    }
                    ui.add_space(8.0);
                    let send_q = egui::Button::new(
                        RichText::new("Enviar resposta")
                            .size(12.5)
                            .color(pal.btn_primary_fg),
                    )
                    .fill(pal.btn_primary_bg)
                    .corner_radius(CornerRadius::same(99));
                    if ui.add(send_q).clicked() {
                        submit_q = Some(r_idx);
                    }
                });
            ui.add_space(6.0);
        }
        if let Some(r_idx) = submit_q {
            let req = self.questions.remove(r_idx);
            let pairs: Vec<(String, String)> = req
                .questions
                .into_iter()
                .map(|q| (q.id, q.answer_text))
                .collect();
            let res = match &self.bridge {
                Some(b) => b.respond_user_input(req.rpc_id, &pairs),
                None => Err(anyhow::anyhow!("Desconectado")),
            };
            self.report_bridge_result("enviar resposta", res);
        }
    }

    fn render_cached_markdown_disjoint(
        md_cache: &mut HashMap<String, CachedMarkdown>,
        ui: &mut Ui,
        item: &ChatItem,
        pal: &ThemePalette,
        salt: &str,
    ) {
        let needs_reparse = match md_cache.get(&item.id) {
            Some(c) => c.dark != pal.dark || c.version != item.version,
            None => true,
        };
        if needs_reparse {
            if md_cache.len() >= 2048 {
                if let Some(evict_key) = md_cache.keys().find(|k| k.as_str() != item.id).cloned() {
                    md_cache.remove(&evict_key);
                }
            }
            let parsed = parse_markdown(&item.text, pal);
            md_cache.insert(
                item.id.clone(),
                CachedMarkdown {
                    dark: pal.dark,
                    version: item.version,
                    parsed,
                },
            );
        }
        if let Some(cached) = md_cache.get_mut(&item.id) {
            render_parsed_markdown(ui, &mut cached.parsed, pal, salt);
        }
    }

    /* ===== CHAT MESSAGES (CACHED MARKDOWN + DISJOINT FIELD BORROWING) ===== */
    fn render_chat_messages(&mut self, ui: &mut Ui, pal: &ThemePalette, col_w: f32) {
        let mut load_older = false;
        let mut trigger_fork = false;
        let mut trigger_regen: Option<(String, Vec<String>)> = None;
        let mut open_os_req: Option<(String, bool)> = None;

        if self.older_cursor.is_some() {
            ui.vertical_centered(|ui| {
                let lbl = if self.loading_older {
                    "Carregando anteriores..."
                } else {
                    "Carregar mensagens anteriores"
                };
                let btn =
                    egui::Button::new(RichText::new(lbl).size(12.5).color(pal.text_secondary))
                        .fill(pal.bg_surface)
                        .stroke(Stroke::new(1.0_f32, pal.border))
                        .corner_radius(CornerRadius::same(99))
                        .min_size(Vec2::new(200.0, 32.0));
                if ui.add_enabled(!self.loading_older, btn).clicked() {
                    load_older = true;
                }
            });
            ui.add_space(12.0);
        }

        if !self.plan_steps.is_empty() {
            Frame::NONE
                .fill(pal.bg_surface)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(col_w - 24.0);
                    ui.label(
                        RichText::new("Plano de execução")
                            .size(12.5)
                            .strong()
                            .color(pal.text_secondary),
                    );
                    if !self.plan_explanation.is_empty() {
                        ui.label(
                            RichText::new(&self.plan_explanation)
                                .size(13.0)
                                .color(pal.text_secondary),
                        );
                    }
                    ui.add_space(4.0);
                    for s in &self.plan_steps {
                        let done = s.status == "completed";
                        let mark = if done {
                            "✓"
                        } else if s.status == "inProgress" {
                            "●"
                        } else {
                            "○"
                        };
                        let mut rt = RichText::new(format!("{} {}", mark, s.step)).size(13.0);
                        rt = if done {
                            rt.strikethrough().color(pal.text_muted)
                        } else {
                            rt.color(pal.text_primary)
                        };
                        ui.label(rt);
                    }
                });
            ui.add_space(12.0);
        }

        let item_count = self.items.len();
        let last_agent_idx = self
            .items
            .iter()
            .rposition(|x| x.kind == MessageKind::Agent);

        for idx in 0..item_count {
            let kind = self.items[idx].kind.clone();
            let item_id = self.items[idx].id.clone();
            let running = matches!(
                self.items[idx].status.as_str(),
                "inProgress" | "running" | "generating"
            );

            match kind {
                MessageKind::User => {
                    let img_paths = self.items[idx].image_paths.clone();
                    if !img_paths.is_empty() {
                        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                            for p in img_paths.iter().rev() {
                                if let Some(tex) = self.get_or_request_texture(p) {
                                    let img_resp = ui.add(
                                        egui::Image::new(&tex)
                                            .max_size(Vec2::splat(220.0))
                                            .corner_radius(CornerRadius::same(14))
                                            .sense(Sense::click()),
                                    );
                                    if img_resp.clicked() {
                                        self.lightbox_path = Some(p.clone());
                                    }
                                }
                            }
                        });
                        ui.add_space(6.0);
                    }
                    if !self.items[idx].text.is_empty() {
                        let max_bubble_w = col_w * 0.72;
                        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                            Frame::NONE
                                .fill(pal.bg_surface)
                                .corner_radius(CornerRadius::same(22))
                                .inner_margin(Margin::symmetric(16, 10))
                                .show(ui, |ui| {
                                    ui.set_max_width(max_bubble_w - 32.0);
                                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&self.items[idx].text)
                                                    .size(15.0)
                                                    .color(pal.text_primary),
                                            )
                                            .wrap()
                                            .selectable(true),
                                        );
                                    });
                                });
                        });
                    }
                }
                MessageKind::Agent => {
                    let is_last = Some(idx) == last_agent_idx;
                    let salt = format!("agent_{}", item_id);
                    Self::render_cached_markdown_disjoint(
                        &mut self.md_cache,
                        ui,
                        &self.items[idx],
                        pal,
                        &salt,
                    );
                    if !self.is_streaming {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let c_btn = egui::Button::new(
                                RichText::new("Copiar").size(11.5).color(pal.text_muted),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(6));
                            if ui.add(c_btn).clicked() {
                                ui.ctx().copy_text(self.items[idx].text.clone());
                            }
                            let f_btn = egui::Button::new(
                                RichText::new("Ramificar").size(11.5).color(pal.text_muted),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(6));
                            if ui.add(f_btn).clicked() {
                                trigger_fork = true;
                            }
                            if is_last {
                                let r_btn = egui::Button::new(
                                    RichText::new("Gerar novamente")
                                        .size(11.5)
                                        .color(pal.text_muted),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(6));
                                if ui.add(r_btn).clicked() {
                                    if let Some(last_u) = self.items.iter().rev().find(|x| {
                                        x.kind == MessageKind::User
                                            && (!x.text.is_empty() || !x.image_paths.is_empty())
                                    }) {
                                        trigger_regen =
                                            Some((last_u.text.clone(), last_u.image_paths.clone()));
                                    }
                                }
                            }
                        });
                    }
                }
                MessageKind::ImageGeneration | MessageKind::ImageView => {
                    let img_paths = self.items[idx].image_paths.clone();
                    if img_paths.is_empty() {
                        Frame::NONE
                            .fill(pal.bg_surface)
                            .corner_radius(CornerRadius::same(16))
                            .inner_margin(Margin::same(24))
                            .show(ui, |ui| {
                                ui.set_min_size(Vec2::new(320.0, 120.0));
                                ui.centered_and_justified(|ui| {
                                    ui.horizontal(|ui| {
                                        if running {
                                            ui.spinner();
                                            ui.label(
                                                RichText::new("Criando imagem...")
                                                    .size(14.0)
                                                    .color(pal.text_secondary),
                                            );
                                        } else {
                                            ui.label(
                                                RichText::new("Imagem indisponível ou bloqueada pela política de caminhos.")
                                                    .size(13.0)
                                                    .color(pal.text_muted),
                                            );
                                        }
                                    });
                                });
                            });
                    } else {
                        for p in &img_paths {
                            if let Some(tex) = self.get_or_request_texture(p) {
                                let img_resp = ui.add(
                                    egui::Image::new(&tex)
                                        .max_size(Vec2::new(500.0, 500.0))
                                        .corner_radius(CornerRadius::same(16))
                                        .sense(Sense::click()),
                                );
                                if img_resp.clicked() {
                                    self.lightbox_path = Some(p.clone());
                                }
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    let b1 = egui::Button::new(
                                        RichText::new("Ampliar")
                                            .size(11.5)
                                            .color(pal.text_secondary),
                                    )
                                    .fill(pal.bg_surface)
                                    .corner_radius(CornerRadius::same(8));
                                    if ui.add(b1).clicked() {
                                        self.lightbox_path = Some(p.clone());
                                    }
                                    let b2 = egui::Button::new(
                                        RichText::new("Abrir no Windows")
                                            .size(11.5)
                                            .color(pal.text_secondary),
                                    )
                                    .fill(pal.bg_surface)
                                    .corner_radius(CornerRadius::same(8));
                                    if ui.add(b2).clicked() {
                                        open_os_req = Some((p.clone(), false));
                                    }
                                    let b3 = egui::Button::new(
                                        RichText::new("Mostrar na pasta")
                                            .size(11.5)
                                            .color(pal.text_secondary),
                                    )
                                    .fill(pal.bg_surface)
                                    .corner_radius(CornerRadius::same(8));
                                    if ui.add(b3).clicked() {
                                        open_os_req = Some((p.clone(), true));
                                    }
                                });
                            } else {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(
                                        RichText::new(format!("Carregando {}...", short_path(p)))
                                            .size(12.5)
                                            .color(pal.text_muted),
                                    );
                                });
                            }
                        }
                    }
                }
                MessageKind::Reasoning => {
                    let lbl = if running { "Pensando..." } else { "Pensou" };
                    egui::CollapsingHeader::new(
                        RichText::new(lbl).size(13.0).color(pal.text_secondary),
                    )
                    .id_salt(format!("reas_{}", item_id))
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&self.items[idx].text)
                                    .size(13.0)
                                    .color(pal.text_muted),
                            )
                            .wrap(),
                        );
                    });
                }
                MessageKind::Command => {
                    let clean_raw = self.items[idx].title.as_str();
                    let clean: String = if clean_raw.chars().count() > 74 {
                        format!("{}…", clean_raw.chars().take(73).collect::<String>())
                    } else {
                        clean_raw.to_string()
                    };
                    let lbl = format!(
                        "{}: {}",
                        if running { "Executando" } else { "Executou" },
                        clean
                    );
                    let expanded = self.expanded_cmd_outputs.contains(&item_id);
                    let mut toggle_expand = false;

                    egui::CollapsingHeader::new(
                        RichText::new(lbl).size(13.0).color(pal.text_secondary),
                    )
                    .id_salt(format!("cmd_{}", item_id))
                    .default_open(running)
                    .show(ui, |ui| {
                        Frame::NONE
                            .fill(pal.bg_code)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                let out_str = self.items[idx].text.as_str();
                                const MAX_PREVIEW_BYTES: usize = 12 * 1024;
                                let (display_slice, truncated) = if !expanded
                                    && out_str.len() > MAX_PREVIEW_BYTES
                                {
                                    // Find a valid UTF-8 boundary near the tail
                                    let mut start = out_str.len() - MAX_PREVIEW_BYTES;
                                    while !out_str.is_char_boundary(start) && start < out_str.len()
                                    {
                                        start += 1;
                                    }
                                    (&out_str[start..], true)
                                } else {
                                    (out_str, false)
                                };
                                ScrollArea::vertical()
                                    .id_salt(format!("cmd_out_{}", item_id))
                                    .max_height(260.0)
                                    .show(ui, |ui| {
                                        if truncated {
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new(format!(
                                                        "(mostrando últimos 12 KiB de {:.1} KiB)",
                                                        out_str.len() as f64 / 1024.0
                                                    ))
                                                    .size(11.0)
                                                    .color(pal.text_muted),
                                                );
                                                if ui.small_button("Expandir tudo").clicked() {
                                                    toggle_expand = true;
                                                }
                                            });
                                        }
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(if display_slice.is_empty() {
                                                    "(sem saída)"
                                                } else {
                                                    display_slice
                                                })
                                                .monospace()
                                                .size(12.0)
                                                .color(pal.text_secondary),
                                            )
                                            .wrap()
                                            .selectable(true),
                                        );
                                    });
                            });
                    });
                    if toggle_expand {
                        self.expanded_cmd_outputs.insert(item_id);
                    }
                }
                MessageKind::FileChange => {
                    let title = self.items[idx].title.as_str();
                    egui::CollapsingHeader::new(
                        RichText::new(title).size(13.0).color(pal.text_secondary),
                    )
                    .id_salt(format!("fc_{}", item_id))
                    .show(ui, |ui| {
                        Frame::NONE
                            .fill(pal.bg_code)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                render_diff_view(
                                    ui,
                                    &self.items[idx].text,
                                    pal,
                                    &format!("fc_diff_{}", item_id),
                                );
                            });
                    });
                }
                MessageKind::Plan => {
                    let salt = format!("plan_{}", item_id);
                    Self::render_cached_markdown_disjoint(
                        &mut self.md_cache,
                        ui,
                        &self.items[idx],
                        pal,
                        &salt,
                    );
                }
                MessageKind::System => {
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(&self.items[idx].text)
                                .size(12.5)
                                .color(pal.text_muted),
                        );
                    });
                }
                _ => {
                    let lbl = if self.items[idx].title.is_empty() {
                        "Atividade"
                    } else {
                        self.items[idx].title.as_str()
                    };
                    egui::CollapsingHeader::new(
                        RichText::new(lbl).size(13.0).color(pal.text_secondary),
                    )
                    .id_salt(format!("tool_{}", item_id))
                    .show(ui, |ui| {
                        if !self.items[idx].text.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&self.items[idx].text)
                                        .monospace()
                                        .size(12.0)
                                        .color(pal.text_secondary),
                                )
                                .wrap(),
                            );
                        }
                    });
                }
            }

            ui.add_space(14.0);
        }

        if self.is_streaming {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Gerando...").size(13.0).color(pal.text_muted));
            });
        }

        if let Some((path, reveal)) = open_os_req {
            if let Err(e) = platform::open_image_in_os(&path, reveal) {
                self.push_system_error(format!("Não foi possível abrir imagem: {}", e));
            }
        }
        if load_older {
            if let (Some(tid), Some(cur)) =
                (self.active_thread_id.clone(), self.older_cursor.clone())
            {
                let load_gen = self.thread_load_gen;
                let res = match &self.bridge {
                    Some(b) => b.load_turns_page(&tid, Some(&cur), 8, load_gen),
                    None => Err(anyhow::anyhow!("Desconectado")),
                };
                if self.report_bridge_result("carregar mensagens anteriores", res) {
                    self.loading_older = true;
                }
            }
        }
        if trigger_fork {
            if let Some(tid) = self.active_thread_id.clone() {
                let res = match &self.bridge {
                    Some(b) => b.fork_thread(&tid),
                    None => Err(anyhow::anyhow!("Desconectado")),
                };
                match res {
                    Ok(req_id) => self.pending_thread_req_id = Some(req_id),
                    Err(e) => self.push_system_error(format!("Falha ao ramificar conversa: {}", e)),
                }
            }
        }
        if let Some((prompt, imgs)) = trigger_regen {
            self.send_message(Some(prompt), Some(imgs));
        }
    }

    /* ===== POPOVERS & MODALS ===== */
    fn render_overlays(&mut self, ctx: &egui::Context, pal: &ThemePalette) {
        let mut close_pop = false;

        if self.open_popover != OpenPopover::None {
            let pop_id = egui::Id::new("active_popover");
            let area_resp = egui::Area::new(pop_id)
                .order(egui::Order::Foreground)
                .fixed_pos(self.popover_pos)
                .constrain(true)
                .show(ctx, |ui| {
                    Frame::NONE
                        .fill(pal.bg_popover)
                        .stroke(Stroke::new(1.0_f32, pal.border_strong))
                        .corner_radius(CornerRadius::same(14))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(256.0);
                            match self.open_popover {
                                OpenPopover::Model => {
                                    ui.label(
                                        RichText::new("Modelo")
                                            .size(11.5)
                                            .strong()
                                            .color(pal.text_muted),
                                    );
                                    ui.add_space(4.0);
                                    for m in self.models.clone() {
                                        let active = m.id == self.selected_model;
                                        let (rect, resp) = ui.allocate_exact_size(
                                            Vec2::new(240.0, 32.0),
                                            Sense::click(),
                                        );
                                        if active {
                                            ui.painter().rect_filled(
                                                rect,
                                                8.0_f32,
                                                pal.bg_row_active,
                                            );
                                        } else if resp.hovered() {
                                            ui.painter().rect_filled(
                                                rect,
                                                8.0_f32,
                                                pal.bg_row_hover,
                                            );
                                        }
                                        ui.painter().text(
                                            egui::pos2(rect.left() + 10.0, rect.center().y),
                                            egui::Align2::LEFT_CENTER,
                                            &m.display_name,
                                            egui::FontId::proportional(13.5),
                                            pal.text_primary,
                                        );
                                        if active {
                                            let ck = egui::Rect::from_center_size(
                                                egui::pos2(rect.right() - 16.0, rect.center().y),
                                                Vec2::splat(15.0),
                                            );
                                            paint_icon(
                                                ui.painter(),
                                                ck,
                                                Icon::Check,
                                                pal.text_primary,
                                            );
                                        }
                                        if resp.clicked() {
                                            self.selected_model = m.id;
                                            close_pop = true;
                                        }
                                    }
                                    ui.separator();
                                    ui.label(
                                        RichText::new("Esforço de raciocínio")
                                            .size(11.5)
                                            .strong()
                                            .color(pal.text_muted),
                                    );
                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        for (val, lbl) in [
                                            ("low", "Baixo"),
                                            ("medium", "Médio"),
                                            ("high", "Alto"),
                                            ("xhigh", "Máx"),
                                        ] {
                                            let active = self.effort == val;
                                            let b = egui::Button::new(
                                                RichText::new(lbl)
                                                    .size(12.0)
                                                    .color(pal.text_primary),
                                            )
                                            .fill(if active {
                                                pal.bg_surface_hover
                                            } else {
                                                Color32::TRANSPARENT
                                            })
                                            .corner_radius(CornerRadius::same(8));
                                            if ui.add(b).clicked() {
                                                self.effort = val.into();
                                            }
                                        }
                                    });
                                }
                                OpenPopover::Plus => {
                                    let row = |ui: &mut Ui, lbl: &str| {
                                        ui.add(
                                            egui::Button::new(
                                                RichText::new(lbl)
                                                    .size(13.5)
                                                    .color(pal.text_primary),
                                            )
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(CornerRadius::same(8))
                                            .min_size(Vec2::new(235.0, 34.0)),
                                        )
                                    };
                                    if row(ui, "Adicionar fotos e imagens").clicked() {
                                        self.pick_images_async();
                                        close_pop = true;
                                    }
                                    if row(ui, "Colar print (Ctrl+V / Ctrl+Shift+V)").clicked() {
                                        self.paste_clipboard_image_async();
                                        close_pop = true;
                                    }
                                    if row(ui, "Trocar pasta do projeto").clicked() {
                                        self.pick_folder_async();
                                        close_pop = true;
                                    }
                                    ui.separator();
                                    if row(ui, "Compactar contexto").clicked() {
                                        if let Some(tid) = self.active_thread_id.clone() {
                                            let res = match &self.bridge {
                                                Some(b) => b.compact_thread(&tid),
                                                None => Err(anyhow::anyhow!("Desconectado")),
                                            };
                                            self.report_bridge_result("compactar contexto", res);
                                        }
                                        close_pop = true;
                                    }
                                }
                                OpenPopover::Policy => {
                                    ui.label(
                                        RichText::new("Aprovação de ações")
                                            .size(11.5)
                                            .strong()
                                            .color(pal.text_muted),
                                    );
                                    for (val, lbl) in [
                                        ("on-request", "Pedir aprovação"),
                                        ("untrusted", "Só comandos externos"),
                                        ("never", "Auto-aprovar tudo"),
                                    ] {
                                        let active = self.approval_policy == val;
                                        let (rect, resp) = ui.allocate_exact_size(
                                            Vec2::new(240.0, 30.0),
                                            Sense::click(),
                                        );
                                        if resp.hovered() {
                                            ui.painter().rect_filled(
                                                rect,
                                                8.0_f32,
                                                pal.bg_row_hover,
                                            );
                                        }
                                        ui.painter().text(
                                            egui::pos2(rect.left() + 10.0, rect.center().y),
                                            egui::Align2::LEFT_CENTER,
                                            lbl,
                                            egui::FontId::proportional(13.0),
                                            if val == "never" {
                                                pal.amber
                                            } else {
                                                pal.text_primary
                                            },
                                        );
                                        if active {
                                            let ck = egui::Rect::from_center_size(
                                                egui::pos2(rect.right() - 16.0, rect.center().y),
                                                Vec2::splat(14.0),
                                            );
                                            paint_icon(
                                                ui.painter(),
                                                ck,
                                                Icon::Check,
                                                pal.text_primary,
                                            );
                                        }
                                        if resp.clicked() {
                                            if val == "never" && !active {
                                                self.danger_confirm =
                                                    PendingDangerConfirm::AutoApproveAll;
                                            } else {
                                                self.approval_policy = val.into();
                                                self.danger_confirm = PendingDangerConfirm::None;
                                            }
                                        }
                                    }
                                    ui.separator();
                                    ui.label(
                                        RichText::new("Sandbox (aplicado a cada turno)")
                                            .size(11.5)
                                            .strong()
                                            .color(pal.text_muted),
                                    );
                                    for (val, lbl) in [
                                        ("workspace-write", "Escrita no workspace"),
                                        ("read-only", "Somente leitura"),
                                        ("danger-full-access", "Acesso total (sem sandbox)"),
                                    ] {
                                        let active = self.sandbox == val;
                                        let (rect, resp) = ui.allocate_exact_size(
                                            Vec2::new(240.0, 30.0),
                                            Sense::click(),
                                        );
                                        if resp.hovered() {
                                            ui.painter().rect_filled(
                                                rect,
                                                8.0_f32,
                                                pal.bg_row_hover,
                                            );
                                        }
                                        ui.painter().text(
                                            egui::pos2(rect.left() + 10.0, rect.center().y),
                                            egui::Align2::LEFT_CENTER,
                                            lbl,
                                            egui::FontId::proportional(13.0),
                                            if val == "danger-full-access" {
                                                pal.red
                                            } else {
                                                pal.text_primary
                                            },
                                        );
                                        if active {
                                            let ck = egui::Rect::from_center_size(
                                                egui::pos2(rect.right() - 16.0, rect.center().y),
                                                Vec2::splat(14.0),
                                            );
                                            paint_icon(
                                                ui.painter(),
                                                ck,
                                                Icon::Check,
                                                pal.text_primary,
                                            );
                                        }
                                        if resp.clicked() {
                                            if val == "danger-full-access" && !active {
                                                self.danger_confirm =
                                                    PendingDangerConfirm::FullAccessSandbox;
                                            } else {
                                                self.sandbox = val.into();
                                                self.danger_confirm = PendingDangerConfirm::None;
                                            }
                                        }
                                    }

                                    // Explicit 2-step confirmation for high-risk modes (H5)
                                    if self.danger_confirm != PendingDangerConfirm::None {
                                        ui.separator();
                                        let warn_txt = match self.danger_confirm {
                                            PendingDangerConfirm::AutoApproveAll => {
                                                "Confirmar auto-aprovação sem pedir permissão?"
                                            }
                                            PendingDangerConfirm::FullAccessSandbox => {
                                                "Confirmar acesso total fora do sandbox?"
                                            }
                                            PendingDangerConfirm::None => "",
                                        };
                                        ui.label(
                                            RichText::new(warn_txt).size(11.5).color(pal.amber),
                                        );
                                        ui.horizontal(|ui| {
                                            let ok = egui::Button::new(
                                                RichText::new("Confirmar")
                                                    .size(11.5)
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(pal.red);
                                            if ui.add(ok).clicked() {
                                                match self.danger_confirm {
                                                    PendingDangerConfirm::AutoApproveAll => {
                                                        self.approval_policy = "never".into();
                                                    }
                                                    PendingDangerConfirm::FullAccessSandbox => {
                                                        self.sandbox = "danger-full-access".into();
                                                    }
                                                    PendingDangerConfirm::None => {}
                                                }
                                                self.danger_confirm = PendingDangerConfirm::None;
                                            }
                                            if ui.small_button("Cancelar").clicked() {
                                                self.danger_confirm = PendingDangerConfirm::None;
                                            }
                                        });
                                    }
                                }
                                OpenPopover::Profile => {
                                    ui.label(
                                        RichText::new(&self.account_raw)
                                            .size(12.0)
                                            .strong()
                                            .color(pal.text_secondary),
                                    );
                                    ui.add_space(4.0);
                                    let theme_lbl = if self.dark_mode {
                                        "Alternar para tema claro"
                                    } else {
                                        "Alternar para tema escuro"
                                    };
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(theme_lbl)
                                                    .size(13.0)
                                                    .color(pal.text_primary),
                                            )
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::NONE)
                                            .min_size(Vec2::new(235.0, 32.0)),
                                        )
                                        .clicked()
                                    {
                                        self.dark_mode = !self.dark_mode;
                                        close_pop = true;
                                    }
                                    if !self.connected
                                        && ui.button("Reconectar codex app-server").clicked()
                                    {
                                        self.reconnect_bridge();
                                        close_pop = true;
                                    }
                                    ui.separator();
                                    ui.label(
                                        RichText::new("Telemetria RSS (Pure Rust)")
                                            .size(11.0)
                                            .strong()
                                            .color(pal.accent),
                                    );
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new("Processo UI (RSS):")
                                                .size(12.0)
                                                .color(pal.text_muted),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{} MB",
                                                        self.ram_rust_mb
                                                    ))
                                                    .size(12.0)
                                                    .strong()
                                                    .color(pal.accent),
                                                );
                                            },
                                        );
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new("Codex app-server:")
                                                .size(12.0)
                                                .color(pal.text_muted),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{} MB",
                                                        self.ram_backend_mb
                                                    ))
                                                    .size(12.0)
                                                    .color(pal.text_secondary),
                                                );
                                            },
                                        );
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new("Total residente:")
                                                .size(12.0)
                                                .color(pal.text_secondary),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{} MB",
                                                        self.ram_total_mb
                                                    ))
                                                    .size(12.0)
                                                    .strong()
                                                    .color(pal.text_primary),
                                                );
                                            },
                                        );
                                    });
                                    if let Some(t_ms) = self.boot_threads_ms {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new("Boot até threads:")
                                                    .size(11.5)
                                                    .color(pal.text_muted),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(format!("{} ms", t_ms))
                                                            .size(11.5)
                                                            .color(pal.accent),
                                                    );
                                                },
                                            );
                                        });
                                    }
                                    if let (Some(ms), Some(kb)) =
                                        (self.last_load_ms, self.last_load_kb)
                                    {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new("Última página:")
                                                    .size(11.5)
                                                    .color(pal.text_muted),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{} ms · {:.1} KiB",
                                                            ms, kb
                                                        ))
                                                        .size(11.5)
                                                        .color(pal.blue),
                                                    );
                                                },
                                            );
                                        });
                                    }
                                }
                                OpenPopover::ThreadCtx => {
                                    if let Some(tid) = self.ctx_thread_id.clone() {
                                        let row = |ui: &mut Ui, lbl: &str, col: Color32| {
                                            ui.add(
                                                egui::Button::new(
                                                    RichText::new(lbl).size(13.0).color(col),
                                                )
                                                .fill(Color32::TRANSPARENT)
                                                .stroke(Stroke::NONE)
                                                .min_size(Vec2::new(190.0, 30.0)),
                                            )
                                        };
                                        if row(ui, "Renomear", pal.text_primary).clicked() {
                                            let cur = self
                                                .threads
                                                .iter()
                                                .find(|t| t.id == tid)
                                                .map(|t| t.title.clone())
                                                .unwrap_or_default();
                                            self.renaming_thread_id = Some(tid.clone());
                                            self.rename_buf = cur;
                                            close_pop = true;
                                        }
                                        if row(ui, "Ramificar (Fork)", pal.text_primary).clicked() {
                                            let res = match &self.bridge {
                                                Some(b) => b.fork_thread(&tid),
                                                None => Err(anyhow::anyhow!("Desconectado")),
                                            };
                                            match res {
                                                Ok(req_id) => {
                                                    self.pending_thread_req_id = Some(req_id);
                                                }
                                                Err(e) => {
                                                    self.push_system_error(format!(
                                                        "Falha ao ramificar conversa: {}",
                                                        e
                                                    ));
                                                }
                                            }
                                            close_pop = true;
                                        }
                                        if row(ui, "Compactar contexto", pal.text_primary).clicked()
                                        {
                                            let res = match &self.bridge {
                                                Some(b) => b.compact_thread(&tid),
                                                None => Err(anyhow::anyhow!("Desconectado")),
                                            };
                                            self.report_bridge_result("compactar contexto", res);
                                            close_pop = true;
                                        }
                                        ui.separator();
                                        if row(ui, "Arquivar", pal.red).clicked() {
                                            let res = match &self.bridge {
                                                Some(b) => b
                                                    .archive_thread(&tid)
                                                    .and_then(|_| b.list_threads(80)),
                                                None => Err(anyhow::anyhow!("Desconectado")),
                                            };
                                            self.report_bridge_result("arquivar conversa", res);
                                            if self.active_thread_id.as_deref()
                                                == Some(tid.as_str())
                                            {
                                                self.start_new_thread(None);
                                            }
                                            close_pop = true;
                                        }
                                    }
                                }
                                OpenPopover::None => {}
                            }
                        });
                });

            if area_resp.response.clicked_elsewhere() {
                close_pop = true;
            }
        }
        if close_pop {
            self.open_popover = OpenPopover::None;
            self.danger_confirm = PendingDangerConfirm::None;
        }

        // Ctrl+K search modal (debounced 200ms, char-counted)
        if self.search_open {
            let mut open = self.search_open;
            let mut pick_tid: Option<String> = None;
            egui::Window::new("Buscar em chats")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 90.0))
                .fixed_size(Vec2::new(560.0, 380.0))
                .show(ctx, |ui| {
                    ui.set_min_height(320.0);
                    let resp = ui.add(
                        TextEdit::singleline(&mut self.search_query)
                            .hint_text("Digite para buscar em todo o histórico...")
                            .desired_width(ui.available_width()),
                    );
                    resp.request_focus();
                    if resp.changed() {
                        self.search_changed_at = Instant::now();
                    }

                    let q_trimmed = self.search_query.trim().to_string();
                    let char_len = q_trimmed.chars().count();
                    if char_len >= 2
                        && q_trimmed != self.search_last_sent
                        && self.search_changed_at.elapsed() >= Duration::from_millis(200)
                    {
                        self.search_last_sent = q_trimmed.clone();
                        if let Some(b) = &self.bridge {
                            let _ = b.search_threads(&q_trimmed, 40);
                        }
                    } else if char_len >= 2 && q_trimmed != self.search_last_sent {
                        ctx.request_repaint_after(Duration::from_millis(210));
                    } else if char_len < 2 {
                        self.search_results.clear();
                        self.search_last_sent.clear();
                    }

                    ui.add_space(6.0);
                    ui.separator();

                    let q_low = q_trimmed.to_lowercase();
                    let display_list: Vec<&ThreadSummary> =
                        if char_len >= 2 && !self.search_results.is_empty() {
                            self.search_results.iter().collect()
                        } else {
                            self.threads
                                .iter()
                                .filter(|t| {
                                    q_low.is_empty()
                                        || t.title.to_lowercase().contains(&q_low)
                                        || t.cwd.to_lowercase().contains(&q_low)
                                })
                                .collect()
                        };

                    ScrollArea::vertical()
                        .id_salt("search_modal_scroll")
                        .max_height(280.0)
                        .show(ui, |ui| {
                            if display_list.is_empty() {
                                ui.add_space(16.0);
                                ui.label(
                                    RichText::new("Nenhuma conversa encontrada.")
                                        .size(13.0)
                                        .color(pal.text_muted),
                                );
                            }
                            for t in display_list {
                                let row = egui::Button::new(
                                    RichText::new(format!(
                                        "{}  ·  {}",
                                        t.title,
                                        short_path(&t.cwd)
                                    ))
                                    .size(13.0)
                                    .color(pal.text_primary),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .min_size(Vec2::new(ui.available_width(), 34.0));
                                if ui.add(row).clicked() {
                                    pick_tid = Some(t.id.clone());
                                }
                            }
                        });
                });
            self.search_open = open;
            if let Some(tid) = pick_tid {
                self.search_open = false;
                self.open_thread(tid);
            }
        }

        // Lightbox
        if let Some(lb_path) = self.lightbox_path.clone() {
            let mut keep = true;
            let mut open_req: Option<bool> = None;
            egui::Window::new("Visualização de Imagem")
                .open(&mut keep)
                .collapsible(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    if let Some(tex) = self.get_or_request_texture(&lb_path) {
                        let max_sz = ctx.screen_rect().size() * 0.78;
                        ui.add(
                            egui::Image::new(&tex)
                                .max_size(max_sz)
                                .corner_radius(CornerRadius::same(12)),
                        );
                    } else {
                        ui.spinner();
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Abrir no Windows").clicked() {
                            open_req = Some(false);
                        }
                        if ui.button("Mostrar na pasta").clicked() {
                            open_req = Some(true);
                        }
                        if ui.button("Fechar (Esc)").clicked() {
                            self.lightbox_path = None;
                        }
                    });
                });
            if let Some(reveal) = open_req {
                if let Err(e) = platform::open_image_in_os(&lb_path, reveal) {
                    self.push_system_error(format!("Não foi possível abrir imagem: {}", e));
                }
            }
            if !keep {
                self.lightbox_path = None;
            }
        }
    }
}

impl eframe::App for CodexNativeApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.pump_events();
        self.handle_shortcuts(ctx);

        // Apply DWM titlebar directly via `eframe::Frame`'s exact HWND (never FindWindowW!)
        if self.dwm_applied_dark != Some(self.dark_mode) {
            if let Some(hwnd) = platform::hwnd_from_handle(frame) {
                if platform::apply_windows_titlebar_theme_hwnd(hwnd, self.dark_mode) {
                    self.dwm_applied_dark = Some(self.dark_mode);
                }
            } else {
                self.dwm_applied_dark = Some(self.dark_mode);
            }
        }

        let pal = self.palette();
        // Only apply egui visuals when the theme changes (not every frame!)
        if self.visuals_applied_dark != Some(self.dark_mode) {
            self.apply_egui_visuals(ctx, &pal);
            self.visuals_applied_dark = Some(self.dark_mode);
        }

        if self.sidebar_open {
            self.render_sidebar(ctx, &pal);
        }

        // Diff side drawer (Ctrl+D)
        if self.diff_open && !self.diff_text.trim().is_empty() {
            let mut close_diff = false;
            egui::SidePanel::right("diff_drawer")
                .exact_width(420.0)
                .resizable(true)
                .frame(
                    Frame::NONE
                        .fill(pal.bg_sidebar)
                        .stroke(Stroke::new(1.0_f32, pal.border))
                        .inner_margin(Margin::same(12)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Alterações da conversa")
                                .size(13.5)
                                .strong()
                                .color(pal.text_primary),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("✕").clicked() {
                                close_diff = true;
                            }
                            if ui.button("Copiar").clicked() {
                                ctx.copy_text(self.diff_text.clone());
                            }
                        });
                    });
                    ui.separator();
                    render_diff_view(ui, &self.diff_text, &pal, "drawer_diff");
                });
            if close_diff {
                self.diff_open = false;
            }
        }

        // Main panel
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(pal.bg_main))
            .show(ctx, |ui| {
                self.render_topbar(ui, &pal);

                let is_empty = self.items.is_empty()
                    && self.older_cursor.is_none()
                    && self.plan_steps.is_empty()
                    && !self.is_streaming
                    && self.active_thread_id.is_none();

                let col_w = (ui.available_width() - 48.0).clamp(320.0, 768.0);

                if is_empty {
                    let top_pad = (ui.available_height() * 0.24).max(32.0);
                    ui.add_space(top_pad);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("No que você está trabalhando?")
                                .family(FontFamily::Name("semibold".into()))
                                .size(27.0)
                                .color(pal.text_primary),
                        );
                    });
                    ui.add_space(22.0);
                    self.render_composer(ui, &pal, col_w, false);
                    ui.add_space(16.0);

                    let mut starter_click: Option<&str> = None;
                    ui.vertical_centered(|ui| {
                        ui.horizontal_wrapped(|ui| {
                            let chips = [
                                (
                                    "Criar imagem",
                                    "Gere uma imagem minimalista de alta qualidade de um estúdio criativo moderno com iluminação natural.",
                                ),
                                (
                                    "Analisar projeto",
                                    "Faça um resumo claro da arquitetura desta pasta e aponte os arquivos mais importantes.",
                                ),
                                (
                                    "Revisar código",
                                    "Revise o estado do git e liste possíveis melhorias ou bugs no código atual.",
                                ),
                                (
                                    "Criar plano",
                                    "Me ajude a estruturar um plano passo a passo para implementar uma nova funcionalidade.",
                                ),
                            ];
                            let pad = ((ui.available_width() - 480.0) * 0.5).max(8.0);
                            ui.add_space(pad);
                            for (lbl, prompt) in chips {
                                let b = egui::Button::new(
                                    RichText::new(lbl).size(13.0).color(pal.text_secondary),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .corner_radius(CornerRadius::same(99))
                                .min_size(Vec2::new(108.0, 34.0));
                                if ui.add(b).clicked() {
                                    starter_click = Some(prompt);
                                }
                            }
                        });
                    });
                    if let Some(p) = starter_click {
                        self.send_message(Some(p.to_string()), None);
                    }
                } else {
                    let composer_reserve =
                        if !self.approvals.is_empty() || !self.questions.is_empty() {
                            255.0
                        } else if !self.attached_images.is_empty() {
                            195.0
                        } else {
                            136.0
                        };
                    let chat_h = (ui.available_height() - composer_reserve).max(120.0);

                    let stick = self.stick_to_bottom;
                    self.stick_to_bottom = false;

                    ScrollArea::vertical()
                        .id_salt("main_chat_scroll")
                        .max_height(chat_h)
                        .auto_shrink([false, false])
                        .stick_to_bottom(stick)
                        .show(ui, |ui| {
                            ui.add_space(12.0);
                            let side_pad = ((ui.available_width() - col_w) * 0.5).max(16.0);
                            ui.horizontal(|ui| {
                                ui.add_space(side_pad);
                                ui.vertical(|ui| {
                                    ui.set_width(col_w);
                                    self.render_chat_messages(ui, &pal, col_w);
                                });
                            });
                            ui.add_space(24.0);
                        });

                    ui.add_space(6.0);
                    self.render_composer(ui, &pal, col_w, true);
                }
            });

        #[cfg(feature = "self-test")]
        self.tick_self_test(ctx);

        self.render_overlays(ctx, &pal);
    }
}

#[cfg(feature = "self-test")]
impl CodexNativeApp {
    fn tick_self_test(&mut self, ctx: &egui::Context) {
        let Some(out_dir) = self.self_test_dir.clone() else {
            return;
        };
        let mut captured: Option<std::sync::Arc<ColorImage>> = None;
        ctx.input(|i| {
            for ev in &i.events {
                if let egui::Event::Screenshot { image, .. } = ev {
                    captured = Some(image.clone());
                }
            }
        });
        if let (Some(img), Some(fname)) = (captured, self.self_test_waiting_shot.take()) {
            let _ = fs::create_dir_all(&out_dir);
            let rgba_bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
            if let Some(buf) =
                image::RgbaImage::from_raw(img.size[0] as u32, img.size[1] as u32, rgba_bytes)
            {
                let _ = buf.save(out_dir.join(&fname));
            }
            self.self_test_step += 1;
            self.self_test_timer = Instant::now();
        }

        if self.self_test_waiting_shot.is_none() {
            let elapsed = self.self_test_timer.elapsed().as_secs_f32();
            match self.self_test_step {
                0 => {
                    if (self.connected && !self.threads.is_empty() && elapsed > 1.2)
                        || elapsed > 6.0
                    {
                        self.self_test_waiting_shot = Some("01_home_dark.png".into());
                        ctx.send_viewport_cmd(
                            egui::ViewportCommand::Screenshot(Default::default()),
                        );
                    }
                }
                1 => {
                    if let Some(first) = self.threads.first().cloned() {
                        self.open_thread(first.id);
                    }
                    self.self_test_step = 2;
                    self.self_test_timer = Instant::now();
                }
                2 => {
                    if (!self.items.is_empty() && elapsed > 0.8) || elapsed > 5.0 {
                        self.self_test_giant_ms = self.last_load_ms;
                        self.self_test_giant_kb = self.last_load_kb;
                        self.self_test_older_count_before = self.items.len();
                        if let (Some(b), Some(tid), Some(cur)) =
                            (&self.bridge, &self.active_thread_id, &self.older_cursor)
                        {
                            self.loading_older = true;
                            let _ = b.load_turns_page(tid, Some(cur), 8, self.thread_load_gen);
                        }
                        self.self_test_step = 3;
                        self.self_test_timer = Instant::now();
                    }
                }
                3 => {
                    if (!self.loading_older
                        && self.items.len() > self.self_test_older_count_before
                        && elapsed > 0.3)
                        || elapsed > 3.5
                    {
                        self.self_test_older_count_after = self.items.len();
                        self.self_test_waiting_shot = Some("02_paged_thread.png".into());
                        ctx.send_viewport_cmd(
                            egui::ViewportCommand::Screenshot(Default::default()),
                        );
                    }
                }
                4 => {
                    self.dark_mode = false;
                    self.open_popover = OpenPopover::Profile;
                    self.popover_pos = egui::pos2(12.0, 560.0);
                    self.self_test_step = 5;
                    self.self_test_timer = Instant::now();
                }
                5 => {
                    if elapsed > 0.5 {
                        self.self_test_waiting_shot = Some("03_light_mode_telemetry.png".into());
                        ctx.send_viewport_cmd(
                            egui::ViewportCommand::Screenshot(Default::default()),
                        );
                    }
                }
                _ => {
                    let report = serde_json::json!({
                        "connected": self.connected,
                        "boot_connected_ms": self.boot_connected_ms,
                        "boot_threads_ms": self.boot_threads_ms,
                        "threads_count": self.threads.len(),
                        "page_ms": self.self_test_giant_ms,
                        "page_kb": self.self_test_giant_kb,
                        "pagination_before": self.self_test_older_count_before,
                        "pagination_after": self.self_test_older_count_after,
                        "ram_rust_mb": self.ram_rust_mb,
                        "ram_backend_mb": self.ram_backend_mb,
                        "ram_total_mb": self.ram_total_mb
                    });
                    let _ = fs::write(
                        out_dir.join("report.json"),
                        serde_json::to_string_pretty(&report).unwrap_or_default(),
                    );
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            ctx.request_repaint_after(Duration::from_millis(120));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app() -> CodexNativeApp {
        let ctx = egui::Context::default();
        let (tx, rx) = mpsc::channel();
        CodexNativeApp {
            ctx_ref: ctx,
            tx,
            rx,
            bridge: None,
            bridge_epoch: 1,
            dark_mode: true,
            dwm_applied_dark: None,
            visuals_applied_dark: None,
            sidebar_open: true,
            grouping: SidebarGrouping::Time,
            open_popover: OpenPopover::None,
            popover_pos: egui::pos2(0.0, 0.0),
            danger_confirm: PendingDangerConfirm::None,
            connected: true,
            disconnect_reason: String::new(),
            account_name: "test".into(),
            account_plan: "Codex".into(),
            account_raw: "test".into(),
            boot_instant: Instant::now(),
            boot_connected_ms: None,
            boot_threads_ms: None,
            ram_rust_mb: 0,
            ram_backend_mb: 0,
            ram_total_mb: 0,
            last_load_ms: None,
            last_load_kb: None,
            cwd: "C:\\repo".into(),
            models: Vec::new(),
            selected_model: "gpt-5".into(),
            effort: "medium".into(),
            approval_policy: "on-request".into(),
            sandbox: "workspace-write".into(),
            threads: Vec::new(),
            threads_version: 0,
            cached_sidebar_version: u64::MAX,
            cached_sidebar_grouping: SidebarGrouping::Time,
            cached_sidebar_built_at: Instant::now(),
            cached_sidebar_groups: Vec::new(),
            active_thread_id: Some("thr_B".into()),
            active_turn_id: None,
            running_turns: HashMap::new(),
            pending_thread_req_id: None,
            thread_load_gen: 3,
            is_streaming: false,
            items: Vec::new(),
            local_seq: 1,
            older_cursor: None,
            loading_older: false,
            stick_to_bottom: false,
            expanded_cmd_outputs: HashSet::new(),
            composer_text: String::new(),
            attached_images: Vec::new(),
            pending_prompt: None,
            last_text_paste: None,
            plan_explanation: String::new(),
            plan_steps: Vec::new(),
            diff_text: String::new(),
            diff_adds: 0,
            diff_dels: 0,
            diff_open: false,
            total_tokens: 0,
            approvals: Vec::new(),
            questions: Vec::new(),
            search_open: false,
            search_query: String::new(),
            search_last_sent: String::new(),
            search_changed_at: Instant::now(),
            search_results: Vec::new(),
            ctx_thread_id: None,
            renaming_thread_id: None,
            rename_buf: String::new(),
            lightbox_path: None,
            textures: HashMap::new(),
            texture_order: VecDeque::new(),
            md_cache: HashMap::new(),
            #[cfg(feature = "self-test")]
            self_test_dir: None,
            #[cfg(feature = "self-test")]
            self_test_step: 0,
            #[cfg(feature = "self-test")]
            self_test_timer: Instant::now(),
            #[cfg(feature = "self-test")]
            self_test_waiting_shot: None,
            #[cfg(feature = "self-test")]
            self_test_giant_ms: None,
            #[cfg(feature = "self-test")]
            self_test_giant_kb: None,
            #[cfg(feature = "self-test")]
            self_test_older_count_before: 0,
            #[cfg(feature = "self-test")]
            self_test_older_count_after: 0,
        }
    }

    #[test]
    fn deltas_from_other_thread_never_contaminate_active_thread() {
        let mut app = test_app();
        app.handle_server_event(ServerEvent::AgentDelta {
            thread_id: Some("thr_A".into()),
            item_id: "m1".into(),
            delta: "secret from A".into(),
        });
        assert!(app.items.is_empty(), "Thread A delta leaked into Thread B!");

        app.handle_server_event(ServerEvent::AgentDelta {
            thread_id: Some("thr_B".into()),
            item_id: "m2".into(),
            delta: "visible in B".into(),
        });
        assert_eq!(app.items.len(), 1);
        assert_eq!(app.items[0].text, "visible in B");
    }

    #[test]
    fn stale_thread_read_cannot_steal_pending_prompt_or_switch_active_thread() {
        let mut app = test_app();
        app.active_thread_id = None;
        app.pending_prompt = Some(PendingPrompt {
            start_request_id: 77,
            text: "New prompt".into(),
            images: vec![],
        });

        // Stale `thread/read` for old thread X arrives with different request_id
        app.handle_server_event(ServerEvent::ThreadActivated {
            request_id: 12,
            is_new_or_fork: false,
            thread_id: "thr_X".into(),
            cwd: "C:\\old".into(),
            model: "gpt-5".into(),
            sandbox: None,
            approval_policy: None,
            items: vec![],
        });
        assert!(app.active_thread_id.is_none());
        assert!(app.pending_prompt.is_some());

        // Error on request 77 clears pending_prompt so it never fires as a ghost prompt later
        app.handle_server_event(ServerEvent::Error {
            request_id: Some(77),
            thread_id: None,
            is_turn_error: true,
            is_page_error: false,
            message: "failed".into(),
        });
        assert!(app.pending_prompt.is_none());
    }

    fn mk_item(
        id: &str,
        turn: Option<&str>,
        kind: MessageKind,
        text: &str,
        imgs: Vec<&str>,
    ) -> ChatItem {
        ChatItem {
            id: id.into(),
            turn_id: turn.map(|s| s.to_string()),
            kind,
            title: String::new(),
            text: text.into(),
            status: "completed".into(),
            image_paths: imgs.into_iter().map(|s| s.to_string()).collect(),
            version: 0,
        }
    }

    #[test]
    fn delayed_thread_start_after_open_thread_cannot_hijack_active_thread() {
        let mut app = test_app();
        // User initiated `thread/start` (req 50), then switched to `thr_Y` (`open_thread` clears pending_thread_req_id)
        app.active_thread_id = Some("thr_Y".into());
        app.pending_thread_req_id = None;
        app.pending_prompt = None;

        // Delayed `thread/start` response for req 50 arrives
        app.handle_server_event(ServerEvent::ThreadActivated {
            request_id: 50,
            is_new_or_fork: true,
            thread_id: "thr_empty_stale".into(),
            cwd: "C:\\stale".into(),
            model: "gpt-5".into(),
            sandbox: None,
            approval_policy: None,
            items: vec![],
        });
        assert_eq!(
            app.active_thread_id.as_deref(),
            Some("thr_Y"),
            "Delayed thread/start must not hijack active thread!"
        );
    }

    #[test]
    fn disconnect_clears_approvals_questions_and_epoch_drops_stale_events() {
        let mut app = test_app();
        app.approvals.push(PendingApproval {
            rpc_id: serde_json::json!(1),
            thread_id: Some("thr_B".into()),
            cwd: None,
            item_id: None,
            title: "Cmd".into(),
            detail: "rm -rf".into(),
            reason: "test".into(),
            is_permissions: false,
            requested_permissions: None,
        });
        app.handle_server_event(ServerEvent::Disconnected {
            reason: "exited".into(),
        });
        assert!(app.approvals.is_empty());
        assert!(app.questions.is_empty());

        // Stale event from previous bridge epoch is ignored by pump_events
        app.bridge_epoch = 2;
        app.items.clear();
        let _ = app.tx.send(UiAsyncMsg::Server {
            epoch: 1,
            event: ServerEvent::AgentDelta {
                thread_id: Some("thr_B".into()),
                item_id: "old".into(),
                delta: "stale".into(),
            },
        });
        app.pump_events();
        assert!(
            app.items.is_empty(),
            "Old bridge epoch event must be dropped"
        );
    }

    #[test]
    fn stage2_full_after_stage1_summary_preserves_exact_intra_turn_order() {
        let mut app = test_app();
        // Stage 1 Summary arrives first: older turn t1 + latest turn t2 (only user + final agent)
        app.handle_server_event(ServerEvent::TurnsPageLoaded {
            thread_id: "thr_B".into(),
            request_gen: 3,
            stage: PageStage::Summary,
            items: vec![
                mk_item("u1", Some("t1"), MessageKind::User, "old Q", vec![]),
                mk_item("a1", Some("t1"), MessageKind::Agent, "old A", vec![]),
                mk_item("u2", Some("t2"), MessageKind::User, "new Q", vec![]),
                mk_item("a2", Some("t2"), MessageKind::Agent, "final A", vec![]),
            ],
            next_cursor: Some("cur_prev".into()),
            latency_ms: 3,
            payload_bytes: 200,
        });

        // User also starts typing/sending a local message before Stage 2 arrives
        app.items.push(mk_item(
            "local-1",
            None,
            MessageKind::User,
            "follow up",
            vec![],
        ));

        // Stage 2 Full arrives for turn t2 with intermediate reasoning + command BEFORE final agent a2!
        app.handle_server_event(ServerEvent::TurnsPageLoaded {
            thread_id: "thr_B".into(),
            request_gen: 3,
            stage: PageStage::Full,
            items: vec![
                mk_item("u2", Some("t2"), MessageKind::User, "new Q", vec![]),
                mk_item("r2", Some("t2"), MessageKind::Reasoning, "thinking", vec![]),
                mk_item("c2", Some("t2"), MessageKind::Command, "cargo test", vec![]),
                mk_item(
                    "a2",
                    Some("t2"),
                    MessageKind::Agent,
                    "final A",
                    vec!["C:\\out.png"],
                ),
            ],
            next_cursor: None,
            latency_ms: 40,
            payload_bytes: 4000,
        });

        let ids: Vec<&str> = app.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["u1", "a1", "u2", "r2", "c2", "a2", "local-1"],
            "Stage 2 Full must keep reasoning/commands BEFORE final agent message!"
        );
        assert_eq!(app.items[5].image_paths, vec!["C:\\out.png"]);
    }

    #[test]
    fn two_stage_pagination_handles_out_of_order_and_preserves_local_messages() {
        let mut app = test_app();
        // Stage 2 (`Full`) arrives BEFORE Stage 1 (`Summary`), and user already typed a local msg
        app.items.push(mk_item(
            "local-1",
            None,
            MessageKind::User,
            "Sent during hydration",
            vec![],
        ));

        app.handle_server_event(ServerEvent::TurnsPageLoaded {
            thread_id: "thr_B".into(),
            request_gen: 3,
            stage: PageStage::Full,
            items: vec![
                mk_item("r2", Some("t2"), MessageKind::Reasoning, "thought", vec![]),
                mk_item(
                    "item_2",
                    Some("t2"),
                    MessageKind::Agent,
                    "Full hydrated item 2",
                    vec!["C:\\a.png"],
                ),
            ],
            next_cursor: None,
            latency_ms: 10,
            payload_bytes: 500,
        });

        app.handle_server_event(ServerEvent::TurnsPageLoaded {
            thread_id: "thr_B".into(),
            request_gen: 3,
            stage: PageStage::Summary,
            items: vec![
                mk_item(
                    "item_1",
                    Some("t1"),
                    MessageKind::User,
                    "Older item 1",
                    vec![],
                ),
                mk_item(
                    "item_2",
                    Some("t2"),
                    MessageKind::Agent,
                    "Summary item 2",
                    vec![],
                ),
            ],
            next_cursor: Some("cur_prev".into()),
            latency_ms: 5,
            payload_bytes: 200,
        });

        let ids: Vec<&str> = app.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, vec!["item_1", "r2", "item_2", "local-1"]);
        assert_eq!(
            app.items[2].image_paths,
            vec!["C:\\a.png"],
            "Summary must not overwrite richer Full item!"
        );
        assert_eq!(app.older_cursor.as_deref(), Some("cur_prev"));
    }

    #[test]
    fn returning_to_thread_with_running_turn_restores_stop_control() {
        let mut app = test_app();
        app.handle_server_event(ServerEvent::TurnStarted {
            thread_id: Some("thr_A".into()),
            turn_id: "turn_99".into(),
        });
        // While looking at thr_B, thr_A's running turn is tracked in background
        assert!(!app.is_streaming);
        app.open_thread("thr_A".into());
        assert!(app.is_streaming);
        assert_eq!(app.active_turn_id.as_deref(), Some("turn_99"));
    }
}
