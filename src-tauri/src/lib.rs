// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
pub mod types;
mod process_runner;
mod node_runtime;
mod guide_gen;
mod stack_detect;
mod classify;
mod github_fetch;
mod docker_bridge;
mod docker_installer;
mod env_writer;
mod sandbox_dockerfile;
mod container_runner;
mod licensing;

use std::path::PathBuf;

use tauri::{Emitter, Manager};

use types::{AnalyzeResponse, ContainerRunResult, DetectedStack, DockerStatus};

/// Loads the locally-stored session JWT and checks entitlement, rejecting
/// with a plain `Err` if the user isn't signed in, the entitlement check
/// itself fails, or the trial/subscription has expired. Shared by every
/// command that should be gated behind "no free tier" (currently
/// `analyze_repo` and `run_project`).
async fn require_active_entitlement(app: &tauri::AppHandle) -> Result<(), String> {
    let app_data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let jwt = licensing::load_session(&app_data_dir).ok_or_else(|| "not signed in".to_string())?;
    let entitlement = licensing::check_entitlement(&jwt).await?;
    // Allow-list the known-good statuses rather than deny-listing only
    // "expired": a typo, casing difference, or a future status value the
    // client doesn't know about (e.g. "canceled", "past_due") must NOT
    // silently fail open and let a lapsed/cancelled account through.
    if !matches!(entitlement.status.as_str(), "active" | "trial") {
        return Err("trial expired, please subscribe".to_string());
    }
    Ok(())
}

#[tauri::command]
async fn analyze_repo(app: tauri::AppHandle, url: String) -> Result<AnalyzeResponse, String> {
    require_active_entitlement(&app).await?;

    let token = std::env::var("GITHUB_TOKEN").ok();
    let metadata = github_fetch::fetch_repo_metadata(&url, token.as_deref())
        .await
        .map_err(|e| e.to_string())?;

    let stack = stack_detect::detect_stack(&metadata);

    let docker = if stack.has_dockerfile || stack.has_docker_compose {
        Some(docker_bridge::probe_docker())
    } else {
        None
    };

    let classification = classify::classify(&metadata, &stack, docker.as_ref());
    let guide = guide_gen::generate_guide(&metadata, &stack, &classification, docker.as_ref());

    Ok(AnalyzeResponse {
        metadata,
        stack,
        classification,
        guide,
    })
}

/// Validates that `clone_url` looks like a well-formed GitHub HTTPS/SSH clone
/// URL (rejecting anything with a leading `-`, which could otherwise be
/// interpreted by `git` as an option rather than a positional URL argument,
/// e.g. `--upload-pack=...`) and shares owner/repo parsing with
/// `analyze_repo` so both entry points agree on what a "repo URL" is.
fn validate_clone_url(clone_url: &str) -> Result<(), String> {
    if clone_url.starts_with('-') {
        return Err("invalid clone URL".to_string());
    }
    let is_https = clone_url.starts_with("https://github.com/");
    let is_ssh = clone_url.starts_with("git@github.com:");
    if !is_https && !is_ssh {
        return Err("clone URL must point to github.com".to_string());
    }
    github_fetch::parse_owner_repo(clone_url)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Re-derives the on-disk project directory from `owner`/`repo` under the
/// app's own data directory, ignoring whatever `project_dir` the frontend
/// sent, so `run_project` can never be pointed at an arbitrary path (e.g.
/// `~/.ssh`) even if the IPC caller is compromised or misbehaving.
fn safe_project_dir(app: &tauri::AppHandle, owner: &str, repo: &str) -> Result<PathBuf, String> {
    let is_valid_segment = |s: &str| {
        !s.is_empty()
            // Reject a leading '-'/'_'/'.' (real GitHub owner/repo segments
            // never start with one of these) so the derived image/container
            // name passed as a positional `docker run`/`docker build`
            // argument can never itself look like a flag to docker's CLI
            // parser.
            && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    };
    if !is_valid_segment(owner) || !is_valid_segment(repo) {
        return Err("invalid owner/repo".to_string());
    }

    let app_data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    Ok(app_data_dir.join("projects").join(format!("{owner}-{repo}")))
}

#[tauri::command]
async fn run_project(
    app: tauri::AppHandle,
    project_dir: String,
    clone_url: String,
    stack: DetectedStack,
) -> Result<ContainerRunResult, String> {
    require_active_entitlement(&app).await?;

    validate_clone_url(&clone_url)?;
    let (owner, repo) = github_fetch::parse_owner_repo(&clone_url).map_err(|e| e.to_string())?;

    // `project_dir` is accepted from the frontend for backward compatibility
    // with the IPC signature, but it is never trusted directly: the actual
    // path used is always re-derived server-side from the validated
    // owner/repo, under the app's own data directory.
    let _ = project_dir;
    let project_path = safe_project_dir(&app, &owner, &repo)?;

    let already_cloned = project_path.exists()
        && std::fs::read_dir(&project_path)
            .map(|mut d| d.next().is_some())
            .unwrap_or(false);

    if !already_cloned {
        process_runner::clone_repo(&clone_url, &project_path)
            .await
            .map_err(|e| e.to_string())?;
    }

    // The project now always runs inside a Docker container rather than
    // directly on the host, so a stranger's repo can never touch the host
    // filesystem/processes directly.
    let docker = docker_bridge::probe_docker();
    if !docker.installed || !docker.daemon_running {
        return Err(format!(
            "This project needs a free program called Docker to run — Docker is a free program that packages an app together with everything it needs, so it runs the same way on any computer. Please install/start Docker Desktop ({}) and try again.",
            docker.install_url
        ));
    }

    if !stack.env_var_names.is_empty() {
        env_writer::write_env_placeholders(&project_path, &stack.env_var_names)
            .map_err(|e| e.to_string())?;
    }

    // `owner`/`repo` are validated GitHub segments (see `safe_project_dir`),
    // but GitHub allows a trailing '-'/'_'/'.' that Docker's reference format
    // does not — an image/container name must end in an alphanumeric, or
    // `docker build`/`docker run` reject it outright with "invalid reference
    // format" (e.g. repo "IDA-CREATIONS-" -> "owner-ida-creations-").
    let image_and_container_name =
        format!("{owner}-{repo}").trim_end_matches(['-', '_', '.']).to_string();

    // A repo shipping its own docker-compose.yml wins over a stray root
    // Dockerfile: Compose is the mechanism the guide told the user this
    // project runs via (classify.rs), and other services it declares (DB,
    // cache, ...) would otherwise silently never start if we just ran a
    // plain `docker build`/`docker run` against one Dockerfile.
    let handle = if stack.has_docker_compose {
        let app_handle = app.clone();
        container_runner::compose_up(&project_path, &image_and_container_name, move |status| {
            let _ = app_handle.emit("run-status", status);
        })
        .await
        .map_err(|e| e.to_string())?
    } else {
        let (dockerfile_contents, container_port) = if stack.has_dockerfile {
            // The repo brings its own Dockerfile, so we use it as-is instead
            // of synthesizing one. Try to read the port it actually EXPOSEs;
            // fall back to the common default (3000) only if that fails.
            let contents = std::fs::read_to_string(project_path.join("Dockerfile")).ok();
            let port = contents
                .as_deref()
                .and_then(sandbox_dockerfile::parse_exposed_port)
                .unwrap_or_else(|| sandbox_dockerfile::guessed_container_port(&stack.framework));
            (None, port)
        } else {
            let dockerfile = sandbox_dockerfile::synthesize_dockerfile(&stack).map_err(|e| e.to_string())?;
            let port = sandbox_dockerfile::guessed_container_port(&stack.framework);
            (Some(dockerfile), port)
        };

        let app_handle = app.clone();
        container_runner::build_and_run(
            &project_path,
            dockerfile_contents.as_deref(),
            container_port,
            &image_and_container_name,
            move |status| {
                let _ = app_handle.emit("run-status", status);
            },
        )
        .await
        .map_err(|e| e.to_string())?
    };

    Ok(ContainerRunResult {
        container_id: handle.container_id,
        host_port: handle.host_port,
    })
}

#[tauri::command]
async fn stop_project(container_id: String) -> Result<(), String> {
    container_runner::stop_container(&container_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn exchange_pairing_code(app: tauri::AppHandle, pairing_code: String) -> Result<(), String> {
    let jwt = licensing::exchange_pairing_code(&pairing_code).await?;
    let app_data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    licensing::save_session(&app_data_dir, &jwt)
}

#[tauri::command]
async fn check_entitlement(app: tauri::AppHandle) -> Result<licensing::Entitlement, String> {
    let app_data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let jwt = licensing::load_session(&app_data_dir).ok_or_else(|| "not signed in".to_string())?;
    licensing::check_entitlement(&jwt).await
}

#[tauri::command]
async fn create_checkout_session(app: tauri::AppHandle) -> Result<String, String> {
    let app_data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let jwt = licensing::load_session(&app_data_dir).ok_or_else(|| "not signed in".to_string())?;
    licensing::create_checkout_session(&jwt).await
}

/// Cheap read-only probe the frontend calls before offering to run a
/// project, so it can skip the install-consent popup entirely when Docker is
/// already installed and running. Not entitlement-gated, same as the
/// internal Docker probes `analyze_repo`/`run_project` already perform.
#[tauri::command]
async fn check_docker_status() -> DockerStatus {
    docker_bridge::probe_docker()
}

/// Runs only after the frontend has shown its own consent dialog. Emits
/// `DockerInstallStatus` progress via the `"docker-install-status"` event
/// (mirrors `run_project`'s `"run-status"` event). Not entitlement-gated —
/// Docker is a prerequisite, not a paid feature.
#[tauri::command]
async fn install_docker(app: tauri::AppHandle) -> Result<(), String> {
    let app_data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let app_handle = app.clone();
    docker_installer::install_docker(&app_data_dir, move |status| {
        let _ = app_handle.emit("docker-install-status", status);
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            analyze_repo,
            run_project,
            stop_project,
            exchange_pairing_code,
            check_entitlement,
            create_checkout_session,
            check_docker_status,
            install_docker
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_app_handle, event| {
            // Force-remove any containers this app started, even if the user
            // never explicitly stopped them, so a stranger's repo can't keep
            // running in the background after the app quits.
            if let tauri::RunEvent::Exit = event {
                container_runner::cleanup_all();
            }
        });
}
