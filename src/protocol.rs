use crate::platform::{self, ChildJobGuard};
use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

/// Maximum JSON-RPC line accepted from `codex app-server` (256 MiB safety cap).
const MAX_RPC_LINE_BYTES: usize = 256 * 1024 * 1024;
/// Maximum raw base64 characters accepted for inline `imageGeneration` fallback (~25 MiB decoded).
const MAX_BASE64_IMAGE_CHARS: usize = 35 * 1024 * 1024;

static SYNTHETIC_ITEM_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize)]
pub struct ThreadSummary {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelOption {
    pub id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MessageKind {
    User,
    Agent,
    Reasoning,
    Command,
    FileChange,
    ImageGeneration,
    ImageView,
    Plan,
    WebSearch,
    Tool,
    SubAgent,
    System,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatItem {
    pub id: String,
    pub turn_id: Option<String>,
    pub kind: MessageKind,
    pub title: String,
    pub text: String,
    pub status: String,
    pub image_paths: Vec<String>,
    #[serde(skip)]
    pub version: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanStep {
    pub step: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PendingApproval {
    pub rpc_id: Value,
    pub thread_id: Option<String>,
    pub cwd: Option<String>,
    pub item_id: Option<String>,
    pub title: String,
    pub detail: String,
    pub reason: String,
    pub is_permissions: bool,
    pub requested_permissions: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UserInputQuestion {
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Vec<String>,
    pub answer_text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PendingUserInput {
    pub rpc_id: Value,
    pub thread_id: Option<String>,
    pub questions: Vec<UserInputQuestion>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PageStage {
    Summary,
    Full,
    Older,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ServerEvent {
    Connected {
        user_agent: String,
    },
    AccountLoaded {
        label: String,
    },
    ModelsLoaded {
        models: Vec<ModelOption>,
    },
    ThreadsLoaded {
        threads: Vec<ThreadSummary>,
    },
    SearchResultsLoaded {
        query: String,
        threads: Vec<ThreadSummary>,
    },
    ThreadActivated {
        request_id: u64,
        is_new_or_fork: bool,
        thread_id: String,
        cwd: String,
        model: String,
        sandbox: Option<String>,
        approval_policy: Option<String>,
        items: Vec<ChatItem>,
    },
    TurnsPageLoaded {
        thread_id: String,
        request_gen: u64,
        stage: PageStage,
        items: Vec<ChatItem>,
        next_cursor: Option<String>,
        latency_ms: u64,
        payload_bytes: usize,
    },
    TurnStarted {
        thread_id: Option<String>,
        turn_id: String,
    },
    TurnCompleted {
        thread_id: Option<String>,
        status: String,
    },
    ItemStarted {
        thread_id: Option<String>,
        item: ChatItem,
    },
    ItemCompleted {
        thread_id: Option<String>,
        item: ChatItem,
    },
    AgentDelta {
        thread_id: Option<String>,
        item_id: String,
        delta: String,
    },
    PlanDelta {
        thread_id: Option<String>,
        item_id: String,
        delta: String,
    },
    ReasoningDelta {
        thread_id: Option<String>,
        item_id: String,
        delta: String,
    },
    CommandOutputDelta {
        thread_id: Option<String>,
        item_id: String,
        delta: String,
    },
    DiffUpdated {
        thread_id: Option<String>,
        diff: String,
    },
    PlanUpdated {
        thread_id: Option<String>,
        explanation: String,
        steps: Vec<PlanStep>,
    },
    TokenUsageUpdated {
        thread_id: Option<String>,
        total_tokens: u64,
    },
    ApprovalRequested {
        approval: PendingApproval,
    },
    UserInputRequested {
        request: PendingUserInput,
    },
    Error {
        request_id: Option<u64>,
        thread_id: Option<String>,
        is_turn_error: bool,
        is_page_error: bool,
        message: String,
    },
    Disconnected {
        reason: String,
    },
}

enum PendingKind {
    Initialize,
    AccountRead,
    ModelList,
    ThreadList,
    ThreadSearch(String),
    ThreadStart,
    ThreadFork,
    ThreadRead(String),
    ThreadResumeSilent,
    ThreadTurnsPage {
        thread_id: String,
        request_gen: u64,
        stage: PageStage,
        started_at: std::time::Instant,
    },
    TurnStart(String),
    Other,
}

pub struct CodexBridge {
    writer_tx: Mutex<Option<Sender<String>>>,
    next_id: AtomicU64,
    pending: Arc<Mutex<HashMap<u64, PendingKind>>>,
    child: Arc<Mutex<Child>>,
    _job_guard: Option<ChildJobGuard>,
}

/// Converts UI sandbox mode string into the official `TurnStartParams.sandboxPolicy`
/// JSON object defined in `schema/v2/TurnStartParams.json`.
pub fn sandbox_policy_value(sandbox: &str) -> Value {
    match sandbox {
        "read-only" | "readOnly" => json!({
            "type": "readOnly",
            "networkAccess": false
        }),
        "danger-full-access" | "dangerFullAccess" => json!({
            "type": "dangerFullAccess"
        }),
        _ => json!({
            "type": "workspaceWrite",
            "networkAccess": false
        }),
    }
}

/// Normalizes a server-reported sandbox policy (string or tagged object) back to the
/// client's canonical mode key (`workspace-write`, `read-only`, `danger-full-access`).
fn normalize_sandbox_mode(v: &Value) -> Option<String> {
    let raw = v
        .as_str()
        .or_else(|| v.get("type").and_then(|t| t.as_str()))?;
    match raw {
        "read-only" | "readOnly" => Some("read-only".to_string()),
        "workspace-write" | "workspaceWrite" => Some("workspace-write".to_string()),
        "danger-full-access" | "dangerFullAccess" => Some("danger-full-access".to_string()),
        _ => None,
    }
}

/// Reads a single newline-delimited line up to `max_bytes`, returning `Ok(None)` on EOF
/// and `Err` if a single line exceeds `max_bytes`.
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<Option<usize>> {
    buf.clear();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(if buf.is_empty() {
                None
            } else {
                Some(buf.len())
            });
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if buf.len().saturating_add(take) > max_bytes {
                reader.consume(take);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("JSON-RPC line exceeded {} byte safety cap", max_bytes),
                ));
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            return Ok(Some(buf.len()));
        } else {
            let take = available.len();
            if buf.len().saturating_add(take) > max_bytes {
                reader.consume(take);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("JSON-RPC line exceeded {} byte safety cap", max_bytes),
                ));
            }
            buf.extend_from_slice(available);
            reader.consume(take);
        }
    }
}

fn lock_unpoison<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl CodexBridge {
    pub fn spawn<F>(on_event: F) -> Result<Self>
    where
        F: Fn(ServerEvent) + Send + 'static,
    {
        let native_exe = platform::resolve_native_codex_exe()?;
        let mut cmd = Command::new(&native_exe);
        cmd.arg("app-server");
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW

        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| {
                format!(
                    "Failed to start `{}` in `app-server` mode",
                    native_exe.display()
                )
            })?;

        let job_guard = ChildJobGuard::attach_to_child(&child);

        let mut stdin = child
            .stdin
            .take()
            .context("Failed to open stdin for codex app-server")?;
        let stdout = child
            .stdout
            .take()
            .context("Failed to open stdout for codex app-server")?;
        let stderr = child.stderr.take();

        // Capture recent stderr lines in a small ring buffer for actionable diagnostics on exit.
        let stderr_tail: Arc<Mutex<VecDeque<String>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(16)));
        if let Some(err_pipe) = stderr {
            let tail_ref = Arc::clone(&stderr_tail);
            thread::Builder::new()
                .name("codex-stderr".into())
                .spawn(move || {
                    let reader = BufReader::new(err_pipe);
                    for line in reader.lines().map_while(Result::ok) {
                        let t = line.trim();
                        if t.is_empty() {
                            continue;
                        }
                        let mut guard = lock_unpoison(&tail_ref);
                        if guard.len() >= 16 {
                            guard.pop_front();
                        }
                        guard.push_back(t.chars().take(240).collect());
                    }
                })
                .ok();
        }

        // Dedicated non-blocking writer thread so the UI thread never stalls on a full pipe.
        let (writer_tx, writer_rx) = mpsc::channel::<String>();
        let writer_tx_reader = writer_tx.clone();
        thread::Builder::new()
            .name("codex-writer".into())
            .spawn(move || {
                while let Ok(line) = writer_rx.recv() {
                    if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
                        break;
                    }
                }
            })
            .context("Failed to spawn codex writer thread")?;

        let pending_arc: Arc<Mutex<HashMap<u64, PendingKind>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let child_arc = Arc::new(Mutex::new(child));

        let pending_reader = Arc::clone(&pending_arc);
        let stderr_reader = Arc::clone(&stderr_tail);
        thread::Builder::new()
            .name("codex-reader".into())
            .spawn(move || {
                let mut img_cache: HashMap<String, String> = HashMap::new();
                let mut disconnected_sent = false;
                let res = catch_unwind(AssertUnwindSafe(|| {
                    let mut reader = BufReader::new(stdout);
                    let mut raw_buf = Vec::with_capacity(8192);
                    loop {
                        match read_bounded_line(&mut reader, &mut raw_buf, MAX_RPC_LINE_BYTES) {
                            Ok(None) => break,
                            Ok(Some(_)) => {
                                let line_cow = String::from_utf8_lossy(&raw_buf);
                                let trimmed = line_cow.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                match serde_json::from_str::<Value>(trimmed) {
                                    Ok(msg) => {
                                        handle_incoming_message(
                                            &msg,
                                            trimmed.len(),
                                            &pending_reader,
                                            &writer_tx_reader,
                                            &mut img_cache,
                                            &on_event,
                                        );
                                    }
                                    Err(parse_err) => {
                                        on_event(ServerEvent::Error {
                                            request_id: None,
                                            thread_id: None,
                                            is_turn_error: false,
                                            is_page_error: false,
                                            message: format!(
                                                "Malformed JSON-RPC frame from codex app-server: {}",
                                                parse_err
                                            ),
                                        });
                                    }
                                }
                            }
                            Err(e) => {
                                disconnected_sent = true;
                                on_event(ServerEvent::Disconnected {
                                    reason: format!("Read error from codex app-server: {}", e),
                                });
                                break;
                            }
                        }
                    }
                }));

                if !disconnected_sent {
                    let tail = {
                        let g = lock_unpoison(&stderr_reader);
                        g.iter().cloned().collect::<Vec<_>>().join(" | ")
                    };
                    let reason = match res {
                        Err(_) => "Internal panic in codex reader thread (see crash.log).".into(),
                        Ok(()) if !tail.is_empty() => {
                            format!("codex app-server exited ({})", tail)
                        }
                        Ok(()) => "codex app-server exited.".into(),
                    };
                    on_event(ServerEvent::Disconnected { reason });
                }
            })
            .context("Failed to spawn codex reader thread")?;

        let bridge = Self {
            writer_tx: Mutex::new(Some(writer_tx)),
            next_id: AtomicU64::new(1),
            pending: pending_arc,
            child: child_arc,
            _job_guard: job_guard,
        };

        bridge.initialize()?;
        Ok(bridge)
    }

    fn send_raw(&self, value: &Value) -> Result<()> {
        let mut s = serde_json::to_string(value)?;
        s.push('\n');
        let guard = lock_unpoison(&self.writer_tx);
        let tx = guard
            .as_ref()
            .ok_or_else(|| anyhow!("codex app-server connection is closed"))?;
        tx.send(s)
            .map_err(|_| anyhow!("codex app-server writer pipe is closed"))?;
        Ok(())
    }

    fn send_request(&self, method: &str, params: Value, kind: PendingKind) -> Result<u64> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        lock_unpoison(&self.pending).insert(id, kind);
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });
        if let Err(e) = self.send_raw(&req) {
            lock_unpoison(&self.pending).remove(&id);
            return Err(e);
        }
        Ok(id)
    }

    pub fn initialize(&self) -> Result<()> {
        self.send_request(
            "initialize",
            json!({
                "clientInfo": {
                    "name": "codex-rust",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "capabilities": {
                    "experimentalApi": true
                }
            }),
            PendingKind::Initialize,
        )?;
        Ok(())
    }

    pub fn read_account(&self) -> Result<()> {
        self.send_request("account/read", json!({}), PendingKind::AccountRead)?;
        Ok(())
    }

    pub fn list_models(&self) -> Result<()> {
        self.send_request("model/list", json!({}), PendingKind::ModelList)?;
        Ok(())
    }

    pub fn list_threads(&self, limit: u32) -> Result<()> {
        self.send_request(
            "thread/list",
            json!({
                "limit": limit,
                "archived": false,
                "sortKey": "updated_at",
                "useStateDbOnly": true
            }),
            PendingKind::ThreadList,
        )?;
        Ok(())
    }

    pub fn search_threads(&self, query: &str, limit: u32) -> Result<()> {
        self.send_request(
            "thread/list",
            json!({
                "limit": limit,
                "archived": false,
                "sortKey": "updated_at",
                "useStateDbOnly": true,
                "searchTerm": query
            }),
            PendingKind::ThreadSearch(query.to_string()),
        )?;
        Ok(())
    }

    pub fn start_thread(
        &self,
        cwd: &str,
        model: Option<&str>,
        approval_policy: &str,
        sandbox: &str,
    ) -> Result<u64> {
        let mut params = json!({
            "cwd": cwd,
            "approvalPolicy": approval_policy,
            "sandbox": sandbox
        });
        if let Some(m) = model {
            if !m.is_empty() {
                params["model"] = json!(m);
            }
        }
        self.send_request("thread/start", params, PendingKind::ThreadStart)
    }

    pub fn resume_thread(&self, thread_id: &str, request_gen: u64) -> Result<()> {
        // 2-stage read-first hydration (works even when another Codex client holds a writer lock):
        // 1) thread/read { includeTurns: false } — instant metadata
        // 2) Stage 1: thread/turns/list (summary, 8 latest turns)
        // 3) Stage 2: thread/turns/list (full, 4 latest turns) for inline images/diffs
        // 4) thread/resume { excludeTurns: true } to attach writer when available
        self.send_request(
            "thread/read",
            json!({
                "threadId": thread_id,
                "includeTurns": false
            }),
            PendingKind::ThreadRead(thread_id.to_string()),
        )?;
        self.load_turns_page_with_view(
            thread_id,
            None,
            8,
            "summary",
            request_gen,
            PageStage::Summary,
        )?;
        self.load_turns_page_with_view(thread_id, None, 4, "full", request_gen, PageStage::Full)?;
        self.send_request(
            "thread/resume",
            json!({
                "threadId": thread_id,
                "excludeTurns": true
            }),
            PendingKind::ThreadResumeSilent,
        )?;
        Ok(())
    }

    pub fn load_turns_page(
        &self,
        thread_id: &str,
        cursor: Option<&str>,
        limit: u32,
        request_gen: u64,
    ) -> Result<()> {
        self.load_turns_page_with_view(
            thread_id,
            cursor,
            limit,
            "summary",
            request_gen,
            PageStage::Older,
        )
    }

    fn load_turns_page_with_view(
        &self,
        thread_id: &str,
        cursor: Option<&str>,
        limit: u32,
        items_view: &str,
        request_gen: u64,
        stage: PageStage,
    ) -> Result<()> {
        let mut params = json!({
            "threadId": thread_id,
            "limit": limit,
            "sortDirection": "desc",
            "itemsView": items_view
        });
        if let Some(c) = cursor {
            if !c.is_empty() {
                params["cursor"] = json!(c);
            }
        }
        self.send_request(
            "thread/turns/list",
            params,
            PendingKind::ThreadTurnsPage {
                thread_id: thread_id.to_string(),
                request_gen,
                stage,
                started_at: std::time::Instant::now(),
            },
        )?;
        Ok(())
    }

    pub fn fork_thread(&self, thread_id: &str) -> Result<u64> {
        self.send_request(
            "thread/fork",
            json!({ "threadId": thread_id }),
            PendingKind::ThreadFork,
        )
    }

    pub fn rename_thread(&self, thread_id: &str, name: &str) -> Result<()> {
        self.send_request(
            "thread/name/set",
            json!({ "threadId": thread_id, "name": name }),
            PendingKind::Other,
        )?;
        Ok(())
    }

    pub fn archive_thread(&self, thread_id: &str) -> Result<()> {
        self.send_request(
            "thread/archive",
            json!({ "threadId": thread_id }),
            PendingKind::Other,
        )?;
        Ok(())
    }

    pub fn compact_thread(&self, thread_id: &str) -> Result<()> {
        self.send_request(
            "thread/compact/start",
            json!({ "threadId": thread_id }),
            PendingKind::Other,
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_turn(
        &self,
        thread_id: &str,
        text: &str,
        attached_images: &[String],
        cwd: &str,
        model: Option<&str>,
        effort: Option<&str>,
        approval_policy: &str,
        sandbox: &str,
    ) -> Result<()> {
        let mut inputs: Vec<Value> = Vec::new();
        for img_path in attached_images {
            if let Some(valid) = platform::validate_local_raster_image(img_path) {
                inputs.push(json!({
                    "type": "localImage",
                    "path": valid.to_string_lossy()
                }));
            }
        }
        if !text.trim().is_empty() {
            inputs.push(json!({
                "type": "text",
                "text": text,
                "text_elements": []
            }));
        }

        let mut params = json!({
            "threadId": thread_id,
            "cwd": cwd,
            "approvalPolicy": approval_policy,
            "sandboxPolicy": sandbox_policy_value(sandbox),
            "input": inputs
        });
        if let Some(m) = model {
            if !m.is_empty() {
                params["model"] = json!(m);
            }
        }
        if let Some(e) = effort {
            if !e.is_empty() {
                params["effort"] = json!(e);
            }
        }
        self.send_request(
            "turn/start",
            params,
            PendingKind::TurnStart(thread_id.to_string()),
        )?;
        Ok(())
    }

    pub fn interrupt_turn(&self, thread_id: &str, turn_id: &str) -> Result<()> {
        self.send_request(
            "turn/interrupt",
            json!({ "threadId": thread_id, "turnId": turn_id }),
            PendingKind::Other,
        )?;
        Ok(())
    }

    /// Responds to a server approval request, returning the exact requested permission
    /// profile (never a hardcoded wildcard) when `is_permissions == true`.
    pub fn respond_approval(
        &self,
        rpc_id: Value,
        decision: &str,
        is_permissions: bool,
        requested_permissions: Option<Value>,
    ) -> Result<()> {
        let result = build_approval_response(decision, is_permissions, requested_permissions);
        let resp = json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "result": result
        });
        self.send_raw(&resp)?;
        Ok(())
    }

    pub fn respond_user_input(&self, rpc_id: Value, answers: &[(String, String)]) -> Result<()> {
        let mut map = serde_json::Map::new();
        for (qid, ans) in answers {
            map.insert(qid.clone(), json!({ "answers": [ans] }));
        }
        let resp = json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "result": { "answers": map }
        });
        self.send_raw(&resp)?;
        Ok(())
    }
}

pub fn build_approval_response(
    decision: &str,
    is_permissions: bool,
    requested_permissions: Option<Value>,
) -> Value {
    if is_permissions {
        if decision == "decline" || decision == "cancel" {
            json!({ "permissions": {}, "scope": "turn" })
        } else {
            let scope = if decision == "acceptForSession" {
                "session"
            } else {
                "turn"
            };
            let granted = requested_permissions
                .filter(|v| v.is_object())
                .unwrap_or_else(|| json!({}));
            json!({ "permissions": granted, "scope": scope })
        }
    } else {
        let safe_decision = match decision {
            "accept" | "acceptForSession" | "decline" | "cancel" => decision,
            _ => "decline",
        };
        json!({ "decision": safe_decision })
    }
}

impl Drop for CodexBridge {
    fn drop(&mut self) {
        // Close writer channel first so child sees EOF on stdin
        lock_unpoison(&self.writer_tx).take();
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn extract_thread_id(v: &Value) -> Option<String> {
    v.get("threadId")
        .or_else(|| v.get("thread_id"))
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

fn send_writer_json(writer_tx: &Sender<String>, value: &Value) {
    if let Ok(mut s) = serde_json::to_string(value) {
        s.push('\n');
        let _ = writer_tx.send(s);
    }
}

fn handle_incoming_message<F>(
    msg: &Value,
    raw_bytes: usize,
    pending: &Arc<Mutex<HashMap<u64, PendingKind>>>,
    writer_tx: &Sender<String>,
    img_cache: &mut HashMap<String, String>,
    emit: &F,
) where
    F: Fn(ServerEvent),
{
    let id_val = msg.get("id");
    let method = msg.get("method").and_then(|m| m.as_str());

    // 1. ServerRequest (approvals / interactive user input)
    if let (Some(rpc_id_ref), Some(m)) = (id_val, method) {
        let rpc_id = rpc_id_ref.clone();
        let params = msg.get("params").unwrap_or(&Value::Null);
        let thread_id = extract_thread_id(params);
        let item_id = params
            .get("itemId")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let cwd = params
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        match m {
            "item/commandExecution/requestApproval" => {
                let cmd_str = format_command_approval_detail(params);
                let reason = params
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Codex requested permission to run a command.")
                    .to_string();
                emit(ServerEvent::ApprovalRequested {
                    approval: PendingApproval {
                        rpc_id,
                        thread_id,
                        cwd,
                        item_id,
                        title: "Aprovação de Comando".into(),
                        detail: cmd_str,
                        reason,
                        is_permissions: false,
                        requested_permissions: None,
                    },
                });
            }
            "item/fileChange/requestApproval" => {
                let reason = params
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Codex requested permission to modify files.")
                    .to_string();
                let root = params
                    .get("grantRoot")
                    .and_then(|v| v.as_str())
                    .unwrap_or("workspace atual")
                    .to_string();
                emit(ServerEvent::ApprovalRequested {
                    approval: PendingApproval {
                        rpc_id,
                        thread_id,
                        cwd: cwd.or_else(|| Some(root.clone())),
                        item_id,
                        title: "Aprovação de Alteração de Arquivo".into(),
                        detail: format!("Escopo solicitado: {}", root),
                        reason,
                        is_permissions: false,
                        requested_permissions: None,
                    },
                });
            }
            "item/permissions/requestApproval" => {
                let reason = params
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Codex requested additional permissions.")
                    .to_string();
                let requested = params
                    .get("permissions")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let detail = serde_json::to_string_pretty(&requested)
                    .unwrap_or_else(|_| requested.to_string());
                emit(ServerEvent::ApprovalRequested {
                    approval: PendingApproval {
                        rpc_id,
                        thread_id,
                        cwd,
                        item_id,
                        title: "Aprovação de Permissões".into(),
                        detail,
                        reason,
                        is_permissions: true,
                        requested_permissions: Some(requested),
                    },
                });
            }
            "item/tool/requestUserInput" => {
                let mut questions = Vec::new();
                if let Some(arr) = params.get("questions").and_then(|v| v.as_array()) {
                    for q in arr {
                        let qid = q
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("q")
                            .to_string();
                        let header = q
                            .get("header")
                            .and_then(|v| v.as_str())
                            .unwrap_or("Pergunta")
                            .to_string();
                        let question = q
                            .get("question")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let mut opts = Vec::new();
                        if let Some(oarr) = q.get("options").and_then(|v| v.as_array()) {
                            for o in oarr {
                                if let Some(lbl) = o.get("label").and_then(|v| v.as_str()) {
                                    opts.push(lbl.to_string());
                                }
                            }
                        }
                        let default_ans = opts.first().cloned().unwrap_or_default();
                        questions.push(UserInputQuestion {
                            id: qid,
                            header,
                            question,
                            options: opts,
                            answer_text: default_ans,
                        });
                    }
                }
                emit(ServerEvent::UserInputRequested {
                    request: PendingUserInput {
                        rpc_id,
                        thread_id,
                        questions,
                    },
                });
            }
            _ => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "error": { "code": -32601, "message": format!("Unsupported client request: {}", m) }
                });
                send_writer_json(writer_tx, &err_resp);
            }
        }
        return;
    }

    // 2. Response to a ClientRequest
    if let Some(id_ref) = id_val {
        let id = id_ref.as_u64().unwrap_or(0);
        let kind = lock_unpoison(pending).remove(&id);
        if let Some(err) = msg.get("error") {
            let emsg = err
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown JSON-RPC error");
            // Silent resume is opportunistic (read-first hydration already succeeded).
            if matches!(kind, Some(PendingKind::ThreadResumeSilent)) {
                return;
            }
            let (thread_id, is_turn_error, is_page_error) = match &kind {
                Some(PendingKind::TurnStart(tid)) => (Some(tid.clone()), true, false),
                Some(PendingKind::ThreadStart) => (None, true, false),
                Some(PendingKind::ThreadTurnsPage { thread_id, .. }) => {
                    (Some(thread_id.clone()), false, true)
                }
                Some(PendingKind::ThreadRead(tid)) => (Some(tid.clone()), false, true),
                _ => (None, false, false),
            };
            emit(ServerEvent::Error {
                request_id: Some(id),
                thread_id,
                is_turn_error,
                is_page_error,
                message: format!("Codex erro: {}", emsg),
            });
            return;
        }
        let result = msg.get("result").unwrap_or(&Value::Null);
        match kind {
            Some(PendingKind::Initialize) => {
                let notif = json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} });
                send_writer_json(writer_tx, &notif);
                let ua = result
                    .get("userAgent")
                    .and_then(|v| v.as_str())
                    .unwrap_or("codex")
                    .to_string();
                emit(ServerEvent::Connected { user_agent: ua });
            }
            Some(PendingKind::AccountRead) => {
                let acc = result.get("account");
                let label = acc
                    .and_then(|a| {
                        let email = a.get("email").and_then(|v| v.as_str()).unwrap_or("");
                        let plan = a.get("planType").and_then(|v| v.as_str()).unwrap_or("");
                        if !email.is_empty() {
                            Some(if plan.is_empty() {
                                email.to_string()
                            } else {
                                format!("{} ({})", email, plan)
                            })
                        } else {
                            a.get("type")
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string())
                        }
                    })
                    .unwrap_or_else(|| "Conta Codex ativa".into());
                emit(ServerEvent::AccountLoaded { label });
            }
            Some(PendingKind::ModelList) => {
                let mut models = Vec::new();
                if let Some(arr) = result.get("data").and_then(|v| v.as_array()) {
                    for m in arr {
                        let id_s = m
                            .get("model")
                            .or_else(|| m.get("id"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if id_s.is_empty() {
                            continue;
                        }
                        let disp = m
                            .get("displayName")
                            .and_then(|v| v.as_str())
                            .unwrap_or(&id_s)
                            .to_string();
                        models.push(ModelOption {
                            id: id_s,
                            display_name: disp,
                        });
                    }
                }
                emit(ServerEvent::ModelsLoaded { models });
            }
            Some(PendingKind::ThreadList) => {
                let mut threads = Vec::new();
                if let Some(arr) = result.get("data").and_then(|v| v.as_array()) {
                    for t in arr {
                        if let Some(summary) = parse_thread_summary(t) {
                            threads.push(summary);
                        }
                    }
                }
                emit(ServerEvent::ThreadsLoaded { threads });
            }
            Some(PendingKind::ThreadSearch(query)) => {
                let mut threads = Vec::new();
                if let Some(arr) = result.get("data").and_then(|v| v.as_array()) {
                    for t in arr {
                        if let Some(summary) = parse_thread_summary(t) {
                            threads.push(summary);
                        }
                    }
                }
                emit(ServerEvent::SearchResultsLoaded { query, threads });
            }
            Some(PendingKind::ThreadStart) | Some(PendingKind::ThreadFork) => {
                emit_thread_activated(id, true, result, img_cache, emit);
            }
            Some(PendingKind::ThreadRead(_)) | Some(PendingKind::ThreadResumeSilent) => {
                if result.get("thread").is_some() {
                    emit_thread_activated(id, false, result, img_cache, emit);
                }
            }
            Some(PendingKind::ThreadTurnsPage {
                thread_id,
                request_gen,
                stage,
                started_at,
            }) => {
                let latency_ms = started_at.elapsed().as_millis() as u64;
                let next_cursor = result
                    .get("nextCursor")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let mut items = Vec::new();
                if let Some(turns) = result.get("data").and_then(|v| v.as_array()) {
                    // `sortDirection: "desc"` returns newest first; reverse for chronological display.
                    for turn in turns.iter().rev() {
                        let turn_id = turn
                            .get("id")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .map(|s| s.to_string());
                        if let Some(t_items) = turn.get("items").and_then(|v| v.as_array()) {
                            for it in t_items {
                                if let Some(mut ci) = parse_thread_item(it, img_cache) {
                                    ci.turn_id = turn_id.clone();
                                    items.push(ci);
                                }
                            }
                        }
                    }
                }
                emit(ServerEvent::TurnsPageLoaded {
                    thread_id,
                    request_gen,
                    stage,
                    items,
                    next_cursor,
                    latency_ms,
                    payload_bytes: raw_bytes,
                });
            }
            Some(PendingKind::TurnStart(tid)) => {
                if let Some(turn_id) = result
                    .get("turn")
                    .and_then(|t| t.get("id"))
                    .and_then(|v| v.as_str())
                {
                    emit(ServerEvent::TurnStarted {
                        thread_id: Some(tid),
                        turn_id: turn_id.to_string(),
                    });
                }
            }
            _ => {}
        }
        return;
    }

    // 3. ServerNotification
    if let Some(m) = method {
        let p = msg.get("params").unwrap_or(&Value::Null);
        let thread_id = extract_thread_id(p);
        match m {
            "turn/started" => {
                let tid = p
                    .get("turn")
                    .and_then(|t| t.get("id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                emit(ServerEvent::TurnStarted {
                    thread_id,
                    turn_id: tid,
                });
            }
            "turn/completed" => {
                let st = p
                    .get("turn")
                    .and_then(|t| t.get("status"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("completed")
                    .to_string();
                emit(ServerEvent::TurnCompleted {
                    thread_id,
                    status: st,
                });
            }
            "item/started" => {
                let turn_id = p
                    .get("turnId")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                if let Some(mut it) = p.get("item").and_then(|v| parse_thread_item(v, img_cache)) {
                    it.turn_id = turn_id;
                    emit(ServerEvent::ItemStarted {
                        thread_id,
                        item: it,
                    });
                }
            }
            "item/completed" => {
                let turn_id = p
                    .get("turnId")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                if let Some(mut it) = p.get("item").and_then(|v| parse_thread_item(v, img_cache)) {
                    it.turn_id = turn_id;
                    emit(ServerEvent::ItemCompleted {
                        thread_id,
                        item: it,
                    });
                }
            }
            "item/agentMessage/delta" => {
                let item_id = p
                    .get("itemId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let delta = p
                    .get("delta")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if !delta.is_empty() && !item_id.is_empty() {
                    emit(ServerEvent::AgentDelta {
                        thread_id,
                        item_id,
                        delta,
                    });
                }
            }
            "item/plan/delta" => {
                let item_id = p
                    .get("itemId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let delta = p
                    .get("delta")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if !delta.is_empty() && !item_id.is_empty() {
                    emit(ServerEvent::PlanDelta {
                        thread_id,
                        item_id,
                        delta,
                    });
                }
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                let item_id = p
                    .get("itemId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let delta = p
                    .get("delta")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if !delta.is_empty() && !item_id.is_empty() {
                    emit(ServerEvent::ReasoningDelta {
                        thread_id,
                        item_id,
                        delta,
                    });
                }
            }
            "item/commandExecution/outputDelta" => {
                let item_id = p
                    .get("itemId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let delta = p
                    .get("delta")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if !delta.is_empty() && !item_id.is_empty() {
                    emit(ServerEvent::CommandOutputDelta {
                        thread_id,
                        item_id,
                        delta,
                    });
                }
            }
            "turn/diff/updated" => {
                let diff = p
                    .get("diff")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                emit(ServerEvent::DiffUpdated { thread_id, diff });
            }
            "turn/plan/updated" => {
                let explanation = p
                    .get("explanation")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let mut steps = Vec::new();
                if let Some(arr) = p.get("plan").and_then(|v| v.as_array()) {
                    for s in arr {
                        let st = s
                            .get("step")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let status = s
                            .get("status")
                            .and_then(|v| v.as_str())
                            .unwrap_or("pending")
                            .to_string();
                        if !st.is_empty() {
                            steps.push(PlanStep { step: st, status });
                        }
                    }
                }
                emit(ServerEvent::PlanUpdated {
                    thread_id,
                    explanation,
                    steps,
                });
            }
            "thread/tokenUsage/updated" => {
                let total = p
                    .get("tokenUsage")
                    .and_then(|u| u.get("total"))
                    .and_then(|t| t.get("totalTokens"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                if total > 0 {
                    emit(ServerEvent::TokenUsageUpdated {
                        thread_id,
                        total_tokens: total,
                    });
                }
            }
            "error" => {
                let will_retry = p
                    .get("willRetry")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let emsg = p
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .or_else(|| p.get("message"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Erro no turno do Codex");
                let display = if will_retry {
                    format!("{} (tentando novamente...)", emsg)
                } else {
                    emsg.to_string()
                };
                emit(ServerEvent::Error {
                    request_id: None,
                    thread_id,
                    is_turn_error: !will_retry,
                    is_page_error: false,
                    message: display,
                });
            }
            _ => {}
        }
    }
}

fn emit_thread_activated<F>(
    request_id: u64,
    is_new_or_fork: bool,
    result: &Value,
    img_cache: &mut HashMap<String, String>,
    emit: &F,
) where
    F: Fn(ServerEvent),
{
    let t = result.get("thread").unwrap_or(result);
    let tid = t
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if tid.is_empty() {
        return;
    }
    let cwd = result
        .get("cwd")
        .or_else(|| t.get("cwd"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let model = result
        .get("model")
        .or_else(|| t.get("model"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let sandbox = result
        .get("sandbox")
        .or_else(|| result.get("sandboxPolicy"))
        .or_else(|| t.get("sandbox"))
        .or_else(|| t.get("sandboxPolicy"))
        .and_then(normalize_sandbox_mode);
    let approval_policy = result
        .get("approvalPolicy")
        .or_else(|| t.get("approvalPolicy"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let items = extract_turns_items(t, img_cache);
    emit(ServerEvent::ThreadActivated {
        request_id,
        is_new_or_fork,
        thread_id: tid,
        cwd,
        model,
        sandbox,
        approval_policy,
        items,
    });
}

fn extract_turns_items(t: &Value, img_cache: &mut HashMap<String, String>) -> Vec<ChatItem> {
    let mut items = Vec::new();
    if let Some(turns) = t.get("turns").and_then(|v| v.as_array()) {
        for turn in turns {
            let turn_id = turn
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            if let Some(t_items) = turn.get("items").and_then(|v| v.as_array()) {
                for it in t_items {
                    if let Some(mut ci) = parse_thread_item(it, img_cache) {
                        ci.turn_id = turn_id.clone();
                        items.push(ci);
                    }
                }
            }
        }
    }
    items
}

fn format_command_approval_detail(params: &Value) -> String {
    if let Some(cmd) = params
        .get("command")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        return cmd.to_string();
    }
    let mut parts = Vec::new();
    if let Some(kind) = params.get("kind").and_then(|v| v.as_str()) {
        parts.push(format!("tipo: {}", kind));
    }
    if let Some(net) = params.get("networkApprovalContext") {
        let proto = net
            .get("protocol")
            .and_then(|v| v.as_str())
            .unwrap_or("net");
        let host = net.get("host").and_then(|v| v.as_str()).unwrap_or("?");
        parts.push(format!("rede: {}://{}", proto, host));
    }
    if let Some(actions) = params.get("commandActions").and_then(|v| v.as_array()) {
        for a in actions.iter().take(4) {
            if let Some(c) = a
                .get("command")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                parts.push(c.to_string());
            } else if let Some(ty) = a.get("type").and_then(|v| v.as_str()) {
                let p = a.get("path").and_then(|v| v.as_str()).unwrap_or("");
                parts.push(format!("{} {}", ty, p).trim().to_string());
            }
        }
    }
    if parts.is_empty() {
        serde_json::to_string_pretty(params).unwrap_or_else(|_| "(detalhes indisponíveis)".into())
    } else {
        parts.join("\n")
    }
}

fn parse_thread_summary(v: &Value) -> Option<ThreadSummary> {
    let id = v.get("id")?.as_str()?.to_string();
    let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("").trim();
    let preview = v
        .get("preview")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim();
    let title = if !name.is_empty() {
        name.to_string()
    } else if !preview.is_empty() {
        preview.chars().take(52).collect::<String>()
    } else {
        let short_id: String = id.chars().take(8).collect();
        format!("Thread {}", short_id)
    };
    let cwd = v
        .get("cwd")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let updated_at = v.get("updatedAt").and_then(|x| x.as_i64()).unwrap_or(0);
    Some(ThreadSummary {
        id,
        title,
        cwd,
        updated_at,
    })
}

fn save_base64_image_to_cache(
    item_id: &str,
    raw_b64: &str,
    img_cache: &mut HashMap<String, String>,
) -> Option<String> {
    use base64::Engine;
    if !item_id.is_empty() {
        if let Some(existing) = img_cache.get(item_id) {
            if platform::validate_local_raster_image(existing).is_some() {
                return Some(existing.clone());
            }
        }
    }
    let cleaned = raw_b64
        .split_once("base64,")
        .map(|(_, b)| b)
        .unwrap_or(raw_b64)
        .trim();
    if cleaned.len() > MAX_BASE64_IMAGE_CHARS {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(cleaned)
        .ok()?;
    let ext = platform::detect_image_ext(&bytes);
    let stem = if item_id.is_empty() { "gen" } else { item_id };
    let path = platform::write_atomic_image("generated-images", stem, ext, &bytes).ok()?;
    let path_str = path.to_string_lossy().to_string();
    if !item_id.is_empty() {
        img_cache.insert(item_id.to_string(), path_str.clone());
    }
    Some(path_str)
}

fn extract_local_images_from_markdown(md: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = md;
    while let Some(idx) = rest.find("![") {
        rest = &rest[idx + 2..];
        if let Some(close_br) = rest.find("](") {
            rest = &rest[close_br + 2..];
            if let Some(close_par) = rest.find(')') {
                let raw = rest[..close_par].trim();
                // Unified security gate: rejects UNC/SMB/device/non-raster BEFORE disk access.
                if let Some(valid) = platform::validate_local_raster_image(raw) {
                    out.push(valid.to_string_lossy().to_string());
                }
                rest = &rest[close_par + 1..];
            } else {
                break;
            }
        } else {
            break;
        }
    }
    out
}

fn parse_thread_item(v: &Value, img_cache: &mut HashMap<String, String>) -> Option<ChatItem> {
    let ty = v.get("type").and_then(|x| x.as_str())?;
    let raw_id = v.get("id").and_then(|x| x.as_str()).unwrap_or("").trim();
    let id = if raw_id.is_empty() {
        let seq = SYNTHETIC_ITEM_SEQ.fetch_add(1, Ordering::Relaxed);
        format!("anon-{}-{}", ty, seq)
    } else {
        raw_id.to_string()
    };
    let status = v
        .get("status")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();

    let mk =
        |kind: MessageKind, title: String, text: String, image_paths: Vec<String>| -> ChatItem {
            ChatItem {
                id: id.clone(),
                turn_id: None,
                kind,
                title,
                text,
                status: status.clone(),
                image_paths,
                version: 0,
            }
        };

    match ty {
        "userMessage" => {
            let mut parts = Vec::new();
            let mut imgs = Vec::new();
            if let Some(arr) = v.get("content").and_then(|c| c.as_array()) {
                for c in arr {
                    if let Some(t) = c.get("text").and_then(|x| x.as_str()) {
                        parts.push(t.to_string());
                    }
                    if let Some(p) = c.get("path").and_then(|x| x.as_str()) {
                        if !platform::is_unsafe_remote_or_device_path(p)
                            && platform::is_allowed_raster_image_ext(std::path::Path::new(p))
                        {
                            imgs.push(p.to_string());
                        }
                    }
                }
            }
            Some(mk(MessageKind::User, "Você".into(), parts.join("\n"), imgs))
        }
        "agentMessage" => {
            let text = v
                .get("text")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let imgs = extract_local_images_from_markdown(&text);
            Some(mk(MessageKind::Agent, "Codex".into(), text, imgs))
        }
        "imageGeneration" => {
            let mut imgs = Vec::new();
            let saved_raw = v.get("savedPath").and_then(|sp| {
                sp.as_str()
                    .or_else(|| sp.get("path").and_then(|x| x.as_str()))
            });
            if let Some(raw) = saved_raw {
                if let Some(valid) = platform::validate_local_raster_image(raw) {
                    imgs.push(valid.to_string_lossy().to_string());
                }
            }
            if imgs.is_empty() {
                if let Some(b64) = v.get("result").and_then(|x| x.as_str()) {
                    if b64.len() > 64 {
                        if let Some(cached_path) = save_base64_image_to_cache(&id, b64, img_cache) {
                            imgs.push(cached_path);
                        }
                    }
                }
            }
            let revised = v
                .get("revisedPrompt")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let failure = v
                .get("failure")
                .and_then(|f| {
                    f.as_str().map(|s| s.to_string()).or_else(|| {
                        f.get("message")
                            .and_then(|m| m.as_str())
                            .map(|s| s.to_string())
                    })
                })
                .unwrap_or_default();
            let text = if !failure.is_empty() {
                format!("Falha ao gerar imagem: {}", failure)
            } else {
                revised
            };
            Some(mk(
                MessageKind::ImageGeneration,
                "Imagem Gerada".into(),
                text,
                imgs,
            ))
        }
        "imageView" => {
            let mut imgs = Vec::new();
            let raw_display = v
                .get("path")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            if let Some(valid) = platform::validate_local_raster_image(&raw_display) {
                imgs.push(valid.to_string_lossy().to_string());
            }
            let txt = imgs.first().cloned().unwrap_or(raw_display);
            Some(mk(
                MessageKind::ImageView,
                "Visualização de Imagem".into(),
                txt,
                imgs,
            ))
        }
        "plan" => {
            let text = v
                .get("text")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            Some(mk(
                MessageKind::Plan,
                "Plano de Execução".into(),
                text,
                vec![],
            ))
        }
        "reasoning" => {
            let mut txt = String::new();
            if let Some(arr) = v.get("summary").and_then(|s| s.as_array()) {
                for s in arr {
                    if let Some(line) = s.as_str() {
                        if !txt.is_empty() {
                            txt.push('\n');
                        }
                        txt.push_str(line);
                    }
                }
            }
            Some(mk(MessageKind::Reasoning, "Raciocínio".into(), txt, vec![]))
        }
        "commandExecution" => {
            let cmd = v
                .get("command")
                .and_then(|x| x.as_str())
                .unwrap_or("comando")
                .to_string();
            let out = v
                .get("aggregatedOutput")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            Some(mk(MessageKind::Command, format!("$ {}", cmd), out, vec![]))
        }
        "fileChange" => {
            let mut lines = Vec::new();
            if let Some(arr) = v.get("changes").and_then(|c| c.as_array()) {
                for ch in arr {
                    let path = ch.get("path").and_then(|x| x.as_str()).unwrap_or("arquivo");
                    let diff = ch.get("diff").and_then(|x| x.as_str()).unwrap_or("");
                    lines.push(format!("--- {}\n{}", path, diff));
                }
            }
            Some(mk(
                MessageKind::FileChange,
                "Alteração de Arquivos".into(),
                lines.join("\n\n"),
                vec![],
            ))
        }
        "webSearch" => {
            let query = v
                .get("query")
                .and_then(|x| x.as_str())
                .unwrap_or("busca web");
            Some(mk(
                MessageKind::WebSearch,
                format!("Pesquisa Web: {}", query),
                String::new(),
                vec![],
            ))
        }
        "mcpToolCall" | "dynamicToolCall" => {
            let server = v.get("server").and_then(|x| x.as_str()).unwrap_or("");
            let tool = v.get("tool").and_then(|x| x.as_str()).unwrap_or(ty);
            let title = if server.is_empty() {
                format!("Tool: {}", tool)
            } else {
                format!("MCP {}: {}", server, tool)
            };
            let result_txt = v
                .get("result")
                .map(|r| serde_json::to_string_pretty(r).unwrap_or_else(|_| r.to_string()))
                .or_else(|| v.get("error").map(|e| e.to_string()))
                .unwrap_or_default();
            Some(mk(MessageKind::Tool, title, result_txt, vec![]))
        }
        "collabAgentToolCall" | "subAgentActivity" => {
            let label = v
                .get("agentPath")
                .or_else(|| v.get("prompt"))
                .and_then(|x| x.as_str())
                .unwrap_or("Subagente");
            Some(mk(
                MessageKind::SubAgent,
                format!("Subagente: {}", label.chars().take(60).collect::<String>()),
                v.get("prompt")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string(),
                vec![],
            ))
        }
        "contextCompaction" => Some(ChatItem {
            id,
            turn_id: None,
            kind: MessageKind::System,
            title: "Contexto Compactado".into(),
            text: "A janela de contexto da thread foi compactada pelo Codex.".into(),
            status: "completed".into(),
            image_paths: vec![],
            version: 0,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn parses_user_agent_and_rejects_unc_markdown_images() {
        let mut cache = HashMap::new();
        let user = json!({
            "type": "userMessage",
            "id": "u1",
            "content": [
                { "type": "text", "text": "Olá Codex" },
                { "type": "localImage", "path": "C:\\tmp\\print.png" },
                { "type": "localImage", "path": "\\\\evil-host\\share\\leak.png" }
            ]
        });
        let u_item = parse_thread_item(&user, &mut cache).expect("userMessage should parse");
        assert_eq!(u_item.kind, MessageKind::User);
        assert_eq!(u_item.text, "Olá Codex");
        assert_eq!(u_item.image_paths, vec!["C:\\tmp\\print.png"]);

        let agent = json!({
            "type": "agentMessage",
            "id": "a1",
            "text": "Look ![x](\\\\attacker.invalid\\share\\ntlm.png) and **Markdown**"
        });
        let a_item = parse_thread_item(&agent, &mut cache).expect("agentMessage should parse");
        assert_eq!(a_item.kind, MessageKind::Agent);
        assert!(
            a_item.image_paths.is_empty(),
            "UNC path must never be accepted"
        );
    }

    #[test]
    fn extracts_thread_summary_safely_with_non_ascii_id() {
        let non_ascii = json!({
            "id": "áéíóú🚀123456",
            "name": "",
            "preview": "",
            "cwd": "C:\\proj"
        });
        let s = parse_thread_summary(&non_ascii).unwrap();
        assert!(s.title.starts_with("Thread "));

        let with_name = json!({
            "id": "t1",
            "name": "Nome Customizado",
            "preview": "Preview ignorado",
            "cwd": "C:\\proj",
            "updatedAt": 1700000000
        });
        let s1 = parse_thread_summary(&with_name).unwrap();
        assert_eq!(s1.title, "Nome Customizado");
        assert_eq!(s1.updated_at, 1700000000);
    }

    #[test]
    fn approval_response_preserves_exact_requested_permissions_never_wildcard() {
        let requested = json!({
            "network": { "enabled": true }
        });
        let accepted = build_approval_response("accept", true, Some(requested.clone()));
        assert_eq!(accepted["permissions"], requested);
        assert_eq!(accepted["scope"], "turn");
        assert!(!accepted.to_string().contains("\"*\""));

        let session = build_approval_response("acceptForSession", true, Some(requested.clone()));
        assert_eq!(session["scope"], "session");
        assert_eq!(session["permissions"], requested);

        let declined = build_approval_response("decline", true, Some(requested));
        assert_eq!(declined["permissions"], json!({}));

        let cancelled_cmd = build_approval_response("cancel", false, None);
        assert_eq!(cancelled_cmd["decision"], "cancel");
    }

    #[test]
    fn sandbox_policy_matches_official_turn_start_schema() {
        assert_eq!(sandbox_policy_value("read-only")["type"], "readOnly");
        assert_eq!(
            sandbox_policy_value("workspace-write")["type"],
            "workspaceWrite"
        );
        assert_eq!(
            sandbox_policy_value("danger-full-access")["type"],
            "dangerFullAccess"
        );
    }

    #[test]
    fn incoming_notifications_and_approvals_propagate_thread_id_and_stage() {
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let (tx, _rx) = mpsc::channel();
        let mut img_cache = HashMap::new();
        let events: RefCell<Vec<ServerEvent>> = RefCell::new(Vec::new());
        let emit = |ev: ServerEvent| events.borrow_mut().push(ev);

        // 1. Agent delta preserves threadId
        let delta_msg = json!({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": { "threadId": "thr_A", "itemId": "it_1", "delta": "hello" }
        });
        handle_incoming_message(&delta_msg, 64, &pending, &tx, &mut img_cache, &emit);

        // 2. Permission approval preserves threadId, cwd, and exact requested permissions
        let perm_msg = json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "item/permissions/requestApproval",
            "params": {
                "threadId": "thr_B",
                "cwd": "C:\\repo",
                "itemId": "it_2",
                "reason": "Need read access",
                "permissions": { "fileSystem": { "read": ["C:\\docs"] } }
            }
        });
        handle_incoming_message(&perm_msg, 128, &pending, &tx, &mut img_cache, &emit);

        // 3. TurnsPageLoaded carries request_gen and PageStage
        lock_unpoison(&pending).insert(
            42,
            PendingKind::ThreadTurnsPage {
                thread_id: "thr_A".into(),
                request_gen: 7,
                stage: PageStage::Full,
                started_at: std::time::Instant::now(),
            },
        );
        let page_resp = json!({
            "jsonrpc": "2.0",
            "id": 42,
            "result": { "data": [], "nextCursor": null }
        });
        handle_incoming_message(&page_resp, 40, &pending, &tx, &mut img_cache, &emit);

        let evs = events.borrow();
        assert_eq!(evs.len(), 3);
        match &evs[0] {
            ServerEvent::AgentDelta {
                thread_id,
                item_id,
                delta,
            } => {
                assert_eq!(thread_id.as_deref(), Some("thr_A"));
                assert_eq!(item_id, "it_1");
                assert_eq!(delta, "hello");
            }
            other => panic!("unexpected event 0: {:?}", other),
        }
        match &evs[1] {
            ServerEvent::ApprovalRequested { approval } => {
                assert_eq!(approval.thread_id.as_deref(), Some("thr_B"));
                assert_eq!(approval.cwd.as_deref(), Some("C:\\repo"));
                assert!(approval.is_permissions);
                assert_eq!(
                    approval.requested_permissions.as_ref().unwrap()["fileSystem"]["read"][0],
                    "C:\\docs"
                );
            }
            other => panic!("unexpected event 1: {:?}", other),
        }
        match &evs[2] {
            ServerEvent::TurnsPageLoaded {
                thread_id,
                request_gen,
                stage,
                ..
            } => {
                assert_eq!(thread_id, "thr_A");
                assert_eq!(*request_gen, 7);
                assert_eq!(*stage, PageStage::Full);
            }
            other => panic!("unexpected event 2: {:?}", other),
        }
    }

    #[test]
    fn respects_will_retry_and_formats_null_command_approval_context() {
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let (tx, _rx) = mpsc::channel();
        let mut img_cache = HashMap::new();
        let events: RefCell<Vec<ServerEvent>> = RefCell::new(Vec::new());
        let emit = |ev: ServerEvent| events.borrow_mut().push(ev);

        let retry_err = json!({
            "jsonrpc": "2.0",
            "method": "error",
            "params": { "threadId": "thr_1", "willRetry": true, "error": { "message": "rate limit" } }
        });
        handle_incoming_message(&retry_err, 64, &pending, &tx, &mut img_cache, &emit);

        let null_cmd_ap = json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "item/commandExecution/requestApproval",
            "params": {
                "threadId": "thr_1",
                "command": null,
                "kind": "command",
                "networkApprovalContext": { "protocol": "https", "host": "api.github.com" },
                "commandActions": [{ "type": "read", "path": "Cargo.toml", "command": "cat Cargo.toml" }]
            }
        });
        handle_incoming_message(&null_cmd_ap, 128, &pending, &tx, &mut img_cache, &emit);

        let evs = events.borrow();
        assert_eq!(evs.len(), 2);
        match &evs[0] {
            ServerEvent::Error {
                is_turn_error,
                message,
                ..
            } => {
                assert!(
                    !is_turn_error,
                    "willRetry=true must not terminate active turn"
                );
                assert!(message.contains("rate limit"));
            }
            other => panic!("unexpected event: {:?}", other),
        }
        match &evs[1] {
            ServerEvent::ApprovalRequested { approval } => {
                assert!(approval.detail.contains("https://api.github.com"));
                assert!(approval.detail.contains("cat Cargo.toml"));
            }
            other => panic!("unexpected event: {:?}", other),
        }
    }
}
