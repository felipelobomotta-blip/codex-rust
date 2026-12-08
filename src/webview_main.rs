#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use base64::Engine;
use codex_rust::protocol::{CodexBridge, ServerEvent};
use codex_rust::{bench, platform};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use sysinfo::{Pid, System};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
#[cfg(target_os = "windows")]
use tao::platform::windows::WindowExtWindows;
use tao::window::{Icon, Window, WindowBuilder};
use wry::http::{header::CONTENT_TYPE, Response};
use wry::WebViewBuilder;

const INDEX_HTML: &str = include_str!("../ui/index.html");
const CSP_HEADER: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'none'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'";

#[derive(Debug)]
enum UserEvent {
    ToFrontend(String),
    IpcFromFrontend(String),
    RegisterAllowedImages(Vec<String>),
    TrackApprovalPermissions { rpc_key: String, permissions: Value },
}

fn mime_from_raster_path(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => Some("image/png"),
        Some("jpg") | Some("jpeg") => Some("image/jpeg"),
        Some("webp") => Some("image/webp"),
        Some("gif") => Some("image/gif"),
        _ => None, // NEVER serve SVG or arbitrary files on our privileged origin!
    }
}

fn save_pasted_base64(data_url: &str) -> Option<String> {
    let cleaned = data_url
        .split_once("base64,")
        .map(|(_, b)| b)
        .unwrap_or(data_url)
        .trim();
    if cleaned.len() > 35 * 1024 * 1024 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(cleaned)
        .ok()?;
    let ext = platform::detect_image_ext(&bytes);
    let path = platform::write_atomic_image("uploads", "paste", ext, &bytes).ok()?;
    Some(path.to_string_lossy().to_string())
}

#[cfg(target_os = "windows")]
fn apply_window_theme(window: &Window, dark: bool) {
    let _ = platform::apply_windows_titlebar_theme_hwnd(window.hwnd(), dark);
}

#[cfg(not(target_os = "windows"))]
fn apply_window_theme(_window: &Window, _dark: bool) {}

fn make_app_icon() -> Option<Icon> {
    let (rgba, width, height) = platform::make_neutral_icon_rgba();
    Icon::from_rgba(rgba, width, height).ok()
}

fn collect_event_images(ev: &ServerEvent) -> Vec<String> {
    let mut out = Vec::new();
    match ev {
        ServerEvent::ThreadActivated { items, .. } | ServerEvent::TurnsPageLoaded { items, .. } => {
            for it in items {
                out.extend(it.image_paths.iter().cloned());
            }
        }
        ServerEvent::ItemStarted { item, .. } | ServerEvent::ItemCompleted { item, .. } => {
            out.extend(item.image_paths.iter().cloned());
        }
        _ => {}
    }
    out
}

fn main() -> wry::Result<()> {
    platform::install_panic_hook();
    platform::prune_old_cache_async(std::time::Duration::from_secs(7 * 86_400));

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--bench") {
        let show_titles = args.iter().any(|a| a == "--show-titles");
        let out_path = args
            .iter()
            .position(|a| a == "--bench")
            .and_then(|i| args.get(i + 1))
            .filter(|s| !s.starts_with("--"))
            .map(|s| s.as_str())
            .unwrap_or("BENCHMARK-OUTPUT.md");
        if let Err(e) = bench::run_benchmark(out_path, show_titles) {
            let err_msg = format!("BENCHMARK ERROR: {:#}\n", e);
            let _ = fs::write(out_path, &err_msg);
            eprintln!("{}", err_msg);
            std::process::exit(1);
        }
        return Ok(());
    }

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let mut wb = WindowBuilder::new()
        .with_title("Codex Rust (WebView2)")
        .with_inner_size(LogicalSize::new(1360.0, 860.0))
        .with_min_inner_size(LogicalSize::new(820.0, 560.0));
    if let Some(icon) = make_app_icon() {
        wb = wb.with_window_icon(Some(icon));
    }
    let window = wb
        .build(&event_loop)
        .expect("Failed to create native window");
    apply_window_theme(&window, true);

    // Explicit allowlist of canonicalized local raster images authorized for `/img?path=`
    let allowed_images: Arc<Mutex<HashSet<PathBuf>>> = Arc::new(Mutex::new(HashSet::new()));
    let allowed_for_proto = Arc::clone(&allowed_images);

    let ipc_proxy = proxy.clone();
    let webview = WebViewBuilder::new()
        .with_background_color((33, 33, 33, 255))
        // H3: Lock down navigation strictly to our local app origin
        .with_navigation_handler(|uri| {
            uri == "http://codexapp.localhost/"
                || uri == "http://codexapp.localhost"
                || uri.starts_with("http://codexapp.localhost/?")
        })
        // H3: Block popup windows from inheriting `window.ipc`; open validated HTTP(S) in OS browser
        .with_new_window_req_handler(|uri| {
            if platform::is_safe_http_url(&uri) {
                let _ = platform::open_http_url_in_os(&uri);
            }
            false
        })
        .with_custom_protocol("codexapp".into(), move |_webview_id, request| {
            let path = request.uri().path();
            if path == "/img" {
                let query = request.uri().query().unwrap_or("");
                let raw_param = query
                    .split('&')
                    .find_map(|pair| pair.strip_prefix("path="))
                    .unwrap_or("");
                let decoded = platform::percent_decode_query(raw_param);
                if let Some(canon) = platform::validate_local_raster_image(&decoded) {
                    let is_allowed = allowed_for_proto
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .contains(&canon);
                    if is_allowed {
                        if let (Some(mime), Ok((_, bytes))) = (
                            mime_from_raster_path(&canon),
                            platform::read_validated_image_bytes(&canon.to_string_lossy()),
                        ) {
                            return Response::builder()
                                .header(CONTENT_TYPE, mime)
                                .header("X-Content-Type-Options", "nosniff")
                                .header("Cache-Control", "private, max-age=3600")
                                .body(bytes.into())
                                .unwrap();
                        }
                    }
                }
                return Response::builder()
                    .status(403)
                    .body(Vec::<u8>::new().into())
                    .unwrap();
            }

            if path == "/" || path.is_empty() {
                return Response::builder()
                    .header(CONTENT_TYPE, "text/html; charset=utf-8")
                    .header("Content-Security-Policy", CSP_HEADER)
                    .header("X-Content-Type-Options", "nosniff")
                    .body(INDEX_HTML.as_bytes().to_vec().into())
                    .unwrap();
            }

            Response::builder()
                .status(404)
                .body(Vec::<u8>::new().into())
                .unwrap()
        })
        .with_url("http://codexapp.localhost/")
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(UserEvent::IpcFromFrontend(req.body().to_string()));
        })
        .build(&window)?;

    let mut bridge: Option<CodexBridge> = None;
    let mut thread_load_gen: u64 = 0;
    let mut pending_permissions: HashMap<String, Value> = HashMap::new();
    let default_cwd = platform::safe_default_cwd();

    // O(n) transparent process-tree RSS telemetry
    let ram_proxy = proxy.clone();
    thread::Builder::new()
        .name("codex-webview-rss".into())
        .spawn(move || {
            let self_pid = Pid::from_u32(std::process::id());
            let mut sys = System::new();
            loop {
                let (rust_mb, webview_mb, backend_mb) =
                    platform::sample_process_tree_mb(&mut sys, self_pid, true);
                let payload = json!({
                    "type": "ramUpdated",
                    "ramMb": rust_mb,
                    "rustMb": rust_mb,
                    "webviewMb": webview_mb,
                    "backendMb": backend_mb,
                    "totalMb": rust_mb + webview_mb + backend_mb
                })
                .to_string();
                if ram_proxy
                    .send_event(UserEvent::ToFrontend(payload))
                    .is_err()
                {
                    break;
                }
                thread::sleep(Duration::from_millis(3500));
            }
        })
        .ok();

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                bridge = None;
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(UserEvent::RegisterAllowedImages(paths)) => {
                let mut set = allowed_images.lock().unwrap_or_else(|e| e.into_inner());
                for p in paths {
                    if let Some(canon) = platform::validate_local_raster_image(&p) {
                        set.insert(canon);
                    }
                }
            }
            Event::UserEvent(UserEvent::TrackApprovalPermissions {
                rpc_key,
                permissions,
            }) => {
                pending_permissions.insert(rpc_key, permissions);
            }
            Event::UserEvent(UserEvent::ToFrontend(json_payload)) => {
                if let Ok(escaped) = serde_json::to_string(&json_payload) {
                    let js = format!(
                        "window.__onCodexEvent && window.__onCodexEvent(JSON.parse({}));",
                        escaped
                    );
                    let _ = webview.evaluate_script(&js);
                }
            }
            Event::UserEvent(UserEvent::IpcFromFrontend(raw)) => {
                let Ok(cmd) = serde_json::from_str::<Value>(&raw) else {
                    return;
                };
                let action = cmd.get("action").and_then(|v| v.as_str()).unwrap_or("");
                match action {
                    "frontendReady" => {
                        let _ = proxy.send_event(UserEvent::ToFrontend(
                            json!({ "type": "defaultCwd", "cwd": default_cwd }).to_string(),
                        ));
                        if bridge.is_none() {
                            let ev_proxy = proxy.clone();
                            match CodexBridge::spawn(move |ev: ServerEvent| {
                                let imgs = collect_event_images(&ev);
                                if !imgs.is_empty() {
                                    let _ =
                                        ev_proxy.send_event(UserEvent::RegisterAllowedImages(imgs));
                                }
                                if let ServerEvent::ApprovalRequested { ref approval } = ev {
                                    if let Some(perms) = &approval.requested_permissions {
                                        let _ = ev_proxy.send_event(
                                            UserEvent::TrackApprovalPermissions {
                                                rpc_key: approval.rpc_id.to_string(),
                                                permissions: perms.clone(),
                                            },
                                        );
                                    }
                                }
                                if let Ok(s) = serde_json::to_string(&ev) {
                                    let _ = ev_proxy.send_event(UserEvent::ToFrontend(s));
                                }
                            }) {
                                Ok(b) => bridge = Some(b),
                                Err(e) => {
                                    let _ = proxy.send_event(UserEvent::ToFrontend(
                                        json!({ "type": "error", "message": e.to_string() })
                                            .to_string(),
                                    ));
                                }
                            }
                        } else if let Some(b) = bridge.as_ref() {
                            let _ = b.read_account();
                            let _ = b.list_models();
                            let _ = b.list_threads(80);
                        }
                    }
                    "bootstrapData" => {
                        if let Some(b) = bridge.as_ref() {
                            let _ = b.read_account();
                            let _ = b.list_models();
                            let _ = b.list_threads(80);
                        }
                    }
                    "listThreads" => {
                        if let Some(b) = bridge.as_ref() {
                            let _ = b.list_threads(80);
                        }
                    }
                    "startThread" => {
                        let cwd = cmd
                            .get("cwd")
                            .and_then(|v| v.as_str())
                            .unwrap_or(&default_cwd);
                        let model = cmd.get("model").and_then(|v| v.as_str());
                        let approval = cmd
                            .get("approvalPolicy")
                            .and_then(|v| v.as_str())
                            .unwrap_or("on-request");
                        let sandbox = cmd
                            .get("sandbox")
                            .and_then(|v| v.as_str())
                            .unwrap_or("workspace-write");
                        if let Some(b) = bridge.as_ref() {
                            match b.start_thread(cwd, model, approval, sandbox) {
                                Ok(req_id) => {
                                    let _ = proxy.send_event(UserEvent::ToFrontend(
                                        json!({ "type": "pendingThreadReq", "requestId": req_id })
                                            .to_string(),
                                    ));
                                }
                                Err(e) => {
                                    let _ = proxy.send_event(UserEvent::ToFrontend(
                                        json!({ "type": "error", "is_turn_error": true, "message": e.to_string() })
                                            .to_string(),
                                    ));
                                }
                            }
                        }
                    }
                    "resumeThread" => {
                        if let Some(tid) = cmd.get("threadId").and_then(|v| v.as_str()) {
                            thread_load_gen = thread_load_gen.wrapping_add(1);
                            let _ = proxy.send_event(UserEvent::ToFrontend(
                                json!({
                                    "type": "threadOpening",
                                    "threadId": tid,
                                    "requestGen": thread_load_gen
                                })
                                .to_string(),
                            ));
                            if let Some(b) = bridge.as_ref() {
                                let _ = b.resume_thread(tid, thread_load_gen);
                            }
                        }
                    }
                    "loadOlderTurns" => {
                        if let Some(tid) = cmd.get("threadId").and_then(|v| v.as_str()) {
                            let cursor = cmd.get("cursor").and_then(|v| v.as_str());
                            if let Some(b) = bridge.as_ref() {
                                let _ = b.load_turns_page(tid, cursor, 8, thread_load_gen);
                            }
                        }
                    }
                    "forkThread" => {
                        if let Some(tid) = cmd.get("threadId").and_then(|v| v.as_str()) {
                            if let Some(b) = bridge.as_ref() {
                                match b.fork_thread(tid) {
                                    Ok(req_id) => {
                                        let _ = proxy.send_event(UserEvent::ToFrontend(
                                            json!({ "type": "pendingThreadReq", "requestId": req_id })
                                                .to_string(),
                                        ));
                                    }
                                    Err(e) => {
                                        let _ = proxy.send_event(UserEvent::ToFrontend(
                                            json!({ "type": "error", "message": e.to_string() })
                                                .to_string(),
                                        ));
                                    }
                                }
                            }
                        }
                    }
                    "renameThread" => {
                        if let (Some(tid), Some(name)) = (
                            cmd.get("threadId").and_then(|v| v.as_str()),
                            cmd.get("name").and_then(|v| v.as_str()),
                        ) {
                            if let Some(b) = bridge.as_ref() {
                                let _ = b.rename_thread(tid, name);
                                let _ = b.list_threads(80);
                            }
                        }
                    }
                    "compactThread" => {
                        if let Some(tid) = cmd.get("threadId").and_then(|v| v.as_str()) {
                            if let Some(b) = bridge.as_ref() {
                                let _ = b.compact_thread(tid);
                            }
                        }
                    }
                    "archiveThread" => {
                        if let Some(tid) = cmd.get("threadId").and_then(|v| v.as_str()) {
                            if let Some(b) = bridge.as_ref() {
                                let _ = b.archive_thread(tid);
                                let _ = b.list_threads(80);
                            }
                        }
                    }
                    "startTurn" => {
                        let tid = cmd.get("threadId").and_then(|v| v.as_str()).unwrap_or("");
                        let text = cmd.get("text").and_then(|v| v.as_str()).unwrap_or("");
                        let cwd = cmd
                            .get("cwd")
                            .and_then(|v| v.as_str())
                            .unwrap_or(&default_cwd);
                        let model = cmd.get("model").and_then(|v| v.as_str());
                        let effort = cmd.get("effort").and_then(|v| v.as_str());
                        let approval = cmd
                            .get("approvalPolicy")
                            .and_then(|v| v.as_str())
                            .unwrap_or("on-request");
                        let sandbox = cmd
                            .get("sandbox")
                            .and_then(|v| v.as_str())
                            .unwrap_or("workspace-write");
                        let imgs: Vec<String> = cmd
                            .get("images")
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        if !tid.is_empty() {
                            if let Some(b) = bridge.as_ref() {
                                if let Err(e) = b.start_turn(
                                    tid, text, &imgs, cwd, model, effort, approval, sandbox,
                                ) {
                                    let _ = proxy.send_event(UserEvent::ToFrontend(
                                        json!({ "type": "error", "message": e.to_string() })
                                            .to_string(),
                                    ));
                                }
                            }
                        }
                    }
                    "interruptTurn" => {
                        if let (Some(tid), Some(turn_id)) = (
                            cmd.get("threadId").and_then(|v| v.as_str()),
                            cmd.get("turnId").and_then(|v| v.as_str()),
                        ) {
                            if let Some(b) = bridge.as_ref() {
                                let _ = b.interrupt_turn(tid, turn_id);
                            }
                        }
                    }
                    "respondApproval" => {
                        let rpc_id = cmd.get("rpcId").cloned().unwrap_or(Value::Null);
                        let decision = cmd
                            .get("decision")
                            .and_then(|v| v.as_str())
                            .unwrap_or("decline");
                        let is_perm = cmd
                            .get("isPermissions")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        let req_perms = pending_permissions.remove(&rpc_id.to_string());
                        if let Some(b) = bridge.as_ref() {
                            let _ = b.respond_approval(rpc_id, decision, is_perm, req_perms);
                        }
                    }
                    "respondUserInput" => {
                        let rpc_id = cmd.get("rpcId").cloned().unwrap_or(Value::Null);
                        let pairs: Vec<(String, String)> = cmd
                            .get("answers")
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|item| {
                                        Some((
                                            item.get("id")?.as_str()?.to_string(),
                                            item.get("answer")?.as_str()?.to_string(),
                                        ))
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        if let Some(b) = bridge.as_ref() {
                            let _ = b.respond_user_input(rpc_id, &pairs);
                        }
                    }
                    "pickFolder" => {
                        let start = cmd
                            .get("cwd")
                            .and_then(|v| v.as_str())
                            .unwrap_or(&default_cwd)
                            .to_string();
                        let p = proxy.clone();
                        thread::spawn(move || {
                            if let Some(folder) =
                                rfd::FileDialog::new().set_directory(&start).pick_folder()
                            {
                                let _ = p.send_event(UserEvent::ToFrontend(
                                    json!({
                                        "type": "folderPicked",
                                        "cwd": folder.to_string_lossy().to_string()
                                    })
                                    .to_string(),
                                ));
                            }
                        });
                    }
                    "pickImages" => {
                        let p = proxy.clone();
                        thread::spawn(move || {
                            if let Some(files) = rfd::FileDialog::new()
                                .add_filter("Imagens", &["png", "jpg", "jpeg", "webp", "gif"])
                                .pick_files()
                            {
                                let paths: Vec<String> = files
                                    .into_iter()
                                    .map(|f| f.to_string_lossy().to_string())
                                    .collect();
                                let _ =
                                    p.send_event(UserEvent::RegisterAllowedImages(paths.clone()));
                                let _ = p.send_event(UserEvent::ToFrontend(
                                    json!({ "type": "imagesPicked", "paths": paths }).to_string(),
                                ));
                            }
                        });
                    }
                    "savePastedImage" => {
                        if let Some(data_url) = cmd.get("dataUrl").and_then(|v| v.as_str()) {
                            if let Some(path) = save_pasted_base64(data_url) {
                                let _ = proxy.send_event(UserEvent::RegisterAllowedImages(vec![
                                    path.clone(),
                                ]));
                                let _ = proxy.send_event(UserEvent::ToFrontend(
                                    json!({ "type": "imagesPicked", "paths": [path] }).to_string(),
                                ));
                            }
                        }
                    }
                    "openFile" => {
                        if let Some(path) = cmd.get("path").and_then(|v| v.as_str()) {
                            let _ = platform::open_image_in_os(path, false);
                        }
                    }
                    "revealFile" => {
                        if let Some(path) = cmd.get("path").and_then(|v| v.as_str()) {
                            let _ = platform::open_image_in_os(path, true);
                        }
                    }
                    "setWindowTheme" => {
                        let dark = cmd.get("dark").and_then(|v| v.as_bool()).unwrap_or(true);
                        apply_window_theme(&window, dark);
                    }
                    "setWindowTitle" => {
                        if let Some(t) = cmd.get("title").and_then(|v| v.as_str()) {
                            window.set_title(t);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    });
}
