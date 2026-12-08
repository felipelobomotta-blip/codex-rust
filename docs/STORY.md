# How I Built `codex-rust` — A Curious Vibe Coder's Thought Process

> *"Wait… did I actually build something cool?"*

I'm not a career systems engineer trying to lecture anyone on Rust internals. I'm a curious vibe coder who kept using the official OpenAI Codex Desktop app on Windows, felt it was way too heavy for a coding chat interface, and decided to dig in using **Neon**, **GPT Astra**, and **Fable 5.2** to see how far I could take a native Rust rebuild.

Here is the honest, step-by-step story of how it happened — dead ends, failed reviews, and all.

---

## 1. The Itch

Every time I opened the official Codex Desktop app on Windows, my machine felt heavier than it should for a coding chat UI. Out of curiosity, I opened Task Manager and saw **11 Electron / Chromium processes** holding **~1,428 MiB of private UI memory**.

That made me ask a simple question: *what is actually running under the hood?*

---

## 2. Peeking Under the Hood (Before Writing Code)

Instead of guessing, I inspected the installed Windows package (`OpenAI.Codex 26.1123.13983.0` — full dossier in [`ARCHITECTURE-REA.md`](ARCHITECTURE-REA.md)) and found an ironic twist:

- OpenAI **already wrote the core Codex engine (`codex.exe`) in native Rust**.
- The weight wasn't the AI engine — it was the desktop shell wrapped around it:
  - A **357.4 MiB `webview.asar`** bundle
  - **7 background JS workers**
  - Peripheral packages I never touch (including 299 files of macro-pad drivers)
  - Two legacy protocol patterns that hurt heavy users with thousands of sessions: scanning rollout `.jsonl` files on disk, and calling `thread/read` with `includeTurns: true`, which dumps up to **342.4 MiB of JSON in a single blocking call** just to reopen one big thread.

That gave me a clean, honest goal: **don't touch OpenAI's auth, models, or cloud services at all** — just talk directly to the official local `codex.exe app-server` over stdio JSON-RPC v2 and replace the heavy frontend.

---

## 3. Iteration 1 → Iteration 2 (It Wasn't a One-Shot Prompt)

Working iteratively with **Neon** and **GPT Astra**, I tackled it in two clear stages:

### Stage 1: `codex-rust-webview` (Rust + Native Windows WebView2)
First, I swapped out Electron for a thin Rust host driving Windows' built-in Edge WebView2 (`wry` + `tao`).
- **Result:** Processes dropped from `11 → 7`, and private UI RAM dropped from `~1,428 MiB → ~235 MiB` (**-83.5%**).
- **Thought:** *"That's already way better… wait, what if there's no browser engine at all?"*

### Stage 2: `codex-rust` v2.1 Flagship (100% Pure Rust GPU)
Next, I rebuilt the UI from scratch in pure Rust (`eframe` / `egui`) on the GPU — zero Electron, zero Chromium, zero WebView2, zero Node.js — and implemented **two-stage v2 thread hydration**:
1. **Stage 1 (`summary`):** Load thread metadata first (`3.9 ms`, `10.2 KiB` — **477× faster first paint**).
2. **Stage 2 (`full`, 4 turns):** Hydrate the latest 4 turns in the background (`55.5 ms`, `6.4 MiB` — **33.6× faster**), with on-demand `"Load older turns"`.

- **Result:** `1` native GPU process, `~54 MiB` private UI RAM (**26× less**), and a single **`6.7 MiB`** Windows binary.

---

## 4. Avoiding "AI Slop": 3 Rounds of Adversarial Review with Fable 5.2

Vibe coding without real engineering discipline breaks fast in production. Once the app worked and felt snappy, I put **Fable 5.2** in "ruthless staff security & Rust systems reviewer" mode and asked it to tear the repo apart.

- **Round 1 Verdict:** *Not approvable.* It caught real problems I wouldn't have spotted casually:
  - Shell-based link/path launching (`cmd.exe` risks) and potential Windows UNC/NTLM credential leaks
  - Child `codex.exe` processes that could become orphaned if the UI crashed
  - Markdown re-laying out on every frame instead of caching `Arc<egui::Galley>`
  - Cache eviction, reconnect thread-resumption, and thread error-isolation edge cases
- **Rounds 2 & 3:** I fixed every finding one by one:
  - Direct Win32 `ShellExecuteW` (zero shell) with strict URI scheme allowlist + UNC/NTLM blocking
  - Win32 `Job Object` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) so `codex.exe` always exits with the UI
  - Width-keyed `Arc<egui::Galley>` `O(n)` Markdown cache (bounded, zero global thrash)
  - **21 unit & regression tests**, `cargo clippy --all-targets -- -D warnings`, and green GitHub Actions CI across Windows and Linux (`cfg(not(windows))`).
- **Final Verdict:** Approved cleanly.

---

## 5. Don't Trust My Screenshots — Run `--bench` Yourself

Instead of asking anyone to trust cherry-picked numbers, I baked a live benchmark command straight into the binary:

```powershell
.\codex-rust.exe --bench
```

It runs read-only against your own `~/.codex` threads and prints the exact payload and latency comparison between legacy `includeTurns: true` and two-stage v2 pagination on your own machine (on my 10 real threads: `481.2 MiB → 28.4 MiB`, **94.08% payload reduction**).

---

## 6. Even the Launch Videos & Soundtrack Were Vibe-Coded

To show the whole end-to-end vibe-coding workflow, I didn't touch a traditional video editor either — even the launch films (`16:9` and `9:16`) and the README preview GIF were built in code:

- **Motion & Layout:** Built as modular HTML + CSS + GSAP timelines using **HyperFrames**, with automated lint, contrast (`69/69` passing), and TikTok/Reels/Shorts safe-zone checks (`0 errors, 0 warnings`).
- **Soundtrack & SFX:** Generated the minimalist dark electronic soundtrack locally on my **RTX 4050** via **MusicGen** (`facebook/musicgen-small`), normalized to `-16 LUFS` with **FFmpeg**, and timed curated SFX cues directly to the GSAP beats.
- **Delivery:** Rendered to `1080p` H.264/AAC MP4s and converted the `16:9` cut into a 2-pass palette-optimized `3.34 MiB` GIF for the GitHub README via **FFmpeg**.

---

## Honest Scope

This doesn't try to clone every extra feature in the official Electron app (embedded browser preview, interactive PTY tabs, realtime voice, or macro-pad drivers). It's built for the **core daily coding loop** — fast, native, light, and MIT open source.

If you're a Rust dev (or another curious builder), PRs, benchmarks from your machine, and honest feedback are super welcome!
