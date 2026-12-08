# Architecture & Static Bottleneck Investigation (OpenAI Codex Desktop on Windows)

This document summarizes our static structural analysis of the official **OpenAI Codex Desktop** Windows Store package (`OpenAI.Codex 26.1123.13983.0`) conducted with **REA (`reverse-engineer-anything`)**, and explains the architectural decisions behind **`codex-rust`**.

All observations strictly separate **static artifact facts (cited with REA Evidence IDs)**, **reproducible live RPC measurements**, and **design trade-offs**.

---

## 1. Shipped Artifact Breakdown (Observed)

| Packaged Artifact | Size | Role |
|---|---:|---|
| `app/ChatGPT.exe` | 4.77 MiB | Native PE x86_64 launcher (`ev_3400964b...`); Electron runtime ships separately in `OpenAI.CodexPrimaryRuntime` |
| `app/resources/app.asar` | 24.3 MiB | Electron main/preload/workers (`openai-codex-electron 26.1123.101703`, entry `.vite/build/early-bootstrap.js`, 533 relevant files, 374 JS modules; `ev_b14d95e3...`) |
| `app/resources/webview.asar` | **357.4 MiB** | Complete React/web renderer bundle |
| `app/resources/codex.exe` | **377.1 MiB** | Official OpenAI Codex engine & `app-server` (**already written in Rust**, open-source at `openai/codex`) |

---

## 2. Why the Official Windows Client Uses >1.4 GiB Private UI RAM

Static AST reconstruction of `app.asar` (`ev_4331d0e3...`, 602,698 AST nodes parsed, 0 parse failures) shows a multi-process Electron + Node.js stack layered on top of a backend that is already native Rust:

1. **Main Process:** `.vite/build/early-bootstrap.js` + 20 Vite chunks.
2. **Renderer Process:** Loads the **357.4 MiB** `webview.asar` bundle inside Chromium.
3. **7 Separate Background JS Workers / Utility Processes:**
   - `.vite/build/app-server-host.js` (+ 3 chunks) — JS proxy forwarding JSON-RPC to `codex.exe`
   - `.vite/build/chat-search-worker.js`
   - `.vite/build/sqlite-writer.js` (backed by `better-sqlite3.node`)
   - `.vite/build/thread-catalog-entry-worker.js`
   - `.vite/build/process-telemetry-worker.js`
   - `.vite/build/visualize-cache-worker.js`
   - `.vite/build/worker.js` (+ 3 chunks)
4. **Native Addons & Hardware Drivers Bundled in `app.asar`:**
   - `better-sqlite3`, `node-pty` (`conpty.node`, `winpty-agent.exe`), and **299 files** of `@worklouder/device-kit-oai` (`serialport`, `node-hid`, `esptool-js` hardware macro-pad support).
5. **Observed IPC Pressure (`preload.js`, 27 `contextBridge` members, 22 literal IPC channels):**
   - **4 synchronous `send-sync` calls** during renderer bootstrap (`get-preload-bootstrap-info`, `get-initial-sidebar-bootstrap`, `get-initial-window-appearance`, `take-initial-switch-status`).
   - Explicit chunked IPC acknowledgement (`codex_desktop:chunked-message-ack`), indicating large thread payloads strain Electron's IPC boundary.

---

## 3. Protocol-Level Bottlenecks & How `codex-rust` Solves Them

When a power user accumulates thousands of sessions in `~/.codex/sessions/` (in our test profile: **10,648 rollout files / 4.26 GiB** + **12 GiB `thread_history_1.sqlite`**), three concrete bottlenecks dominate perceived speed:

1. **Sidebar listing (`thread/list`) disk scan:**
   - By default (`useStateDbOnly` omitted/`false`), `thread/list` scans and repairs rollout `.jsonl` files on disk.
   - Passing **`"useStateDbOnly": true, "sortKey": "updated_at"`** serves the sidebar directly from the state SQLite DB in **~20–30 ms**.
2. **Full-history hydration (`thread/read` with `includeTurns: true`):**
   - Reopening a 60–97 turn conversation transfers **45 MiB – 342 MiB** of raw JSON (terminal logs, diffs, base64 images) in a single blocking response — matching public Windows sluggishness reports (`openai/codex#26015`, `openai/codex#43726`).
   - The official `app-server` v2 schema already recommends paginated reads (`excludeTurns: true` + `thread/turns/list`).
   - `codex-rust` implements **2-Stage Progressive Hydration**:
     - **Stage 1 (`itemsView: "summary"`, 8 latest turns):** renders full user + assistant messages in **2.5–35 ms** (`~9 KiB`).
     - **Stage 2 (`itemsView: "full"`, 4 latest turns):** hydrates inline generated images (`imageGeneration`), command outputs, and diffs in the background without blocking input.
     - **On-demand older history (`nextCursor`):** loads previous pages only when requested.
3. **Eliminating Wrapper & Browser Overhead:**
   - `codex-rust` resolves and spawns the native Rust `codex.exe` binary directly over `stdio` (eliminating `cmd.exe`, `conhost.exe`, and `node.exe` wrappers).
   - The flagship binary renders the UI directly on the GPU via `eframe`/`egui` with native Windows fonts (`Segoe UI` + `Cascadia Mono`), custom anti-aliased vector icons (`src/icons.rs`), Windows 11 DWM titlebar tinting, and a bounded 24-texture LRU image cache — achieving **zero Electron, zero Chromium, zero WebView2, zero Node.js**.
