//! Probes the local machine for a working Docker installation so the rest of
//! the pipeline can decide whether it's safe to offer Docker-based run paths
//! (e.g. `docker compose up`) or whether it must fall back to non-Docker
//! execution and point the user at an install link instead.
//!
//! Detection is done by shelling out to the `docker` CLI rather than probing
//! sockets/APIs directly, because the CLI already knows how to find the
//! daemon regardless of platform (Docker Desktop, Colima, remote contexts,
//! etc.) — reimplementing that discovery logic ourselves would be brittle.

use crate::types::DockerStatus;
use std::process::{Command, Output};

/// URL shown to users who don't have Docker installed at all.
const DOCKER_INSTALL_URL: &str = "https://www.docker.com/products/docker-desktop/";

/// Probes the current machine for Docker by shelling out to the `docker`
/// CLI. Never panics: if the `docker` binary can't even be spawned (i.e. it
/// isn't on `PATH`), that's treated as "not installed" rather than an error,
/// since "no Docker" is an expected, recoverable state for this app.
pub fn probe_docker() -> DockerStatus {
    let version_output = Command::new("docker").arg("--version").output();
    let info_output = Command::new("docker").arg("info").output();

    build_docker_status(version_output.ok(), info_output.ok())
}

/// Pure mapping from the raw `Command::output()` results of `docker
/// --version` and `docker info` to a [`DockerStatus`]. Extracted so the
/// interesting logic can be unit-tested without actually invoking `docker`.
///
/// - `installed` is true iff `docker --version` was spawned successfully and
///   exited successfully (a missing binary means `version_output` is `None`
///   because [`Command::output`] failed to spawn it).
/// - `daemon_running` is true iff `docker info` exited successfully. `docker
///   info` fails (non-zero exit) when the CLI is present but the daemon
///   isn't running, so this can only be true when Docker is also installed.
fn build_docker_status(version_output: Option<Output>, info_output: Option<Output>) -> DockerStatus {
    let installed = version_output.map(|o| o.status.success()).unwrap_or(false);
    let daemon_running = installed && info_output.map(|o| o.status.success()).unwrap_or(false);

    DockerStatus { installed, daemon_running, install_url: DOCKER_INSTALL_URL.to_string() }
}

// Only compiled on unix: `ExitStatusExt::from_raw` takes a different
// argument type on Windows (u32 exit code, via
// std::os::windows::process::ExitStatusExt) than on unix (i32, via
// std::os::unix::process::ExitStatusExt), so this helper can't be made
// portable with a simple import swap. Gating the whole module keeps `cargo
// test`/CI on Windows compiling instead of failing on a `std::os::unix`
// import that doesn't exist there.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    fn output_with_status(success: bool) -> Output {
        let code = if success { 0 } else { 1 };
        Output { status: ExitStatus::from_raw(code), stdout: Vec::new(), stderr: Vec::new() }
    }

    #[test]
    fn not_installed_when_docker_binary_cannot_be_spawned() {
        let status = build_docker_status(None, None);
        assert!(!status.installed);
        assert!(!status.daemon_running);
        assert_eq!(status.install_url, DOCKER_INSTALL_URL);
    }

    #[test]
    fn installed_but_daemon_not_running_when_info_fails() {
        let status = build_docker_status(Some(output_with_status(true)), Some(output_with_status(false)));
        assert!(status.installed);
        assert!(!status.daemon_running);
    }

    #[test]
    fn installed_and_daemon_running_when_both_succeed() {
        let status = build_docker_status(Some(output_with_status(true)), Some(output_with_status(true)));
        assert!(status.installed);
        assert!(status.daemon_running);
    }

    #[test]
    fn not_installed_when_version_check_fails_even_if_info_somehow_succeeds() {
        // Defensive case: if `docker --version` itself reports failure, we
        // should never claim the daemon is running regardless of `info`.
        let status = build_docker_status(Some(output_with_status(false)), Some(output_with_status(true)));
        assert!(!status.installed);
        assert!(!status.daemon_running);
    }
}
