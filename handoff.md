# Handoff

Status as of this session. Update this file (don't just append) as the
project moves forward — treat it as current state, not a changelog.

## What this project is

A Tauri v2 desktop app: paste a GitHub URL, it fetches the repo, deterministically
detects the stack, classifies runnability (Green/Yellow/DockerGate/Red), and
either auto-runs it inside a Docker container or shows a plain-English guide
when it can't safely auto-run. See `README.md` for the full architecture and
`CLAUDE.md` for repo conventions — both were updated this session and are the
source of truth; don't duplicate their content here.

## Done this session

1. **Python support** — the pipeline was Node-only; extended it to also
   detect/classify/run Flask, Django, FastAPI, and generic Python projects
   (pip/poetry/pipenv). Touched: `types.rs` (+`Language` enum, new
   `Framework`/`PackageManager` variants, new `RepoMetadata` fields),
   `github_fetch.rs`, `stack_detect.rs`, `classify.rs`, `sandbox_dockerfile.rs`,
   `guide_gen.rs`, one line in `lib.rs`, mirrored in `src/types.ts`.
2. **Docker auto-install** — added a consent-gated, best-effort automated
   Docker install per OS, triggered from `RunPanel`'s "Run it" action when
   Docker isn't already installed/running. New `docker_installer.rs`, two new
   Tauri commands (`check_docker_status`, `install_docker`), new
   `DockerInstallDialog.tsx`, wired into `App.tsx`'s `handleRun`.
   **Not fully verified** — see "What's not done" below.

Both changes are merged into the working tree (not yet a git commit/PR — this
repo currently has no commit history at all, everything is untracked; ask the
user before committing/pushing anything).

## Verification status

- `cd src-tauri && cargo test --lib` — 148 tests, all passing.
- Root `npx tsc --noEmit` — clean.
- `cd server && npx tsc --noEmit` — clean.
- `cargo build` — clean (one pre-existing unrelated warning: unused
  `licensing::clear_session`).

## What's not done / needs a human

- **End-to-end run has never been exercised in this session** — no one has
  run `npm run tauri dev` against a real Flask/Django/FastAPI repo, or a real
  Node repo, to confirm the analyze → run → open-in-browser flow actually
  works post-changes. This was the explicitly agreed "next step" after the
  Python-support work and still hasn't happened.
- **Docker auto-install cannot be verified in this environment** — this
  machine already has Docker installed, and macOS/Windows installers can't be
  safely dry-run here. The `detect_install_target` URL/OS-mapping logic is
  unit-tested; the actual download → silent-install → elevation-prompt →
  daemon-ready flow is not. Needs manual testing on a clean Windows VM, a
  clean Linux VM, and a Mac without Docker before shipping.
- **Docker Desktop download URLs are pinned as constants** in
  `docker_installer.rs` (`desktop.docker.com/{win,mac}/main/...`,
  `get.docker.com`) — these are Docker's documented stable "latest" URLs as
  of this session; if Docker changes their CDN layout, this breaks silently
  (no test would catch it — it's a live download).
- **Known limitations already called out in README.md**: entitlement isn't
  cryptographically verified, session storage is a plaintext file, only
  Node/Python stacks are supported (others get a guide, by design), Docker
  auto-install is best-effort not silent (every OS still shows its own
  security prompt at least once — this is an OS/vendor boundary, not a bug to
  fix later).

## Notes for whoever picks this up

- The user communicates via voice-to-text and typos are common ("darker" =
  "Docker", "occur" = "Docker", "MB files" = "md files") — if an instruction
  seems nonsensical, it's very likely a mis-transcription of something
  Docker/README/build-related; ask before guessing on anything consequential.
- The user asked to "clear the session" after this handoff/doc update — that
  hasn't been done yet pending their confirmation after reviewing this work.
