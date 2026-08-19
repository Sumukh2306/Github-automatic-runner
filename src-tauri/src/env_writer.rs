// Writes placeholder `.env` entries for a project so that Yellow-classified
// projects (env vars referenced but no paid-service secrets detected) can be
// auto-run with dummy values.
//
// If a `.env` file already exists in `project_dir`, only missing keys are
// appended (existing keys, and their values, are left untouched). If no
// `.env` exists, one is created with a `KEY=placeholder` line per name.

use crate::types::{AppError, AppResult};
use std::path::Path;

const PLACEHOLDER_VALUE: &str = "placeholder";

/// Parses the existing keys out of a `.env` file's contents the same way
/// `stack_detect.rs`'s `detect_env_var_names` parses `.env.example`: split
/// on the first '=', trim, skip blanks and comments.
fn parse_existing_keys(contents: &str) -> Vec<String> {
    let mut keys = Vec::new();
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((key, _)) = trimmed.split_once('=') {
            let key = key.trim();
            if !key.is_empty() {
                keys.push(key.to_string());
            }
        }
    }
    keys
}

pub fn write_env_placeholders(project_dir: &Path, env_var_names: &[String]) -> AppResult<()> {
    let env_path = project_dir.join(".env");

    if env_path.exists() {
        let existing = std::fs::read_to_string(&env_path)
            .map_err(|e| AppError::Process(format!("failed to read .env: {e}")))?;
        let existing_keys = parse_existing_keys(&existing);

        let mut lines_to_append = Vec::new();
        for name in env_var_names {
            if !existing_keys.iter().any(|k| k == name) {
                lines_to_append.push(format!("{name}={PLACEHOLDER_VALUE}"));
            }
        }

        if lines_to_append.is_empty() {
            return Ok(());
        }

        let mut new_contents = existing;
        if !new_contents.is_empty() && !new_contents.ends_with('\n') {
            new_contents.push('\n');
        }
        for line in lines_to_append {
            new_contents.push_str(&line);
            new_contents.push('\n');
        }

        std::fs::write(&env_path, new_contents)
            .map_err(|e| AppError::Process(format!("failed to write .env: {e}")))?;
    } else {
        let mut contents = String::new();
        for name in env_var_names {
            contents.push_str(&format!("{name}={PLACEHOLDER_VALUE}\n"));
        }

        std::fs::write(&env_path, contents)
            .map_err(|e| AppError::Process(format!("failed to write .env: {e}")))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn test_dir(name: &str) -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!("env_writer_test_{}", std::process::id()))
            .join(name)
    }

    fn setup(name: &str) -> std::path::PathBuf {
        let dir = test_dir(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("failed to create test dir");
        dir
    }

    fn cleanup(dir: &Path) {
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn creates_fresh_env_file_with_placeholders() {
        let dir = setup("fresh");

        let names = vec!["DATABASE_URL".to_string(), "API_KEY".to_string()];
        let result = write_env_placeholders(&dir, &names);
        assert!(result.is_ok());

        let contents = fs::read_to_string(dir.join(".env")).unwrap();
        assert_eq!(contents, "DATABASE_URL=placeholder\nAPI_KEY=placeholder\n");

        cleanup(&dir);
    }

    #[test]
    fn appends_only_missing_keys_without_duplicating() {
        let dir = setup("append");

        fs::write(dir.join(".env"), "DATABASE_URL=real_value\n").unwrap();

        let names = vec!["DATABASE_URL".to_string(), "API_KEY".to_string()];
        let result = write_env_placeholders(&dir, &names);
        assert!(result.is_ok());

        let contents = fs::read_to_string(dir.join(".env")).unwrap();
        // Existing key/value untouched, no duplicate DATABASE_URL line.
        assert_eq!(
            contents.matches("DATABASE_URL").count(),
            1,
            "DATABASE_URL should not be duplicated: {contents}"
        );
        assert!(contents.contains("DATABASE_URL=real_value"));
        assert!(contents.contains("API_KEY=placeholder"));

        cleanup(&dir);
    }

    #[test]
    fn placeholder_value_is_literally_placeholder() {
        let dir = setup("placeholder_value");

        let names = vec!["SECRET_TOKEN".to_string()];
        write_env_placeholders(&dir, &names).unwrap();

        let contents = fs::read_to_string(dir.join(".env")).unwrap();
        assert_eq!(contents.trim(), "SECRET_TOKEN=placeholder");

        cleanup(&dir);
    }

    #[test]
    fn no_op_when_all_keys_already_present() {
        let dir = setup("no_op");

        fs::write(dir.join(".env"), "API_KEY=already_set\n").unwrap();
        let names = vec!["API_KEY".to_string()];
        write_env_placeholders(&dir, &names).unwrap();

        let contents = fs::read_to_string(dir.join(".env")).unwrap();
        assert_eq!(contents, "API_KEY=already_set\n");

        cleanup(&dir);
    }
}
