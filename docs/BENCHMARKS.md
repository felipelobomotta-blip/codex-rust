# Reproducible Protocol Benchmark (`codex-rust --bench`)

Methodology: **1 warm-up pass + median of 3 timed RPC calls** per method on the exact same live `codex.exe app-server` instance (strict JSON-RPC error checking + 30 s per-call timeout). Titles are anonymized by default (pass `--show-titles` locally to include titles).

> **Full transparency on 2-stage hydration:** Opening a thread fires Stage 1 (`summary`, 8 turns) for immediate first paint **and** Stage 2 (`full`, 4 latest turns) in the background to hydrate inline images and diffs. Both Stage 1 (time-to-first-paint) and Stage 2 (background full hydration) are reported below.

- **Server:** `codex-rust-bench/0.170.0 (Windows 10.0.26300; x86_64) dumb (codex-rust-bench; 2.1.0)`
- **Direct native `codex.exe` handshake:** `1005.7 ms`
- **`thread/list` (`useStateDbOnly: true`, 30 threads, median of 3):** `20.9 ms` (`100.0 KiB`)
- **Cumulative payload (10 threads):** Legacy `492716.7 KiB` (481.2 MiB) → Stage 1 `summary` (8 turns) `71.7 KiB` (**99.99% first-paint reduction**) + Stage 2 `full` (4 turns) `29120.3 KiB` (28.4 MiB; **94.08% combined reduction**)
- **Cumulative median latency (10 threads):** Legacy `3817.2 ms` → Stage 1 `summary` `35.9 ms` (**106.4× faster first paint**) | Stage 2 `full` (4 turns) `332.9 ms` (**11.5× faster full hydration**)

| Sample | Turns | Legacy `includeTurns: true` | Stage 1 `summary` (8) | Stage 2 `full` (4) | First-Paint Speedup | Stage 2 Speedup |
|---|---:|---:|---:|---:|---:|---:|
| Thread #01 | 63+ | 1861.7 ms (350580.8 KiB) | 3.9 ms (10.2 KiB) | 55.5 ms (6573.7 KiB) | **477.2×** | 33.6× |
| Thread #02 | 47+ | 1077.2 ms (84711.7 KiB) | 4.3 ms (9.5 KiB) | 107.1 ms (11753.4 KiB) | **249.7×** | 10.1× |
| Thread #03 | 101+ | 744.9 ms (50143.5 KiB) | 3.4 ms (7.1 KiB) | 61.0 ms (4445.0 KiB) | **217.2×** | 12.2× |
| Thread #04 | 2 | 28.9 ms (3310.7 KiB) | 3.2 ms (1.6 KiB) | 33.0 ms (3309.9 KiB) | **9.1×** | 0.9× |
| Thread #05 | 1 | 21.5 ms (2425.2 KiB) | 3.5 ms (1.1 KiB) | 19.9 ms (2424.3 KiB) | **6.2×** | 1.1× |
| Thread #06 | 6 | 32.7 ms (915.0 KiB) | 4.0 ms (14.8 KiB) | 17.3 ms (130.4 KiB) | **8.2×** | 1.9× |
| Thread #07 | 7 | 23.4 ms (237.3 KiB) | 4.0 ms (16.3 KiB) | 13.4 ms (94.5 KiB) | **5.9×** | 1.7× |
| Thread #08 | 3 | 11.9 ms (213.5 KiB) | 3.1 ms (6.4 KiB) | 12.0 ms (212.2 KiB) | **3.9×** | 1.0× |
| Thread #09 | 2 | 9.2 ms (176.5 KiB) | 3.3 ms (3.4 KiB) | 8.0 ms (175.5 KiB) | **2.8×** | 1.1× |
| Thread #10 | 1 | 5.8 ms (2.5 KiB) | 3.3 ms (1.3 KiB) | 5.7 ms (1.4 KiB) | **1.8×** | 1.0× |
