# Mac parity status

Reference: the Windows app at 4fd2dd2.
Status is what has been run on this Mac, not what is written. "Not started" means no code yet.

| Area | Windows source | Mac behaviour now | Evidence | Status |
|---|---|---|---|---|
| Core builds and tests on macOS | `rust/crates/juno-core` | 68 core tests pass (8 Windows-path tests made portable) | `cargo test -p juno-core --lib` | Done |
| Secrets | Credential Manager (`keys.rs`) | Keychain, service `Juno`, account = name; values via stdin, never argv | code + `keys put … -` | Done (not yet exercised with a real Keychain prompt) |
| Engine download | `models.rs` Windows zip | macOS arm64/x64 llama.cpp tarball, size + SHA-256 checked, members validated | downloaded and ran b12318 with Metal | Done |
| Engine ends with the app | Windows job object | `juno-rs guard` watches the owner's pid and start time | `tests/serve_test.py`: kill -9 leaves no `llama-server` | Done |
| Memory budget | `runtime.rs` | sysctl `hw.memsize`; `JUNO_TEST_MEMORY_MIB` simulates 8 GB | `mac::tests` | Done (8 GB run not yet done) |
| Battery | `indexer::on_battery` | `pmset -g batt`; `JUNO_TEST_POWER` override | code | Done in core, not wired in the app UI |
| Busy / full-screen / call pause | `win_native::user_busy_reason` | CoreGraphics full-screen window check, CoreAudio mic-in-use | unit test runs the real checks; forced value tested | Done in core |
| Background priority | `set_thread_background` | QoS background + throttled disk I/O on the indexing thread only | `mac::tests::background_is_for_one_thread_only` | Done |
| Per-tool AI permission (E1) | `mcp.rs` | osascript dialog, default "Don't Allow", 120 s timeout; per-tool daemon over a Unix socket | — | Partial (dialog only; no daemon, no `each_tool_keeps_its_own_permission`) |
| Long-lived engine process | app in-process `Runtime` | `juno-rs serve`: JSON lines; keyword results first, then meaning; cancel; ask streaming; indexing progress; watcher; battery/busy retry | `tests/serve_test.py` | Done in core, **Swift app not yet switched to it** |
| OCR models | bundled in Windows zip | `packaging/fetch-ocr.sh` (pinned SHA-256); lookup in `Resources/ocr` | hashes verified, 3 scanned files read | Done; bundling in `build-app.sh` not done |
| Test data | — | `tests/make_testfiles.py` | 14 of 16 questions found at rank 1 | Done |
| Bundle layout, version, updater hardening (A1, A2) | — | — | — | Not started |
| AI-tool CLI discovery (A4) | `connect.rs` | Mac `appdata` paths done; Finder-launched PATH discovery not done | — | Partial |
| Chats, streaming, Stop (D) | `chats.rs`, UI | — | — | Not started |
| Quick panel, results grouping, previews (D) | `main.rs` | — | — | Not started |
| Folder rules, settings, watcher UI (D) | `settings_ui.rs` | — | — | Not started |
| Moves/renames, file history, Finder scope, find-similar, clipboard memory, bookmarks, `.emlx` (E2–E11) | `usn.rs`, `clip_memory.rs`, `mail.rs` | — | — | Not started |
| Parity kit for the Windows PC, 10k-file load test, DMG install test, new screenshots | — | — | — | Not started |

## Update: SwiftUI app on the shared engine

- The app talks to one long-lived `juno-rs serve` process: keyword-then-meaning search, streamed chat answers with Stop / New Chat, indexing progress, cloud-consent retry.
- Updater accepts only the exact `Juno-<version>-macos-arm64.dmg` asset over https, checks SHA-256, bundle id, version and code signature before swapping.
- Bundle ships the engine, llama.cpp runtime, OCR and search models; signed inside-out and verified with `codesign --verify --strict`.
- Tests: `tests/serve_test.py` passes; app self-test 37/37; `cargo test -p juno-core --lib mac` passes.

Still open: per-tool permission daemon, CLI discovery from Finder launch, quick panel, results grouping, folder rules, settings pages, file moves/history, clipboard memory, bookmarks, `.emlx`, battery UI, 8 GB and 10,000-file runs, notarization.
