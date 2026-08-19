//! Best-effort automated Docker install, triggered only after explicit user
//! consent in the frontend (see `DockerInstallDialog.tsx`).
//!
//! No OS lets a background app silently gain the privileges Docker's
//! installer needs: Windows shows its own UAC prompt, Linux needs a
//! sudo/pkexec password prompt, and macOS additionally can't be scripted
//! past Docker's own first-run wizard (privileged helper setup) even after
//! the app is copied into /Applications. This module automates everything
//! up to that unavoidable boundary and then polls for Docker actually being
//! ready, rather than pretending the boundary doesn't exist.
//!
//! Download/extraction follows the same shape as `node_runtime.rs::ensure_node`
//! (download bytes via reqwest, stage under the app data dir, never leave a
//! half-done attempt looking valid).

use crate::docker_bridge;
use crate::types::{AppError, AppResult, DockerInstallStatus};
use std::path::Path;
use std::time::Duration;

const WINDOWS_INSTALLER_URL: &str = "https://desktop.docker.com/win/main/amd64/Docker%20Desktop%20Installer.exe";
const MAC_DMG_URL_AMD64: &str = "https://desktop.docker.com/mac/main/amd64/Docker.dmg";
const MAC_DMG_URL_ARM64: &str = "https://desktop.docker.com/mac/main/arm64/Docker.dmg";
const LINUX_SCRIPT_URL: &str = "https://get.docker.com";

const DAEMON_POLL_INTERVAL: Duration = Duration::from_secs(2);
const DAEMON_POLL_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallTarget {
    WindowsExe(&'static str),
    MacDmg(&'static str),
    LinuxScript(&'static str),
    Unsupported,
}

/// Pure mapping from `std::env::consts::OS`/`ARCH` to an install target.
/// Extracted so it's unit-testable without any I/O.
pub fn detect_install_target(os: &str, arch: &str) -> InstallTarget {
    match os {
        "windows" => InstallTarget::WindowsExe(WINDOWS_INSTALLER_URL),
        "macos" => match arch {
            "aarch64" => InstallTarget::MacDmg(MAC_DMG_URL_ARM64),
            _ => InstallTarget::MacDmg(MAC_DMG_URL_AMD64),
        },
        "linux" => InstallTarget::LinuxScript(LINUX_SCRIPT_URL),
        _ => InstallTarget::Unsupported,
    }
}

async fn download(url: &str) -> AppResult<Vec<u8>> {
    let response = reqwest::get(url)
        .await
        .map_err(|e| AppError::Docker(format!("failed to download {url}: {e}")))?;
    let response = response
        .error_for_status()
        .map_err(|e| AppError::Docker(format!("download from {url} returned an error status: {e}")))?;
    let bytes = response
        .bytes()
        .await
        .map_err(|e| AppError::Docker(format!("failed to read download body from {url}: {e}")))?;
    Ok(bytes.to_vec())
}

fn run_checked(mut cmd: std::process::Command, context: &str) -> AppResult<()> {
    let output = cmd
        .output()
        .map_err(|e| AppError::Docker(format!("failed to run {context}: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AppError::Docker(format!(
            "{context} exited with {}: {stderr}",
            output.status
        )));
    }
    Ok(())
}

async fn poll_until_ready(emit: &impl Fn(DockerInstallStatus)) -> AppResult<()> {
    emit(DockerInstallStatus {
        stage: "waiting_for_daemon".to_string(),
        message: "Waiting for Docker to finish starting up (this can take a couple of minutes the first time)...".to_string(),
    });

    let start = std::time::Instant::now();
    loop {
        let status = docker_bridge::probe_docker();
        if status.installed && status.daemon_running {
            return Ok(());
        }
        if start.elapsed() > DAEMON_POLL_TIMEOUT {
            return Err(AppError::Docker(
                "timed out waiting for Docker to start after installing".to_string(),
            ));
        }
        tokio::time::sleep(DAEMON_POLL_INTERVAL).await;
    }
}

/// Runs the best-effort automated install for the current platform, emitting
/// progress via `emit`. Returns `Ok(())` only once Docker is actually
/// installed and the daemon is confirmed running. Callers should fall back
/// to the existing manual-install guide on any `Err`.
pub async fn install_docker(
    app_data_dir: &Path,
    emit: impl Fn(DockerInstallStatus) + Send + Sync,
) -> AppResult<()> {
    let target = detect_install_target(std::env::consts::OS, std::env::consts::ARCH);
    let work_dir = app_data_dir.join("docker-install");
    std::fs::create_dir_all(&work_dir)
        .map_err(|e| AppError::Docker(format!("failed to create {}: {e}", work_dir.display())))?;

    match target {
        InstallTarget::Unsupported => {
            return Err(AppError::Docker(format!(
                "unsupported operating system: {}",
                std::env::consts::OS
            )));
        }
        InstallTarget::WindowsExe(url) => {
            emit(DockerInstallStatus {
                stage: "downloading".to_string(),
                message: "Downloading Docker Desktop...".to_string(),
            });
            let bytes = download(url).await?;
            let installer_path = work_dir.join("Docker Desktop Installer.exe");
            std::fs::write(&installer_path, &bytes)
                .map_err(|e| AppError::Docker(format!("failed to write installer: {e}")))?;

            emit(DockerInstallStatus {
                stage: "installing".to_string(),
                message: "Installing Docker Desktop — approve the Windows security prompt if one appears...".to_string(),
            });
            // `Start-Process -Verb RunAs -Wait` reliably triggers the UAC
            // elevation prompt; a plain `Command::new(installer_path)` does
            // not reliably elevate even though the installer's own manifest
            // requests admin rights.
            let mut cmd = std::process::Command::new("powershell");
            cmd.args([
                "-NoProfile",
                "-Command",
                &format!(
                    "Start-Process -FilePath '{}' -ArgumentList 'install','--quiet','--accept-license','--backend=wsl-2' -Verb RunAs -Wait",
                    installer_path.display()
                ),
            ]);
            run_checked(cmd, "Docker Desktop installer")?;
        }
        InstallTarget::MacDmg(url) => {
            emit(DockerInstallStatus {
                stage: "downloading".to_string(),
                message: "Downloading Docker Desktop...".to_string(),
            });
            let bytes = download(url).await?;
            let dmg_path = work_dir.join("Docker.dmg");
            std::fs::write(&dmg_path, &bytes)
                .map_err(|e| AppError::Docker(format!("failed to write dmg: {e}")))?;

            emit(DockerInstallStatus {
                stage: "installing".to_string(),
                message: "Installing Docker Desktop — approve the macOS admin prompt if one appears...".to_string(),
            });
            let mount_point = work_dir.join("mnt");
            std::fs::create_dir_all(&mount_point)
                .map_err(|e| AppError::Docker(format!("failed to create mount point: {e}")))?;

            let mut attach = std::process::Command::new("hdiutil");
            attach.args(["attach", "-nobrowse", "-mountpoint"]);
            attach.arg(&mount_point);
            attach.arg(&dmg_path);
            run_checked(attach, "hdiutil attach")?;

            let copy_script = format!(
                "cp -R '{}/Docker.app' /Applications/",
                mount_point.display()
            );
            let mut copy = std::process::Command::new("osascript");
            copy.args(["-e", &format!("do shell script \"{copy_script}\" with administrator privileges")]);
            let copy_result = run_checked(copy, "copying Docker.app to /Applications");

            let mut detach = std::process::Command::new("hdiutil");
            detach.args(["detach"]);
            detach.arg(&mount_point);
            // Best-effort cleanup — don't mask the copy error (if any) with a
            // detach failure.
            let _ = detach.output();

            copy_result?;

            let mut open = std::process::Command::new("open");
            open.args(["-a", "Docker"]);
            run_checked(open, "launching Docker.app")?;

            emit(DockerInstallStatus {
                stage: "installing".to_string(),
                message: "Docker Desktop is launching — finish its first-time setup if it asks you to (this is Docker's own one-time setup, not something we can skip).".to_string(),
            });
        }
        InstallTarget::LinuxScript(url) => {
            emit(DockerInstallStatus {
                stage: "downloading".to_string(),
                message: "Downloading the Docker install script...".to_string(),
            });
            let bytes = download(url).await?;
            let script_path = work_dir.join("get-docker.sh");
            std::fs::write(&script_path, &bytes)
                .map_err(|e| AppError::Docker(format!("failed to write install script: {e}")))?;

            emit(DockerInstallStatus {
                stage: "installing".to_string(),
                message: "Installing Docker — approve the password prompt if one appears...".to_string(),
            });

            let running_as_root = std::env::var("USER").map(|u| u == "root").unwrap_or(false);
            if running_as_root {
                let mut cmd = std::process::Command::new("sh");
                cmd.arg(&script_path);
                run_checked(cmd, "Docker install script")?;
            } else if which::which("pkexec").is_ok() {
                let mut cmd = std::process::Command::new("pkexec");
                cmd.arg("sh").arg(&script_path);
                run_checked(cmd, "Docker install script")?;
            } else {
                return Err(AppError::Docker(
                    "no privilege-escalation mechanism (pkexec) available — install Docker manually with 'sudo sh get-docker.sh'".to_string(),
                ));
            }
        }
    }

    poll_until_ready(&emit).await?;

    emit(DockerInstallStatus {
        stage: "ready".to_string(),
        message: "Docker is installed and running.".to_string(),
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_targets_the_windows_installer() {
        assert_eq!(
            detect_install_target("windows", "x86_64"),
            InstallTarget::WindowsExe(WINDOWS_INSTALLER_URL)
        );
        assert_eq!(
            detect_install_target("windows", "aarch64"),
            InstallTarget::WindowsExe(WINDOWS_INSTALLER_URL)
        );
    }

    #[test]
    fn mac_arm64_targets_the_arm64_dmg() {
        assert_eq!(
            detect_install_target("macos", "aarch64"),
            InstallTarget::MacDmg(MAC_DMG_URL_ARM64)
        );
    }

    #[test]
    fn mac_amd64_targets_the_amd64_dmg() {
        assert_eq!(
            detect_install_target("macos", "x86_64"),
            InstallTarget::MacDmg(MAC_DMG_URL_AMD64)
        );
    }

    #[test]
    fn mac_unknown_arch_falls_back_to_amd64_dmg() {
        assert_eq!(
            detect_install_target("macos", "some-future-arch"),
            InstallTarget::MacDmg(MAC_DMG_URL_AMD64)
        );
    }

    #[test]
    fn linux_targets_the_convenience_script_regardless_of_arch() {
        assert_eq!(
            detect_install_target("linux", "x86_64"),
            InstallTarget::LinuxScript(LINUX_SCRIPT_URL)
        );
        assert_eq!(
            detect_install_target("linux", "aarch64"),
            InstallTarget::LinuxScript(LINUX_SCRIPT_URL)
        );
    }

    #[test]
    fn unknown_os_is_unsupported() {
        assert_eq!(detect_install_target("plan9", "x86_64"), InstallTarget::Unsupported);
    }
}
