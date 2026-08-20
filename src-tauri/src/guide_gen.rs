// Template-based, non-technical guide generator.
//
// Given the deterministic outputs of `stack_detect` and `classify` (plus an
// optional Docker status), produce a plain-English `Guide` that a
// non-technical user can read to understand what is about to happen (or, in
// the cases the app can't safely auto-run, what to do next). No LLM call
// lives here — this is the always-available fallback path, and it must work
// standalone with zero external dependencies.

use crate::types::{
    Classification, DetectedStack, DockerStatus, Framework, Guide, RepoMetadata, RunnabilityClass,
};

const DEFAULT_DOCKER_INSTALL_URL: &str = "https://www.docker.com/products/docker-desktop/";

/// One or two plain sentences describing what kind of project this is,
/// derived from the detected framework.
fn project_description(stack: &DetectedStack) -> &'static str {
    match stack.framework {
        Framework::Vite => "a fast, modern frontend web app",
        Framework::NextJs => "a React-based web app that also has some server-side code",
        Framework::CreateReactApp => "a classic React web app",
        Framework::Node => "a JavaScript project",
        Framework::Django => "a Python web app built with Django",
        Framework::Flask => "a Python web app built with Flask",
        Framework::FastAPI => "a Python web app built with FastAPI",
        Framework::Python => "a Python project",
        Framework::StaticHtml => "a plain HTML/CSS/JS site with no build step",
        Framework::Unknown => "a software project",
    }
}

/// Plain-English description of the install step, naming the actual detected
/// command (e.g. "this is what 'npm install' means", "this is what 'pip
/// install' means") instead of assuming npm.
fn install_step_description(stack: &DetectedStack) -> String {
    match stack.install_command.as_deref() {
        Some(cmd) => {
            let tool = cmd.split_whitespace().next().unwrap_or("the install command");
            format!("this is what '{tool} install' means")
        }
        None => "the project's dependencies".to_string(),
    }
}

fn repo_label(meta: &RepoMetadata) -> String {
    if meta.owner.is_empty() && meta.repo.is_empty() {
        "This project".to_string()
    } else {
        format!("\"{}/{}\"", meta.owner, meta.repo)
    }
}

pub fn generate_guide(
    meta: &RepoMetadata,
    stack: &DetectedStack,
    classification: &Classification,
    docker: Option<&DockerStatus>,
) -> Guide {
    match classification.class {
        RunnabilityClass::Green => generate_green(meta, stack, classification),
        RunnabilityClass::Yellow => generate_yellow(meta, stack, classification),
        RunnabilityClass::DockerGate => generate_docker_gate(meta, stack, classification, docker),
        RunnabilityClass::Red => generate_red(meta, stack, classification),
    }
}

fn generate_green(meta: &RepoMetadata, stack: &DetectedStack, classification: &Classification) -> Guide {
    let desc = project_description(stack);
    let label = repo_label(meta);

    let summary = format!(
        "{label} looks like {desc}. It doesn't need any special setup or secret keys, so we can download it, build it inside a small isolated container on your computer, and get it running for you automatically, then open it in your web browser."
    );

    let steps = vec![
        "1. We'll download a copy of the project onto your computer.".to_string(),
        format!(
            "2. We'll build it inside a small isolated container (a sealed-off mini-computer just for this project, so its code never touches your files or other programs directly) and install the small pieces of code it depends on ({}, if we detected one — grabbing all the building blocks the project needs to work).",
            install_step_description(stack)
        ),
        "3. We'll start the container and open the project automatically in your web browser.".to_string(),
        "4. If anything goes wrong, we'll show you a plain-English message instead of a technical error.".to_string(),
    ];

    Guide {
        title: "This project should run automatically".to_string(),
        summary,
        steps,
        class: classification.class.clone(),
    }
}

fn generate_yellow(meta: &RepoMetadata, stack: &DetectedStack, classification: &Classification) -> Guide {
    let desc = project_description(stack);
    let label = repo_label(meta);

    let var_list = if classification.missing_env_vars.is_empty() {
        "some configuration values".to_string()
    } else {
        classification.missing_env_vars.join(", ")
    };

    let summary = format!(
        "{label} looks like {desc}. This project expects some configuration values (called 'environment variables' — settings a program reads when it starts, kept separate from the code) named: {var_list}. We'll try running it with placeholder values, but some features that depend on these might not work correctly until you provide real ones."
    );

    let steps = vec![
        "1. We'll download a copy of the project onto your computer.".to_string(),
        format!(
            "2. We'll build it inside a small isolated container (a sealed-off mini-computer just for this project, so its code never touches your files or other programs directly) and install the small pieces of code it depends on ({}).",
            install_step_description(stack)
        ),
        "3. An 'environment variable' is just a named setting a program reads when it starts, like a name tag with a value on it (for example, a website address or a password).".to_string(),
        format!("4. We'll fill in placeholder values for: {var_list}, so the project can at least start up."),
        "5. Normally, a project's README file (its instruction manual, usually shown on its GitHub page) would tell you where to get the real values — worth checking there if something doesn't work.".to_string(),
        "6. We'll start the container and open the project in your web browser automatically.".to_string(),
    ];

    Guide {
        title: "This project should run, with some placeholders".to_string(),
        summary,
        steps,
        class: classification.class.clone(),
    }
}

fn generate_docker_gate(
    meta: &RepoMetadata,
    stack: &DetectedStack,
    classification: &Classification,
    docker: Option<&DockerStatus>,
) -> Guide {
    let desc = project_description(stack);
    let label = repo_label(meta);

    let running = docker.map(|d| d.daemon_running).unwrap_or(false);

    if running {
        let summary = format!(
            "{label} looks like {desc}. It ships its own Docker instructions — a tool that packages an app together with everything it needs, so it can run consistently on any computer. Docker is already installed and ready on your computer, so we can build and start everything for you automatically, using the project's own instructions."
        );
        let steps = vec![
            "1. We'll download a copy of the project onto your computer.".to_string(),
            "2. Docker (the tool that packages this app with everything it needs) will build and start the project's pieces for you, using the Dockerfile the project's own author already provided.".to_string(),
            "3. We'll wait for it to finish starting up.".to_string(),
            "4. We'll open it automatically in your web browser.".to_string(),
        ];
        Guide {
            title: "This project runs using Docker (already set up)".to_string(),
            summary,
            steps,
            class: classification.class.clone(),
        }
    } else {
        let install_url = docker
            .map(|d| d.install_url.clone())
            .unwrap_or_else(|| DEFAULT_DOCKER_INSTALL_URL.to_string());

        let summary = format!(
            "{label} looks like {desc}. It needs a tool called Docker to run — Docker is a free program that packages an app together with everything it needs, so it runs the same way on any computer. This is a one-time setup step, not something wrong with what you did — once Docker is installed, we can run this project (and any future one that needs it) automatically."
        );

        let steps = vec![
            "1. This project needs a free program called Docker to run — think of it as a container that carries the app along with everything it needs, already set up correctly.".to_string(),
            "2. You'll need to install Docker once on your computer. It's free and only takes a few minutes.".to_string(),
            format!("3. Go to this page to download it: {install_url}"),
            "4. Open the installer, follow its prompts, and let it finish setting up (it may ask you to restart your computer).".to_string(),
            "5. Once Docker is installed and running, come back here and paste the project's link again — we'll take it from there.".to_string(),
            "6. This is a one-time setup step, not something wrong with what you did — most projects won't need this at all.".to_string(),
        ];

        Guide {
            title: "One-time setup needed: install Docker".to_string(),
            summary,
            steps,
            class: classification.class.clone(),
        }
    }
}

fn generate_red(meta: &RepoMetadata, _stack: &DetectedStack, classification: &Classification) -> Guide {
    let label = repo_label(meta);

    let reasons_plain: Vec<String> = if classification.reasons.is_empty() {
        vec!["It relies on something we can't safely set up automatically (like a paid outside service or a private secret key).".to_string()]
    } else {
        classification
            .reasons
            .iter()
            .map(|r| format!("- {r}"))
            .collect()
    };

    let summary = format!(
        "{label} can't be run automatically right now. That's usually not a problem with the project — it just needs something (like an account, a secret key, or a paid outside service) that we can't safely guess or create for you."
    );

    let mut steps = vec![
        "1. Here's why we can't start this one automatically:".to_string(),
    ];
    steps.extend(reasons_plain);
    steps.push(
        "2. A 'secret key' (sometimes called an API key) is like a password that proves you're allowed to use someone else's paid service — we never guess or generate these for you, for your safety.".to_string(),
    );
    steps.push(
        "3. Check the project's README file on its GitHub page — that's usually the instruction manual the original author wrote, and it often explains what accounts or keys you need."
            .to_string(),
    );
    steps.push(
        "4. If a colleague or friend shared this link with you, it's worth asking them how they got it running — they may already have the right credentials or setup steps."
            .to_string(),
    );
    steps.push(
        "5. None of this means you did anything wrong — some projects just need extra pieces that only a person can safely provide.".to_string(),
    );

    Guide {
        title: "This project needs manual setup".to_string(),
        summary,
        steps,
        class: classification.class.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{PackageManager, RunnabilityClass};

    fn base_meta() -> RepoMetadata {
        RepoMetadata {
            owner: "someone".to_string(),
            repo: "cool-app".to_string(),
            default_branch: "main".to_string(),
            clone_url: "https://github.com/someone/cool-app.git".to_string(),
            files: vec![],
            readme: None,
            package_json: None,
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

    fn base_stack(framework: Framework) -> DetectedStack {
        DetectedStack {
            language: crate::types::Language::Node,
            package_manager: PackageManager::Npm,
            framework,
            node_version: None,
            python_version: None,
            has_dockerfile: false,
            has_docker_compose: false,
            is_monorepo: false,
            install_command: Some("npm install".to_string()),
            run_command: Some("npm run dev".to_string()),
            env_var_names: vec![],
            subproject_root: None,
        }
    }

    fn assert_basic_shape(guide: &Guide) {
        assert!(!guide.title.is_empty());
        assert!(guide.title.len() < 60);
        assert!(!guide.summary.is_empty());
        assert!(!guide.steps.is_empty());
        assert!(guide.steps.len() <= 8);
    }

    #[test]
    fn test_green_guide() {
        let meta = base_meta();
        let stack = base_stack(Framework::Vite);
        let classification = Classification {
            class: RunnabilityClass::Green,
            reasons: vec![],
            missing_env_vars: vec![],
        };
        let guide = generate_guide(&meta, &stack, &classification, None);
        assert_basic_shape(&guide);
        assert_eq!(guide.class, RunnabilityClass::Green);
        assert!(guide.summary.to_lowercase().contains("frontend"));
    }

    #[test]
    fn test_yellow_guide_lists_env_vars() {
        let meta = base_meta();
        let stack = base_stack(Framework::NextJs);
        let classification = Classification {
            class: RunnabilityClass::Yellow,
            reasons: vec!["missing env vars".to_string()],
            missing_env_vars: vec!["API_URL".to_string(), "PORT".to_string()],
        };
        let guide = generate_guide(&meta, &stack, &classification, None);
        assert_basic_shape(&guide);
        assert_eq!(guide.class, RunnabilityClass::Yellow);
        assert!(guide.summary.contains("API_URL"));
        assert!(guide.summary.contains("PORT"));
        assert!(guide
            .steps
            .iter()
            .any(|s| s.to_lowercase().contains("environment variable")));
    }

    #[test]
    fn test_docker_gate_running() {
        let meta = base_meta();
        let stack = base_stack(Framework::Node);
        let classification = Classification {
            class: RunnabilityClass::DockerGate,
            reasons: vec![],
            missing_env_vars: vec![],
        };
        let docker = DockerStatus {
            installed: true,
            daemon_running: true,
            install_url: DEFAULT_DOCKER_INSTALL_URL.to_string(),
        };
        let guide = generate_guide(&meta, &stack, &classification, Some(&docker));
        assert_basic_shape(&guide);
        assert_eq!(guide.class, RunnabilityClass::DockerGate);
        assert!(guide.summary.contains("Docker"));
    }

    #[test]
    fn test_docker_gate_not_running_includes_install_url() {
        let meta = base_meta();
        let stack = base_stack(Framework::Node);
        let classification = Classification {
            class: RunnabilityClass::DockerGate,
            reasons: vec![],
            missing_env_vars: vec![],
        };
        let docker = DockerStatus {
            installed: false,
            daemon_running: false,
            install_url: DEFAULT_DOCKER_INSTALL_URL.to_string(),
        };
        let guide = generate_guide(&meta, &stack, &classification, Some(&docker));
        assert_basic_shape(&guide);
        assert!(guide
            .steps
            .iter()
            .any(|s| s.contains(DEFAULT_DOCKER_INSTALL_URL)));
    }

    #[test]
    fn test_docker_gate_none_status_uses_default_install_url() {
        let meta = base_meta();
        let stack = base_stack(Framework::Node);
        let classification = Classification {
            class: RunnabilityClass::DockerGate,
            reasons: vec![],
            missing_env_vars: vec![],
        };
        let guide = generate_guide(&meta, &stack, &classification, None);
        assert_basic_shape(&guide);
        assert!(guide
            .steps
            .iter()
            .any(|s| s.contains(DEFAULT_DOCKER_INSTALL_URL)));
    }

    #[test]
    fn test_red_guide_explains_reasons() {
        let meta = base_meta();
        let stack = base_stack(Framework::Unknown);
        let classification = Classification {
            class: RunnabilityClass::Red,
            reasons: vec![
                "This project needs a real account and secret key for a paid service called Stripe (used for payments).".to_string(),
            ],
            missing_env_vars: vec!["STRIPE_SECRET_KEY".to_string()],
        };
        let guide = generate_guide(&meta, &stack, &classification, None);
        assert_basic_shape(&guide);
        assert_eq!(guide.class, RunnabilityClass::Red);
        assert!(guide.steps.iter().any(|s| s.contains("Stripe")));
        assert!(guide.summary.to_lowercase().contains("readme") || guide
            .steps
            .iter()
            .any(|s| s.to_lowercase().contains("readme")));
    }

    #[test]
    fn test_green_guide_for_flask_mentions_pip_not_npm() {
        let meta = base_meta();
        let mut stack = base_stack(Framework::Flask);
        stack.install_command = Some("pip install -r requirements.txt".to_string());
        let classification = Classification {
            class: RunnabilityClass::Green,
            reasons: vec![],
            missing_env_vars: vec![],
        };
        let guide = generate_guide(&meta, &stack, &classification, None);
        assert_basic_shape(&guide);
        assert!(guide.summary.to_lowercase().contains("python"));
        assert!(guide.steps.iter().any(|s| s.contains("'pip install'")));
        assert!(!guide.steps.iter().any(|s| s.contains("npm")));
    }
}
