# CLAUDE.md

Guidance for working in this repo. See README.md for the product/architecture overview.

## Build & test commands

```bash
# Rust backend
cd src-tauri && cargo build && cargo test --lib

# Frontend typecheck
npx tsc --noEmit

# Licensing server typecheck
cd server && npx tsc --noEmit

# Run the actual app (needs server/ running separately and Docker Desktop up)
npm run tauri dev
```

Run all three checks (`cargo test --lib`, root `tsc --noEmit`, `server` `tsc --noEmit`)
before considering any change to `src-tauri/`, `src/`, or `server/` complete.

## Conventions already established in this codebase

- **Deterministic pipeline, no LLM.** `stack_detect.rs`, `classify.rs`, and
  `guide_gen.rs` are pure/template-based on purpose — do not introduce an LLM
  call into this path. It needs to work with zero external dependencies and be
  fully unit-testable.
- **Comments explain WHY, not WHAT.** Every existing module follows this; match
  it. No multi-line doc blocks describing obvious behavior.
- **Errors flow through `AppError`/`AppResult`** (in `types.rs`, via
  `thiserror`), mapped to `String` at the Tauri command boundary
  (`.map_err(|e| e.to_string())`). Don't introduce a second error type for
  Rust-side code — extend `AppError` if a new variant is genuinely needed, or
  keep a subsystem's errors as `Result<T, String>` if it's meant to be
  self-contained (see `licensing.rs`, which deliberately doesn't touch
  `types.rs`).
- **IPC naming**: Tauri auto-converts Rust `snake_case` command parameter names
  to `camelCase` on the JS side. A Rust command taking `pairing_code: String`
  is invoked from the frontend as `invoke('exchange_pairing_code', {
  pairingCode: ... })`. Mismatches here fail silently at runtime, not at
  compile time — check both sides when adding a command.
- **Never trust frontend-supplied paths/commands.** `run_project` re-derives
  `project_dir` server-side from a validated owner/repo rather than trusting
  whatever the frontend sends, and validates `clone_url` before it reaches
  `git`/`docker`. Any new command taking a path or shell-adjacent string from
  the frontend needs the same treatment.
- **Cross-platform matters everywhere.** This app targets macOS/Linux/Windows
  from one codebase. Known platform-sensitive spots: `node_runtime.rs` (Windows
  binaries have no `bin/` subdir), `process_runner.rs`'s `build_command` (Windows
  npm/yarn/pnpm are `.cmd` shims needing `cmd /C`), `stop_process` (unix
  `kill`/`pkill` vs Windows `taskkill`), `docker_bridge.rs`'s test module (only
  compiles under `#[cfg(all(test, unix))]` currently — extend carefully if you
  add Windows-specific probing), `docker_installer.rs` (three entirely
  different install mechanisms per OS — Windows silent-installer flags via
  PowerShell elevation, macOS dmg mount/copy/launch via `hdiutil`/`osascript`,
  Linux via the get.docker.com script through `pkexec`/root — none of it can
  be exercised by automated tests beyond the pure `detect_install_target`
  mapping, so treat any change here as needing real manual testing on a clean
  VM per OS).
- **Module ownership during parallel work**: when splitting work across
  multiple agents/sessions, `lib.rs`, `types.rs`, and `Cargo.toml` are the
  contention points (everything gets wired in there). Prefer giving each
  parallel task its own new file(s) and doing the `lib.rs`/`types.rs` wiring as
  a separate, later, single-owner integration step.

## What NOT to do

- Don't delete `process_runner.rs`/`node_runtime.rs` (the pre-container
  direct-host-execution path) — kept intentionally as tested reference/fallback
  code, marked `#![allow(dead_code)]`.
- Don't weaken the `classify.rs` paid-service-keyword gate (`STRIPE`, `OPENAI`,
  `ANTHROPIC`, `AWS_SECRET`, `AWS_ACCESS`, `TWILIO`, `SENDGRID`) — it's the
  safety boundary against auto-running something that spends someone's money.
- Don't add a free tier / bypass path to the entitlement gate
  (`require_active_entitlement` in `lib.rs`, `licensing.rs`) without being asked
  — this is the whole monetization mechanism, not incidental code.
- Don't add features beyond what's asked, especially in the licensing/billing
  path — that code is deliberately minimal (no refresh tokens, no OS keychain,
  no multi-seat billing) until there's a real reason to grow it.
