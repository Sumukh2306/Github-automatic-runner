// Clones a repo, then installs deps and starts the dev server for a detected
// stack, streaming status back to the caller via a callback (typically wired
// to a Tauri event emitter by the caller). Also supports stopping a running
// process by PID.
//
// Pipeline position: node_runtime + docker_bridge -> process_runner (this file).
//
// Direct-host-exec functions (`run_install_and_start`, `stop_process`) are no
// longer wired into `run_project`/`stop_project` now that execution happens
// inside a Docker container (see `container_runner.rs`); they are kept here,
// unused, as a tested reference/fallback implementation rather than deleted.
#![allow(dead_code)]

use std::path::Path;
use std::process::Stdio as StdStdio;
use std::time::Duration;

use std::sync::OnceLock;

use regex::Regex;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::timeout;

use crate::types::{AppError, AppResult, DetectedStack, RunStatus};

/// Regex matching dev-server "ready" URLs printed to stdout by Vite / Next.js /
/// CRA / generic node servers, e.g.:
///   "  Local:   http://localhost:5173/"
///   "- Local:        http://localhost:3000"
///   "ready - started server on 0.0.0.0:3000, url: http://localhost:3000"
static URL_RE: OnceLock<Regex> = OnceLock::new();

fn url_regex() -> &'static Regex {
    URL_RE.get_or_init(|| {
        Regex::new(r"https?://(?:localhost|127\.0\.0\.1|0\.0\.0\.0)(?::\d+)?[^\s]*").unwrap()
    })
}

/// Pure helper (kept separate so it's unit-testable without spawning a
/// process): scans a single line of stdout output for a dev-server URL and,
/// if found, returns it with `0.0.0.0` normalized to `localhost`.
fn extract_dev_url(line: &str) -> Option<String> {
    let m = url_regex().find(line)?;
    let found = m.as_str();
    Some(found.replacen("0.0.0.0", "localhost", 1))
}

/// Clones `clone_url` into `dest` using the system `git` binary.
/// `dest` must not already exist or must be an empty directory.
pub async fn clone_repo(clone_url: &str, dest: &Path) -> AppResult<()> {
    if dest.exists() {
        let is_empty = std::fs::read_dir(dest)
            .map_err(|e| AppError::Process(format!("failed to read destination dir: {e}")))?
            .next()
            .is_none();
        if !is_empty {
            return Err(AppError::Process(format!(
                "destination {} already exists and is not empty",
                dest.display()
            )));
        }
    }

    if let Some(parent) = dest.parent() {
        if !parent.exists() {
            std::fs::create_dir_all(parent).map_err(|e| {
                AppError::Process(format!("failed to create parent directory: {e}"))
            })?;
        }
    }

    let output = Command::new("git")
        .arg("clone")
        .arg(clone_url)
        .arg(dest.as_os_str())
        .stdout(StdStdio::piped())
        .stderr(StdStdio::piped())
        .output()
        .await
        .map_err(|e| AppError::Process(format!("failed to spawn git: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AppError::Process(format!(
            "git clone failed: {}",
            stderr.trim()
        )));
    }

    Ok(())
}

/// Splits a controlled (non-user-supplied) command string like "npm run dev"
/// into a program and its args.
fn split_command(cmd: &str) -> AppResult<(String, Vec<String>)> {
    let mut parts = cmd.split_whitespace();
    let program = parts
        .next()
        .ok_or_else(|| AppError::Process(format!("empty command string: {cmd:?}")))?
        .to_string();
    let args = parts.map(|s| s.to_string()).collect();
    Ok((program, args))
}

/// Package-manager launchers that Node.js's official Windows distribution
/// ships as `.cmd` batch shims (not `.exe`). `std::process::Command` on
/// Windows only auto-appends `.exe` when resolving a bare program name — it
/// does not consult `PATHEXT` or invoke `cmd.exe` to run a `.cmd`/`.bat`
/// file — so spawning these by bare name fails with "file not found" even
/// though `npm.cmd` etc. is right there on PATH.
#[cfg(windows)]
const WINDOWS_CMD_SHIMS: &[&str] = &["npm", "npx", "yarn", "pnpm", "pnpx", "corepack"];

/// Builds a [`Command`] for `program`/`args`, working around the fact that on
/// Windows, npm/yarn/pnpm are `.cmd` shims that `Command::new` can't resolve
/// on its own: such programs are run through `cmd.exe /C` instead, which
/// performs the same shim resolution a real shell/terminal would.
fn build_command(program: &str, args: &[String]) -> Command {
    #[cfg(windows)]
    {
        if WINDOWS_CMD_SHIMS.contains(&program.to_ascii_lowercase().as_str()) {
            let mut cmd = Command::new("cmd");
            cmd.arg("/C").arg(program).args(args);
            return cmd;
        }
    }

    let mut cmd = Command::new(program);
    cmd.args(args);
    cmd
}

/// Runs `stack.install_command` then `stack.run_command` inside `project_dir`.
///
/// NOTE: `node_bin_dir` is assumed to already point to the directory directly
/// containing the node/npm/npx executables, adjusted for platform by the
/// caller (this function stays simple and just prepends it to PATH; it does
/// not itself append `/bin` or any platform-specific suffix).
pub async fn run_install_and_start(
    project_dir: &Path,
    stack: &DetectedStack,
    node_bin_dir: &Path,
    on_status: impl Fn(RunStatus) + Send + Sync + 'static,
) -> AppResult<u32> {
    let install_cmd = stack.install_command.as_ref().ok_or_else(|| {
        AppError::Process("no install/run command detected for this project".into())
    })?;
    let run_cmd = stack.run_command.as_ref().ok_or_else(|| {
        AppError::Process("no install/run command detected for this project".into())
    })?;

    let new_path = build_path_env(node_bin_dir)?;

    // --- install step ---
    on_status(RunStatus {
        stage: "installing".into(),
        message: format!("running `{install_cmd}`"),
        url: None,
    });

    let (install_program, install_args) = split_command(install_cmd)?;
    let install_output = build_command(&install_program, &install_args)
        .current_dir(project_dir)
        .env("PATH", &new_path)
        .stdout(StdStdio::piped())
        .stderr(StdStdio::piped())
        .output()
        .await
        .map_err(|e| {
            let msg = format!("failed to spawn install command `{install_cmd}`: {e}");
            on_status(RunStatus {
                stage: "error".into(),
                message: msg.clone(),
                url: None,
            });
            AppError::Process(msg)
        })?;

    if !install_output.status.success() {
        let stderr = String::from_utf8_lossy(&install_output.stderr);
        let msg = format!("install command `{install_cmd}` failed: {}", stderr.trim());
        on_status(RunStatus {
            stage: "error".into(),
            message: msg.clone(),
            url: None,
        });
        return Err(AppError::Process(msg));
    }

    // --- start step ---
    on_status(RunStatus {
        stage: "starting".into(),
        message: format!("running `{run_cmd}`"),
        url: None,
    });

    let (run_program, run_args) = split_command(run_cmd)?;
    let mut run_command = build_command(&run_program, &run_args);
    run_command
        .current_dir(project_dir)
        .env("PATH", &new_path)
        .stdout(StdStdio::piped())
        .stderr(StdStdio::piped())
        .kill_on_drop(false);

    // On Unix, make the child the leader of a new process group (pgid == its
    // own pid) so that `stop_process` can reliably terminate the whole tree
    // (dev servers are frequently spawned through an intermediate shell,
    // e.g. `npm run dev` -> `sh -c '...'` -> the actual server process) via
    // a single group-kill instead of only reaching direct children.
    #[cfg(unix)]
    {
        run_command.process_group(0);
    }

    let mut child: Child = run_command
        .spawn()
        .map_err(|e| {
            let msg = format!("failed to spawn run command `{run_cmd}`: {e}");
            on_status(RunStatus {
                stage: "error".into(),
                message: msg.clone(),
                url: None,
            });
            AppError::Process(msg)
        })?;

    let pid = child.id().ok_or_else(|| {
        AppError::Process("child process exited immediately after spawn".into())
    })?;

    let stdout = child.stdout.take().ok_or_else(|| {
        AppError::Process("failed to capture stdout of dev server process".into())
    })?;
    let stderr = child.stderr.take();

    // Channel used to signal the URL-watching task's result back to this
    // function so we can wait (briefly) for it before returning, without
    // blocking on the whole child process lifetime.
    let (url_tx, mut url_rx) = tokio::sync::mpsc::channel::<String>(1);

    let on_status_stdout = std::sync::Arc::new(on_status);
    let on_status_stderr = on_status_stdout.clone();

    // Tail stdout for the dev-server-ready URL, then keep draining it (for
    // later error visibility) without further URL scanning.
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        let mut found = false;
        loop {
            match lines.next_line().await {
                Ok(Some(line)) => {
                    if !found {
                        if let Some(url) = extract_dev_url(&line) {
                            found = true;
                            let _ = url_tx.send(url.clone()).await;
                            on_status_stdout(RunStatus {
                                stage: "running".into(),
                                message: "dev server is ready".into(),
                                url: Some(url),
                            });
                        }
                    }
                }
                Ok(None) => break,
                Err(_) => break,
            }
        }
    });

    // Drain stderr too so the child doesn't block on a full pipe; keep it
    // simple, just discard (v1 doesn't require surfacing it live).
    if let Some(stderr) = stderr {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(_line)) = lines.next_line().await {
                // Intentionally discarded in v1; could be forwarded via
                // on_status_stderr as an "error"/log stage in a future pass.
            }
            let _ = &on_status_stderr;
        });
    }

    // Let the child keep running in the background regardless of what
    // happens below — we only supervise it long enough to report the URL
    // (or a startup timeout) to the caller.
    tokio::spawn(async move {
        let _ = child.wait().await;
    });

    // Wait briefly for the URL to show up; if it doesn't within the timeout,
    // still return the PID (the process may just be slow to print, or may
    // use a format the regex doesn't catch) so the caller isn't blocked
    // forever. The background task above keeps streaming regardless.
    match timeout(Duration::from_secs(20), url_rx.recv()).await {
        Ok(Some(_url)) => {}
        Ok(None) => {
            // sender dropped without sending: stdout closed before a URL was seen
        }
        Err(_) => {
            // timed out waiting; not necessarily an error, dev server may just be slow
        }
    }

    Ok(pid)
}

/// Builds a PATH env value with `node_bin_dir` prepended to the current
/// process's PATH.
fn build_path_env(node_bin_dir: &Path) -> AppResult<std::ffi::OsString> {
    let existing = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![node_bin_dir.to_path_buf()];
    paths.extend(std::env::split_paths(&existing));
    std::env::join_paths(paths)
        .map_err(|e| AppError::Process(format!("failed to build PATH env var: {e}")))
}

/// Kills the process identified by `pid`, and best-effort any child processes
/// it spawned (dev servers often fork a supervisor + a real server process).
pub fn stop_process(pid: u32) -> AppResult<()> {
    #[cfg(unix)]
    {
        use std::process::Command as StdCommand;

        // Kill the whole process group first (negative pid). The run
        // command is spawned with `process_group(0)`, making it its own
        // group leader (pgid == pid), so this reliably reaches the entire
        // tree (e.g. `npm run dev` -> `sh -c '...'` -> the real server
        // process), not just direct children. `pkill -P` is kept as a
        // best-effort fallback for any process not in that group.
        let _ = StdCommand::new("kill")
            .arg("-TERM")
            .arg(format!("-{pid}"))
            .stdout(StdStdio::null())
            .stderr(StdStdio::null())
            .status();

        let _ = StdCommand::new("pkill")
            .arg("-TERM")
            .arg("-P")
            .arg(pid.to_string())
            .stdout(StdStdio::null())
            .stderr(StdStdio::null())
            .status();

        let _ = StdCommand::new("kill")
            .arg("-TERM")
            .arg(pid.to_string())
            .stdout(StdStdio::null())
            .stderr(StdStdio::null())
            .status();

        // None of the calls above are treated as authoritative on their own:
        // now that the run command is its own process group leader, the
        // group-kill above routinely terminates (and reaps, via the
        // `child.wait()` task in `run_install_and_start`) the target before
        // this direct `kill {pid}` runs, which would otherwise make it exit
        // non-zero ("No such process") for what is actually a successful
        // stop. Only report failure if the process is demonstrably still
        // alive after all of the above (give the TERM signals a brief
        // moment to take effect first).
        std::thread::sleep(Duration::from_millis(150));
        let still_alive = StdCommand::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .stdout(StdStdio::null())
            .stderr(StdStdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

        if still_alive {
            return Err(AppError::Process(format!(
                "failed to terminate process {pid}"
            )));
        }
        Ok(())
    }

    #[cfg(windows)]
    {
        use std::process::Command as StdCommand;

        // /T kills the whole process tree rooted at pid.
        let status = StdCommand::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(StdStdio::null())
            .stderr(StdStdio::null())
            .status()
            .map_err(|e| AppError::Process(format!("failed to run taskkill: {e}")))?;

        if !status.success() {
            return Err(AppError::Process(format!(
                "taskkill exited with non-zero status for pid {pid}"
            )));
        }
        Ok(())
    }

    #[cfg(not(any(unix, windows)))]
    {
        Err(AppError::Process(
            "stop_process is not supported on this platform".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_vite_style_local_url() {
        let line = "  Local:   http://localhost:5173/";
        assert_eq!(
            extract_dev_url(line),
            Some("http://localhost:5173/".to_string())
        );
    }

    #[test]
    fn extracts_cra_style_local_url() {
        let line = "- Local:        http://localhost:3000";
        assert_eq!(
            extract_dev_url(line),
            Some("http://localhost:3000".to_string())
        );
    }

    #[test]
    fn extracts_and_normalizes_0000_url() {
        let line = "ready - started server on 0.0.0.0:3000, url: http://localhost:3000";
        // First match in the line is the 0.0.0.0 form (no scheme, so the
        // scheme-anchored regex actually matches the second, http:// one)
        // since the regex requires a scheme. Confirm we get a usable URL.
        let extracted = extract_dev_url(line).expect("should find a URL");
        assert!(extracted.starts_with("http://localhost"));
    }

    #[test]
    fn normalizes_bare_0000_with_scheme() {
        let line = "Server running at http://0.0.0.0:8080/";
        assert_eq!(
            extract_dev_url(line),
            Some("http://localhost:8080/".to_string())
        );
    }

    #[test]
    fn returns_none_when_no_url_present() {
        let line = "Compiling modules...";
        assert_eq!(extract_dev_url(line), None);
    }
}
