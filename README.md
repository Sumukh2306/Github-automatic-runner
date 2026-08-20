# GitHub Repo Runner

A cross-platform desktop app (macOS / Linux / Windows) that takes a GitHub repo
URL from someone who has no idea how to run code, and gets it running for them
automatically — inside an isolated Docker container, never touching their real
machine. If a repo can't be safely auto-run (needs a paid API key, an unknown
stack, etc.), it explains why in plain English instead of guessing.

No free tier: sign in with GitHub, get a 1-day trial, then subscribe.

## Architecture

```
apps/                 Tauri v2 desktop app (Rust backend + React/TS frontend)
  src-tauri/src/       Rust: analysis pipeline + Docker sandbox + licensing client
  src/                 React: repo URL form, traffic-light guide, run panel, paywall

server/                Standalone Node/Express backend: GitHub OAuth + Stripe billing
```

### Analysis & execution pipeline (`src-tauri/src/`)

```
github_fetch.rs    -> fetches repo tree + key files (package.json, requirements.txt, .env.example, etc.)
stack_detect.rs    -> deterministic: language (Node/Python), package manager, framework, no LLM
classify.rs        -> Green / Yellow / DockerGate / Red safety classification
guide_gen.rs       -> plain-English explanation for non-technical users (template-based)
sandbox_dockerfile.rs -> synthesizes a Dockerfile from the detected stack, if the repo has none
container_runner.rs   -> docker build / docker run (or docker compose) + port mapping + cleanup
docker_bridge.rs      -> is Docker installed & running?
docker_installer.rs   -> best-effort automated Docker install, gated behind an in-app consent popup
env_writer.rs         -> writes placeholder .env values for Yellow-class repos
licensing.rs          -> talks to server/, stores the local session
```

Supported stacks today: Node (npm/yarn/pnpm — Vite, Next.js, Create React App,
generic Node), Python (pip/poetry/pipenv — Flask, Django, FastAPI, generic
Python), and plain static sites (HTML/CSS/JS with no package manager or build
step, served via `python -m http.server`). Any repo that ships its own
`Dockerfile`/`docker-compose.yml` auto-runs regardless of language. Anything
else is classified `Red` and shown a guide instead of guessed at.

**Monorepos**: if the repo root has no `package.json`/`requirements.txt` but
one exists in a subdirectory (e.g. `frontend/package.json` alongside a
`backend/` this app doesn't auto-detect), `github_fetch.rs` falls back to
scanning nested manifests and ranks them — a subdirectory whose manifest
looks like a UI framework (react-scripts/vite/next) or is named
`client`/`frontend`/`web`/`ui` wins over a bare backend even if the backend
sits shallower in the tree, since a non-technical user wants to see a running
page more than an API. Only that one subproject is analyzed and run — the
classification reasons name both the part that's running and the other
part(s) found but not chosen, so the user knows the rest of the repo may need
manual setup.

**Container port reachability**: after starting a container, `container_runner.rs`
does a real TCP connect to the mapped host port (not just checking the
container process is `Running`) before declaring the run ready. This catches
the case where the app inside the container is listening on a different port
than guessed, or a dev server (Vite specifically) only binds to a local
address inside the container — both previously looked like a successful run
right up until the browser showed a bare connection-reset error. Vite's
synthesized run command now always passes `--host 0.0.0.0` for this reason;
CRA and Next already bind every interface by default.

### Docker auto-install

If Docker isn't installed/running when the user hits "Run it", the app shows a
consent popup and, on acceptance, downloads and runs Docker's own installer for
the current OS (`docker_installer.rs`). This is **best-effort automation, not
a silent install** — no OS lets a background app skip its own security
prompts: Windows still shows a UAC prompt, Linux still needs a sudo/pkexec
password, and macOS additionally can't be scripted past Docker's own
first-run wizard. If auto-install fails, times out, or the user declines, the
app falls back to the existing plain-English "install Docker yourself" guide.

`process_runner.rs` and `node_runtime.rs` are the original direct-host-execution
path (clone + `npm install` + spawn locally). They're kept, tested, and unused —
containerized execution replaced them as the primary path, but nothing was
deleted in case a non-Docker fallback is wanted later.

### Licensing (`server/`)

Express + SQLite + Stripe. Desktop apps can't rely on an OAuth redirect landing
back in the app, so sign-in uses a pairing-code flow (open the browser to sign
in with GitHub, paste the short code it shows back into the app). See
`server/README.md` for the full endpoint list and required manual setup
(GitHub OAuth App + Stripe product/webhook — these can't be automated, you have
to create them yourself).

## Running it locally

You need three things running together:

```bash
# 1. The licensing backend
cd server
npm install
cp .env.example .env   # fill in GitHub OAuth + Stripe credentials, see server/README.md
npm run dev

# 2. Docker Desktop
# Make sure it's installed and running — every repo run happens inside a container.

# 3. The desktop app
npm install
npm run tauri dev
```

## Current known limitations

- The entitlement check isn't cryptographically verified client-side — real
  hardening would mean signed entitlement assertions, not implemented yet.
- Session storage is a plaintext file (`session.json` in the app data dir),
  not the OS keychain.
- Port detection for a repo that brings its own `Dockerfile` is best-effort
  (reads the `EXPOSE` line, falls back to a framework-aware guess).
- Only Node and Python stacks are supported (see above). Other stacks (Go,
  Java, Rust, Ruby, …) without their own Dockerfile are correctly classified
  `Red` and shown a manual guide rather than auto-run — this is intentional,
  not a gap to close silently.
- Docker auto-install is best-effort per-OS automation, not a fully silent
  install (see "Docker auto-install" above) — it cannot be fully verified in
  every environment (e.g. a machine that already has Docker, or one that
  can't run macOS/Windows installers); test the real install flow on a clean
  VM per OS before relying on it in production.
- Synthesized Dockerfiles for pnpm/yarn projects pin Corepack to a specific
  older major (`pnpm@9`, `yarn@1.22.22`) rather than letting it fetch
  "latest" — the unpinned default currently resolves to a pnpm release that
  requires `node:sqlite` (Node 22.5+), newer than the `node:*-slim` base
  images this app builds on. A repo that pins its own version via
  package.json's `"packageManager"` field still overrides this default; this
  pin only affects repos with no such pin of their own. Revisit the pinned
  versions periodically as the Node base image version bumps.
