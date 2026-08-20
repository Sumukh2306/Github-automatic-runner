// Shared data contracts used across all backend modules.
// Every module below is built by a different agent in parallel — DO NOT
// change field names/types here without checking who depends on them.
//
// Pipeline: github_fetch -> stack_detect -> classify -> (node_runtime + docker_bridge) -> process_runner
//                                                     \-> guide_gen (runs off classify + stack_detect output alone)

use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct RepoFile {
    pub path: String,
    /// "blob" or "tree"
    pub file_type: String,
}

/// Raw metadata pulled from the GitHub API — no cloning has happened yet.
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct RepoMetadata {
    pub owner: String,
    pub repo: String,
    pub default_branch: String,
    pub clone_url: String,
    pub files: Vec<RepoFile>,
    pub readme: Option<String>,
    pub package_json: Option<String>,
    /// (filename, contents) e.g. ("package-lock.json", "...")
    pub lockfile: Option<(String, String)>,
    pub env_example: Option<String>,
    pub dockerfile: Option<String>,
    pub compose_file: Option<String>,
    pub nvmrc: Option<String>,
    pub tool_versions: Option<String>,
    pub requirements_txt: Option<String>,
    pub pyproject_toml: Option<String>,
    pub pipfile: Option<String>,
    pub procfile: Option<String>,
    pub python_version_file: Option<String>,
    /// Directory of a nested `package.json`/`requirements.txt` used when the
    /// repo root has neither (e.g. a monorepo with `frontend/`+`backend/`
    /// subfolders) — `None` means the manifest that was found lives at the
    /// repo root. See `github_fetch.rs`'s nested-manifest fallback search.
    pub subproject_root: Option<String>,
    /// Directories of other nested manifests found but not chosen (see
    /// `github_fetch.rs`'s `rank_nested_manifest`) -- used by `classify.rs`
    /// to name the part(s) of a monorepo that weren't auto-run, rather than
    /// implying only one part was ever found.
    #[serde(default)]
    pub subproject_alternatives: Vec<String>,
}

impl RepoFile {
    pub fn default_placeholder() -> Self {
        RepoFile { path: String::new(), file_type: String::new() }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub enum PackageManager {
    Npm,
    Yarn,
    Pnpm,
    Pip,
    Poetry,
    Pipenv,
    Unknown,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub enum Framework {
    Vite,
    NextJs,
    CreateReactApp,
    Node, // generic node app, no recognized frontend framework
    Flask,
    Django,
    FastAPI,
    Python, // generic python app, no recognized web framework
    /// Plain HTML/CSS/JS with no package manager or build step — served
    /// as-is by a static file server.
    StaticHtml,
    Unknown,
}

/// Which ecosystem a repo belongs to — used by classify/sandbox_dockerfile
/// to branch without having to enumerate every `Framework` variant. Adding a
/// future ecosystem (Go, Ruby, ...) is additive here.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub enum Language {
    Node,
    Python,
    /// No package manager/manifest at all, but plain HTML files are present
    /// — servable as a static site with no install step.
    StaticSite,
    Unknown,
}

/// Deterministic detection result — NO LLM involved in producing this.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct DetectedStack {
    pub language: Language,
    pub package_manager: PackageManager,
    pub framework: Framework,
    /// e.g. "18.17.0", parsed from .nvmrc / engines.node / .tool-versions
    pub node_version: Option<String>,
    /// e.g. "3.11", parsed from .python-version / pyproject.toml requires-python
    pub python_version: Option<String>,
    pub has_dockerfile: bool,
    pub has_docker_compose: bool,
    pub is_monorepo: bool,
    pub install_command: Option<String>,
    pub run_command: Option<String>,
    /// keys referenced in .env.example (names only, no values)
    pub env_var_names: Vec<String>,
    /// Copied from `RepoMetadata::subproject_root` -- `Some(dir)` when the
    /// manifest this stack was detected from lives in a subdirectory rather
    /// than the repo root (see `github_fetch.rs`'s monorepo fallback).
    pub subproject_root: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub enum RunnabilityClass {
    /// No secrets needed, no external paid services — auto-run.
    Green,
    /// Needs env vars but .env.example has usable/dummy defaults — auto-run with placeholders.
    Yellow,
    /// Has docker-compose.yml / Dockerfile — auto-run IF docker is installed & running, else guide+handoff.
    DockerGate,
    /// Needs real paid API keys / private external services / unsupported stack — guide only.
    Red,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Classification {
    pub class: RunnabilityClass,
    pub reasons: Vec<String>,
    pub missing_env_vars: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct DockerStatus {
    pub installed: bool,
    pub daemon_running: bool,
    pub install_url: String,
}

/// Emitted as a Tauri event ("docker-install-status") while `install_docker`
/// runs, so the frontend can render live progress the same way it already
/// does for `RunStatus`/`"run-status"`.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct DockerInstallStatus {
    /// "downloading" | "installing" | "waiting_for_daemon" | "ready" | "error"
    pub stage: String,
    pub message: String,
}

/// Emitted as a Tauri event ("run-status") while a project is running so the
/// frontend can render a live log without polling.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct RunStatus {
    /// "cloning" | "installing" | "starting" | "running" | "error" | "stopped"
    pub stage: String,
    pub message: String,
    pub url: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Guide {
    pub title: String,
    pub summary: String,
    pub steps: Vec<String>,
    pub class: RunnabilityClass,
}

#[derive(Debug, thiserror::Error, Serialize)]
pub enum AppError {
    #[error("github api error: {0}")]
    GitHub(String),
    #[error("detection error: {0}")]
    Detect(String),
    #[error("runtime error: {0}")]
    Runtime(String),
    #[error("docker error: {0}")]
    Docker(String),
    #[error("process error: {0}")]
    Process(String),
}

pub type AppResult<T> = Result<T, AppError>;

/// Combined result of the full analyze pipeline, returned to the frontend by
/// the `analyze_repo` Tauri command.
#[derive(Debug, Serialize, Clone)]
pub struct AnalyzeResponse {
    pub metadata: RepoMetadata,
    pub stack: DetectedStack,
    pub classification: Classification,
    pub guide: Guide,
}

/// Result of starting a project inside a Docker container, returned to the
/// frontend by the `run_project` Tauri command in place of a host PID (the
/// project no longer runs as a direct host process).
#[derive(Debug, Serialize, Clone)]
pub struct ContainerRunResult {
    pub container_id: String,
    /// `None` when the project was started via Docker Compose and no
    /// service published a port we could detect (e.g. a DB/cache-only
    /// project) — the frontend should not assume a URL exists in that case.
    pub host_port: Option<u16>,
}
