// Deterministic runnability classifier.
//
// Pipeline position: stack_detect -> classify -> (node_runtime + docker_bridge) -> process_runner
//                                             \-> guide_gen
//
// Precedence (see design doc / task spec):
//   1. DockerGate  — routing decision about HOW to run (docker vs node), independent of env vars.
//   2. Red         — unrunnable or unsafe (paid/third-party creds, unknown stack).
//   3. Yellow      — env vars referenced but plausibly safe to fill with placeholders.
//   4. Green       — default: nothing to configure, safe to auto-run.

use crate::types::{Classification, DetectedStack, DockerStatus, Framework, Language, PackageManager, RepoMetadata, RunnabilityClass};

/// Case-insensitive keyword fragments (matched against env var NAMES only) that
/// signal a real paid/third-party service credential is required.
const PAID_SERVICE_KEYWORDS: &[&str] = &[
    "STRIPE",
    "OPENAI",
    "ANTHROPIC",
    "AWS_SECRET",
    "AWS_ACCESS",
    "TWILIO",
    "SENDGRID",
];

fn is_paid_service_var(name: &str) -> bool {
    let upper = name.to_uppercase();
    PAID_SERVICE_KEYWORDS.iter().any(|kw| upper.contains(kw))
}

pub fn classify(
    meta: &RepoMetadata,
    stack: &DetectedStack,
    docker: Option<&DockerStatus>,
) -> Classification {
    // 1. DockerGate — checked first and independently of env vars, since the
    // presence of a compose file / Dockerfile changes the run mechanism itself.
    if stack.has_docker_compose || stack.has_dockerfile {
        let mut reasons = Vec::new();
        if stack.has_docker_compose {
            reasons.push("docker-compose.yml found — this project is run via Docker Compose.".to_string());
        } else {
            reasons.push("Dockerfile found — this project is run via Docker.".to_string());
        }

        match docker {
            Some(status) if !status.installed => {
                reasons.push(format!(
                    "Docker is not installed on this machine — install it from {} before running.",
                    status.install_url
                ));
            }
            Some(status) if !status.daemon_running => {
                reasons.push(
                    "Docker is installed but the daemon isn't running — start Docker Desktop and try again."
                        .to_string(),
                );
            }
            Some(_) => {
                reasons.push("Docker is installed and running — ready to auto-run.".to_string());
            }
            None => {
                reasons.push(
                    "Docker installation status is unknown — it will need to be checked before auto-run."
                        .to_string(),
                );
            }
        }

        return Classification {
            class: RunnabilityClass::DockerGate,
            reasons,
            missing_env_vars: stack.env_var_names.clone(),
        };
    }

    // 2. Red — unsafe (paid/third-party creds) or fundamentally unrunnable.
    let paid_vars: Vec<String> = stack
        .env_var_names
        .iter()
        .filter(|name| is_paid_service_var(name))
        .cloned()
        .collect();

    if !paid_vars.is_empty() {
        let reasons = paid_vars
            .iter()
            .map(|v| {
                format!(
                    "Requires {v} — looks like a real paid API key/service credential, not safe to auto-run."
                )
            })
            .collect();
        return Classification {
            class: RunnabilityClass::Red,
            reasons,
            missing_env_vars: paid_vars,
        };
    }

    // A static site has no package manager by definition -- that's not a
    // sign it's unrunnable, it just needs a file server instead of an
    // install/run command.
    if stack.package_manager == PackageManager::Unknown && stack.language != Language::StaticSite {
        return Classification {
            class: RunnabilityClass::Red,
            reasons: vec![
                "Could not determine a package manager for this project and no Dockerfile is present — nothing we know how to run.".to_string(),
            ],
            missing_env_vars: Vec::new(),
        };
    }

    if stack.language != Language::Unknown && stack.framework == Framework::Unknown {
        return Classification {
            class: RunnabilityClass::Red,
            reasons: vec![
                "A project manifest is present but the framework/run pattern couldn't be recognized — unsupported stack.".to_string(),
            ],
            missing_env_vars: Vec::new(),
        };
    }

    if stack.install_command.is_none() || stack.run_command.is_none() {
        return Classification {
            class: RunnabilityClass::Red,
            reasons: vec![
                "Could not determine an install/run command for this project — nothing we know how to run.".to_string(),
            ],
            missing_env_vars: Vec::new(),
        };
    }

    // A repo where the chosen manifest lives in a subdirectory (e.g. a
    // frontend/+backend/ monorepo) only ever gets that one subproject run —
    // say so up front, and name the other part(s) that were found but not
    // chosen (see `github_fetch.rs`'s `rank_nested_manifest`) rather than
    // implying nothing else was detected.
    let subproject_note = stack.subproject_root.as_deref().map(|dir| {
        if meta.subproject_alternatives.is_empty() {
            format!(
                "This repo has multiple parts — only `{dir}/` could be auto-detected and will be run. Any other part (e.g. a separate backend) wasn't recognized and may need manual setup; check that part's own README."
            )
        } else {
            let others = meta
                .subproject_alternatives
                .iter()
                .map(|d| format!("`{d}/`"))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "This repo has multiple parts — running `{dir}/`. It also has {others}, which won't be auto-run and may need manual setup; check that part's own README."
            )
        }
    });

    // 3. Yellow — env vars referenced, but nothing that looks like a paid/private service.
    if !stack.env_var_names.is_empty() {
        let mut reasons: Vec<String> = stack
            .env_var_names
            .iter()
            .map(|v| format!("Requires {v} — will be auto-run with a placeholder value; related features may not work."))
            .collect();
        if meta.env_example.is_some() {
            reasons.push(
                ".env.example is present — the project documented what it needs, a positive sign.".to_string(),
            );
        }
        reasons.extend(subproject_note.clone());
        return Classification {
            class: RunnabilityClass::Yellow,
            reasons,
            missing_env_vars: stack.env_var_names.clone(),
        };
    }

    // 4. Green — default: nothing to configure, safe to run.
    let reason = if stack.language == Language::StaticSite {
        "Plain HTML/CSS/JS with no package manager or build step — served as-is, safe to run automatically.".to_string()
    } else if meta.package_json.is_none() {
        "No package.json found — nothing to configure, safe to run automatically.".to_string()
    } else {
        "No environment variables required — safe to run automatically.".to_string()
    };

    let mut reasons = vec![reason];
    reasons.extend(subproject_note);

    Classification {
        class: RunnabilityClass::Green,
        reasons,
        missing_env_vars: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::RepoFile;

    fn base_meta() -> RepoMetadata {
        RepoMetadata {
            owner: "octocat".to_string(),
            repo: "hello-world".to_string(),
            default_branch: "main".to_string(),
            clone_url: "https://github.com/octocat/hello-world.git".to_string(),
            files: vec![RepoFile {
                path: "package.json".to_string(),
                file_type: "blob".to_string(),
            }],
            readme: None,
            package_json: Some("{\"name\":\"hello-world\"}".to_string()),
            lockfile: None,
            env_example: None,
            dockerfile: None,
            compose_file: None,
            nvmrc: None,
            tool_versions: None,
            requirements_txt: None,
            pyproject_toml: None,
            pipfile: None,
            procfile: None,
            python_version_file: None,
            subproject_root: None,
            subproject_alternatives: Vec::new(),
        }
    }

    fn base_stack() -> DetectedStack {
        DetectedStack {
            language: Language::Node,
            package_manager: PackageManager::Npm,
            framework: Framework::Vite,
            node_version: None,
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

    #[test]
    fn pure_green_case() {
        let meta = base_meta();
        let stack = base_stack();
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Green);
        assert!(result.missing_env_vars.is_empty());
        assert!(!result.reasons.is_empty());
    }

    #[test]
    fn green_case_no_package_json() {
        let mut meta = base_meta();
        meta.package_json = None;
        let stack = base_stack();
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Green);
        assert!(result.missing_env_vars.is_empty());
    }

    #[test]
    fn yellow_with_benign_env_vars() {
        let mut meta = base_meta();
        meta.env_example = Some("PORT=3000\nNODE_ENV=development\n".to_string());
        let mut stack = base_stack();
        stack.env_var_names = vec!["PORT".to_string(), "NODE_ENV".to_string()];
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Yellow);
        assert_eq!(result.missing_env_vars, vec!["PORT".to_string(), "NODE_ENV".to_string()]);
        assert!(result.reasons.iter().any(|r| r.contains(".env.example")));
    }

    #[test]
    fn yellow_database_url_alone_is_not_red() {
        let meta = base_meta();
        let mut stack = base_stack();
        stack.env_var_names = vec!["DATABASE_URL".to_string()];
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Yellow);
        assert_eq!(result.missing_env_vars, vec!["DATABASE_URL".to_string()]);
    }

    #[test]
    fn red_with_openai_api_key() {
        let meta = base_meta();
        let mut stack = base_stack();
        stack.env_var_names = vec!["OPENAI_API_KEY".to_string(), "PORT".to_string()];
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Red);
        assert_eq!(result.missing_env_vars, vec!["OPENAI_API_KEY".to_string()]);
        assert!(result.reasons.iter().any(|r| r.contains("OPENAI_API_KEY")));
    }

    #[test]
    fn red_database_url_combined_with_stripe() {
        let meta = base_meta();
        let mut stack = base_stack();
        stack.env_var_names = vec!["DATABASE_URL".to_string(), "STRIPE_SECRET_KEY".to_string()];
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Red);
        // Only the paid-signal var should be listed as the triggering var.
        assert_eq!(result.missing_env_vars, vec!["STRIPE_SECRET_KEY".to_string()]);
    }

    #[test]
    fn docker_gate_with_compose_file_no_docker_status() {
        let meta = base_meta();
        let mut stack = base_stack();
        stack.has_docker_compose = true;
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::DockerGate);
        assert!(result.reasons.iter().any(|r| r.contains("unknown")));
    }

    #[test]
    fn docker_gate_with_compose_file_docker_installed_and_running() {
        let meta = base_meta();
        let mut stack = base_stack();
        stack.has_docker_compose = true;
        let docker = DockerStatus {
            installed: true,
            daemon_running: true,
            install_url: "https://docker.com".to_string(),
        };
        let result = classify(&meta, &stack, Some(&docker));
        assert_eq!(result.class, RunnabilityClass::DockerGate);
        assert!(result.reasons.iter().any(|r| r.contains("ready to auto-run")));
    }

    #[test]
    fn docker_gate_with_compose_file_docker_not_installed() {
        let meta = base_meta();
        let mut stack = base_stack();
        stack.has_docker_compose = true;
        let docker = DockerStatus {
            installed: false,
            daemon_running: false,
            install_url: "https://docker.com".to_string(),
        };
        let result = classify(&meta, &stack, Some(&docker));
        assert_eq!(result.class, RunnabilityClass::DockerGate);
        assert!(result.reasons.iter().any(|r| r.contains("not installed")));
    }

    #[test]
    fn docker_gate_takes_precedence_over_red_env_vars() {
        let meta = base_meta();
        let mut stack = base_stack();
        stack.has_dockerfile = true;
        stack.env_var_names = vec!["OPENAI_API_KEY".to_string()];
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::DockerGate);
    }

    #[test]
    fn unknown_unrunnable_stack() {
        let meta = base_meta();
        let mut stack = base_stack();
        stack.package_manager = PackageManager::Unknown;
        stack.has_dockerfile = false;
        stack.has_docker_compose = false;
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Red);
    }

    #[test]
    fn missing_run_command_is_red_even_without_package_json() {
        let mut meta = base_meta();
        meta.package_json = None;
        let mut stack = base_stack();
        stack.run_command = None;
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Red);
    }

    #[test]
    fn missing_install_command_is_red() {
        let mut meta = base_meta();
        meta.package_json = None;
        let mut stack = base_stack();
        stack.install_command = None;
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Red);
    }

    #[test]
    fn unknown_framework_with_package_json_is_red() {
        let meta = base_meta();
        let mut stack = base_stack();
        stack.framework = Framework::Unknown;
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Red);
    }

    // ---- python ----

    fn python_stack() -> DetectedStack {
        DetectedStack {
            language: crate::types::Language::Python,
            package_manager: PackageManager::Pip,
            framework: Framework::Flask,
            node_version: None,
            python_version: None,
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
    fn python_green_case() {
        let meta = base_meta();
        let stack = python_stack();
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Green);
    }

    #[test]
    fn python_red_with_openai_api_key() {
        let meta = base_meta();
        let mut stack = python_stack();
        stack.env_var_names = vec!["OPENAI_API_KEY".to_string()];
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Red);
    }

    #[test]
    fn python_unrecognized_framework_is_red() {
        let meta = base_meta();
        let mut stack = python_stack();
        stack.framework = Framework::Unknown;
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Red);
    }

    #[test]
    fn python_missing_run_command_is_red() {
        let meta = base_meta();
        let mut stack = python_stack();
        stack.run_command = None;
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Red);
    }

    #[test]
    fn static_site_with_no_package_manager_is_green_not_red() {
        let meta = base_meta();
        let mut stack = base_stack();
        stack.language = Language::StaticSite;
        stack.framework = Framework::StaticHtml;
        stack.package_manager = PackageManager::Unknown;
        stack.install_command = Some("true".to_string());
        stack.run_command = Some("python3 -m http.server 8080 --directory .".to_string());
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Green);
    }

    #[test]
    fn subproject_root_adds_partial_detection_note_without_changing_class() {
        let meta = base_meta();
        let mut stack = base_stack();
        stack.subproject_root = Some("frontend".to_string());
        let result = classify(&meta, &stack, None);
        assert_eq!(result.class, RunnabilityClass::Green);
        assert!(result.reasons.iter().any(|r| r.contains("frontend/")));
    }
}
