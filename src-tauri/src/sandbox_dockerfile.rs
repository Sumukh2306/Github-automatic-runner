//! Synthesizes a Dockerfile for repos that don't ship their own.
//!
//! This app runs cloned (stranger's) repo code inside a locally-built Docker
//! container rather than directly on the host, so the repo's code can never
//! touch the user's real filesystem/processes. When a repo already has a
//! Dockerfile or docker-compose.yml (`stack.has_dockerfile` /
//! `stack.has_docker_compose`), that is used as-is elsewhere in the pipeline.
//! This module only handles the remaining case: no Dockerfile/compose
//! present, so we generate a minimal one from the deterministic
//! `DetectedStack` produced by `stack_detect.rs`.

use crate::types::{AppError, AppResult, DetectedStack, Framework, Language, PackageManager};

/// The port the synthesized container's dev/start server is expected to
/// listen on, based on well-known framework defaults. This is a guess used
/// only for `EXPOSE` / port-mapping purposes — it does not change what port
/// the app inside the container actually binds to.
pub fn guessed_container_port(framework: &Framework) -> u16 {
    match framework {
        Framework::Vite => 5173,
        Framework::NextJs => 3000,
        Framework::CreateReactApp => 3000,
        Framework::Node => 3000,
        Framework::Django => 8000,
        Framework::Flask => 5000,
        Framework::FastAPI => 8000,
        Framework::Python => 8000,
        Framework::StaticHtml => 8080,
        Framework::Unknown => 3000,
    }
}

/// Extracts a bare major-version numeral suitable for a `node:{tag}-slim`
/// Docker Hub image tag (those tags are majors like `18-slim`, not full
/// semver patch versions). Degrades to a safe default ("20") for anything
/// that isn't a clean leading number — including `None`, empty strings,
/// range specifiers like ">=16.0.0", and aliases like "lts" — rather than
/// ever panicking or producing an invalid tag.
fn node_major_tag(node_version: Option<&str>) -> String {
    const DEFAULT: &str = "20";

    let Some(raw) = node_version else {
        return DEFAULT.to_string();
    };

    // Strip a leading 'v' (e.g. "v18.17.0") and any non-digit prefix noise
    // (e.g. ">=16.0.0" -> "16.0.0") before looking for the leading digits.
    let trimmed = raw.trim().trim_start_matches('v');
    let digits: String = trimmed
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();

    if digits.is_empty() {
        DEFAULT.to_string()
    } else {
        digits
    }
}

/// Extracts a bare major.minor numeral suitable for a `python:{tag}-slim`
/// Docker Hub image tag. Degrades to a safe default ("3.11") for anything
/// that isn't a clean leading version — including `None`, empty strings, and
/// unparsable specifiers — rather than ever panicking or producing an
/// invalid tag.
fn python_major_tag(python_version: Option<&str>) -> String {
    const DEFAULT: &str = "3.11";

    let Some(raw) = python_version else {
        return DEFAULT.to_string();
    };

    let trimmed = raw.trim();
    let cleaned: String = trimmed
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();

    if cleaned.is_empty() || !cleaned.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return DEFAULT.to_string();
    }

    // Truncate to major.minor only — a patch-version segment (e.g. the
    // ".1" in "3.12.1") isn't meaningful for selecting a `python:*-slim`
    // Docker Hub tag, unlike Node's tags which are majors only anyway.
    let mut parts = cleaned.splitn(3, '.');
    match (parts.next(), parts.next()) {
        (Some(major), Some(minor)) if !minor.is_empty() => format!("{major}.{minor}"),
        (Some(major), _) if !major.is_empty() => major.to_string(),
        _ => DEFAULT.to_string(),
    }
}

/// Builds a minimal Dockerfile string for a repo whose stack was
/// deterministically detected but which does not ship its own
/// Dockerfile/compose file. Returns `AppError::Docker` if the stack has no
/// known install or run command, since there is nothing to containerize.
///
/// `stack.subproject_root` is `Some(dir)` when `stack` was actually detected
/// from a manifest nested in a subdirectory (see `github_fetch.rs`'s
/// monorepo fallback) -- the whole repo is still copied into the image (so
/// the subproject can see sibling directories if it reaches for them), but
/// install/run happen with that subdirectory as the working directory.
pub fn synthesize_dockerfile(stack: &DetectedStack) -> AppResult<String> {
    let install_command = stack.install_command.as_ref().ok_or_else(|| {
        AppError::Docker("no install command detected, cannot synthesize Dockerfile".to_string())
    })?;
    let run_command = stack.run_command.as_ref().ok_or_else(|| {
        AppError::Docker("no run command detected, cannot synthesize Dockerfile".to_string())
    })?;

    let port = guessed_container_port(&stack.framework);

    let base_image = match stack.language {
        Language::Python => format!("python:{}-slim", python_major_tag(stack.python_version.as_deref())),
        // `http.server` is a Python stdlib module -- reuse the same slim base
        // rather than adding a third image family just to serve static files.
        Language::StaticSite => "python:3.11-slim".to_string(),
        _ => format!("node:{}-slim", node_major_tag(stack.node_version.as_deref())),
    };

    // node:*-slim ships only npm out of the box -- yarn/pnpm need Corepack
    // (bundled since Node 16.9 but inactive by default) enabled first, or
    // their install command fails with "not found". Corepack with no pinned
    // version defaults to the latest release, which for pnpm now requires
    // `node:sqlite` (Node 22.5+) -- newer than our slim base images support,
    // so pin a known-good older major here. A repo that pins its own version
    // via package.json's "packageManager" field still overrides this default.
    let corepack_setup = match stack.package_manager {
        PackageManager::Pnpm => "RUN corepack enable && corepack prepare pnpm@9 --activate\n",
        PackageManager::Yarn => "RUN corepack enable && corepack prepare yarn@1.22.22 --activate\n",
        _ => "",
    };

    let subproject_workdir = match stack.subproject_root.as_deref() {
        Some(dir) if !dir.is_empty() && dir != "." => format!("WORKDIR /app/{dir}\n"),
        _ => String::new(),
    };

    Ok(format!(
        "FROM {base_image}\nWORKDIR /app\nCOPY . .\n{subproject_workdir}{corepack_setup}RUN {install_command}\nEXPOSE {port}\nCMD [\"sh\", \"-c\", \"{run_command}\"]\n"
    ))
}

/// Best-effort extraction of the port a repo-provided Dockerfile declares via
/// `EXPOSE`, so `run_project` doesn't have to blindly guess 3000 for every
/// non-synthesized image. Returns the first numeric port found on the first
/// `EXPOSE` line (case-insensitive instruction, per the Dockerfile spec),
/// tolerating a `/tcp` or `/udp` protocol suffix and multiple space-separated
/// ports on the same line (only the first is used). Returns `None` if there
/// is no `EXPOSE` instruction or it can't be parsed, letting the caller fall
/// back to a default.
pub fn parse_exposed_port(dockerfile_contents: &str) -> Option<u16> {
    for line in dockerfile_contents.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed
            .strip_prefix("EXPOSE")
            .or_else(|| trimmed.strip_prefix("expose"))
        else {
            continue;
        };
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            // e.g. a line like "EXPOSED_FOO" that merely starts with the same
            // letters but isn't actually the EXPOSE instruction.
            continue;
        }
        let Some(first_token) = rest.trim().split_whitespace().next() else {
            continue;
        };
        let port_part = first_token.split('/').next().unwrap_or(first_token);
        if let Ok(port) = port_part.parse::<u16>() {
            return Some(port);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::PackageManager;

    fn base_stack() -> DetectedStack {
        DetectedStack {
            language: Language::Node,
            package_manager: PackageManager::Npm,
            framework: Framework::Vite,
            node_version: Some("18.17.0".to_string()),
            python_version: None,
            has_dockerfile: false,
            has_docker_compose: false,
            is_monorepo: false,
            install_command: Some("npm install".to_string()),
            run_command: Some("npm run dev".to_string()),
            env_var_names: Vec::new(),
            subproject_root: None,
        }
    }

    // ---- guessed_container_port ----

    #[test]
    fn guessed_ports_match_framework_defaults() {
        assert_eq!(guessed_container_port(&Framework::Vite), 5173);
        assert_eq!(guessed_container_port(&Framework::NextJs), 3000);
        assert_eq!(guessed_container_port(&Framework::CreateReactApp), 3000);
        assert_eq!(guessed_container_port(&Framework::Node), 3000);
        assert_eq!(guessed_container_port(&Framework::Unknown), 3000);
    }

    // ---- synthesize_dockerfile: happy path ----

    #[test]
    fn vite_project_produces_expected_dockerfile() {
        let stack = base_stack();
        let dockerfile = synthesize_dockerfile(&stack).expect("should synthesize");

        assert!(dockerfile.contains("FROM node:18-slim"));
        assert!(dockerfile.contains("WORKDIR /app"));
        assert!(dockerfile.contains("COPY . ."));
        assert!(dockerfile.contains("RUN npm install"));
        assert!(dockerfile.contains("EXPOSE 5173"));
        assert!(dockerfile.contains("CMD [\"sh\", \"-c\", \"npm run dev\"]"));
    }

    #[test]
    fn nextjs_project_uses_port_3000() {
        let mut stack = base_stack();
        stack.framework = Framework::NextJs;
        stack.run_command = Some("npm run start".to_string());
        let dockerfile = synthesize_dockerfile(&stack).expect("should synthesize");
        assert!(dockerfile.contains("EXPOSE 3000"));
        assert!(dockerfile.contains("CMD [\"sh\", \"-c\", \"npm run start\"]"));
    }

    #[test]
    fn pnpm_project_enables_corepack_before_install() {
        let mut stack = base_stack();
        stack.package_manager = PackageManager::Pnpm;
        stack.install_command = Some("pnpm install".to_string());
        let dockerfile = synthesize_dockerfile(&stack).expect("should synthesize");

        let corepack_pos = dockerfile.find("RUN corepack enable").expect("corepack step present");
        let install_pos = dockerfile.find("RUN pnpm install").expect("install step present");
        assert!(corepack_pos < install_pos);
        // Pinned to an older major -- corepack's unpinned default fetches the
        // latest pnpm, which now requires node:sqlite (Node 22.5+), newer
        // than our node:*-slim base images support.
        assert!(dockerfile.contains("corepack prepare pnpm@9 --activate"));
    }

    #[test]
    fn yarn_project_enables_corepack_before_install() {
        let mut stack = base_stack();
        stack.package_manager = PackageManager::Yarn;
        stack.install_command = Some("yarn install".to_string());
        let dockerfile = synthesize_dockerfile(&stack).expect("should synthesize");

        let corepack_pos = dockerfile.find("RUN corepack enable").expect("corepack step present");
        let install_pos = dockerfile.find("RUN yarn install").expect("install step present");
        assert!(corepack_pos < install_pos);
        assert!(dockerfile.contains("corepack prepare yarn@1.22.22 --activate"));
    }

    #[test]
    fn npm_project_does_not_enable_corepack() {
        let stack = base_stack();
        let dockerfile = synthesize_dockerfile(&stack).expect("should synthesize");
        assert!(!dockerfile.contains("corepack"));
    }

    // ---- synthesize_dockerfile: error paths ----

    #[test]
    fn missing_install_command_returns_err() {
        let mut stack = base_stack();
        stack.install_command = None;
        let result = synthesize_dockerfile(&stack);
        assert!(matches!(result, Err(AppError::Docker(_))));
    }

    #[test]
    fn missing_run_command_returns_err() {
        let mut stack = base_stack();
        stack.run_command = None;
        let result = synthesize_dockerfile(&stack);
        assert!(matches!(result, Err(AppError::Docker(_))));
    }

    #[test]
    fn missing_both_commands_returns_err() {
        let mut stack = base_stack();
        stack.install_command = None;
        stack.run_command = None;
        let result = synthesize_dockerfile(&stack);
        assert!(matches!(result, Err(AppError::Docker(_))));
    }

    // ---- node_major_tag: degrade gracefully / never panic ----

    #[test]
    fn node_major_tag_full_semver() {
        assert_eq!(node_major_tag(Some("18.17.0")), "18");
    }

    #[test]
    fn node_major_tag_bare_major() {
        assert_eq!(node_major_tag(Some("18")), "18");
    }

    #[test]
    fn node_major_tag_range_specifier() {
        assert_eq!(node_major_tag(Some(">=16.0.0")), "16");
    }

    #[test]
    fn node_major_tag_lts_alias_defaults() {
        assert_eq!(node_major_tag(Some("lts")), "20");
    }

    #[test]
    fn node_major_tag_none_defaults() {
        assert_eq!(node_major_tag(None), "20");
    }

    #[test]
    fn node_major_tag_empty_string_defaults() {
        assert_eq!(node_major_tag(Some("")), "20");
    }

    #[test]
    fn node_major_tag_leading_v_prefix() {
        assert_eq!(node_major_tag(Some("v20.5.1")), "20");
    }

    // ---- parse_exposed_port ----

    #[test]
    fn parse_exposed_port_simple() {
        assert_eq!(parse_exposed_port("FROM node:20\nEXPOSE 8080\nCMD [\"node\", \"a\"]\n"), Some(8080));
    }

    #[test]
    fn parse_exposed_port_with_protocol_suffix() {
        assert_eq!(parse_exposed_port("EXPOSE 8080/tcp"), Some(8080));
    }

    #[test]
    fn parse_exposed_port_multiple_ports_takes_first() {
        assert_eq!(parse_exposed_port("EXPOSE 8080 9000"), Some(8080));
    }

    #[test]
    fn parse_exposed_port_lowercase_instruction() {
        assert_eq!(parse_exposed_port("expose 4321"), Some(4321));
    }

    #[test]
    fn parse_exposed_port_none_when_missing() {
        assert_eq!(parse_exposed_port("FROM node:20\nCMD [\"node\", \"a\"]\n"), None);
    }

    #[test]
    fn parse_exposed_port_ignores_lookalike_instruction() {
        assert_eq!(parse_exposed_port("EXPOSED_BY_MISTAKE 8080"), None);
    }

    // ---- python ----

    fn python_stack() -> DetectedStack {
        DetectedStack {
            language: Language::Python,
            package_manager: PackageManager::Pip,
            framework: Framework::Flask,
            node_version: None,
            python_version: Some("3.12.1".to_string()),
            has_dockerfile: false,
            has_docker_compose: false,
            is_monorepo: false,
            install_command: Some("pip install -r requirements.txt".to_string()),
            run_command: Some("flask --app app run --host=0.0.0.0 --port=5000".to_string()),
            env_var_names: Vec::new(),
            subproject_root: None,
        }
    }

    #[test]
    fn python_project_produces_python_base_image() {
        let stack = python_stack();
        let dockerfile = synthesize_dockerfile(&stack).expect("should synthesize");
        assert!(dockerfile.contains("FROM python:3.12-slim"));
        assert!(dockerfile.contains("RUN pip install -r requirements.txt"));
        assert!(dockerfile.contains("EXPOSE 5000"));
        assert!(dockerfile.contains("flask --app app run --host=0.0.0.0 --port=5000"));
    }

    #[test]
    fn django_and_fastapi_use_port_8000() {
        assert_eq!(guessed_container_port(&Framework::Django), 8000);
        assert_eq!(guessed_container_port(&Framework::FastAPI), 8000);
        assert_eq!(guessed_container_port(&Framework::Python), 8000);
        assert_eq!(guessed_container_port(&Framework::Flask), 5000);
    }

    #[test]
    fn python_major_tag_full_version() {
        assert_eq!(python_major_tag(Some("3.12.1")), "3.12");
    }

    #[test]
    fn python_major_tag_defaults_when_missing() {
        assert_eq!(python_major_tag(None), "3.11");
        assert_eq!(python_major_tag(Some("")), "3.11");
    }

    #[test]
    fn static_site_produces_http_server_dockerfile() {
        let mut stack = base_stack();
        stack.language = Language::StaticSite;
        stack.framework = Framework::StaticHtml;
        stack.package_manager = PackageManager::Unknown;
        stack.install_command = Some("true".to_string());
        stack.run_command = Some("python3 -m http.server 8080 --directory project-code".to_string());
        let dockerfile = synthesize_dockerfile(&stack).expect("should synthesize");
        assert!(dockerfile.contains("FROM python:3.11-slim"));
        assert!(dockerfile.contains("EXPOSE 8080"));
        assert!(dockerfile.contains("python3 -m http.server 8080 --directory project-code"));
        assert!(!dockerfile.contains("corepack"));
    }

    #[test]
    fn subproject_root_adds_workdir_before_install() {
        let mut stack = base_stack();
        stack.subproject_root = Some("frontend".to_string());
        let dockerfile = synthesize_dockerfile(&stack).expect("should synthesize");
        let workdir_pos = dockerfile.find("WORKDIR /app/frontend").expect("subproject WORKDIR present");
        let install_pos = dockerfile.find("RUN npm install").expect("install step present");
        assert!(workdir_pos < install_pos);
    }

    #[test]
    fn no_subproject_root_has_single_workdir() {
        let stack = base_stack();
        let dockerfile = synthesize_dockerfile(&stack).expect("should synthesize");
        assert_eq!(dockerfile.matches("WORKDIR").count(), 1);
    }
}
