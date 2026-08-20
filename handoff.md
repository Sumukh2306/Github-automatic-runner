# Handoff

Status as of this session. Update this file (don't just append) as the
project moves forward — treat it as current state, not a changelog.

## What this project is

A Tauri v2 desktop app: paste a GitHub URL, it fetches the repo, deterministically
detects the stack, classifies runnability (Green/Yellow/DockerGate/Red), and
either auto-runs it inside a Docker container or shows a plain-English guide
when it can't safely auto-run. See `README.md` for the full architecture and
`CLAUDE.md` for repo conventions — both are the source of truth; don't
duplicate their content here.

## Done this session

This session had two parts: first getting the app running end-to-end
manually and fixing what broke (below), then fixing two classification gaps
found by testing a real repo against it.

### Part 2 — classification gaps (most recent)

After the manual-run pass below, the user manually tested
`kingandrew007/doctor-management-system` and got a "Red — needs manual setup"
verdict for what looked like a simple frontend. Investigation (fetching the
real repo tree via the GitHub API) showed it's a plain static HTML/CSS/JS site
with zero manifest files anywhere — not a monorepo, just static content — and
that surfaced two real, related gaps in the classification pipeline:

1. **No static-site detection** — `classify.rs` treated
   `package_manager == Unknown` as always Red ("nothing we know how to run"),
   even when the repo has plain HTML files that need no package manager at
   all. Added `Language::StaticSite` / `Framework::StaticHtml`:
   `stack_detect.rs`'s `detect_language` now falls back to StaticSite when no
   Node/Python manifest signal is found but a `.html` file exists anywhere;
   `detect_static_root` picks the shallowest directory containing an
   `index.html` (falling back to the shallowest directory with any `.html`
   file). `sandbox_dockerfile.rs` serves it via `python:3.11-slim` running
   `python -m http.server`. `classify.rs`'s Unknown-package-manager Red check
   now excludes `Language::StaticSite`.
2. **`github_fetch.rs` only ever looked for manifests at the repo root** —
   even a true monorepo (`frontend/package.json` + `backend/`) would have
   been invisible to detection and gone straight to Red. Added a fallback
   (`pick_nested_manifest`): when no root-level `package.json`/
   `requirements.txt` is found, scan the whole tree for the shallowest nested
   one, fetch it into the same `RepoMetadata` fields the root-level search
   uses, and record its directory in the new `RepoMetadata`/`DetectedStack`
   field `subproject_root`. `sandbox_dockerfile.rs` adds a `WORKDIR
   /app/<subproject_root>` step before install/run when set (the whole repo
   is still `COPY`'d in, so the subproject can see sibling directories).
   `classify.rs` appends an explicit reason when `subproject_root` is set —
   "only `<dir>/` could be auto-detected... any other part... may need
   manual setup" — so a partially-detected monorepo still runs the part it
   found instead of going all-or-nothing Red, and the user isn't surprised
   that only one part started.

New tests: `stack_detect.rs`'s static-site/subproject group (6 tests),
`classify.rs`'s `static_site_with_no_package_manager_is_green_not_red` /
`subproject_root_adds_partial_detection_note_without_changing_class`,
`sandbox_dockerfile.rs`'s `static_site_produces_http_server_dockerfile` /
`subproject_root_adds_workdir_before_install` /
`no_subproject_root_has_single_workdir`, `github_fetch.rs`'s
`pick_nested_manifest` group (5 tests). 166 Rust tests passing total (up from
151), `cargo build` clean, root `tsc --noEmit` clean.

Not yet done (at the time): this was verified via unit tests and against the
real `kingandrew007/doctor-management-system` tree fetched via the GitHub
API, but NOT yet re-run through the actual app UI end-to-end. The frontend
(`RunPanel.tsx` etc.) needed no changes — `Classification.reasons` already
renders as a bullet list regardless of class, so the subproject/static notes
show up for free.

### Part 3 — the user re-tested and found two more real bugs

The user then ran a real monorepo through the app:
`kingandrew007/real-estate-management` (`server_side/` — bare Express,
`app.listen(8000)` — plus `client_side/property_listing_management/` — a
Create React App frontend). It built, the container reported ready, "Open
App" opened `localhost:55002` in the browser — and the browser showed
`ERR_CONNECTION_RESET`. Reproduced locally by cloning the repo and building
the exact Dockerfile this app would synthesize; confirmed two distinct real
bugs, both now fixed:

4. **The monorepo picker chose the wrong subproject** — `pick_nested_manifest`
   (part 2, above) ranked purely by path depth, so `server_side/package.json`
   (1 level deep) won over `client_side/property_listing_management/package.json`
   (2 levels deep) — the backend, not the frontend the user actually wanted to
   see running. Fixed by reworking the ranking in `github_fetch.rs`: a
   candidate manifest whose raw text contains a frontend-framework marker
   (`react-scripts`, `"vite"`, `"next"`) now scores highest regardless of
   depth; failing that, a directory named `client`/`frontend`/`web`/`ui`/
   `client_side`/etc. scores next; depth/alphabetical order is only the final
   tiebreak. This means every nested candidate's contents now get fetched (not
   just the winner) — there are rarely more than a handful in practice.
   `RepoMetadata` gained `subproject_alternatives: Vec<String>` (the
   directories of candidates found but not chosen) so `classify.rs`'s note
   could be corrected from "only `<dir>/` could be auto-detected" (wrong here
   — both parts *were* detected, one was just picked) to "running `<dir>/`;
   this repo also has `<other-dir>/`, which won't be auto-run."
5. **Generic Node port guessing vs. a real, different hardcoded port** — even
   after fix #4, this exact repo's Express backend hardcodes
   `app.listen(8000)` in source, which no manifest field reveals;
   `guessed_container_port(Framework::Node)` defaults to `3000`, so the
   Dockerfile's `EXPOSE`/host-port-mapping pointed at 3000 while nothing was
   listening there — Docker's proxy resets connections to unbound ports,
   which is exactly the `ERR_CONNECTION_RESET` the user saw. This class of bug
   (container "ready" per Docker, but nothing reachable) also covers Vite's
   dev server, which binds `localhost` inside the container by default unlike
   CRA/Next. Two fixes, deliberately scoped to what's now provably true rather
   than guessing further:
   - `container_runner.rs`'s `wait_until_running` now does a real TCP connect
     to the mapped host port (`wait_until_port_reachable`, retried for 8s)
     before declaring the run ready. A container that's `Running` per Docker
     but never accepts a connection on the mapped port now surfaces as an
     actionable error ("nothing responded on port N... check the project's
     own docs for the port it uses") instead of a silent false-positive
     followed by a bare browser error.
   - `stack_detect.rs`'s Node `detect_run_command` now appends
     `--host 0.0.0.0` (via `-- --host 0.0.0.0` for npm, direct for
     yarn/pnpm) whenever `Framework::Vite` is detected, fixing the
     Vite-specific localhost-binding case outright.
   - **Not fixed**: the generic-Node hardcoded-port case itself (this exact
     repo). There's no deterministic way to know an Express app's real port
     without reading its entrypoint source (`.listen(\d+)`), which isn't
     currently fetched (`github_fetch.rs` only pulls known manifest
     filenames, never arbitrary `.js` source). The readiness probe converts
     this from a silent failure into a clear error, but doesn't make the
     project auto-runnable. Sniffing the entrypoint (via package.json's
     `main` field, falling back to `index.js`/`server.js`/`app.js`) for a
     `.listen(port)` call — the same spirit as the existing
     `detect_procfile_web_command` — is the natural next step if this comes
     up again; deliberately deferred rather than bundled into this pass.

New tests: `stack_detect.rs`'s Vite `--host` group (4 tests),
`container_runner.rs`'s `port_reachable_when_something_is_listening` /
`port_unreachable_when_nothing_is_listening`, `github_fetch.rs`'s ranking
group (rewritten — `prefers_react_scripts_over_shallower_backend`,
`prefers_vite_and_next_markers_too`, `falls_back_to_frontend_dir_name_...`,
tie-break tests). 173 Rust tests passing total (up from 166), `cargo build`
clean, root `tsc --noEmit` clean, `server` `tsc --noEmit` clean.

Verified by reproduction, not yet re-verified in the running app: cloned
`kingandrew007/real-estate-management` directly and built the exact
Dockerfile this app would have synthesized pre-fix, confirming
`ERR_CONNECTION_RESET` reproduces (`running on port number 8000......` in
container logs vs. `EXPOSE 3000`/port-mapped-to-3000, `curl` gets "Connection
reset by peer"). The picker-ranking and Vite-host fixes are unit-tested but
not yet re-run through the actual app UI against this repo; the readiness
probe specifically has not been exercised against a real broken container
through the app (only via the standalone repro above and its own unit
tests). Do that pass next.

### Part 1 — first real end-to-end run

This session did the first real end-to-end run of the app (`npm run tauri
dev` + `server` + Docker Desktop, all running together) and fixed three bugs
that surfaced from actually exercising the flow rather than just unit tests:

1. **Licensing API port mismatch** — the frontend (`src/lib/licenseApi.ts`)
   and Rust licensing client (`src-tauri/src/licensing.rs`,
   `DEFAULT_LICENSE_API_BASE`) were hardcoded to port `4000`, but
   `server/.env.example`/`server/README.md` both default to port `3000`.
   Sign-in silently pointed at nothing. Fixed both constants to `3000`.
2. **Synthesized Dockerfile broke on pnpm/yarn projects** —
   `sandbox_dockerfile.rs`'s generated Dockerfile ran `pnpm install`/`yarn
   install` directly, but `node:*-slim` base images only ship `npm`.
   Fixed by adding a Corepack-enable step, pinned to `pnpm@9` /
   `yarn@1.22.22` rather than "latest" (Corepack's unpinned default
   currently resolves to a pnpm release needing `node:sqlite`, which needs
   Node 22.5+, newer than the slim base images this app builds). New tests:
   `pnpm_project_enables_corepack_before_install`,
   `yarn_project_enables_corepack_before_install`,
   `npm_project_does_not_enable_corepack`.
3. **Failed synthesized builds could never self-heal** —
   `container_runner.rs`'s `build_and_run` only wrote a synthesized
   Dockerfile to the project's local folder if one didn't already exist
   there. Since `dockerfile_contents` is only ever `Some` when the repo has
   no Dockerfile of its own (see `lib.rs`'s `run_project`), this exists-check
   was never actually protecting a repo-provided Dockerfile — it only meant
   that once a synthesized build failed once, every retry (even after fixing
   bug #2 above) replayed the exact same broken file forever, with no way
   for an end user to recover (they can't find/delete a file buried in their
   OS app-data dir). Fixed by always overwriting when we're the ones who
   synthesized it.

Verified live against `kingandrew007/Flight_Animation_GSAP` (a pnpm-based
React project with no Dockerfile of its own) through the actual UI: sign-in
→ trial entitlement → analyze → Green classification → Run it → Docker
build. Confirm with whoever picks this up whether the final build+run
succeeded end-to-end after fix #3 landed — that specific final retry was
in flight when this doc was last updated.

## Verification status

- `cd src-tauri && cargo test --lib` — 151 tests, all passing.
- Root `npx tsc --noEmit` — clean.
- `cargo build` — clean (one pre-existing unrelated warning: unused
  `licensing::clear_session`).
- Git history: two commits exist (`Initial commit...`, `Tag knowledge-graph
  features...`) — this repo is no longer commit-less; the working tree
  currently has uncommitted changes from this session's fixes plus
  pre-existing uncommitted `.ackg/*` and `CLAUDE.md` updates from before this
  session. Ask the user before committing.

## What's not done / needs a human

- **Local dev setup now requires real credentials to sign in** —
  `server/.env` (gitignored, not committed) needs a real GitHub OAuth App's
  `GITHUB_CLIENT_ID`/`GITHUB_CLIENT_SECRET` registered at
  github.com/settings/developers with callback
  `http://localhost:3000/v1/auth/github/callback`. This was set up
  interactively with the user this session; whoever picks this up on a
  different machine needs to redo it (or reuse the same OAuth App).
- Stripe is untouched/unconfigured (`STRIPE_*` env vars empty) — this is
  fine for local testing since sign-in + the 24h free trial entitlement
  never call Stripe; only the "Subscribe now" checkout button and the
  webhook route need real Stripe keys.
- **Docker auto-install still cannot be verified in this environment** —
  this machine already has Docker, so the download → silent-install →
  elevation-prompt → daemon-ready flow per OS remains untested beyond the
  unit-tested `detect_install_target` mapping. Needs a clean VM per OS.
- **Known limitations already called out in README.md**: entitlement isn't
  cryptographically verified, session storage is a plaintext file, only
  Node/Python/static-HTML stacks are supported (others get a guide, by
  design), Docker auto-install is best-effort not silent, and the pnpm/yarn
  Corepack version pin (see fix #2 above) may need bumping as Node base
  images move forward.
- **Monorepo detection only ever runs one subproject** —
  `rank_nested_manifest` (updated in part 3) picks the best candidate by
  UI-framework markers, then frontend-ish directory name, then depth/
  alphabetical, and now correctly names the other part(s) it found but
  didn't run (`RepoMetadata.subproject_alternatives`) in the classification
  reasons. But it still only ever *runs* one subproject — a repo where the
  user actually needs both frontend and backend running together (e.g. the
  frontend calls the backend's API) isn't supported; that would need
  multi-container orchestration (effectively a synthesized
  docker-compose.yml), a materially bigger change than this fallback.
- **Generic-Node/Express hardcoded ports aren't detected** — see part 3, fix
  #5's "Not fixed" note. `guessed_container_port(Framework::Node)` is always
  a guess (3000); a backend that hardcodes a different port in its
  entrypoint source (not in package.json) will now fail with a clear
  "nothing responded on port N" error (thanks to the new readiness probe)
  instead of a silent false-positive, but still won't auto-run correctly.
  Sniffing `.listen(\d+)` out of the entrypoint file (resolved via
  package.json's `main`, falling back to `index.js`/`server.js`/`app.js`) is
  the natural next step, mirroring `detect_procfile_web_command`'s existing
  pattern — needs a new fetch in `github_fetch.rs` for that source file.
- **Static-site + monorepo-ranking + port-reachability fixes not yet
  re-verified through the actual app UI** — confirmed via unit tests, and
  (for the monorepo/port work) by directly cloning and Docker-building
  `kingandrew007/real-estate-management` to reproduce the exact failure
  outside the app. Not yet re-run through Analyze → Run it in the running
  app for either `doctor-management-system` (static site) or
  `real-estate-management` (monorepo + port). Do that before considering any
  of this fully done.

## Notes for whoever picks this up

- The user communicates via voice-to-text and typos are common ("darker" =
  "Docker", "occur" = "Docker", "MB files" = "md files") — if an instruction
  seems nonsensical, it's very likely a mis-transcription of something
  Docker/README/build-related; ask before guessing on anything consequential.
