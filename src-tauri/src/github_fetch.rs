// Fetches repository metadata (default branch, file tree, and a handful of
// well-known files) from the public GitHub REST API. No cloning happens here
// — that's a later stage in the pipeline (see types.rs header comment).

use crate::types::{AppError, AppResult, RepoFile, RepoMetadata};
use serde::Deserialize;

const USER_AGENT: &str = "vibecode-github-runner";

/// Entry point: given a GitHub URL (or bare `owner/repo`), fetch everything
/// needed downstream (stack_detect / classify) in one shot.
pub async fn fetch_repo_metadata(github_url: &str, token: Option<&str>) -> AppResult<RepoMetadata> {
    let (owner, repo) = parse_owner_repo(github_url)?;

    let client = build_client()?;

    let repo_info = fetch_repo_info(&client, &owner, &repo, token).await?;
    let default_branch = repo_info.default_branch;
    let clone_url = repo_info.clone_url;

    let files = fetch_tree(&client, &owner, &repo, &default_branch, token).await?;

    let mut metadata = RepoMetadata {
        owner: owner.clone(),
        repo: repo.clone(),
        default_branch: default_branch.clone(),
        clone_url,
        files: files.clone(),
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
    };

    // Build a lookup of lowercase path -> actual path for case-insensitive
    // matching against common well-known filenames.
    let path_lookup: Vec<(String, &str)> = files
        .iter()
        .filter(|f| f.file_type == "blob")
        .map(|f| (f.path.to_lowercase(), f.path.as_str()))
        .collect();

    let find_one = |candidates: &[&str]| -> Option<String> {
        for candidate in candidates {
            let candidate_lower = candidate.to_lowercase();
            if let Some((_, actual)) = path_lookup
                .iter()
                .find(|(lower, _)| lower == &candidate_lower)
            {
                return Some((*actual).to_string());
            }
        }
        None
    };

    if let Some(path) = find_one(&["package.json"]) {
        metadata.package_json =
            fetch_raw_file(&client, &owner, &repo, &default_branch, &path, token).await;
    }

    let lockfile_candidates = ["package-lock.json", "yarn.lock", "pnpm-lock.yaml"];
    for candidate in lockfile_candidates {
        if let Some(path) = find_one(&[candidate]) {
            if let Some(contents) =
                fetch_raw_file(&client, &owner, &repo, &default_branch, &path, token).await
            {
                metadata.lockfile = Some((candidate.to_string(), contents));
            }
            break;
        }
    }

    if let Some(path) = find_one(&["README.md", "readme.md", "README"]) {
        metadata.readme = fetch_raw_file(&client, &owner, &repo, &default_branch, &path, token).await;
    }

    if let Some(path) = find_one(&[".env.example", ".env.sample"]) {
        metadata.env_example =
            fetch_raw_file(&client, &owner, &repo, &default_branch, &path, token).await;
    }

    if let Some(path) = find_one(&["Dockerfile"]) {
        metadata.dockerfile = fetch_raw_file(&client, &owner, &repo, &default_branch, &path, token).await;
    }

    if let Some(path) = find_one(&[
        "docker-compose.yml",
        "docker-compose.yaml",
        "compose.yml",
        "compose.yaml",
    ]) {
        metadata.compose_file =
            fetch_raw_file(&client, &owner, &repo, &default_branch, &path, token).await;
    }

    if let Some(path) = find_one(&[".nvmrc"]) {
        metadata.nvmrc = fetch_raw_file(&client, &owner, &repo, &default_branch, &path, token).await;
    }

    if let Some(path) = find_one(&[".tool-versions"]) {
        metadata.tool_versions =
            fetch_raw_file(&client, &owner, &repo, &default_branch, &path, token).await;
    }

    if let Some(path) = find_one(&["requirements.txt"]) {
        metadata.requirements_txt =
            fetch_raw_file(&client, &owner, &repo, &default_branch, &path, token).await;
    }

    if let Some(path) = find_one(&["pyproject.toml"]) {
        metadata.pyproject_toml =
            fetch_raw_file(&client, &owner, &repo, &default_branch, &path, token).await;
    }

    if let Some(path) = find_one(&["Pipfile"]) {
        metadata.pipfile = fetch_raw_file(&client, &owner, &repo, &default_branch, &path, token).await;
    }

    if let Some(path) = find_one(&["Procfile"]) {
        metadata.procfile = fetch_raw_file(&client, &owner, &repo, &default_branch, &path, token).await;
    }

    if let Some(path) = find_one(&[".python-version"]) {
        metadata.python_version_file =
            fetch_raw_file(&client, &owner, &repo, &default_branch, &path, token).await;
    }

    // Monorepo fallback: nothing at the repo root, but a subdirectory has its
    // own manifest (e.g. `frontend/package.json` in a repo that also has a
    // `backend/` this app can't auto-detect). Fetch every nested candidate
    // (there are rarely more than a handful) and rank them: a user wants to
    // see a running UI more than a bare backend, so a manifest that looks
    // like a frontend framework wins over depth alone (see
    // `rank_nested_manifest`). Whichever wins is fetched into the same
    // fields the root-level search would have used; every other candidate's
    // directory is recorded too, so `classify.rs` can name the part(s) that
    // weren't auto-run instead of implying nothing else was found.
    if metadata.package_json.is_none() && metadata.requirements_txt.is_none() {
        let candidate_paths: Vec<&str> = path_lookup
            .iter()
            .map(|(_, actual)| *actual)
            .filter(|p| {
                (p.ends_with("/package.json") || p.ends_with("/requirements.txt")) && p.contains('/')
            })
            .collect();

        let mut candidates: Vec<(&str, Option<String>)> = Vec::new();
        for path in candidate_paths {
            let contents = fetch_raw_file(&client, &owner, &repo, &default_branch, path, token).await;
            candidates.push((path, contents));
        }

        if let Some(winner_index) = pick_nested_manifest(&candidates) {
            let (path, contents) = candidates.swap_remove(winner_index);
            if let Some(contents) = contents {
                let dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                if path.ends_with("package.json") {
                    metadata.package_json = Some(contents);
                } else {
                    metadata.requirements_txt = Some(contents);
                }
                metadata.subproject_root = Some(dir.to_string());
                metadata.subproject_alternatives = candidates
                    .into_iter()
                    .map(|(p, _)| p.rsplit_once('/').map(|(d, _)| d).unwrap_or("").to_string())
                    .collect();
            }
        }
    }

    Ok(metadata)
}

/// Scores a nested manifest candidate for the monorepo fallback: a frontend
/// framework (detected via a cheap substring check on the raw manifest text,
/// same spirit as `stack_detect.rs`'s `deps_contain`) ranks highest since a
/// non-technical user wants to see a running UI more than a bare backend;
/// failing that, a directory name that conventionally means "frontend" ranks
/// next; everything else (a bare Node/Express backend, a Python API, ...)
/// ranks lowest. `requirements.txt` candidates have no framework markers to
/// check (Python web frameworks live in code, not the manifest) so they only
/// ever score on directory name.
fn rank_nested_manifest(path: &str, contents: Option<&str>) -> i32 {
    const UI_FRAMEWORK_MARKERS: &[&str] = &["react-scripts", "\"vite\"", "\"next\""];
    const FRONTEND_DIR_NAMES: &[&str] = &[
        "client", "frontend", "web", "ui", "app", "client_side", "frontend_side", "webapp",
    ];

    if let Some(contents) = contents {
        if UI_FRAMEWORK_MARKERS.iter().any(|m| contents.contains(m)) {
            return 100;
        }
    }

    let dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let looks_like_frontend = dir
        .split('/')
        .any(|segment| FRONTEND_DIR_NAMES.contains(&segment.to_lowercase().as_str()));

    if looks_like_frontend {
        50
    } else {
        0
    }
}

/// Picks the best-ranked candidate's index from `pick_nested_manifest`'s
/// input list, breaking ties by shallowest path then alphabetically for a
/// deterministic result.
fn pick_nested_manifest(candidates: &[(&str, Option<String>)]) -> Option<usize> {
    candidates
        .iter()
        .enumerate()
        .map(|(i, (path, contents))| {
            let score = rank_nested_manifest(path, contents.as_deref());
            (i, score, path.matches('/').count(), *path)
        })
        .max_by(|a, b| {
            a.1.cmp(&b.1)
                .then_with(|| b.2.cmp(&a.2)) // fewer '/' (shallower) wins on tie
                .then_with(|| b.3.cmp(&a.3)) // alphabetically-first wins on tie
        })
        .map(|(i, ..)| i)
}

/// Builds the shared reqwest client with the headers GitHub's API requires.
/// The auth token (when present) is applied per-request in
/// `github_api_request` / `fetch_raw_file` rather than here.
fn build_client() -> AppResult<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .build()
        .map_err(|e| AppError::GitHub(format!("failed to build HTTP client: {e}")))
}

/// Returns a request builder with the standard GitHub API headers applied.
/// When `token` is `Some`, an `Authorization: Bearer <token>` header is
/// attached to raise the request from the 60/hour unauthenticated limit.
fn github_api_request(client: &reqwest::Client, url: &str, token: Option<&str>) -> reqwest::RequestBuilder {
    let mut builder = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");

    if let Some(token) = token {
        builder = builder.header("Authorization", format!("Bearer {token}"));
    }

    builder
}

#[derive(Deserialize)]
struct GhRepoInfo {
    default_branch: String,
    clone_url: String,
}

async fn fetch_repo_info(
    client: &reqwest::Client,
    owner: &str,
    repo: &str,
    token: Option<&str>,
) -> AppResult<GhRepoInfo> {
    let url = format!("https://api.github.com/repos/{owner}/{repo}");
    let resp = github_api_request(client, &url, token)
        .send()
        .await
        .map_err(|e| AppError::GitHub(format!("network error fetching repo info: {e}")))?;

    if !resp.status().is_success() {
        return Err(map_error_status(resp.status(), "fetching repo info"));
    }

    resp.json::<GhRepoInfo>()
        .await
        .map_err(|e| AppError::GitHub(format!("failed to parse repo info response: {e}")))
}

#[derive(Deserialize)]
struct GhTreeResponse {
    tree: Vec<GhTreeEntry>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
struct GhTreeEntry {
    path: String,
    #[serde(rename = "type")]
    entry_type: String,
}

async fn fetch_tree(
    client: &reqwest::Client,
    owner: &str,
    repo: &str,
    default_branch: &str,
    token: Option<&str>,
) -> AppResult<Vec<RepoFile>> {
    let url = format!(
        "https://api.github.com/repos/{owner}/{repo}/git/trees/{default_branch}?recursive=1"
    );
    let resp = github_api_request(client, &url, token)
        .send()
        .await
        .map_err(|e| AppError::GitHub(format!("network error fetching file tree: {e}")))?;

    if !resp.status().is_success() {
        return Err(map_error_status(resp.status(), "fetching file tree"));
    }

    let parsed: GhTreeResponse = resp
        .json()
        .await
        .map_err(|e| AppError::GitHub(format!("failed to parse tree response: {e}")))?;

    // truncated=true means GitHub cut off the listing (huge repo); we still
    // return what we got rather than erroring, since downstream stages can
    // often work with a partial list (well-known root files are usually
    // present early in the response).
    let _ = parsed.truncated;

    Ok(parsed
        .tree
        .into_iter()
        .map(|entry| RepoFile {
            path: entry.path,
            file_type: entry.entry_type,
        })
        .collect())
}

/// Fetches a single file's raw contents. Returns `None` on any failure
/// (missing file, network error, non-UTF8, etc.) rather than propagating an
/// error, since all of these fields are optional in `RepoMetadata`.
async fn fetch_raw_file(
    client: &reqwest::Client,
    owner: &str,
    repo: &str,
    default_branch: &str,
    path: &str,
    token: Option<&str>,
) -> Option<String> {
    let url = format!("https://raw.githubusercontent.com/{owner}/{repo}/{default_branch}/{path}");
    let mut req = client.get(&url).header("User-Agent", USER_AGENT);

    if let Some(token) = token {
        req = req.header("Authorization", format!("Bearer {token}"));
    }

    let resp = req.send().await.ok()?;

    if !resp.status().is_success() {
        return None;
    }

    resp.text().await.ok()
}

fn map_error_status(status: reqwest::StatusCode, context: &str) -> AppError {
    if status == reqwest::StatusCode::NOT_FOUND {
        AppError::GitHub(format!("repository or resource not found while {context}"))
    } else if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        AppError::GitHub(format!(
            "GitHub API rate limit or access forbidden while {context} (status {status})"
        ))
    } else {
        AppError::GitHub(format!("GitHub API returned status {status} while {context}"))
    }
}

/// Parses `owner/repo` out of a GitHub URL, accepting:
/// - `https://github.com/owner/repo`
/// - `https://github.com/owner/repo.git`
/// - `https://github.com/owner/repo/tree/branch`
/// - `git@github.com:owner/repo.git`
/// - bare `owner/repo`
pub(crate) fn parse_owner_repo(input: &str) -> AppResult<(String, String)> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(AppError::GitHub("empty repository URL".to_string()));
    }

    // git@github.com:owner/repo.git
    let after_prefix = if let Some(rest) = trimmed.strip_prefix("git@github.com:") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("https://github.com/") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("http://github.com/") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("github.com/") {
        rest
    } else {
        trimmed
    };

    let segments: Vec<&str> = after_prefix
        .trim_end_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();

    if segments.len() < 2 {
        return Err(AppError::GitHub(format!(
            "could not parse owner/repo from '{input}'"
        )));
    }

    let owner = segments[0].to_string();
    let mut repo = segments[1].to_string();

    if let Some(stripped) = repo.strip_suffix(".git") {
        repo = stripped.to_string();
    }

    if owner.is_empty() || repo.is_empty() {
        return Err(AppError::GitHub(format!(
            "could not parse owner/repo from '{input}'"
        )));
    }

    // Basic sanity check: valid GitHub owner/repo names are limited to
    // alphanumerics, hyphens, underscores, and dots.
    let is_valid_segment =
        |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');

    if !is_valid_segment(&owner) || !is_valid_segment(&repo) {
        return Err(AppError::GitHub(format!(
            "invalid characters in owner/repo parsed from '{input}'"
        )));
    }

    Ok((owner, repo))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_https_url() {
        let (owner, repo) = parse_owner_repo("https://github.com/facebook/react").unwrap();
        assert_eq!(owner, "facebook");
        assert_eq!(repo, "react");
    }

    #[test]
    fn parses_https_url_with_git_suffix() {
        let (owner, repo) = parse_owner_repo("https://github.com/facebook/react.git").unwrap();
        assert_eq!(owner, "facebook");
        assert_eq!(repo, "react");
    }

    #[test]
    fn parses_https_url_with_tree_branch() {
        let (owner, repo) =
            parse_owner_repo("https://github.com/facebook/react/tree/main").unwrap();
        assert_eq!(owner, "facebook");
        assert_eq!(repo, "react");
    }

    #[test]
    fn parses_bare_owner_repo() {
        let (owner, repo) = parse_owner_repo("facebook/react").unwrap();
        assert_eq!(owner, "facebook");
        assert_eq!(repo, "react");
    }

    #[test]
    fn parses_ssh_style_url() {
        let (owner, repo) = parse_owner_repo("git@github.com:facebook/react.git").unwrap();
        assert_eq!(owner, "facebook");
        assert_eq!(repo, "react");
    }

    #[test]
    fn parses_trailing_slash() {
        let (owner, repo) = parse_owner_repo("https://github.com/facebook/react/").unwrap();
        assert_eq!(owner, "facebook");
        assert_eq!(repo, "react");
    }

    #[test]
    fn rejects_empty_input() {
        assert!(parse_owner_repo("").is_err());
        assert!(parse_owner_repo("   ").is_err());
    }

    #[test]
    fn rejects_missing_repo_segment() {
        assert!(parse_owner_repo("https://github.com/facebook").is_err());
        assert!(parse_owner_repo("facebook").is_err());
    }

    #[test]
    fn rejects_invalid_characters() {
        assert!(parse_owner_repo("facebook/re act").is_err());
    }

    fn candidate<'a>(path: &'a str, contents: Option<&str>) -> (&'a str, Option<String>) {
        (path, contents.map(|s| s.to_string()))
    }

    #[test]
    fn picks_shallowest_when_no_framework_or_dir_name_signal() {
        let candidates = vec![
            candidate("service/package.json", Some(r#"{"dependencies":{"express":"4.0.0"}}"#)),
            candidate(
                "service/src/nested/package.json",
                Some(r#"{"dependencies":{"express":"4.0.0"}}"#),
            ),
        ];
        assert_eq!(pick_nested_manifest(&candidates), Some(0));
    }

    #[test]
    fn prefers_react_scripts_over_shallower_backend() {
        // real-world shape: server_side/ (depth 1, bare Express) vs.
        // client_side/property_listing_management/ (depth 2, CRA) -- the
        // deeper one should still win because it's the part with a UI.
        let candidates = vec![
            candidate("server_side/package.json", Some(r#"{"dependencies":{"express":"4.0.0"}}"#)),
            candidate(
                "client_side/property_listing_management/package.json",
                Some(r#"{"dependencies":{"react-scripts":"5.0.1"}}"#),
            ),
        ];
        assert_eq!(pick_nested_manifest(&candidates), Some(1));
    }

    #[test]
    fn prefers_vite_and_next_markers_too() {
        let vite = vec![
            candidate("backend/package.json", Some(r#"{"dependencies":{"express":"4.0.0"}}"#)),
            candidate("frontend/package.json", Some(r#"{"devDependencies":{"vite":"5.0.0"}}"#)),
        ];
        assert_eq!(pick_nested_manifest(&vite), Some(1));

        let next = vec![
            candidate("backend/package.json", Some(r#"{"dependencies":{"express":"4.0.0"}}"#)),
            candidate("frontend/package.json", Some(r#"{"dependencies":{"next":"14.0.0"}}"#)),
        ];
        assert_eq!(pick_nested_manifest(&next), Some(1));
    }

    #[test]
    fn falls_back_to_frontend_dir_name_when_no_framework_marker_fetched() {
        let candidates = vec![
            candidate("server/package.json", None),
            candidate("client/package.json", None),
        ];
        assert_eq!(pick_nested_manifest(&candidates), Some(1));
    }

    #[test]
    fn same_score_ties_resolve_to_shallowest_then_alphabetical() {
        let candidates = vec![
            candidate("backend/package.json", Some(r#"{}"#)),
            candidate("api/package.json", Some(r#"{}"#)),
        ];
        assert_eq!(pick_nested_manifest(&candidates), Some(1));
    }

    #[test]
    fn empty_candidate_list_returns_none() {
        let candidates: Vec<(&str, Option<String>)> = vec![];
        assert_eq!(pick_nested_manifest(&candidates), None);
    }
}
