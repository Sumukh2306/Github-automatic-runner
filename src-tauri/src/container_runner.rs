// Builds and runs a cloned repo inside a Docker container instead of directly
// on the host, so that arbitrary/untrusted repo code (build scripts, dev
// servers, postinstall hooks, ...) never executes with the user's real
// filesystem/network access. Mirrors the streaming/status-callback style of
// process_runner.rs, but every "process" here is a `docker` CLI invocation
// rather than the app's own process directly.
//
// Pipeline position: this is the Docker-based sibling of process_runner.rs;
// callers choose between the two based on `RunnabilityClass`/docker
// availability (wiring decided by a later integration step, not this file).

use std::path::Path;
use std::process::Stdio as StdStdio;
use std::sync::Mutex;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::time::{sleep, timeout};

use crate::types::{AppError, AppResult, RunStatus};

/// Handle to a container (or Docker Compose project) this module started,
/// returned to the caller so it can later be stopped and so the URL/port can
/// be surfaced to the user.
///
/// For a plain single-container run, `container_id` is the real Docker
/// container ID. For a Compose project, `container_id` is instead
/// `"compose:{project_name}"` — there is no single container ID to speak of
/// since Compose can start multiple services — and [`stop_container`] /
/// [`cleanup_all`] both recognize this prefix and route teardown through
/// `docker compose ... down` instead of `docker rm -f` so every service in
/// the project actually gets stopped, not just one container.
pub struct ContainerHandle {
    pub container_id: String,
    /// `None` when running via Compose and no service published a port we
    /// could detect (e.g. a project made only of a DB/cache service, or a
    /// service whose port mapping couldn't be resolved).
    pub host_port: Option<u16>,
}

/// Prefix used on `container_id` to mark a handle as a Compose project
/// rather than a single plain container. See [`ContainerHandle`].
const COMPOSE_ID_PREFIX: &str = "compose:";

/// Candidate Compose file names to look for, in the order Docker Compose
/// itself prefers them.
const COMPOSE_FILE_CANDIDATES: &[&str] = &[
    "docker-compose.yml",
    "docker-compose.yaml",
    "compose.yml",
    "compose.yaml",
];

/// In-memory record of every container ID this app has started, kept so that
/// `cleanup_all` can force-remove anything still running when the app exits
/// even if the normal `stop_container` path was never reached (e.g. the app
/// was killed, or the user closed the window mid-run). Containers are *not*
/// started with `--rm` (see `run_start`), so nothing removes them on its own
/// -- this registry plus `cleanup_all`/`stop_container` are the only things
/// that ever do.
static REGISTRY: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Records a container ID so it can be force-cleaned on app exit. Called
/// internally right after `docker run` reports success.
pub fn register(container_id: &str) {
    if let Ok(mut ids) = REGISTRY.lock() {
        ids.push(container_id.to_string());
    }
}

/// Maps a Compose project name to the compose file it was started from.
/// `docker compose ... down` needs `-f <file>` to reliably resolve the
/// project when run from a working directory that isn't the project's own
/// (which is always true here, since teardown is triggered from a Tauri
/// command handler, not from inside `project_dir`) — relying on `-p` alone
/// to resolve by container label is not guaranteed across Compose versions.
/// Kept as its own registry (rather than folded into `REGISTRY`) since
/// plain-container entries have no associated file.
static COMPOSE_PROJECTS: Mutex<Vec<(String, std::path::PathBuf)>> = Mutex::new(Vec::new());

fn register_compose_project(name: &str, compose_file: &Path) {
    if let Ok(mut entries) = COMPOSE_PROJECTS.lock() {
        entries.push((name.to_string(), compose_file.to_path_buf()));
    }
}

fn lookup_compose_project(name: &str) -> Option<std::path::PathBuf> {
    COMPOSE_PROJECTS
        .lock()
        .ok()?
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, path)| path.clone())
}

fn unregister_compose_project(name: &str) {
    if let Ok(mut entries) = COMPOSE_PROJECTS.lock() {
        entries.retain(|(n, _)| n != name);
    }
}

/// Best-effort force-removal of every container this app has ever started
/// and not already stopped, meant to be wired into the Tauri app exit
/// handler as a last-resort safety net. Individual failures (container
/// already gone, docker daemon no longer reachable, etc.) are ignored since
/// there's nothing more this app can do about them at exit time.
pub fn cleanup_all() {
    let ids = {
        let mut guard = match REGISTRY.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        std::mem::take(&mut *guard)
    };

    for id in ids {
        if let Some(project_name) = id.strip_prefix(COMPOSE_ID_PREFIX) {
            // A Compose project has no single container ID to `docker rm
            // -f`; tear it down (and every service in it) via `compose
            // down` instead, trying the v2 plugin form first and falling
            // back to the standalone v1 binary. `-f <compose_file>` is
            // passed explicitly (when known) rather than relying on `-p`
            // alone to resolve the project by container label, since that
            // resolution is version-dependent and this is invoked from the
            // app's own working directory, not the project's.
            let compose_file = lookup_compose_project(project_name);
            let mut v2_cmd = std::process::Command::new("docker");
            v2_cmd.arg("compose");
            if let Some(file) = &compose_file {
                v2_cmd.arg("-f").arg(file);
            }
            let v2 = v2_cmd
                .arg("-p")
                .arg(project_name)
                .arg("down")
                .arg("--remove-orphans")
                .stdout(StdStdio::null())
                .stderr(StdStdio::null())
                .status();
            if v2.map(|s| s.success()).unwrap_or(false) {
                unregister_compose_project(project_name);
                continue;
            }
            let mut v1_cmd = std::process::Command::new("docker-compose");
            if let Some(file) = &compose_file {
                v1_cmd.arg("-f").arg(file);
            }
            let _ = v1_cmd
                .arg("-p")
                .arg(project_name)
                .arg("down")
                .arg("--remove-orphans")
                .stdout(StdStdio::null())
                .stderr(StdStdio::null())
                .status();
            unregister_compose_project(project_name);
            continue;
        }

        let _ = std::process::Command::new("docker")
            .arg("rm")
            .arg("-f")
            .arg(&id)
            .stdout(StdStdio::null())
            .stderr(StdStdio::null())
            .status();
    }
}

/// Removes a single container ID from the registry, e.g. after a normal
/// `stop_container` call so `cleanup_all` doesn't redundantly try to remove
/// something already gone.
fn unregister(container_id: &str) {
    if let Ok(mut ids) = REGISTRY.lock() {
        ids.retain(|id| id != container_id);
    }
}

/// Extracts the host-mapped port from `docker port <id> <container_port>`
/// output. Docker prints one line per exposed binding, in forms like
/// `0.0.0.0:54321`, `[::]:54321`, or occasionally just `54321`. Pulled out
/// as a pure function so it's unit-testable without invoking real `docker`.
/// If multiple lines are present (dual-stack v4/v6 bindings), the first
/// line's port is used since both bindings point at the same container port.
fn parse_docker_port_output(output: &str) -> Option<u16> {
    let first_line = output.lines().find(|l| !l.trim().is_empty())?;
    let trimmed = first_line.trim();
    let port_str = trimmed.rsplit(':').next()?;
    port_str.trim().parse::<u16>().ok()
}

/// Builds and runs `project_dir` inside a fresh Docker container, streaming
/// build/start progress via `on_status`, and returns once the container has
/// been observed running (or the caller-supplied port has been mapped).
///
/// `dockerfile_contents` is only ever `Some` when the caller synthesized one
/// itself (see `lib.rs`'s `run_project`, which passes `None` whenever
/// `stack.has_dockerfile` is true) -- a repo-provided Dockerfile never
/// reaches this function's write path at all, so it's always safe to
/// (re)write here. Always overwriting, rather than skipping when a file
/// already exists, matters for retries: a prior failed run may have left a
/// broken synthesized Dockerfile on disk (e.g. from a since-fixed generator
/// bug), and skipping the write would silently replay that same failure
/// forever.
pub async fn build_and_run(
    project_dir: &Path,
    dockerfile_contents: Option<&str>,
    container_port: u16,
    image_and_container_name: &str,
    on_status: impl Fn(RunStatus) + Send + Sync + 'static,
) -> AppResult<ContainerHandle> {
    let name = image_and_container_name.to_lowercase();

    if let Some(contents) = dockerfile_contents {
        let dockerfile_path = project_dir.join("Dockerfile");
        std::fs::write(&dockerfile_path, contents).map_err(|e| {
            AppError::Docker(format!("failed to write synthesized Dockerfile: {e}"))
        })?;
    }

    // --- build step ---
    on_status(RunStatus {
        stage: "building".into(),
        message: format!("docker build -t {name} {}", project_dir.display()),
        url: None,
    });

    let on_status: SharedOnStatus = std::sync::Arc::new(on_status);

    run_build(project_dir, &name, on_status.clone()).await?;

    // --- start step ---
    on_status(RunStatus {
        stage: "starting".into(),
        message: format!("docker run -d --name {name} ..."),
        url: None,
    });

    let container_id = run_start(&name, container_port).await?;
    register(&container_id);

    // Not started with `--rm` (see `run_start`), so on any failure below the
    // container is left behind as an inspectable "Exited" container rather
    // than vanishing the instant it crashes -- that's what lets
    // `wait_until_running` fetch its logs for diagnostics below instead of
    // hitting a bare "no such container" error. Whatever happens, force-clean
    // it up ourselves before returning, since nothing else will.
    let result: AppResult<u16> = async {
        let host_port = get_host_port(&container_id, container_port).await?;
        wait_until_running(&container_id, on_status, host_port).await?;
        Ok(host_port)
    }
    .await;

    match result {
        Ok(host_port) => Ok(ContainerHandle { container_id, host_port: Some(host_port) }),
        Err(e) => {
            let _ = Command::new("docker")
                .arg("rm")
                .arg("-f")
                .arg(&container_id)
                .stdout(StdStdio::null())
                .stderr(StdStdio::null())
                .status()
                .await;
            unregister(&container_id);
            Err(e)
        }
    }
}

/// Type alias for the shared, `Arc`-wrapped status callback threaded through
/// the build step's two tailing tasks (stdout + stderr), mirroring the
/// `Arc`-cloning pattern process_runner.rs uses for the same reason.
type SharedOnStatus = std::sync::Arc<dyn Fn(RunStatus) + Send + Sync>;

/// Runs `docker build`, streaming stdout/stderr lines through `on_status` as
/// "building" progress (mirrors process_runner.rs's line-by-line stdout
/// tailing). Combined stdout+stderr tail is kept so a failure message can
/// include useful context even though build output is mostly on stderr for
/// BuildKit.
async fn run_build(project_dir: &Path, name: &str, on_status: SharedOnStatus) -> AppResult<()> {
    let mut child = Command::new("docker")
        .arg("build")
        .arg("-t")
        .arg(name)
        .arg(project_dir.as_os_str())
        .stdout(StdStdio::piped())
        .stderr(StdStdio::piped())
        .kill_on_drop(false)
        .spawn()
        .map_err(|e| AppError::Docker(format!("failed to spawn docker build: {e}")))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::Docker("failed to capture stdout of docker build".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| AppError::Docker("failed to capture stderr of docker build".into()))?;

    let tail = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));

    let tail_stdout = tail.clone();
    let on_status_stdout = on_status.clone();
    let stdout_task = tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            push_tail(&tail_stdout, &line);
            on_status_stdout(RunStatus {
                stage: "building".into(),
                message: line,
                url: None,
            });
        }
    });

    let tail_stderr = tail.clone();
    let on_status_stderr = on_status.clone();
    let stderr_task = tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            push_tail(&tail_stderr, &line);
            on_status_stderr(RunStatus {
                stage: "building".into(),
                message: line,
                url: None,
            });
        }
    });

    let status = child
        .wait()
        .await
        .map_err(|e| AppError::Docker(format!("failed waiting on docker build: {e}")))?;

    let _ = stdout_task.await;
    let _ = stderr_task.await;

    if !status.success() {
        let last_chunk = tail
            .lock()
            .map(|t| t.join("\n"))
            .unwrap_or_default();
        return Err(AppError::Docker(format!(
            "docker build failed: {last_chunk}"
        )));
    }

    Ok(())
}

/// Keeps only the last few lines of build/run output so error messages stay
/// readable instead of dumping an entire build log.
fn push_tail(tail: &Mutex<Vec<String>>, line: &str) {
    if let Ok(mut t) = tail.lock() {
        t.push(line.to_string());
        let len = t.len();
        if len > 40 {
            t.drain(0..len - 40);
        }
    }
}

/// Runs `docker run -d ...` and returns the container ID printed on stdout.
///
/// Deliberately *not* run with `--rm`: a container that crashes instantly
/// (bad start command, missing port, ...) would otherwise be auto-removed by
/// Docker before `get_host_port`/`wait_until_running` below get a chance to
/// inspect it or read its logs, turning a diagnosable crash into a bare
/// "no such container" error. Callers are responsible for explicitly
/// removing the container once they're done with it (`build_and_run`'s error
/// path, `stop_container`, and `cleanup_all` all do this).
async fn run_start(name: &str, container_port: u16) -> AppResult<String> {
    // Best-effort: force-remove any leftover container with this name from a
    // previous run that never got cleaned up (e.g. the app was force-killed
    // before it could remove it). Without this, `docker run --name` below
    // fails outright with "the container name ... is already in use".
    let _ = Command::new("docker")
        .arg("rm")
        .arg("-f")
        .arg(name)
        .stdout(StdStdio::null())
        .stderr(StdStdio::null())
        .status()
        .await;

    let output = Command::new("docker")
        .arg("run")
        .arg("-d")
        .arg("--name")
        .arg(name)
        .arg("--cpus=1.5")
        .arg("--memory=2g")
        .arg("-p")
        .arg(format!("0:{container_port}"))
        .arg(name)
        .stdout(StdStdio::piped())
        .stderr(StdStdio::piped())
        .output()
        .await
        .map_err(|e| AppError::Docker(format!("failed to spawn docker run: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AppError::Docker(format!(
            "docker run failed: {}",
            stderr.trim()
        )));
    }

    let id = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if id.is_empty() {
        return Err(AppError::Docker(
            "docker run succeeded but printed no container id".into(),
        ));
    }
    Ok(id)
}

/// Resolves the host-mapped port for `container_port` via `docker port`.
async fn get_host_port(container_id: &str, container_port: u16) -> AppResult<u16> {
    let output = Command::new("docker")
        .arg("port")
        .arg(container_id)
        .arg(container_port.to_string())
        .stdout(StdStdio::piped())
        .stderr(StdStdio::piped())
        .output()
        .await
        .map_err(|e| AppError::Docker(format!("failed to spawn docker port: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(container_diagnostic_error(
            container_id,
            format!("docker port failed: {}", stderr.trim()),
        )
        .await);
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    match parse_docker_port_output(&stdout) {
        Some(port) => Ok(port),
        None => Err(container_diagnostic_error(
            container_id,
            format!("could not parse host port from `docker port` output: {stdout:?}"),
        )
        .await),
    }
}

/// Wraps a base error message with the container's own logs when available,
/// so a container that failed before its port/state could be inspected still
/// surfaces *why* (e.g. the app's actual crash output) instead of just the
/// Docker CLI's bare failure message.
async fn container_diagnostic_error(container_id: &str, base_message: String) -> AppError {
    let logs = Command::new("docker")
        .arg("logs")
        .arg(container_id)
        .output()
        .await
        .ok();
    if let Some(logs) = logs {
        if !logs.stdout.is_empty() || !logs.stderr.is_empty() {
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&logs.stdout),
                String::from_utf8_lossy(&logs.stderr)
            );
            return AppError::Docker(format!("{base_message} (container logs: {})", combined.trim()));
        }
    }
    AppError::Docker(base_message)
}

/// Polls `docker inspect` until the container reports `Running`, up to a
/// short timeout, emitting a "running" status with the reachable URL on
/// success. If the container has already exited, its logs are fetched and
/// surfaced in the returned error instead of waiting out the full timeout.
async fn wait_until_running(
    container_id: &str,
    on_status: SharedOnStatus,
    host_port: u16,
) -> AppResult<()> {
    let poll = async {
        loop {
            let output = Command::new("docker")
                .arg("inspect")
                .arg("-f")
                .arg("{{.State.Running}}")
                .arg(container_id)
                .stdout(StdStdio::piped())
                .stderr(StdStdio::piped())
                .output()
                .await
                .map_err(|e| AppError::Docker(format!("failed to spawn docker inspect: {e}")))?;

            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(AppError::Docker(format!(
                    "docker inspect failed: {}",
                    stderr.trim()
                )));
            }

            let running = String::from_utf8_lossy(&output.stdout).trim() == "true";
            if running {
                return Ok(());
            }

            // Container process exited (and isn't just "not yet started"
            // since docker run already returned an ID) -- fetch logs for
            // diagnostics rather than waiting out the rest of the timeout.
            let logs = Command::new("docker")
                .arg("logs")
                .arg(container_id)
                .output()
                .await
                .ok();
            if let Some(logs) = logs {
                if !logs.stdout.is_empty() || !logs.stderr.is_empty() {
                    let combined = format!(
                        "{}{}",
                        String::from_utf8_lossy(&logs.stdout),
                        String::from_utf8_lossy(&logs.stderr)
                    );
                    return Err(AppError::Docker(format!(
                        "container exited before becoming ready: {}",
                        combined.trim()
                    )));
                }
            }

            sleep(Duration::from_millis(500)).await;
        }
    };

    match timeout(Duration::from_secs(20), poll).await {
        Ok(Ok(())) => {
            // The container process is running, but that doesn't mean the
            // app inside is actually listening on the port we mapped -- a
            // guessed/wrong port (see `sandbox_dockerfile.rs`'s
            // `guessed_container_port`) or a dev server that only binds
            // localhost inside the container both look identical to Docker
            // (container up, nothing wrong) but leave the browser with a
            // bare connection-reset error instead of the plain-English
            // message this app promises. Probe the actual mapped port
            // before declaring success so a mismatch surfaces as an
            // actionable error instead.
            if wait_until_port_reachable(host_port).await {
                on_status(RunStatus {
                    stage: "running".into(),
                    message: "container is ready".into(),
                    url: Some(format!("http://localhost:{host_port}")),
                });
                Ok(())
            } else {
                Err(AppError::Docker(format!(
                    "The container started, but nothing responded on port {host_port} after several seconds. This usually means the app inside is listening on a different port than expected, or its dev server only binds to a local address inside the container. Check the project's own docs for the port it uses."
                )))
            }
        }
        Ok(Err(e)) => Err(e),
        Err(_) => Err(AppError::Docker(
            "timed out waiting for container to become ready".into(),
        )),
    }
}

/// Polls the mapped host port with real TCP connect attempts (not just
/// "is the container process running") for a few seconds, since a container
/// can be `Running` in Docker's eyes while nothing inside has bound the port
/// we mapped yet (or ever, if the port guess was wrong).
async fn wait_until_port_reachable(host_port: u16) -> bool {
    wait_until_port_reachable_within(host_port, Duration::from_secs(8)).await
}

async fn wait_until_port_reachable_within(host_port: u16, probe_timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + probe_timeout;
    loop {
        if tokio::net::TcpStream::connect(("127.0.0.1", host_port))
            .await
            .is_ok()
        {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        sleep(Duration::from_millis(300)).await;
    }
}

/// Stops and removes a container previously started by [`build_and_run`]
/// (not started with `--rm`, see `run_start`, so removal has to happen
/// explicitly here), or tears down every service of a Compose project
/// previously started by [`compose_up`] (see [`ContainerHandle`] for the
/// `"compose:"`-prefix convention that distinguishes the two).
pub async fn stop_container(container_id: &str) -> AppResult<()> {
    if let Some(project_name) = container_id.strip_prefix(COMPOSE_ID_PREFIX) {
        let (program, base_args) = detect_compose_cli().await?;
        let mut cmd = Command::new(&program);
        cmd.args(&base_args);
        // Pass `-f <compose_file>` explicitly when we know it (recorded at
        // `compose_up` time) rather than relying on `-p` alone to resolve
        // the project by container label — that resolution is
        // version-dependent and this command runs from the app's own
        // working directory, not the project's, so there's no compose file
        // in the CWD for Compose to fall back to discovering on its own.
        if let Some(file) = lookup_compose_project(project_name) {
            cmd.arg("-f").arg(&file);
        }
        cmd.arg("-p")
            .arg(project_name)
            .arg("down")
            .arg("--remove-orphans");
        let output = cmd
            .stdout(StdStdio::piped())
            .stderr(StdStdio::piped())
            .output()
            .await
            .map_err(|e| AppError::Docker(format!("failed to spawn compose down: {e}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(AppError::Docker(format!(
                "docker compose down failed: {}",
                stderr.trim()
            )));
        }

        unregister(container_id);
        unregister_compose_project(project_name);
        return Ok(());
    }

    let output = Command::new("docker")
        .arg("stop")
        .arg(container_id)
        .stdout(StdStdio::piped())
        .stderr(StdStdio::piped())
        .output()
        .await
        .map_err(|e| AppError::Docker(format!("failed to spawn docker stop: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AppError::Docker(format!(
            "docker stop failed: {}",
            stderr.trim()
        )));
    }

    // `docker stop` only stops it; without `--rm` (see `run_start`) it's left
    // behind as an "Exited" container, so remove it explicitly. Best-effort:
    // a failure here shouldn't fail the overall stop from the caller's POV.
    let _ = Command::new("docker")
        .arg("rm")
        .arg(container_id)
        .stdout(StdStdio::null())
        .stderr(StdStdio::null())
        .status()
        .await;

    unregister(container_id);
    Ok(())
}

/// Finds the Compose file at the root of `project_dir`, checking the
/// filenames Docker Compose itself recognizes, in its own preference order.
fn find_compose_file(project_dir: &Path) -> Option<std::path::PathBuf> {
    COMPOSE_FILE_CANDIDATES
        .iter()
        .map(|name| project_dir.join(name))
        .find(|path| path.exists())
}

/// Detects whether the Compose v2 plugin (`docker compose ...`) or the
/// standalone v1 binary (`docker-compose ...`) is available, preferring v2.
/// Returns the program name and any leading args (`["compose"]` for v2, none
/// for v1) so callers can build one argument list that works with either.
async fn detect_compose_cli() -> AppResult<(String, Vec<String>)> {
    if let Ok(output) = Command::new("docker").arg("compose").arg("version").output().await {
        if output.status.success() {
            return Ok(("docker".to_string(), vec!["compose".to_string()]));
        }
    }
    if let Ok(output) = Command::new("docker-compose").arg("version").output().await {
        if output.status.success() {
            return Ok(("docker-compose".to_string(), Vec::new()));
        }
    }
    Err(AppError::Docker(
        "neither `docker compose` nor `docker-compose` is available on this machine".into(),
    ))
}

/// Builds and starts every service declared in a repo-provided Compose file
/// via `docker compose up -d --build`, the multi-service sibling of
/// [`build_and_run`]. Unlike [`build_and_run`], there is no single container
/// image/name and no single well-known port: Compose owns build/start of
/// every declared service, and the resulting [`ContainerHandle::host_port`]
/// is a best-effort guess taken from whichever started service published a
/// port first (`None` if nothing did, e.g. a DB-only project).
pub async fn compose_up(
    project_dir: &Path,
    project_name: &str,
    on_status: impl Fn(RunStatus) + Send + Sync + 'static,
) -> AppResult<ContainerHandle> {
    let name = project_name.to_lowercase();

    let compose_file = find_compose_file(project_dir).ok_or_else(|| {
        AppError::Docker("no docker-compose/compose file found at the project root".into())
    })?;

    let (program, base_args) = detect_compose_cli().await?;

    on_status(RunStatus {
        stage: "starting".into(),
        message: format!(
            "{program} {}-f {} -p {name} up -d --build",
            if base_args.is_empty() { String::new() } else { format!("{} ", base_args.join(" ")) },
            compose_file.display()
        ),
        url: None,
    });

    let on_status: SharedOnStatus = std::sync::Arc::new(on_status);

    // Best-effort teardown of a stale project with the same name left behind
    // by a previous crashed/force-killed run (mirrors the `docker rm -f`
    // pre-clean in `run_start`, but at the project level since Compose has no
    // single container name to remove).
    let mut down_cmd = Command::new(&program);
    down_cmd
        .args(&base_args)
        .arg("-f")
        .arg(&compose_file)
        .arg("-p")
        .arg(&name)
        .arg("down")
        .arg("--remove-orphans")
        .current_dir(project_dir)
        .stdout(StdStdio::null())
        .stderr(StdStdio::null());
    let _ = down_cmd.status().await;

    run_compose_up(&program, &base_args, &compose_file, &name, project_dir, on_status.clone()).await?;

    let container_ids = compose_container_ids(&program, &base_args, &name).await?;
    let host_port = resolve_compose_host_port(&container_ids).await;

    let handle_id = format!("{COMPOSE_ID_PREFIX}{name}");
    register(&handle_id);
    register_compose_project(&name, &compose_file);

    on_status(RunStatus {
        stage: "running".into(),
        message: if host_port.is_some() {
            "compose project is ready".into()
        } else {
            "compose project is running (no published port was detected)".into()
        },
        url: host_port.map(|p| format!("http://localhost:{p}")),
    });

    Ok(ContainerHandle { container_id: handle_id, host_port })
}

/// Runs `<program> <base_args> -f <compose_file> -p <name> up -d --build`,
/// streaming stdout/stderr through `on_status` the same way [`run_build`]
/// does for a plain `docker build`.
async fn run_compose_up(
    program: &str,
    base_args: &[String],
    compose_file: &Path,
    name: &str,
    project_dir: &Path,
    on_status: SharedOnStatus,
) -> AppResult<()> {
    let mut child = Command::new(program)
        .args(base_args)
        .arg("-f")
        .arg(compose_file)
        .arg("-p")
        .arg(name)
        .arg("up")
        .arg("-d")
        .arg("--build")
        .current_dir(project_dir)
        .stdout(StdStdio::piped())
        .stderr(StdStdio::piped())
        .kill_on_drop(false)
        .spawn()
        .map_err(|e| AppError::Docker(format!("failed to spawn compose up: {e}")))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::Docker("failed to capture stdout of compose up".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| AppError::Docker("failed to capture stderr of compose up".into()))?;

    let tail = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));

    let tail_stdout = tail.clone();
    let on_status_stdout = on_status.clone();
    let stdout_task = tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            push_tail(&tail_stdout, &line);
            on_status_stdout(RunStatus { stage: "building".into(), message: line, url: None });
        }
    });

    let tail_stderr = tail.clone();
    let on_status_stderr = on_status.clone();
    let stderr_task = tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            push_tail(&tail_stderr, &line);
            on_status_stderr(RunStatus { stage: "building".into(), message: line, url: None });
        }
    });

    let status = child
        .wait()
        .await
        .map_err(|e| AppError::Docker(format!("failed waiting on compose up: {e}")))?;

    let _ = stdout_task.await;
    let _ = stderr_task.await;

    if !status.success() {
        let last_chunk = tail.lock().map(|t| t.join("\n")).unwrap_or_default();
        return Err(AppError::Docker(format!("docker compose up failed: {last_chunk}")));
    }

    Ok(())
}

/// Lists the container IDs Compose started for project `name` via
/// `<program> <base_args> -p <name> ps -q`.
async fn compose_container_ids(program: &str, base_args: &[String], name: &str) -> AppResult<Vec<String>> {
    let output = Command::new(program)
        .args(base_args)
        .arg("-p")
        .arg(name)
        .arg("ps")
        .arg("-q")
        .stdout(StdStdio::piped())
        .stderr(StdStdio::piped())
        .output()
        .await
        .map_err(|e| AppError::Docker(format!("failed to spawn compose ps: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AppError::Docker(format!("docker compose ps failed: {}", stderr.trim())));
    }

    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect())
}

/// Best-effort scan of every container Compose started, returning the first
/// published host port found via `docker port <id>` (with no specific
/// container port argument, so it lists all of that container's mappings).
/// Returns `None` if no container published anything (e.g. a DB/cache-only
/// project), which is a legitimate, non-error outcome.
/// Container ports belonging to well-known non-HTTP services (databases,
/// caches, message brokers, ...) that a Compose project commonly includes
/// alongside its actual web service. Used to avoid reporting one of these as
/// the app's "ready" URL just because it happened to publish a port and get
/// listed before the real web service — e.g. a web+postgres project should
/// never surface `http://localhost:<postgres-port>` as the app URL.
const NON_WEB_CONTAINER_PORTS: &[u16] = &[
    5432, // postgres
    3306, // mysql/mariadb
    6379, // redis
    27017, // mongodb
    5672, // rabbitmq
    9200, // elasticsearch
    1433, // mssql
    9092, // kafka
];

/// Parses a `docker port <id>` (no specific port argument) output line of the
/// form `<container_port>/<proto> -> <host>:<host_port>` into
/// `(container_port, host_port)`. Returns `None` for lines that don't match
/// (blank lines, unmapped ports, garbage).
fn parse_docker_port_mapping_line(line: &str) -> Option<(u16, u16)> {
    let (left, right) = line.split_once("->")?;
    let container_port: u16 = left.trim().split('/').next()?.trim().parse().ok()?;
    let first_binding = right.trim().split(',').next()?.trim();
    let host_port: u16 = first_binding.rsplit(':').next()?.trim().parse().ok()?;
    Some((container_port, host_port))
}

/// Best-effort scan of every container Compose started, returning the
/// published host port most likely to belong to the project's actual web
/// service rather than a supporting service (DB/cache/broker/...).
///
/// `docker compose ps -q` ordering is not guaranteed to list the web service
/// first, so this collects every `(container_port, host_port)` mapping
/// across all containers, then prefers the first one whose *container* port
/// isn't in [`NON_WEB_CONTAINER_PORTS`]; only if every published port looks
/// like a known non-web service (or nothing published anything at all) does
/// it fall back to the first mapping found, or `None`.
async fn resolve_compose_host_port(container_ids: &[String]) -> Option<u16> {
    let mut all_mappings: Vec<(u16, u16)> = Vec::new();

    for id in container_ids {
        let Ok(output) = Command::new("docker").arg("port").arg(id).output().await else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        for line in text.lines() {
            if let Some(mapping) = parse_docker_port_mapping_line(line) {
                all_mappings.push(mapping);
            }
        }
    }

    all_mappings
        .iter()
        .find(|(container_port, _)| !NON_WEB_CONTAINER_PORTS.contains(container_port))
        .or_else(|| all_mappings.first())
        .map(|(_, host_port)| *host_port)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ipv4_form() {
        assert_eq!(parse_docker_port_output("0.0.0.0:54321"), Some(54321));
    }

    #[test]
    fn parses_ipv6_bracket_form() {
        assert_eq!(parse_docker_port_output("[::]:54321"), Some(54321));
    }

    #[test]
    fn parses_plain_port() {
        assert_eq!(parse_docker_port_output("54321"), Some(54321));
    }

    #[test]
    fn parses_with_surrounding_whitespace_and_trailing_newline() {
        assert_eq!(parse_docker_port_output("  0.0.0.0:54321  \n"), Some(54321));
    }

    #[test]
    fn takes_first_line_when_multiple_bindings_present() {
        let output = "0.0.0.0:54321\n[::]:54321\n";
        assert_eq!(parse_docker_port_output(output), Some(54321));
    }

    #[test]
    fn returns_none_for_garbage() {
        assert_eq!(parse_docker_port_output("no port here"), None);
    }

    #[test]
    fn returns_none_for_empty_output() {
        assert_eq!(parse_docker_port_output(""), None);
    }

    #[test]
    fn returns_none_for_non_numeric_suffix() {
        assert_eq!(parse_docker_port_output("0.0.0.0:abcd"), None);
    }

    // ---- parse_docker_port_mapping_line ----

    #[test]
    fn mapping_line_parses_container_and_host_port() {
        assert_eq!(
            parse_docker_port_mapping_line("3000/tcp -> 0.0.0.0:54321"),
            Some((3000, 54321))
        );
    }

    #[test]
    fn mapping_line_parses_ipv6_binding() {
        assert_eq!(
            parse_docker_port_mapping_line("5432/tcp -> [::]:54322"),
            Some((5432, 54322))
        );
    }

    #[test]
    fn mapping_line_takes_first_binding_when_multiple() {
        assert_eq!(
            parse_docker_port_mapping_line("80/tcp -> 0.0.0.0:8080, [::]:8080"),
            Some((80, 8080))
        );
    }

    #[test]
    fn mapping_line_returns_none_for_unmapped_port() {
        // `docker port` lists a container's exposed-but-unpublished ports
        // without a `->` at all.
        assert_eq!(parse_docker_port_mapping_line("3000/tcp"), None);
    }

    #[test]
    fn mapping_line_returns_none_for_garbage() {
        assert_eq!(parse_docker_port_mapping_line("not a mapping"), None);
    }

    // ---- resolve_compose_host_port (via its pure building blocks) ----

    #[test]
    fn prefers_non_db_port_over_earlier_db_port() {
        let mappings = [(5432u16, 40000u16), (3000, 40001)];
        let picked = mappings
            .iter()
            .find(|(container_port, _)| !NON_WEB_CONTAINER_PORTS.contains(container_port))
            .or_else(|| mappings.first())
            .map(|(_, host_port)| *host_port);
        assert_eq!(picked, Some(40001));
    }

    #[test]
    fn falls_back_to_first_mapping_when_all_are_db_ports() {
        let mappings = [(5432u16, 40000u16), (3306, 40001)];
        let picked = mappings
            .iter()
            .find(|(container_port, _)| !NON_WEB_CONTAINER_PORTS.contains(container_port))
            .or_else(|| mappings.first())
            .map(|(_, host_port)| *host_port);
        assert_eq!(picked, Some(40000));
    }

    // ---- wait_until_port_reachable ----

    #[tokio::test]
    async fn port_reachable_when_something_is_listening() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // Keep the listener alive for the duration of the probe.
        let _listener = listener;
        assert!(wait_until_port_reachable(port).await);
    }

    #[tokio::test]
    async fn port_unreachable_when_nothing_is_listening() {
        // Bind then immediately drop, freeing the port with nothing bound to
        // it (as opposed to picking an arbitrary port that might collide
        // with something else on the test machine). Uses a short timeout so
        // this test doesn't take the full production 8s retry window.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        assert!(!wait_until_port_reachable_within(port, Duration::from_millis(200)).await);
    }
}
