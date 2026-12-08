use anyhow::{anyhow, bail, Context, Result};
use image::Limits;
use std::collections::{HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use sysinfo::{Pid, ProcessesToUpdate, System};

/// Maximum raw image file size accepted from disk or base64 (25 MiB).
pub const MAX_IMAGE_FILE_BYTES: u64 = 25 * 1024 * 1024;
/// Maximum decoded pixel allocation permitted by the image decoder (64 MiB).
pub const MAX_IMAGE_DECODE_ALLOC_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum image dimension accepted on either axis.
pub const MAX_IMAGE_DIMENSION: u32 = 8192;

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Installs a panic hook that appends crash diagnostics to the user's private
/// app-data directory so panics under `windows_subsystem = "windows"` are never lost.
pub fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let log_path = app_data_subdir("logs").join("crash.log");
        if let Some(parent) = log_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".to_string()
        };
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&log_path) {
            let _ = writeln!(f, "[{}] PANIC at {}: {}", ts, loc, payload);
        }
        prev(info);
    }));
}

/// Returns a per-user private directory for cache/uploads/logs instead of a
/// world-writable shared `/tmp`.
pub fn app_data_subdir(subdir: &str) -> PathBuf {
    #[cfg(target_os = "windows")]
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    #[cfg(not(target_os = "windows"))]
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);

    base.join("codex-rust").join(subdir)
}

/// Returns a safe default workspace directory, never `System32` or the Windows root.
pub fn safe_default_cwd() -> String {
    let user_home = || {
        #[cfg(target_os = "windows")]
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
        #[cfg(not(target_os = "windows"))]
        let home = std::env::var_os("HOME").map(PathBuf::from);
        home.unwrap_or_else(|| PathBuf::from("."))
    };

    let Ok(cur) = std::env::current_dir() else {
        return user_home().to_string_lossy().to_string();
    };

    #[cfg(target_os = "windows")]
    {
        let lower = cur.to_string_lossy().to_lowercase();
        let windir = std::env::var("WINDIR")
            .unwrap_or_else(|_| r"C:\Windows".to_string())
            .to_lowercase();
        if lower == windir
            || lower.starts_with(&format!("{}\\", windir))
            || lower == r"c:\"
            || lower.is_empty()
        {
            return user_home().to_string_lossy().to_string();
        }
    }

    cur.to_string_lossy().to_string()
}

/// Percent-decodes UTF-8 URI components (e.g. `%20` -> space).
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h1), Some(h2)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h1 << 4) | h2);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Percent-decodes query parameters where `+` represents a space.
pub fn percent_decode_query(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h1), Some(h2)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h1 << 4) | h2);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Strips a local `file://` URI into a local path string, rejecting remote hosts
/// (`file://attacker/share/...`) so SMB/NTLM auth can never be triggered.
pub fn strip_local_file_uri(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(after_scheme) = trimmed
        .strip_prefix("file://")
        .or_else(|| trimmed.strip_prefix("FILE://"))
    {
        // `file:///C:/foo` or `file://localhost/C:/foo` -> local; `file://host/share` -> remote!
        let local_part = if let Some(rest) = after_scheme.strip_prefix('/') {
            rest
        } else {
            after_scheme
                .strip_prefix("localhost/")
                .or_else(|| after_scheme.strip_prefix("LOCALHOST/"))?
        };
        let decoded = percent_decode(local_part);
        #[cfg(target_os = "windows")]
        {
            return Some(decoded.replace('/', "\\"));
        }
        #[cfg(not(target_os = "windows"))]
        {
            return Some(format!("/{}", decoded.trim_start_matches('/')));
        }
    }
    Some(trimmed.to_string())
}

/// Rejects UNC paths (`\\host\share`, `//host/share`), Win32 device namespaces
/// (`\\?\`, `\\.\`, `\??\`), NUL/control chars, and Windows reserved device names
/// BEFORE touching the filesystem (prevents NTLM hash leaks via SMB).
pub fn is_unsafe_remote_or_device_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b == 0 || b < 0x20) {
        return true;
    }
    // Reject URL schemes other than local paths handled earlier
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("smb://")
        || lower.starts_with("ftp://")
        || lower.starts_with("javascript:")
        || lower.starts_with("data:")
    {
        return true;
    }
    // Reject UNC & Win32 device prefixes (both backslash and forward-slash forms)
    if trimmed.starts_with(r"\\")
        || trimmed.starts_with("//")
        || trimmed.starts_with(r"\??\")
        || trimmed.starts_with(r"\\?\")
        || trimmed.starts_with(r"\\.\")
        || trimmed.starts_with(r"\/")
        || trimmed.starts_with(r"/\")
    {
        return true;
    }
    // Reject Windows reserved device filenames (CON, PRN, AUX, NUL, COM1..9, LPT1..9)
    if let Some(stem) = Path::new(trimmed).file_stem().and_then(|s| s.to_str()) {
        let up = stem.to_ascii_uppercase();
        if matches!(
            up.as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        ) {
            return true;
        }
    }
    false
}

/// Returns true strictly for safe raster image extensions (never `.svg` or executables).
pub fn is_allowed_raster_image_ext(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif")
    )
}

/// Strips the Windows `\\?\` verbatim prefix from a canonicalized local drive path
/// while rejecting `\\?\UNC\...` network paths.
pub fn strip_win32_verbatim(path: &Path) -> Option<PathBuf> {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        let _ = rest;
        return None;
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return Some(PathBuf::from(rest));
    }
    Some(path.to_path_buf())
}

/// Unified security gate for all local raster image paths (Markdown, `imageView`,
/// `imageGeneration`, texture cache, OS open, and WebView `/img`).
///
/// Order of checks:
/// 1. Strip `file://` URI (rejecting remote hosts).
/// 2. Reject UNC / device / control-char paths BEFORE touching disk.
/// 3. Verify raster extension before touching disk.
/// 4. Canonicalize and verify target is NOT a UNC path (defeats symlinks to SMB).
/// 5. Re-verify raster extension on the canonical path (defeats symlink to `.exe`).
/// 6. Verify regular file and size <= `MAX_IMAGE_FILE_BYTES`.
pub fn validate_local_raster_image(raw: &str) -> Option<PathBuf> {
    let local = strip_local_file_uri(raw)?;
    if is_unsafe_remote_or_device_path(&local) {
        return None;
    }
    let candidate = Path::new(&local);
    if !is_allowed_raster_image_ext(candidate) {
        return None;
    }
    let canon = fs::canonicalize(candidate).ok()?;
    let clean = strip_win32_verbatim(&canon)?;
    if is_unsafe_remote_or_device_path(&clean.to_string_lossy()) {
        return None;
    }
    if !is_allowed_raster_image_ext(&clean) {
        return None;
    }
    let meta = fs::metadata(&clean).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_IMAGE_FILE_BYTES {
        return None;
    }
    Some(clean)
}

/// Reads a validated local raster image with a hard byte ceiling (TOCTOU-safe).
pub fn read_validated_image_bytes(raw: &str) -> Result<(PathBuf, Vec<u8>)> {
    let clean = validate_local_raster_image(raw)
        .ok_or_else(|| anyhow!("Rejected invalid, remote, oversized, or non-image path"))?;
    let file = fs::File::open(&clean)?;
    let mut buf = Vec::new();
    let mut limited = file.take(MAX_IMAGE_FILE_BYTES + 1);
    limited.read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_IMAGE_FILE_BYTES {
        bail!(
            "Image exceeds maximum allowed size ({} MiB)",
            MAX_IMAGE_FILE_BYTES / (1024 * 1024)
        );
    }
    Ok((clean, buf))
}

/// Decodes raster image bytes with strict memory and dimension limits.
pub fn decode_raster_image_bounded(bytes: &[u8]) -> Result<image::DynamicImage> {
    if bytes.len() as u64 > MAX_IMAGE_FILE_BYTES {
        bail!("Image payload exceeds size limit");
    }
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC_BYTES);
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);

    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .context("Failed to detect raster image format")?;
    reader.limits(limits);
    reader.decode().context("Failed to decode raster image")
}

/// Detects raster format extension from magic bytes, defaulting to `png`.
pub fn detect_image_ext(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "gif"
    } else {
        "png"
    }
}

/// Atomically writes validated image bytes to the user's private app-data cache
/// using `create_new(true)` + rename so UI threads never read half-written files
/// and symlink attacks are impossible.
pub fn write_atomic_image(
    subdir: &str,
    stem_hint: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<PathBuf> {
    if bytes.is_empty() || bytes.len() as u64 > MAX_IMAGE_FILE_BYTES {
        bail!("Image size out of bounds");
    }
    let safe_ext = match ext.to_ascii_lowercase().as_str() {
        "png" => "png",
        "jpg" | "jpeg" => "jpg",
        "webp" => "webp",
        "gif" => "gif",
        _ => "png",
    };
    let dir = app_data_subdir(subdir);
    fs::create_dir_all(&dir)?;

    let safe_stem: String = stem_hint
        .chars()
        .take(40)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);

    let final_name = if safe_stem.is_empty() {
        format!("img_{}_{}_{}.{}", ts, pid, seq, safe_ext)
    } else {
        format!("{}_{}_{}_{}.{}", safe_stem, ts, pid, seq, safe_ext)
    };
    let final_path = dir.join(final_name);
    let tmp_path = dir.join(format!(".tmp_{}_{}_{}.part", pid, ts, seq));

    {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_data()?;
    }
    fs::rename(&tmp_path, &final_path)?;
    Ok(final_path)
}

/// Removes cached uploads/generated images older than `max_age` in a background
/// thread so private app-data cache directories never grow without bound.
pub fn prune_old_cache_async(max_age: std::time::Duration) {
    let _ = std::thread::Builder::new()
        .name("codex-cache-prune".into())
        .spawn(move || {
            let now = SystemTime::now();
            for sub in ["uploads", "generated-images"] {
                let dir = app_data_subdir(sub);
                let Ok(entries) = fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if let Ok(meta) = entry.metadata() {
                        if meta.is_file() {
                            if let Ok(modified) = meta.modified() {
                                if now.duration_since(modified).unwrap_or_default() > max_age {
                                    let _ = fs::remove_file(&path);
                                }
                            }
                        }
                    }
                }
            }
        });
}

/// Validates an external URL strictly to `http://` or `https://` with no control characters.
pub fn is_safe_http_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7F)
    {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

#[cfg(target_os = "windows")]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Safely opens a validated local raster image in the OS viewer or reveals it in Explorer.
/// NEVER invokes `cmd.exe` — uses Win32 `ShellExecuteW` directly on Windows.
pub fn open_image_in_os(raw: &str, reveal: bool) -> Result<()> {
    let clean = validate_local_raster_image(raw)
        .ok_or_else(|| anyhow!("Blocked opening invalid or non-image path"))?;
    let path_str = clean.to_string_lossy();
    if path_str.contains('"') || path_str.bytes().any(|b| b < 0x20) {
        bail!("Invalid characters in canonical image path");
    }

    #[cfg(target_os = "windows")]
    {
        if reveal {
            use std::os::windows::process::CommandExt;
            let arg = format!("/select,\"{}\"", path_str);
            std::process::Command::new("explorer.exe")
                .raw_arg(arg)
                .spawn()
                .context("Failed to launch explorer.exe")?;
        } else {
            use windows_sys::Win32::UI::Shell::ShellExecuteW;
            use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

            let op = to_wide_null("open");
            let file = to_wide_null(&path_str);
            // SAFETY: `op` and `file` are valid NUL-terminated UTF-16 buffers alive
            // for the entire synchronous `ShellExecuteW` call; null hwnd/params/dir are permitted.
            let res = unsafe {
                ShellExecuteW(
                    std::ptr::null_mut(),
                    op.as_ptr(),
                    file.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    SW_SHOWNORMAL,
                )
            };
            if (res as isize) <= 32 {
                bail!("ShellExecuteW failed with code {}", res as isize);
            }
        }
        Ok(())
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = reveal;
        std::process::Command::new("xdg-open")
            .arg(&clean)
            .spawn()
            .context("Failed to launch xdg-open")?;
        Ok(())
    }
}

/// Safely opens an `http://` or `https://` URL in the default browser via `ShellExecuteW`.
pub fn open_http_url_in_os(url: &str) -> Result<()> {
    let trimmed = url.trim();
    if !is_safe_http_url(trimmed) {
        bail!("Blocked non-HTTP(S) URL");
    }

    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let op = to_wide_null("open");
        let target = to_wide_null(trimmed);
        // SAFETY: `op` and `target` are NUL-terminated UTF-16 slices live during the call.
        let res = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if (res as isize) <= 32 {
            bail!("ShellExecuteW failed for URL with code {}", res as isize);
        }
        Ok(())
    }

    #[cfg(not(target_os = "windows"))]
    {
        std::process::Command::new("xdg-open")
            .arg(trimmed)
            .spawn()
            .context("Failed to launch xdg-open")?;
        Ok(())
    }
}

/// Applies Windows 11 DWM immersive dark/light titlebar attributes directly to a
/// known window `HWND` (never via `FindWindowW`).
#[cfg(target_os = "windows")]
pub fn apply_windows_titlebar_theme_hwnd(hwnd: isize, dark: bool) -> bool {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;

    if hwnd == 0 {
        return false;
    }
    let hwnd_ptr = hwnd as HWND;
    let use_dark: u32 = if dark { 1 } else { 0 };
    // COLORREF layout is 0x00BBGGRR.
    let caption_color: u32 = if dark { 0x0021_2121 } else { 0x00FF_FFFF };
    let text_color: u32 = if dark { 0x00EC_ECEC } else { 0x000D_0D0D };
    let border_color: u32 = if dark { 0x002A_2A2A } else { 0x00E5_E5E5 };

    // SAFETY: `hwnd_ptr` comes from the caller's live `HasWindowHandle` / `WindowExtWindows`;
    // each attribute pointer points to a valid `u32` (4 bytes) matching the Win32 DWM contract.
    unsafe {
        let hr_dark = DwmSetWindowAttribute(
            hwnd_ptr,
            20, // DWMWA_USE_IMMERSIVE_DARK_MODE
            &use_dark as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd_ptr,
            35, // DWMWA_CAPTION_COLOR (Win11 22000+, best-effort on Win10)
            &caption_color as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd_ptr,
            36, // DWMWA_TEXT_COLOR
            &text_color as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd_ptr,
            34, // DWMWA_BORDER_COLOR
            &border_color as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        hr_dark >= 0
    }
}

#[cfg(not(target_os = "windows"))]
pub fn apply_windows_titlebar_theme_hwnd(_hwnd: isize, _dark: bool) -> bool {
    true
}

/// Extracts a Win32 `HWND` from any `raw_window_handle::HasWindowHandle` (such as `eframe::Frame`).
#[cfg(target_os = "windows")]
pub fn hwnd_from_handle(handle: &impl raw_window_handle::HasWindowHandle) -> Option<isize> {
    use raw_window_handle::RawWindowHandle;
    let wh = handle.window_handle().ok()?;
    match wh.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

#[cfg(not(target_os = "windows"))]
pub fn hwnd_from_handle(_handle: &impl raw_window_handle::HasWindowHandle) -> Option<isize> {
    None
}

/// Guard holding a Windows Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
/// Guarantees the child `codex.exe` (and any descendants) terminate automatically
/// if the parent exits, crashes, or is force-killed.
pub struct ChildJobGuard {
    #[cfg(target_os = "windows")]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

// SAFETY: A Windows Job Object HANDLE is kernel-managed and safe to transfer between threads.
unsafe impl Send for ChildJobGuard {}

impl ChildJobGuard {
    #[cfg(target_os = "windows")]
    pub fn attach_to_child(child: &std::process::Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        // SAFETY: Creating an anonymous Job Object with null security attributes/name is safe.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return None;
        }

        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

        // SAFETY: `job` is a valid Job Object handle and `info` has exact matching layout/size.
        let ok_set = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok_set == 0 {
            // SAFETY: `job` was successfully created above and is not yet owned by a guard.
            unsafe { CloseHandle(job) };
            return None;
        }

        let proc_handle = child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
        // SAFETY: Both `job` and `proc_handle` are valid open kernel handles.
        let ok_assign = unsafe { AssignProcessToJobObject(job, proc_handle) };
        if ok_assign == 0 {
            // SAFETY: Clean up `job` handle on assignment failure.
            unsafe { CloseHandle(job) };
            return None;
        }

        Some(Self { handle: job })
    }

    #[cfg(not(target_os = "windows"))]
    pub fn attach_to_child(_child: &std::process::Child) -> Option<Self> {
        Some(Self {})
    }
}

#[cfg(target_os = "windows")]
impl Drop for ChildJobGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` is owned exclusively by this guard and closed once on Drop.
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
        }
    }
}

/// Resolves the native `codex` executable WITHOUT invoking `cmd.exe` and WITHOUT
/// trusting the current working directory (prevents `codex.bat` / `codex.exe` hijacking
/// from an untrusted repository folder).
pub fn resolve_native_codex_exe() -> Result<PathBuf> {
    // 1. Explicit user override via environment variable
    if let Ok(override_bin) = std::env::var("CODEX_BIN") {
        let trimmed = override_bin.trim();
        if !trimmed.is_empty() && !is_unsafe_remote_or_device_path(trimmed) {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Ok(p);
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        // 2. Official npm-installed native Rust binary for x64 and arm64
        if let Ok(appdata) = std::env::var("APPDATA") {
            let npm_codex = PathBuf::from(&appdata)
                .join("npm")
                .join("node_modules")
                .join("@openai")
                .join("codex")
                .join("node_modules")
                .join("@openai");

            let arch_candidates: &[(&str, &str)] = if cfg!(target_arch = "aarch64") {
                &[
                    ("codex-win32-arm64", "aarch64-pc-windows-msvc"),
                    ("codex-win32-x64", "x86_64-pc-windows-msvc"),
                ]
            } else {
                &[
                    ("codex-win32-x64", "x86_64-pc-windows-msvc"),
                    ("codex-win32-arm64", "aarch64-pc-windows-msvc"),
                ]
            };

            for (pkg, triple) in arch_candidates {
                let candidate = npm_codex
                    .join(pkg)
                    .join("vendor")
                    .join(triple)
                    .join("bin")
                    .join("codex.exe");
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }

        // 3. Explicit search across absolute PATH directories (strictly `.exe`, never CWD, never `.bat`/`.cmd`)
        if let Ok(path_env) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_env) {
                if !dir.is_absolute() {
                    continue;
                }
                let candidate = dir.join("codex.exe");
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }

        bail!(
            "Could not locate native `codex.exe`. Install OpenAI Codex CLI (`npm i -g @openai/codex`) or set the `CODEX_BIN` environment variable."
        );
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(path_env) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_env) {
                if !dir.is_absolute() {
                    continue;
                }
                let candidate = dir.join("codex");
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
        bail!("Could not locate `codex` on PATH. Install OpenAI Codex CLI or set `CODEX_BIN`.");
    }
}

/// Samples resident memory (RSS) in MiB for the entire process subtree rooted at `self_pid`
/// using an O(n) parent->children adjacency pass + BFS.
/// Returns `(self_mb, webview_mb, backend_mb)`.
pub fn sample_process_tree_mb(
    sys: &mut System,
    self_pid: Pid,
    classify_webview: bool,
) -> (u64, u64, u64) {
    sys.refresh_processes(ProcessesToUpdate::All, true);

    let mut children: HashMap<Pid, Vec<Pid>> = HashMap::new();
    for (pid, proc_) in sys.processes() {
        if let Some(ppid) = proc_.parent() {
            children.entry(ppid).or_default().push(*pid);
        }
    }

    let mut rust_bytes = 0u64;
    let mut webview_bytes = 0u64;
    let mut backend_bytes = 0u64;

    let mut queue = VecDeque::new();
    queue.push_back(self_pid);
    while let Some(pid) = queue.pop_front() {
        if let Some(p) = sys.process(pid) {
            let mem = p.memory();
            if pid == self_pid {
                rust_bytes = rust_bytes.saturating_add(mem);
            } else if classify_webview
                && p.name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .contains("webview")
            {
                webview_bytes = webview_bytes.saturating_add(mem);
            } else {
                backend_bytes = backend_bytes.saturating_add(mem);
            }
        }
        if let Some(kids) = children.get(&pid) {
            for &kid in kids {
                queue.push_back(kid);
            }
        }
    }

    let to_mb = |b: u64| (b as f64 / (1024.0 * 1024.0)).round() as u64;
    (
        to_mb(rust_bytes),
        to_mb(webview_bytes),
        to_mb(backend_bytes),
    )
}

/// Generates a clean, original 32x32 geometric RGBA icon (`>_` terminal monogram
/// inside a dark squircle with an emerald accent) for Codex Rust.
pub fn make_neutral_icon_rgba() -> (Vec<u8>, u32, u32) {
    let size = 32usize;
    let mut rgba = vec![0u8; size * size * 4];
    let c = (size as f32 - 1.0) / 2.0;

    let seg_dist = |px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32| -> f32 {
        let vx = bx - ax;
        let vy = by - ay;
        let wx = px - ax;
        let wy = py - ay;
        let len_sq = (vx * vx + vy * vy).max(1e-6);
        let t = ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0);
        let dx = px - (ax + vx * t);
        let dy = py - (ay + vy * t);
        (dx * dx + dy * dy).sqrt()
    };

    for y in 0..size {
        for x in 0..size {
            let fx = x as f32 - c;
            let fy = y as f32 - c;
            let idx = (y * size + x) * 4;

            let ax = fx.abs();
            let ay = fy.abs();
            let r = 14.5f32;
            let corner = 7.5f32;
            let qx = (ax - (r - corner)).max(0.0);
            let qy = (ay - (r - corner)).max(0.0);
            let sd_box = (qx * qx + qy * qy).sqrt() - corner;

            if sd_box <= 0.7 {
                let bg_alpha = ((0.7 - sd_box).clamp(0.0, 1.0) * 255.0) as u8;
                // Crisp chevron ">" on the left + horizontal cursor "_" on the right
                let d1 = seg_dist(fx, fy, -7.5, -5.0, -1.5, 0.0);
                let d2 = seg_dist(fx, fy, -1.5, 0.0, -7.5, 5.0);
                let d_chev = d1.min(d2);
                let d_bar = seg_dist(fx, fy, 1.5, 5.0, 8.0, 5.0);

                let chev_cov = ((1.55 - d_chev) / 0.85).clamp(0.0, 1.0);
                let bar_cov = ((1.45 - d_bar) / 0.85).clamp(0.0, 1.0);

                let (mut rr, mut gg, mut bb) = (24.0f32, 26.0f32, 30.0f32);
                // White chevron
                rr = rr + (242.0 - rr) * chev_cov;
                gg = gg + (244.0 - gg) * chev_cov;
                bb = bb + (248.0 - bb) * chev_cov;
                // Emerald accent bar (#10a37f)
                rr = rr + (16.0 - rr) * bar_cov;
                gg = gg + (185.0 - gg) * bar_cov;
                bb = bb + (129.0 - bb) * bar_cov;

                rgba[idx] = rr.clamp(0.0, 255.0) as u8;
                rgba[idx + 1] = gg.clamp(0.0, 255.0) as u8;
                rgba[idx + 2] = bb.clamp(0.0, 255.0) as u8;
                rgba[idx + 3] = bg_alpha;
            }
        }
    }
    (rgba, size as u32, size as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unc_device_and_remote_uri_paths_without_disk_access() {
        assert!(is_unsafe_remote_or_device_path(r"\\attacker\share\x.png"));
        assert!(is_unsafe_remote_or_device_path("//attacker/share/x.png"));
        assert!(is_unsafe_remote_or_device_path(r"\\?\C:\Windows\win.ini"));
        assert!(is_unsafe_remote_or_device_path(r"\\.\PhysicalDrive0"));
        assert!(is_unsafe_remote_or_device_path("CON.png"));
        assert!(is_unsafe_remote_or_device_path("NUL"));
        assert!(is_unsafe_remote_or_device_path("https://example.com/a.png"));
        assert!(is_unsafe_remote_or_device_path("a\0b.png"));

        // Remote file:// URI must be rejected
        assert!(strip_local_file_uri("file://attacker.evil/share/a.png").is_none());
        // Local file:/// URI with %20 must decode cleanly
        let decoded = strip_local_file_uri("file:///C:/Users/demo/my%20pic.png").unwrap();
        assert!(decoded.contains("my pic.png"));
        assert_eq!(percent_decode_query("a+b%20c%2Fd"), "a b c/d");
    }

    #[test]
    fn rejects_command_injection_and_svg_or_nonexistent_paths() {
        assert!(validate_local_raster_image("a&calc.exe&.png").is_none());
        assert!(validate_local_raster_image(r"\\evil\share\a.png").is_none());
        assert!(!is_allowed_raster_image_ext(Path::new("xss.svg")));
        assert!(!is_allowed_raster_image_ext(Path::new("payload.exe")));
        assert!(is_allowed_raster_image_ext(Path::new("photo.PNG")));
    }

    #[test]
    fn validates_http_urls_strictly() {
        assert!(is_safe_http_url("https://openai.com/docs"));
        assert!(is_safe_http_url("http://localhost:8080/health"));
        assert!(!is_safe_http_url("javascript:alert(1)"));
        assert!(!is_safe_http_url("file:///C:/Windows/System32/calc.exe"));
        assert!(!is_safe_http_url("https://evil.com/a b"));
        assert!(!is_safe_http_url("cmd.exe"));
    }

    #[test]
    fn atomic_image_write_and_validate_roundtrip() {
        // Minimal valid 1x1 PNG
        let mut img = image::RgbaImage::new(1, 1);
        img.put_pixel(0, 0, image::Rgba([16, 163, 127, 255]));
        let mut png_bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .unwrap();

        let written = write_atomic_image("test-cache", "unit_test", "png", &png_bytes).unwrap();
        let validated = validate_local_raster_image(&written.to_string_lossy())
            .expect("written PNG should pass validation");
        let (_, read_bytes) = read_validated_image_bytes(&validated.to_string_lossy()).unwrap();
        let decoded = decode_raster_image_bounded(&read_bytes).unwrap();
        assert_eq!(decoded.width(), 1);
        assert_eq!(decoded.height(), 1);
        let _ = fs::remove_file(&written);
    }
}
