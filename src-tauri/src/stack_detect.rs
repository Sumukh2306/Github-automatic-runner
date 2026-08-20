// Pure, synchronous, deterministic stack detection.
// No LLM, no network, no filesystem I/O — all logic is lookup-table
// inspection over strings already present on `RepoMetadata`.

use crate::types::{DetectedStack, Framework, Language, PackageManager, RepoMetadata};
use serde_json::Value;

pub fn detect_stack(meta: &RepoMetadata) -> DetectedStack {
    let language = detect_language(meta);
    let has_dockerfile = meta.dockerfile.is_some();
    let has_docker_compose = meta.compose_file.is_some();
    let env_var_names = detect_env_var_names(meta);

    match language {
        Language::Node => {
            let package_manager = detect_package_manager(meta);
            let package_json_value = meta
                .package_json
                .as_ref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok());

            let framework = detect_framework(meta, package_json_value.as_ref());
            let node_version = detect_node_version(meta, package_json_value.as_ref());
            let is_monorepo = detect_monorepo(meta, package_json_value.as_ref());
            let install_command = detect_install_command(&package_manager);
            let run_command =
                detect_run_command(&package_manager, &framework, package_json_value.as_ref());

            DetectedStack {
                language,
                package_manager,
                framework,
                node_version,
                python_version: None,
                has_dockerfile,
                has_docker_compose,
                is_monorepo,
                install_command,
                run_command,
                env_var_names,
                subproject_root: meta.subproject_root.clone(),
            }
        }
        Language::Python => {
            let package_manager = detect_python_package_manager(meta);
            let framework = detect_python_framework(meta);
            let python_version = detect_python_version(meta);
            let (install_command, run_command) =
                detect_python_commands(meta, &package_manager, &framework);

            DetectedStack {
                language,
                package_manager,
                framework,
                node_version: None,
                python_version,
                has_dockerfile,
                has_docker_compose,
                is_monorepo: false,
                install_command,
                run_command,
                env_var_names,
                subproject_root: meta.subproject_root.clone(),
            }
        }
        // No package manager needed -- served as-is by a static file server,
        // so `install_command` is a no-op and `run_command` bakes in the
        // directory to serve (see `detect_static_root`).
        Language::StaticSite => {
            let static_root = detect_static_root(meta);
            DetectedStack {
                language,
                package_manager: PackageManager::Unknown,
                framework: Framework::StaticHtml,
                node_version: None,
                python_version: None,
                has_dockerfile,
                has_docker_compose,
                is_monorepo: false,
                install_command: Some("true".to_string()),
                run_command: Some(format!(
                    "python3 -m http.server 8080 --directory {static_root}"
                )),
                env_var_names,
                subproject_root: meta.subproject_root.clone(),
            }
        }
        Language::Unknown => DetectedStack {
            language,
            package_manager: PackageManager::Unknown,
            framework: Framework::Unknown,
            node_version: None,
            python_version: None,
            has_dockerfile,
            has_docker_compose,
            is_monorepo: false,
            install_command: None,
            run_command: None,
            env_var_names,
            subproject_root: meta.subproject_root.clone(),
        },
    }
}

fn detect_language(meta: &RepoMetadata) -> Language {
    if meta.package_json.is_some()
        || meta.lockfile.is_some()
        || meta.nvmrc.is_some()
        || meta.tool_versions.is_some()
    {
        Language::Node
    } else if meta.requirements_txt.is_some()
        || meta.pyproject_toml.is_some()
        || meta.pipfile.is_some()
    {
        Language::Python
    } else if meta
        .files
        .iter()
        .any(|f| f.file_type == "blob" && f.path.to_lowercase().ends_with(".html"))
    {
        Language::StaticSite
    } else {
        Language::Unknown
    }
}

/// Picks the directory to serve for a static site: the shallowest directory
/// containing an `index.html` (case-insensitive), so a browser landing on
/// the served root gets a real page. Falls back to the shallowest directory
/// containing any `.html` file at all if there's no `index.html` anywhere
/// (best-effort — the user may need to navigate to a specific page), and
/// finally to the repo root if somehow neither is found.
fn detect_static_root(meta: &RepoMetadata) -> String {
    fn dir_of(path: &str) -> &str {
        path.rfind('/').map(|i| &path[..i]).unwrap_or(".")
    }

    let html_files: Vec<&str> = meta
        .files
        .iter()
        .filter(|f| f.file_type == "blob" && f.path.to_lowercase().ends_with(".html"))
        .map(|f| f.path.as_str())
        .collect();

    let mut index_dirs: Vec<&str> = html_files
        .iter()
        .filter(|p| p.to_lowercase().ends_with("index.html"))
        .map(|p| dir_of(p))
        .collect();
    index_dirs.sort_by_key(|d| d.matches('/').count());
    if let Some(dir) = index_dirs.first() {
        return dir.to_string();
    }

    let mut all_dirs: Vec<&str> = html_files.iter().map(|p| dir_of(p)).collect();
    all_dirs.sort_by_key(|d| d.matches('/').count());
    all_dirs
        .first()
        .map(|d| d.to_string())
        .unwrap_or_else(|| ".".to_string())
}

fn root_file_present(meta: &RepoMetadata, name: &str) -> bool {
    meta.files.iter().any(|f| f.path == name)
}

fn python_deps_text(meta: &RepoMetadata) -> String {
    let mut text = String::new();
    if let Some(reqs) = &meta.requirements_txt {
        text.push_str(reqs);
        text.push('\n');
    }
    if let Some(pyproject) = &meta.pyproject_toml {
        text.push_str(pyproject);
        text.push('\n');
    }
    if let Some(pipfile) = &meta.pipfile {
        text.push_str(pipfile);
        text.push('\n');
    }
    text
}

fn detect_python_package_manager(meta: &RepoMetadata) -> PackageManager {
    if meta.pipfile.is_some() {
        return PackageManager::Pipenv;
    }
    if let Some(pyproject) = &meta.pyproject_toml {
        if pyproject.contains("[tool.poetry]") || root_file_present(meta, "poetry.lock") {
            return PackageManager::Poetry;
        }
    }
    if meta.requirements_txt.is_some() {
        return PackageManager::Pip;
    }
    PackageManager::Unknown
}

fn detect_python_framework(meta: &RepoMetadata) -> Framework {
    let deps = python_deps_text(meta).to_lowercase();

    if deps.contains("django") && root_file_present(meta, "manage.py") {
        Framework::Django
    } else if deps.contains("flask") {
        Framework::Flask
    } else if deps.contains("fastapi") {
        Framework::FastAPI
    } else {
        Framework::Python
    }
}

fn detect_python_version(meta: &RepoMetadata) -> Option<String> {
    if let Some(version_file) = &meta.python_version_file {
        let trimmed = version_file.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.lines().next().unwrap_or(trimmed).trim().to_string());
        }
    }

    if let Some(pyproject) = &meta.pyproject_toml {
        for line in pyproject.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("requires-python") {
                if let Some((_, value)) = rest.split_once('=') {
                    let cleaned = value.trim().trim_matches(|c| c == '"' || c == '\'');
                    let digits: String = cleaned
                        .chars()
                        .skip_while(|c| !c.is_ascii_digit())
                        .collect();
                    if !digits.is_empty() {
                        return Some(digits);
                    }
                }
            }
        }
    }

    None
}

/// Parses a Procfile's `web:` process line, if present — the most reliable,
/// language-agnostic entrypoint signal available for a Python repo.
fn detect_procfile_web_command(meta: &RepoMetadata) -> Option<String> {
    let procfile = meta.procfile.as_ref()?;
    for line in procfile.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("web:") {
            let command = rest.trim();
            if !command.is_empty() {
                return Some(command.to_string());
            }
        }
    }
    None
}

fn entrypoint_module(meta: &RepoMetadata) -> Option<&'static str> {
    if root_file_present(meta, "main.py") {
        Some("main")
    } else if root_file_present(meta, "app.py") {
        Some("app")
    } else {
        None
    }
}

/// Returns (install_command, run_command) for a Python project, applying the
/// package-manager run-prefix (poetry run / pipenv run) to whatever run
/// command is chosen below. Deliberately returns `None` for run_command
/// rather than guessing further when no reliable entrypoint signal exists —
/// classify.rs then correctly routes to Red/guide instead of building a
/// container that starts and immediately exits.
fn detect_python_commands(
    meta: &RepoMetadata,
    package_manager: &PackageManager,
    framework: &Framework,
) -> (Option<String>, Option<String>) {
    let install_command = match package_manager {
        PackageManager::Pip => Some("pip install -r requirements.txt".to_string()),
        PackageManager::Poetry => Some("poetry install --no-interaction --no-ansi".to_string()),
        PackageManager::Pipenv => Some("pipenv install --deploy --ignore-pipfile".to_string()),
        _ => None,
    };

    let base_run_command = if let Some(procfile_command) = detect_procfile_web_command(meta) {
        Some(procfile_command)
    } else {
        match framework {
            Framework::Django if root_file_present(meta, "manage.py") => {
                Some("python manage.py runserver 0.0.0.0:8000".to_string())
            }
            Framework::Flask => entrypoint_module(meta)
                .map(|module| format!("flask --app {module} run --host=0.0.0.0 --port=5000")),
            Framework::FastAPI => entrypoint_module(meta)
                .map(|module| format!("uvicorn {module}:app --host 0.0.0.0 --port 8000")),
            _ => None,
        }
    };

    let run_command = base_run_command.map(|cmd| match package_manager {
        PackageManager::Poetry => format!("poetry run {cmd}"),
        PackageManager::Pipenv => format!("pipenv run {cmd}"),
        _ => cmd,
    });

    (install_command, run_command)
}

fn detect_package_manager(meta: &RepoMetadata) -> PackageManager {
    if let Some((filename, _)) = &meta.lockfile {
        return match filename.as_str() {
            "package-lock.json" => PackageManager::Npm,
            "yarn.lock" => PackageManager::Yarn,
            "pnpm-lock.yaml" => PackageManager::Pnpm,
            _ => {
                if meta.package_json.is_some() {
                    PackageManager::Npm
                } else {
                    PackageManager::Unknown
                }
            }
        };
    }
    if meta.package_json.is_some() {
        PackageManager::Npm
    } else {
        PackageManager::Unknown
    }
}

fn deps_contain(value: &Value, key: &str) -> bool {
    for section in ["dependencies", "devDependencies"] {
        if let Some(obj) = value.get(section).and_then(|v| v.as_object()) {
            if obj.contains_key(key) {
                return true;
            }
        }
    }
    false
}

fn detect_framework(meta: &RepoMetadata, package_json: Option<&Value>) -> Framework {
    match package_json {
        Some(value) => {
            if deps_contain(value, "next") {
                Framework::NextJs
            } else if deps_contain(value, "vite") {
                Framework::Vite
            } else if deps_contain(value, "react-scripts") {
                Framework::CreateReactApp
            } else {
                Framework::Node
            }
        }
        None => {
            if meta.package_json.is_some() {
                // package_json present but failed to parse as JSON — still a
                // node project, we just couldn't inspect its deps.
                Framework::Node
            } else {
                Framework::Unknown
            }
        }
    }
}

fn detect_node_version(meta: &RepoMetadata, package_json: Option<&Value>) -> Option<String> {
    // 1. .nvmrc
    if let Some(nvmrc) = &meta.nvmrc {
        let trimmed = nvmrc.trim();
        if !trimmed.is_empty() {
            let version = trimmed.strip_prefix('v').unwrap_or(trimmed);
            return Some(version.to_string());
        }
    }

    // 2. package.json engines.node
    if let Some(value) = package_json {
        if let Some(node_engine) = value
            .get("engines")
            .and_then(|e| e.get("node"))
            .and_then(|n| n.as_str())
        {
            let trimmed = node_engine.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }

    // 3. .tool-versions — line starting with "nodejs "
    if let Some(tool_versions) = &meta.tool_versions {
        for line in tool_versions.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("nodejs ") {
                let version = rest.trim();
                if !version.is_empty() {
                    return Some(version.to_string());
                }
            }
        }
    }

    None
}

fn detect_monorepo(meta: &RepoMetadata, package_json: Option<&Value>) -> bool {
    if let Some(value) = package_json {
        if let Some(workspaces) = value.get("workspaces") {
            if workspaces.is_array() || workspaces.is_object() {
                return true;
            }
        }
    }

    // Fall back to inspecting the file tree for multiple package.json files
    // at different directory depths.
    let package_json_paths: Vec<&str> = meta
        .files
        .iter()
        .filter(|f| f.path.ends_with("package.json"))
        .map(|f| f.path.as_str())
        .collect();

    if package_json_paths.len() <= 1 {
        return false;
    }

    let depths: std::collections::HashSet<usize> = package_json_paths
        .iter()
        .map(|p| p.matches('/').count())
        .collect();

    depths.len() > 1
}

fn detect_install_command(package_manager: &PackageManager) -> Option<String> {
    match package_manager {
        PackageManager::Npm => Some("npm install".to_string()),
        PackageManager::Yarn => Some("yarn install".to_string()),
        PackageManager::Pnpm => Some("pnpm install".to_string()),
        // Only ever called on the Node detection branch — Python's install
        // command is computed separately in detect_python_commands.
        PackageManager::Unknown
        | PackageManager::Pip
        | PackageManager::Poetry
        | PackageManager::Pipenv => None,
    }
}

fn detect_run_command(
    package_manager: &PackageManager,
    framework: &Framework,
    package_json: Option<&Value>,
) -> Option<String> {
    let scripts = package_json?.get("scripts")?.as_object()?;

    let script_name = ["dev", "start", "serve"]
        .iter()
        .find(|name| scripts.contains_key(**name))?;

    // Vite's dev server binds to `localhost` inside the container by
    // default (unlike CRA/Next, which already bind every interface) --
    // without an explicit `--host`, the container looks healthy but nothing
    // outside it can ever reach the mapped port. `npm run` needs a `--`
    // separator to forward extra flags to the underlying script; yarn/pnpm
    // pass them straight through.
    let is_vite = matches!(framework, Framework::Vite);
    let npm_suffix = if is_vite { " -- --host 0.0.0.0" } else { "" };
    let direct_suffix = if is_vite { " --host 0.0.0.0" } else { "" };

    Some(match package_manager {
        PackageManager::Npm => format!("npm run {script_name}{npm_suffix}"),
        PackageManager::Yarn => format!("yarn {script_name}{direct_suffix}"),
        PackageManager::Pnpm => format!("pnpm {script_name}{direct_suffix}"),
        // Only ever called on the Node detection branch (package.json
        // present) — Python's run command is computed separately.
        PackageManager::Unknown
        | PackageManager::Pip
        | PackageManager::Poetry
        | PackageManager::Pipenv => format!("npm run {script_name}{npm_suffix}"),
    })
}

fn detect_env_var_names(meta: &RepoMetadata) -> Vec<String> {
    let Some(env_example) = &meta.env_example else {
        return Vec::new();
    };

    let mut names = Vec::new();
    for line in env_example.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((key, _)) = trimmed.split_once('=') {
            let key = key.trim();
            if !key.is_empty() {
                names.push(key.to_string());
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::RepoFile;

    fn base_meta() -> RepoMetadata {
        RepoMetadata::default()
    }

    fn file(path: &str) -> RepoFile {
        RepoFile {
            path: path.to_string(),
            file_type: "blob".to_string(),
        }
    }

    // ---- package manager detection ----

    #[test]
    fn detects_npm_via_lockfile() {
        let mut meta = base_meta();
        meta.lockfile = Some(("package-lock.json".to_string(), "{}".to_string()));
        let stack = detect_stack(&meta);
        assert_eq!(stack.package_manager, PackageManager::Npm);
        assert_eq!(stack.install_command, Some("npm install".to_string()));
    }

    #[test]
    fn detects_yarn_via_lockfile() {
        let mut meta = base_meta();
        meta.lockfile = Some(("yarn.lock".to_string(), "".to_string()));
        let stack = detect_stack(&meta);
        assert_eq!(stack.package_manager, PackageManager::Yarn);
        assert_eq!(stack.install_command, Some("yarn install".to_string()));
    }

    #[test]
    fn detects_pnpm_via_lockfile() {
        let mut meta = base_meta();
        meta.lockfile = Some(("pnpm-lock.yaml".to_string(), "".to_string()));
        let stack = detect_stack(&meta);
        assert_eq!(stack.package_manager, PackageManager::Pnpm);
        assert_eq!(stack.install_command, Some("pnpm install".to_string()));
    }

    #[test]
    fn defaults_to_npm_when_package_json_present_but_no_lockfile() {
        let mut meta = base_meta();
        meta.package_json = Some(r#"{"name":"foo"}"#.to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.package_manager, PackageManager::Npm);
    }

    #[test]
    fn unknown_package_manager_when_nothing_present() {
        let meta = base_meta();
        let stack = detect_stack(&meta);
        assert_eq!(stack.package_manager, PackageManager::Unknown);
        assert_eq!(stack.install_command, None);
    }

    #[test]
    fn unrecognized_lockfile_falls_back_sensibly() {
        let mut meta = base_meta();
        meta.lockfile = Some(("bun.lockb".to_string(), "".to_string()));
        meta.package_json = Some(r#"{"name":"foo"}"#.to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.package_manager, PackageManager::Npm);

        let mut meta2 = base_meta();
        meta2.lockfile = Some(("bun.lockb".to_string(), "".to_string()));
        let stack2 = detect_stack(&meta2);
        assert_eq!(stack2.package_manager, PackageManager::Unknown);
    }

    // ---- framework detection ----

    #[test]
    fn detects_nextjs() {
        let mut meta = base_meta();
        meta.package_json = Some(r#"{"dependencies":{"next":"14.0.0","react":"18.0.0"}}"#.to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.framework, Framework::NextJs);
    }

    #[test]
    fn detects_vite() {
        let mut meta = base_meta();
        meta.package_json = Some(r#"{"devDependencies":{"vite":"5.0.0"}}"#.to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.framework, Framework::Vite);
    }

    #[test]
    fn detects_create_react_app() {
        let mut meta = base_meta();
        meta.package_json = Some(r#"{"dependencies":{"react-scripts":"5.0.1"}}"#.to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.framework, Framework::CreateReactApp);
    }

    #[test]
    fn detects_generic_node_when_no_known_framework() {
        let mut meta = base_meta();
        meta.package_json = Some(r#"{"dependencies":{"express":"4.0.0"}}"#.to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.framework, Framework::Node);
    }

    #[test]
    fn framework_unknown_when_no_package_json() {
        let meta = base_meta();
        let stack = detect_stack(&meta);
        assert_eq!(stack.framework, Framework::Unknown);
    }

    #[test]
    fn next_takes_priority_over_vite_and_cra() {
        let mut meta = base_meta();
        meta.package_json = Some(
            r#"{"dependencies":{"next":"14.0.0","vite":"5.0.0","react-scripts":"5.0.1"}}"#
                .to_string(),
        );
        let stack = detect_stack(&meta);
        assert_eq!(stack.framework, Framework::NextJs);
    }

    // ---- node version detection ----

    #[test]
    fn node_version_from_nvmrc_strips_v_prefix() {
        let mut meta = base_meta();
        meta.nvmrc = Some("v18.17.0\n".to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.node_version, Some("18.17.0".to_string()));
    }

    #[test]
    fn node_version_from_package_json_engines() {
        let mut meta = base_meta();
        meta.package_json = Some(r#"{"engines":{"node":">=16.0.0"}}"#.to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.node_version, Some(">=16.0.0".to_string()));
    }

    #[test]
    fn node_version_from_tool_versions() {
        let mut meta = base_meta();
        meta.tool_versions = Some("ruby 3.2.0\nnodejs 20.5.1\npython 3.11.0".to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.node_version, Some("20.5.1".to_string()));
    }

    #[test]
    fn nvmrc_takes_priority_over_engines_and_tool_versions() {
        let mut meta = base_meta();
        meta.nvmrc = Some("16".to_string());
        meta.package_json = Some(r#"{"engines":{"node":">=18.0.0"}}"#.to_string());
        meta.tool_versions = Some("nodejs 20.0.0".to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.node_version, Some("16".to_string()));
    }

    #[test]
    fn node_version_none_when_nothing_present() {
        let meta = base_meta();
        let stack = detect_stack(&meta);
        assert_eq!(stack.node_version, None);
    }

    // ---- docker flags ----

    #[test]
    fn docker_flags_reflect_presence() {
        let mut meta = base_meta();
        meta.dockerfile = Some("FROM node:18".to_string());
        meta.compose_file = Some("version: '3'".to_string());
        let stack = detect_stack(&meta);
        assert!(stack.has_dockerfile);
        assert!(stack.has_docker_compose);
    }

    #[test]
    fn docker_flags_false_when_absent() {
        let meta = base_meta();
        let stack = detect_stack(&meta);
        assert!(!stack.has_dockerfile);
        assert!(!stack.has_docker_compose);
    }

    // ---- monorepo detection ----

    #[test]
    fn monorepo_via_workspaces_array() {
        let mut meta = base_meta();
        meta.package_json = Some(r#"{"workspaces":["packages/*"]}"#.to_string());
        let stack = detect_stack(&meta);
        assert!(stack.is_monorepo);
    }

    #[test]
    fn monorepo_via_workspaces_object() {
        let mut meta = base_meta();
        meta.package_json = Some(r#"{"workspaces":{"packages":["packages/*"]}}"#.to_string());
        let stack = detect_stack(&meta);
        assert!(stack.is_monorepo);
    }

    #[test]
    fn monorepo_via_multiple_package_json_at_different_depths() {
        let mut meta = base_meta();
        meta.package_json = Some(r#"{"name":"root"}"#.to_string());
        meta.files = vec![
            file("package.json"),
            file("packages/app/package.json"),
        ];
        let stack = detect_stack(&meta);
        assert!(stack.is_monorepo);
    }

    #[test]
    fn not_monorepo_with_single_package_json() {
        let mut meta = base_meta();
        meta.package_json = Some(r#"{"name":"root"}"#.to_string());
        meta.files = vec![file("package.json")];
        let stack = detect_stack(&meta);
        assert!(!stack.is_monorepo);
    }

    #[test]
    fn not_monorepo_when_multiple_package_json_at_same_depth() {
        let mut meta = base_meta();
        meta.files = vec![
            file("apps/a/package.json"),
            file("apps/b/package.json"),
        ];
        let stack = detect_stack(&meta);
        assert!(!stack.is_monorepo);
    }

    // ---- run command detection ----

    #[test]
    fn run_command_prefers_dev_script() {
        let mut meta = base_meta();
        meta.lockfile = Some(("yarn.lock".to_string(), "".to_string()));
        meta.package_json =
            Some(r#"{"scripts":{"dev":"vite","start":"node server.js"}}"#.to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.run_command, Some("yarn dev".to_string()));
    }

    #[test]
    fn run_command_falls_back_to_start_then_serve() {
        let mut meta = base_meta();
        meta.package_json = Some(r#"{"scripts":{"start":"node server.js"}}"#.to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.run_command, Some("npm run start".to_string()));

        let mut meta2 = base_meta();
        meta2.package_json = Some(r#"{"scripts":{"serve":"http-server"}}"#.to_string());
        let stack2 = detect_stack(&meta2);
        assert_eq!(stack2.run_command, Some("npm run serve".to_string()));
    }

    #[test]
    fn run_command_none_when_no_matching_script() {
        let mut meta = base_meta();
        meta.package_json = Some(r#"{"scripts":{"test":"jest"}}"#.to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.run_command, None);
    }

    #[test]
    fn run_command_none_when_no_package_json() {
        let meta = base_meta();
        let stack = detect_stack(&meta);
        assert_eq!(stack.run_command, None);
    }

    #[test]
    fn run_command_uses_pnpm_syntax() {
        let mut meta = base_meta();
        meta.lockfile = Some(("pnpm-lock.yaml".to_string(), "".to_string()));
        meta.package_json = Some(r#"{"scripts":{"dev":"vite"}}"#.to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.run_command, Some("pnpm dev".to_string()));
    }

    // ---- Vite container-networking fix: force --host 0.0.0.0 ----
    // (Vite's dev server otherwise only binds localhost inside the
    // container, which looks healthy to Docker but is unreachable from the
    // host -- see container_runner.rs's port-reachability probe.)

    #[test]
    fn vite_with_npm_gets_double_dash_host_flag() {
        let mut meta = base_meta();
        meta.package_json = Some(
            r#"{"devDependencies":{"vite":"5.0.0"},"scripts":{"dev":"vite"}}"#.to_string(),
        );
        let stack = detect_stack(&meta);
        assert_eq!(stack.framework, Framework::Vite);
        assert_eq!(stack.run_command, Some("npm run dev -- --host 0.0.0.0".to_string()));
    }

    #[test]
    fn vite_with_yarn_gets_direct_host_flag() {
        let mut meta = base_meta();
        meta.lockfile = Some(("yarn.lock".to_string(), "".to_string()));
        meta.package_json = Some(
            r#"{"devDependencies":{"vite":"5.0.0"},"scripts":{"dev":"vite"}}"#.to_string(),
        );
        let stack = detect_stack(&meta);
        assert_eq!(stack.run_command, Some("yarn dev --host 0.0.0.0".to_string()));
    }

    #[test]
    fn vite_with_pnpm_gets_direct_host_flag() {
        let mut meta = base_meta();
        meta.lockfile = Some(("pnpm-lock.yaml".to_string(), "".to_string()));
        meta.package_json = Some(
            r#"{"devDependencies":{"vite":"5.0.0"},"scripts":{"dev":"vite"}}"#.to_string(),
        );
        let stack = detect_stack(&meta);
        assert_eq!(stack.run_command, Some("pnpm dev --host 0.0.0.0".to_string()));
    }

    #[test]
    fn non_vite_node_project_gets_no_host_flag() {
        let mut meta = base_meta();
        meta.package_json = Some(r#"{"scripts":{"dev":"node server.js"}}"#.to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.framework, Framework::Node);
        assert_eq!(stack.run_command, Some("npm run dev".to_string()));
    }

    // ---- env var parsing ----

    #[test]
    fn env_vars_parsed_with_comments_and_blank_lines() {
        let mut meta = base_meta();
        meta.env_example = Some(
            "# Database config\nDATABASE_URL=postgres://localhost\n\n# API keys\nAPI_KEY=\nSECRET_TOKEN=abc123\n\n# trailing comment"
                .to_string(),
        );
        let stack = detect_stack(&meta);
        assert_eq!(
            stack.env_var_names,
            vec![
                "DATABASE_URL".to_string(),
                "API_KEY".to_string(),
                "SECRET_TOKEN".to_string(),
            ]
        );
    }

    #[test]
    fn env_vars_empty_when_no_env_example() {
        let meta = base_meta();
        let stack = detect_stack(&meta);
        assert_eq!(stack.env_var_names, Vec::<String>::new());
    }

    #[test]
    fn env_vars_empty_when_env_example_is_only_comments() {
        let mut meta = base_meta();
        meta.env_example = Some("# just a comment\n# another one\n".to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.env_var_names, Vec::<String>::new());
    }

    // ---- degrade gracefully / never panic ----

    #[test]
    fn fully_empty_metadata_never_panics_and_has_sensible_defaults() {
        let meta = base_meta();
        let stack = detect_stack(&meta);
        assert_eq!(stack.package_manager, PackageManager::Unknown);
        assert_eq!(stack.framework, Framework::Unknown);
        assert_eq!(stack.node_version, None);
        assert!(!stack.has_dockerfile);
        assert!(!stack.has_docker_compose);
        assert!(!stack.is_monorepo);
        assert_eq!(stack.install_command, None);
        assert_eq!(stack.run_command, None);
        assert_eq!(stack.env_var_names, Vec::<String>::new());
    }

    #[test]
    fn malformed_package_json_does_not_panic() {
        let mut meta = base_meta();
        meta.package_json = Some("{ not valid json ".to_string());
        let stack = detect_stack(&meta);
        // Still a node project by presence, just can't inspect deps/scripts.
        assert_eq!(stack.framework, Framework::Node);
        assert_eq!(stack.run_command, None);
    }

    // ---- python detection ----

    #[test]
    fn detects_pip_via_requirements_txt() {
        let mut meta = base_meta();
        meta.requirements_txt = Some("flask==3.0.0\n".to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.language, Language::Python);
        assert_eq!(stack.package_manager, PackageManager::Pip);
        assert_eq!(
            stack.install_command,
            Some("pip install -r requirements.txt".to_string())
        );
    }

    #[test]
    fn detects_poetry_via_pyproject_section() {
        let mut meta = base_meta();
        meta.pyproject_toml = Some("[tool.poetry]\nname = \"app\"\n".to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.package_manager, PackageManager::Poetry);
        assert_eq!(
            stack.install_command,
            Some("poetry install --no-interaction --no-ansi".to_string())
        );
    }

    #[test]
    fn detects_pipenv_via_pipfile() {
        let mut meta = base_meta();
        meta.pipfile = Some("[packages]\nflask = \"*\"\n".to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.package_manager, PackageManager::Pipenv);
        assert_eq!(
            stack.install_command,
            Some("pipenv install --deploy --ignore-pipfile".to_string())
        );
    }

    #[test]
    fn detects_django_with_manage_py() {
        let mut meta = base_meta();
        meta.requirements_txt = Some("Django==5.0\n".to_string());
        meta.files = vec![file("manage.py")];
        let stack = detect_stack(&meta);
        assert_eq!(stack.framework, Framework::Django);
        assert_eq!(
            stack.run_command,
            Some("python manage.py runserver 0.0.0.0:8000".to_string())
        );
    }

    #[test]
    fn django_dependency_without_manage_py_is_generic_python() {
        let mut meta = base_meta();
        meta.requirements_txt = Some("Django==5.0\n".to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.framework, Framework::Python);
        assert_eq!(stack.run_command, None);
    }

    #[test]
    fn detects_flask_with_app_py_entrypoint() {
        let mut meta = base_meta();
        meta.requirements_txt = Some("flask==3.0.0\n".to_string());
        meta.files = vec![file("app.py")];
        let stack = detect_stack(&meta);
        assert_eq!(stack.framework, Framework::Flask);
        assert_eq!(
            stack.run_command,
            Some("flask --app app run --host=0.0.0.0 --port=5000".to_string())
        );
    }

    #[test]
    fn detects_fastapi_with_main_py_entrypoint() {
        let mut meta = base_meta();
        meta.requirements_txt = Some("fastapi\nuvicorn\n".to_string());
        meta.files = vec![file("main.py")];
        let stack = detect_stack(&meta);
        assert_eq!(stack.framework, Framework::FastAPI);
        assert_eq!(
            stack.run_command,
            Some("uvicorn main:app --host 0.0.0.0 --port 8000".to_string())
        );
    }

    #[test]
    fn flask_without_entrypoint_file_has_no_run_command() {
        let mut meta = base_meta();
        meta.requirements_txt = Some("flask==3.0.0\n".to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.framework, Framework::Flask);
        assert_eq!(stack.run_command, None);
    }

    #[test]
    fn procfile_web_line_takes_priority_and_is_used_verbatim() {
        let mut meta = base_meta();
        meta.requirements_txt = Some("django\n".to_string());
        meta.files = vec![file("manage.py")];
        meta.procfile = Some("web: gunicorn myapp.wsgi --bind 0.0.0.0:8000\n".to_string());
        let stack = detect_stack(&meta);
        assert_eq!(
            stack.run_command,
            Some("gunicorn myapp.wsgi --bind 0.0.0.0:8000".to_string())
        );
    }

    #[test]
    fn poetry_run_command_is_prefixed() {
        let mut meta = base_meta();
        meta.pyproject_toml = Some("[tool.poetry]\nname = \"app\"\n".to_string());
        meta.requirements_txt = Some("fastapi\n".to_string());
        meta.files = vec![file("main.py")];
        let stack = detect_stack(&meta);
        assert_eq!(
            stack.run_command,
            Some("poetry run uvicorn main:app --host 0.0.0.0 --port 8000".to_string())
        );
    }

    #[test]
    fn python_version_from_dotfile() {
        let mut meta = base_meta();
        meta.requirements_txt = Some("flask\n".to_string());
        meta.python_version_file = Some("3.12.1\n".to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.python_version, Some("3.12.1".to_string()));
    }

    #[test]
    fn python_version_from_pyproject_requires_python() {
        let mut meta = base_meta();
        meta.pyproject_toml = Some(
            "[project]\nrequires-python = \">=3.11\"\n".to_string(),
        );
        let stack = detect_stack(&meta);
        assert_eq!(stack.python_version, Some("3.11".to_string()));
    }

    #[test]
    fn python_with_no_recognized_manifest_signal_is_unknown_language() {
        let meta = base_meta();
        let stack = detect_stack(&meta);
        assert_eq!(stack.language, Language::Unknown);
    }

    // ---- static site detection ----

    #[test]
    fn html_files_with_no_manifest_detected_as_static_site() {
        let mut meta = base_meta();
        meta.files = vec![file("index.html"), file("styles.css")];
        let stack = detect_stack(&meta);
        assert_eq!(stack.language, Language::StaticSite);
        assert_eq!(stack.framework, Framework::StaticHtml);
        assert_eq!(stack.package_manager, PackageManager::Unknown);
        assert_eq!(stack.install_command, Some("true".to_string()));
        assert_eq!(
            stack.run_command,
            Some("python3 -m http.server 8080 --directory .".to_string())
        );
    }

    #[test]
    fn static_site_serves_shallowest_index_html_directory() {
        let mut meta = base_meta();
        meta.files = vec![
            file("nav.html"),
            file("project-code/index.html"),
            file("project-code/styles.css"),
        ];
        let stack = detect_stack(&meta);
        assert_eq!(stack.language, Language::StaticSite);
        assert_eq!(
            stack.run_command,
            Some("python3 -m http.server 8080 --directory project-code".to_string())
        );
    }

    #[test]
    fn static_site_falls_back_to_any_html_file_when_no_index_html() {
        let mut meta = base_meta();
        meta.files = vec![file("pages/about.html")];
        let stack = detect_stack(&meta);
        assert_eq!(stack.language, Language::StaticSite);
        assert_eq!(
            stack.run_command,
            Some("python3 -m http.server 8080 --directory pages".to_string())
        );
    }

    #[test]
    fn no_html_and_no_manifest_stays_unknown_language() {
        let mut meta = base_meta();
        meta.files = vec![file("main.go")];
        let stack = detect_stack(&meta);
        assert_eq!(stack.language, Language::Unknown);
    }

    // ---- monorepo subproject fallback ----

    #[test]
    fn subproject_root_is_carried_onto_detected_stack() {
        let mut meta = base_meta();
        meta.package_json = Some(r#"{"scripts":{"dev":"vite"}}"#.to_string());
        meta.subproject_root = Some("frontend".to_string());
        let stack = detect_stack(&meta);
        assert_eq!(stack.subproject_root, Some("frontend".to_string()));
    }
}
