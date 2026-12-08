# codex-rust

[![CI](https://github.com/felipelobomotta-blip/codex-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/felipelobomotta-blip/codex-rust/actions/workflows/ci.yml)
[![Rust 1.85+](https://img.shields.io/badge/Rust-1.85%2B-orange?logo=rust)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Binary Size](https://img.shields.io/badge/Binary-6.7%20MiB-10a37f)](https://github.com/felipelobomotta-blip/codex-rust/releases)
[![Zero Electron](https://img.shields.io/badge/Electron-0%20MiB-black)](#why-we-built-this-static-architecture-analysis)

**A 6.7 MiB, 100% Pure Rust GPU Desktop Client for OpenAI Codex CLI on Windows — Zero Electron, Zero Chromium, Zero WebView2 (by default), Zero Node.js.**

Built directly on top of OpenAI's official open-source `codex.exe app-server` JSON-RPC v2 protocol (`~/.codex`), `codex-rust` replaces the multi-process Electron frontend with a single GPU-accelerated Rust process (`eframe`/`egui`), eliminating **~96% of UI private memory** and cutting giant-thread reopen latency by up to **477× for first paint (`summary`)** and **33.6× for background full hydration (`full`, 4 turns)** via two-stage v2 pagination.

<p align="center">
  <img src="docs/codex-rust-demo.gif" alt="codex-rust v2.1.0 benchmark comparison: 1,428 MiB Electron (11 procs) vs 54 MiB Pure Rust GPU (1 proc) and 3.9 ms first paint vs 1,861.7 ms legacy hydration" width="900" />
</p>

> **The Backstory:** I'm a curious vibe coder who thought Codex Desktop felt way too heavy on Windows and tried rebuilding the UI in Rust with **Neon**, **GPT Astra**, and **Fable 5.2**. Read the full thought process (including the WebView2 detours and the 3 rounds of security/systems review): **[`docs/STORY.md`](docs/STORY.md)**.

> **Honest Scope & Engineering Trade-Offs**
> This is **not** an official OpenAI product and **not** a drop-in replacement for every peripheral feature in the official Electron app (such as embedded browser preview, interactive PTY terminal tabs, realtime voice, computer-use overlays, or macro-pad firmware drivers).
> `codex-rust` targets the **core daily coding workflow** — chat, streaming Markdown/code, diffs, thread-bound approvals, interactive agent questions, inline generated/attached images, and instant search across 10k+ sessions — at **~4% of the UI RAM footprint**.
> It does **not** bypass auth, reimplement models, or touch cloud services: it talks directly to your official, already-authenticated `codex.exe app-server`.

---

## Why We Built This (Static Architecture Analysis)

Inspecting the official Windows Store package (`OpenAI.Codex 26.1123.13983.0`) revealed a striking architectural mismatch (full static dossier in [`docs/ARCHITECTURE-REA.md`](docs/ARCHITECTURE-REA.md)):

- The core Codex engine (`codex.exe`) is **already written in native Rust**.
- Yet the desktop shell wraps it in **11 Electron processes**, a **357.4 MiB `webview.asar`** bundle, **7 background JS workers** (`app-server-host`, `chat-search-worker`, `sqlite-writer`, `thread-catalog-entry-worker`, etc.), `better-sqlite3`, `node-pty`, and **299 files** of hardware macro-pad drivers (`@worklouder/device-kit-oai`).
- On power-user machines with thousands of historical sessions (`10,648` files / `4.26 GiB` in `~/.codex/sessions` + `12 GiB` in `thread_history_1.sqlite`), two protocol patterns compound the problem (`openai/codex#26015`, `openai/codex#43726`):
  1. Calling `thread/list` without `useStateDbOnly: true` triggers rollout `.jsonl` scanning on disk.
  2. Full-history hydration (`thread/read` with `includeTurns: true`) serializes **49–342 MiB** of JSON in a single blocking response instead of paging via `thread/turns/list`.

```mermaid
flowchart LR
  subgraph Official["Official Codex Desktop (Windows)"]
    E1["11x Electron/Chromium UI Processes<br/>1,428 MiB Private UI RAM"] --> E2["webview.asar (357 MiB)<br/>+ 7 JS Workers + IPC Chunking"]
    E2 --> B1["codex.exe (Native Rust)"]
  end

  subgraph Rust["codex-rust v2.1 (Flagship)"]
    R1["1x codex-rust.exe (6.7 MiB)<br/>100% Rust GPU · ~54 MiB Private UI RAM"] -->|"Direct stdio JSON-RPC v2<br/>Job Object + Writer Thread + 2-Stage Pagination"| B2["codex.exe (Native Rust)"]
  end
```

---

## Measurements & Benchmarks (Same Machine, Same `codex.exe 0.170.0`)

### 1. Observed Single-Machine UI Memory Snapshot (Windows 11, x86_64)

> *Methodology note:* Unlike the reproducible RPC protocol benchmark below, these RAM numbers are **observed single-machine snapshots** taken under real usage (the official Electron instance had active sessions open; `codex-rust` was measured after boot, auth, and thread list hydration). `codex.exe` backend RAM is shared/identical across clients. This repo ships both `codex-rust` and `--features webview` (`codex-rust-webview`) so you can compare all three side-by-side on your own machine:

| Desktop Client | UI Runtime | UI Processes | Binary Size | UI Private RAM | UI Resident RAM |
|---|---|---:|---:|---:|---:|
| **Official Codex Desktop** | Electron + Chromium (`webview.asar` 357 MiB) | 11 | ~760 MiB pkg | **1,428 MiB** | **847 MiB** |
| **`codex-rust-webview`** | Rust (`tao`+`wry`, `--features webview`) + WebView2 | 7 | **1.5 MiB** | **235 MiB** (`-83.5%`) | **487 MiB** (`-42.5%`) |
| **`codex-rust` v2.1 (Flagship)** | **100% Rust GPU (`eframe`/`egui`) — Zero Chromium** | **1** | **6.7 MiB** | **~54 MiB** (**26× less**) | **~123 MiB** (**6.9× less**) |

> *Transparency note:* Official Electron numbers were observed on an active multi-session instance; `codex-rust` numbers were measured after boot, auth, and thread list hydration (`codex.exe` backend RAM is identical across clients since all three talk to the same official server). Inline images decode asynchronously off the UI thread with a strict 64 MiB decoder cap and a bounded 24-texture true LRU cache.

### 2. Reproducible Protocol Benchmark (`codex-rust.exe --bench`)

Methodology: **1 warm-up pass + median of 3 timed RPC calls** per method against the exact same live `codex.exe app-server` instance, with strict JSON-RPC error validation and a 30 s per-call timeout ([`docs/BENCHMARKS.md`](docs/BENCHMARKS.md)):

- **`thread/list` (`useStateDbOnly: true`, 30 threads, median of 3):** **`20.9 ms`** (`100.0 KiB`)
- **Cumulative payload across 10 real threads:** Legacy **`481.2 MiB`** → Stage 1 `summary` (8 turns) **`71.7 KiB`** (**99.99% first-paint reduction**) + Stage 2 `full` (4 turns) **`28.4 MiB`** (**94.08% combined reduction**)
- **Cumulative median latency across 10 real threads:** Legacy **`3,817.2 ms`** → Stage 1 `summary` **`35.9 ms`** (**106.4× faster first paint**) | Stage 2 `full` (4 turns) **`332.9 ms`** (**11.5× faster full hydration**)

| Sample (Anonymized) | Turns | Legacy `includeTurns: true` | Stage 1 `summary` (8) | Stage 2 `full` (4) | First-Paint Speedup | Stage 2 Speedup |
|---|---:|---:|---:|---:|---:|---:|
| Thread #01 (heaviest) | 63+ | 1,861.7 ms (`342.4 MiB`) | **3.9 ms** (`10.2 KiB`) | **55.5 ms** (`6.4 MiB`) | **477.2×** | **33.6×** |
| Thread #02 | 47+ | 1,077.2 ms (`82.7 MiB`) | **4.3 ms** (`9.5 KiB`) | **107.1 ms** (`11.5 MiB`) | **249.7×** | **10.1×** |
| Thread #03 | 101+ | 744.9 ms (`49.0 MiB`) | **3.4 ms** (`7.1 KiB`) | **61.0 ms** (`4.3 MiB`) | **217.2×** | **12.2×** |
| Threads #04–#10 | 1–7 | 5.8–32.7 ms | **3.1–4.0 ms** | **5.7–33.0 ms** | **1.8× – 9.1×** | **0.9× – 1.9×** |

---

## Security & Systems Hardening (`v2.1`)

- **Zero Shell Spawning (`src/platform.rs`):** Locates native `codex.exe` directly via `CODEX_BIN`, npm vendor paths (`x64`/`arm64`), or absolute `PATH` entries (never `cmd.exe /C`, never resolving from untrusted CWD). Opens local images and HTTP(S) links strictly via Win32 `ShellExecuteW` after canonicalization and validation.
- **Unified Path & Media Policy (`src/platform.rs`):** Rejects UNC (`\\host\share`, `//host/share`), Win32 device namespaces (`\\?\`, `\\.\`), remote `file://` URIs, reserved device names, and non-raster files (`.svg`, executables) **before** touching disk (preventing NTLM hash leaks via SMB). Enforces a 25 MiB file ceiling and 64 MiB decoder allocation cap, with atomic temp-file writes (`create_new` + rename) inside `%LOCALAPPDATA%\codex-rust`.
- **Process Lifecycle & Non-Blocking IPC (`src/protocol.rs`):** Attaches `codex.exe` to a Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) plus `kill() + wait()` on `Drop`, dedicated writer thread, bounded JSON-RPC line reader, `catch_unwind` + crash log panic hook, and stderr ring-buffer diagnostics.
- **Strict Thread Binding & Faithful Approvals (`src/protocol.rs`, `src/ui_native.rs`):** Propagates `threadId`, `request_gen`, and `PageStage` across events and pagination; binds `pending_prompt` to its exact `thread/start` request ID; displays thread, `cwd`, and diff preview on native approval cards; returns the exact requested permission profile (never a wildcard); enforces `sandboxPolicy` on every `turn/start` with 2-step confirmation for high-risk modes.
- **Cached `Arc<Galley>` Markdown & Low-Allocation Rendering (`src/ui_native.rs`, `src/markdown.rs`):** Per-item `ParsedMarkdown` cached by monotonic item version (`O(1)` hit check, width-keyed `Arc<egui::Galley>` handles with zero text copying or glyph reshaping on steady-state frames), O(n) inline parser with clickable HTTP(S) links, cached sidebar groups & diff stats, async background image decoding + true 24-texture LRU cache, and truncated command-output previews with expand toggle.
- **Hardened Optional WebView2 Comparison (`--features webview`):** Strict CSP, `navigation_handler` locked to `http://codexapp.localhost/`, `new_window_req_handler` denying popups and routing HTTP(S) externally, and an explicit backend allowlist for `/img?path=` (raster-only).

---

## Build, Test & Reproduce Benchmarks

### Prerequisites
- Windows 10/11 (x64 or arm64)
- Rust stable toolchain (`rustup`, MSRV 1.82) + MSVC Build Tools
- Official OpenAI Codex CLI installed and authenticated (`codex login`)

### Build & Run
```bat
:: Run all 21 unit and regression tests (~0.02s)
test.bat

:: Build 100% Pure Rust GPU flagship binary (codex-rust.exe)
build.bat

:: Optional: build WebView2 comparison binary
cargo build --release --features webview --bin codex-rust-webview
```

### Reproduce the Protocol Benchmark on Your Own History
```powershell
Start-Process -FilePath .\codex-rust.exe -ArgumentList '--bench','my-benchmark.md' -Wait -PassThru
```
*Thread titles are anonymized by default (`Thread #01`..`#10`). Pass `--show-titles` if you want local titles included.*

---

## Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `Ctrl+N` | New chat |
| `Ctrl+B` | Toggle sidebar |
| `Ctrl+K` | Search across all chats (debounced server-side) |
| `Ctrl+D` | Toggle Diff side drawer |
| `Ctrl+V` / `Ctrl+Shift+V` | Paste clipboard screenshot into composer |
| `Esc` | Close modal, popover, or Lightbox |

---

## License

MIT — see [LICENSE](LICENSE).
