use crate::platform::{self, ChildJobGuard};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

const RPC_CALL_TIMEOUT: Duration = Duration::from_secs(30);

struct RpcClient {
    stdin: ChildStdin,
    lines_rx: Receiver<Result<String, String>>,
    next_id: u64,
    child: Child,
    _job_guard: Option<ChildJobGuard>,
}

impl Drop for RpcClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl RpcClient {
    fn spawn() -> Result<(Self, f64, String)> {
        let t_spawn = Instant::now();
        let native_exe = platform::resolve_native_codex_exe()?;
        let mut cmd = Command::new(&native_exe);
        cmd.arg("app-server");
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x08000000);

        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| {
                format!(
                    "Failed to spawn `{}` in `app-server` mode for benchmark",
                    native_exe.display()
                )
            })?;

        let job_guard = ChildJobGuard::attach_to_child(&child);
        let stdin = child.stdin.take().context("stdin unavailable")?;
        let stdout = child.stdout.take().context("stdout unavailable")?;

        let (tx, rx) = mpsc::channel::<Result<String, String>>();
        thread::Builder::new()
            .name("codex-bench-reader".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) => break,
                        Ok(_) => {
                            if tx.send(Ok(std::mem::take(&mut line))).is_err() {
                                break;
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(Err(e.to_string()));
                            break;
                        }
                    }
                }
            })
            .context("Failed to spawn benchmark reader thread")?;

        let mut client = Self {
            stdin,
            lines_rx: rx,
            next_id: 1,
            child,
            _job_guard: job_guard,
        };

        let (init_resp, _, _) = client.call(
            "initialize",
            json!({
                "clientInfo": {
                    "name": "codex-rust-bench",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "capabilities": { "experimentalApi": true }
            }),
        )?;
        let ua = init_resp
            .get("result")
            .and_then(|r| r.get("userAgent"))
            .and_then(|v| v.as_str())
            .unwrap_or("codex-app-server")
            .to_string();
        client.notify("initialized", json!({}))?;
        let handshake_ms = t_spawn.elapsed().as_secs_f64() * 1000.0;
        Ok((client, handshake_ms, ua))
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        let mut s = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        }))?;
        s.push('\n');
        self.stdin.write_all(s.as_bytes())?;
        self.stdin.flush()?;
        Ok(())
    }

    fn call(&mut self, method: &str, params: Value) -> Result<(Value, usize, f64)> {
        let id = self.next_id;
        self.next_id += 1;
        let mut s = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }))?;
        s.push('\n');

        let t0 = Instant::now();
        self.stdin.write_all(s.as_bytes())?;
        self.stdin.flush()?;

        loop {
            let remaining = RPC_CALL_TIMEOUT.checked_sub(t0.elapsed()).ok_or_else(|| {
                anyhow::anyhow!(
                    "Timed out after {:?} waiting for `{}`",
                    RPC_CALL_TIMEOUT,
                    method
                )
            })?;
            let raw = match self.lines_rx.recv_timeout(remaining) {
                Ok(Ok(line)) => line,
                Ok(Err(e)) => bail!("Read error during `{}`: {}", method, e),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    bail!(
                        "Timed out after {:?} waiting for `{}`",
                        RPC_CALL_TIMEOUT,
                        method
                    )
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    bail!("codex app-server exited during `{}`", method)
                }
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if v.get("id").and_then(|x| x.as_u64()) == Some(id) {
                if let Some(err) = v.get("error") {
                    let msg = err
                        .get("message")
                        .and_then(|m| m.as_str())
                        .unwrap_or("unknown JSON-RPC error");
                    bail!("JSON-RPC error on `{}`: {}", method, msg);
                }
                let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
                return Ok((v, trimmed.len(), elapsed_ms));
            }
        }
    }

    /// Runs 1 warm-up call + 3 timed calls and returns `(last_resp, bytes, median_ms)`.
    fn call_median(&mut self, method: &str, params: Value) -> Result<(Value, usize, f64)> {
        let _ = self.call(method, params.clone())?;
        let mut samples = Vec::with_capacity(3);
        let mut last_resp = Value::Null;
        let mut last_bytes = 0usize;
        for _ in 0..3 {
            let (resp, bytes, ms) = self.call(method, params.clone())?;
            samples.push(ms);
            last_resp = resp;
            last_bytes = bytes;
        }
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        Ok((last_resp, last_bytes, samples[1]))
    }
}

struct Row {
    label: String,
    legacy_ms: f64,
    legacy_kb: f64,
    legacy_turns: usize,
    paged_full_ms: f64,
    paged_full_kb: f64,
    paged_sum_ms: f64,
    paged_sum_kb: f64,
    has_more: bool,
}

pub fn run_benchmark(out_path: &str, show_titles: bool) -> Result<()> {
    let (mut rpc, handshake_ms, user_agent) = RpcClient::spawn()?;
    let (list_resp, list_bytes, list_ms) = rpc.call_median(
        "thread/list",
        json!({
            "limit": 30,
            "archived": false,
            "sortKey": "updated_at",
            "useStateDbOnly": true
        }),
    )?;

    let threads = list_resp
        .get("result")
        .and_then(|r| r.get("data"))
        .and_then(|d| d.as_array())
        .cloned()
        .unwrap_or_default();

    let mut rows: Vec<Row> = Vec::new();
    for (idx, t) in threads.iter().take(10).enumerate() {
        let Some(tid) = t.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let label = if show_titles {
            let raw = t
                .get("name")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| t.get("preview").and_then(|v| v.as_str()))
                .unwrap_or("(untitled)");
            raw.replace('\n', " ")
                .replace('|', "/")
                .chars()
                .take(32)
                .collect()
        } else {
            format!("Thread #{:02}", idx + 1)
        };

        // 1) Legacy full hydration (all turns)
        let (leg_resp, leg_bytes, leg_ms) = rpc.call_median(
            "thread/read",
            json!({ "threadId": tid, "includeTurns": true }),
        )?;
        let leg_turns = leg_resp
            .get("result")
            .and_then(|r| r.get("thread"))
            .and_then(|th| th.get("turns"))
            .and_then(|a| a.as_array())
            .map(|a| a.len())
            .unwrap_or(0);

        // 2) Paginated v2 Stage 2: `full` (4 latest turns — exact call the app runs in background)
        let (_full_resp, full_bytes, full_ms) = rpc.call_median(
            "thread/turns/list",
            json!({
                "threadId": tid,
                "limit": 4,
                "sortDirection": "desc",
                "itemsView": "full"
            }),
        )?;

        // 3) Paginated v2 Stage 1: `summary` (8 latest turns — first-paint call)
        let (sum_resp, sum_bytes, sum_ms) = rpc.call_median(
            "thread/turns/list",
            json!({
                "threadId": tid,
                "limit": 8,
                "sortDirection": "desc",
                "itemsView": "summary"
            }),
        )?;
        let has_more = sum_resp
            .get("result")
            .and_then(|r| r.get("nextCursor"))
            .and_then(|v| v.as_str())
            .is_some();

        rows.push(Row {
            label,
            legacy_ms: leg_ms,
            legacy_kb: leg_bytes as f64 / 1024.0,
            legacy_turns: leg_turns,
            paged_full_ms: full_ms,
            paged_full_kb: full_bytes as f64 / 1024.0,
            paged_sum_ms: sum_ms,
            paged_sum_kb: sum_bytes as f64 / 1024.0,
            has_more,
        });
    }

    rows.sort_by(|a, b| {
        b.legacy_kb
            .partial_cmp(&a.legacy_kb)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    if !show_titles {
        for (i, r) in rows.iter_mut().enumerate() {
            r.label = format!("Thread #{:02}", i + 1);
        }
    }

    let sum_leg_kb: f64 = rows.iter().map(|r| r.legacy_kb).sum();
    let sum_full_kb: f64 = rows.iter().map(|r| r.paged_full_kb).sum();
    let sum_sum_kb: f64 = rows.iter().map(|r| r.paged_sum_kb).sum();
    let sum_leg_ms: f64 = rows.iter().map(|r| r.legacy_ms).sum();
    let sum_full_ms: f64 = rows.iter().map(|r| r.paged_full_ms).sum();
    let sum_sum_ms: f64 = rows.iter().map(|r| r.paged_sum_ms).sum();

    let mut md = String::new();
    md.push_str("# Reproducible Protocol Benchmark (`codex-rust --bench`)\n\n");
    md.push_str("Methodology: **1 warm-up pass + median of 3 timed RPC calls** per method on the exact same live `codex.exe app-server` instance (strict JSON-RPC error checking + 30 s per-call timeout). Titles are anonymized by default (pass `--show-titles` locally to include titles).\n\n");
    md.push_str("> **Full transparency on 2-stage hydration:** Opening a thread fires Stage 1 (`summary`, 8 turns) for immediate first paint **and** Stage 2 (`full`, 4 latest turns) in the background to hydrate inline images and diffs. Both Stage 1 (time-to-first-paint) and Stage 2 (background full hydration) are reported below.\n\n");
    md.push_str(&format!("- **Server:** `{}`\n", user_agent));
    md.push_str(&format!(
        "- **Direct native `codex.exe` handshake:** `{:.1} ms`\n",
        handshake_ms
    ));
    md.push_str(&format!(
        "- **`thread/list` (`useStateDbOnly: true`, 30 threads, median of 3):** `{:.1} ms` (`{:.1} KiB`)\n",
        list_ms,
        list_bytes as f64 / 1024.0
    ));
    md.push_str(&format!(
        "- **Cumulative payload ({} threads):** Legacy `{:.1} KiB` ({:.1} MiB) → Stage 1 `summary` (8 turns) `{:.1} KiB` (**{:.2}% first-paint reduction**) + Stage 2 `full` (4 turns) `{:.1} KiB` ({:.1} MiB; **{:.2}% combined reduction**)\n",
        rows.len(),
        sum_leg_kb,
        sum_leg_kb / 1024.0,
        sum_sum_kb,
        if sum_leg_kb > 0.0 { (1.0 - sum_sum_kb / sum_leg_kb) * 100.0 } else { 0.0 },
        sum_full_kb,
        sum_full_kb / 1024.0,
        if sum_leg_kb > 0.0 { (1.0 - (sum_sum_kb + sum_full_kb) / sum_leg_kb) * 100.0 } else { 0.0 },
    ));
    md.push_str(&format!(
        "- **Cumulative median latency ({} threads):** Legacy `{:.1} ms` → Stage 1 `summary` `{:.1} ms` (**{:.1}× faster first paint**) | Stage 2 `full` (4 turns) `{:.1} ms` (**{:.1}× faster full hydration**)\n\n",
        rows.len(),
        sum_leg_ms,
        sum_sum_ms,
        if sum_sum_ms > 0.0 { sum_leg_ms / sum_sum_ms } else { 1.0 },
        sum_full_ms,
        if sum_full_ms > 0.0 { sum_leg_ms / sum_full_ms } else { 1.0 },
    ));

    md.push_str("| Sample | Turns | Legacy `includeTurns: true` | Stage 1 `summary` (8) | Stage 2 `full` (4) | First-Paint Speedup | Stage 2 Speedup |\n");
    md.push_str("|---|---:|---:|---:|---:|---:|---:|\n");
    for r in &rows {
        let sum_speedup = if r.paged_sum_ms > 0.0 {
            r.legacy_ms / r.paged_sum_ms
        } else {
            1.0
        };
        let full_speedup = if r.paged_full_ms > 0.0 {
            r.legacy_ms / r.paged_full_ms
        } else {
            1.0
        };
        md.push_str(&format!(
            "| {} | {}{} | {:.1} ms ({:.1} KiB) | {:.1} ms ({:.1} KiB) | {:.1} ms ({:.1} KiB) | **{:.1}×** | {:.1}× |\n",
            r.label,
            r.legacy_turns,
            if r.has_more { "+" } else { "" },
            r.legacy_ms,
            r.legacy_kb,
            r.paged_sum_ms,
            r.paged_sum_kb,
            r.paged_full_ms,
            r.paged_full_kb,
            sum_speedup,
            full_speedup,
        ));
    }

    std::fs::write(out_path, &md)?;
    Ok(())
}
