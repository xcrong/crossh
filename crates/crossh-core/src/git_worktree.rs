//! Pure Git worktree inspection and management.
//!
//! This module owns the `git worktree` command contract for the Git Viewer.
//! It deliberately has no GPUI dependency.

use std::path::Path;

use crate::git::GitError;
use crate::git::command::run_git_output;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeSummary {
    pub path: String,
    pub head: String,
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
    pub locked: bool,
    pub lock_reason: Option<String>,
    pub prunable: bool,
    pub prunable_reason: Option<String>,
    pub is_main: bool,
}

/// Lists all worktrees via `git worktree list --porcelain`.
///
/// Tolerant to older Git output missing `locked` / `prunable` / `bare`
/// lines: missing fields are treated as false.
pub fn list_worktrees(cwd: &Path) -> Result<Vec<WorktreeSummary>, GitError> {
    let output = run_git_output(
        cwd,
        &[
            "worktree".to_string(),
            "list".to_string(),
            "--porcelain".to_string(),
        ],
    )?;
    Ok(parse_worktrees(&output))
}

fn parse_worktrees(output: &[u8]) -> Vec<WorktreeSummary> {
    let text = String::from_utf8_lossy(output);
    let mut entries = Vec::new();
    let mut current = WorktreeBlock::default();
    let mut has_current = false;
    for line in text.lines().chain(std::iter::once("")) {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            if has_current {
                if let Some(entry) = current.finish(entries.is_empty()) {
                    entries.push(entry);
                }
                current = WorktreeBlock::default();
                has_current = false;
            }
            continue;
        }
        has_current = true;
        if let Some(path) = line.strip_prefix("worktree ") {
            current.path = path.to_string();
        } else if let Some(head) = line.strip_prefix("HEAD ") {
            current.head = head.trim().to_string();
        } else if let Some(branch) = line.strip_prefix("branch ") {
            current.branch = Some(branch.trim().to_string());
        } else if line == "detached" {
            current.detached = true;
        } else if line == "bare" {
            current.bare = true;
        } else if line == "locked" {
            current.locked = true;
        } else if let Some(reason) = line.strip_prefix("locked ") {
            current.locked = true;
            current.lock_reason = Some(reason.to_string());
        } else if let Some(reason) = line.strip_prefix("prunable ") {
            current.prunable = true;
            current.prunable_reason = Some(reason.to_string());
        } else if line == "prunable" {
            current.prunable = true;
        }
    }
    entries
}

#[derive(Default)]
struct WorktreeBlock {
    path: String,
    head: String,
    branch: Option<String>,
    detached: bool,
    bare: bool,
    locked: bool,
    lock_reason: Option<String>,
    prunable: bool,
    prunable_reason: Option<String>,
}

impl WorktreeBlock {
    fn finish(self, is_first: bool) -> Option<WorktreeSummary> {
        if self.path.is_empty() || self.head.is_empty() {
            return None;
        }
        let branch = self.branch.as_ref().and_then(|full| {
            full.strip_prefix("refs/heads/")
                .map(str::to_string)
                .or_else(|| Some(full.clone()))
        });
        Some(WorktreeSummary {
            path: self.path,
            head: self.head,
            branch,
            detached: self.detached,
            bare: self.bare,
            locked: self.locked,
            lock_reason: self.lock_reason,
            prunable: self.prunable,
            prunable_reason: self.prunable_reason,
            is_main: is_first,
        })
    }
}

/// Returns true when the target worktree has uncommitted changes.
pub fn is_worktree_dirty(worktree: &Path) -> Result<bool, GitError> {
    let output = run_git_output(worktree, &["status".to_string(), "--porcelain".to_string()])
        .map_err(sanitize_error)?;
    Ok(!output
        .iter()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n')))
}

/// Creates a linked worktree.
///
/// `branch` covers both cases: an existing branch is checked out,
/// a non-existing name is created with `-b`.
pub fn add_worktree(cwd: &Path, path: &str, branch: Option<&str>) -> Result<(), GitError> {
    let path = validate_worktree_path(path)?;
    let branch = match branch {
        Some(name) if !name.trim().is_empty() => Some(validate_branch_name(cwd, name)?),
        _ => None,
    };
    let mut args = vec!["worktree".to_string(), "add".to_string()];
    match branch {
        None => {
            args.push(path);
        }
        Some(name) if branch_exists(cwd, &name) => {
            args.push(path);
            args.push(name);
        }
        Some(name) => {
            args.push("-b".to_string());
            args.push(name);
            args.push(path);
        }
    }
    run_git_output(cwd, &args)
        .map(|_| ())
        .map_err(sanitize_error)
}

/// Removes a linked worktree.
///
/// The main worktree (first `porcelain` block) is always rejected.
/// A dirty worktree requires `force = true`; otherwise a confirm error
/// is returned before Git runs.
pub fn remove_worktree(cwd: &Path, path: &str, force: bool) -> Result<(), GitError> {
    let path = validate_worktree_path(path)?;
    let entries = list_worktrees(cwd)?;
    if let Some(main) = entries.first()
        && paths_equal(&main.path, &path)
    {
        return Err(GitError::CommandFailed("主工作树不可删除".to_string()));
    }
    let dirty = is_worktree_dirty(Path::new(&path))?;
    if dirty && !force {
        return Err(GitError::CommandFailed(
            "工作树有未提交改动，需二次确认后强制删除".to_string(),
        ));
    }
    let mut args = vec!["worktree".to_string(), "remove".to_string()];
    if force {
        args.push("--force".to_string());
    }
    args.push("--".to_string());
    args.push(path);
    run_git_output(cwd, &args)
        .map(|_| ())
        .map_err(sanitize_error)
}

/// Locks a linked worktree, optionally with a reason.
pub fn lock_worktree(cwd: &Path, path: &str, reason: Option<&str>) -> Result<(), GitError> {
    let path = validate_worktree_path(path)?;
    let mut args = vec!["worktree".to_string(), "lock".to_string()];
    if let Some(reason) = reason {
        let reason = reason.trim();
        if !reason.is_empty() {
            if reason.bytes().any(|byte| byte.is_ascii_control()) {
                return Err(GitError::CommandFailed("锁定原因无效".to_string()));
            }
            args.push("--reason".to_string());
            args.push(reason.to_string());
        }
    }
    args.push("--".to_string());
    args.push(path);
    run_git_output(cwd, &args)
        .map(|_| ())
        .map_err(sanitize_error)
}

/// Unlocks a linked worktree.
pub fn unlock_worktree(cwd: &Path, path: &str) -> Result<(), GitError> {
    let path = validate_worktree_path(path)?;
    run_git_output(
        cwd,
        &[
            "worktree".to_string(),
            "unlock".to_string(),
            "--".to_string(),
            path,
        ],
    )
    .map(|_| ())
    .map_err(sanitize_error)
}

/// Prunes stale worktree metadata. Locked entries are kept by Git.
pub fn prune_worktrees(cwd: &Path) -> Result<(), GitError> {
    run_git_output(cwd, &["worktree".to_string(), "prune".to_string()])
        .map(|_| ())
        .map_err(sanitize_error)
}

fn validate_worktree_path(path: &str) -> Result<String, GitError> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 {
        return Err(GitError::CommandFailed("工作树路径无效".to_string()));
    }
    if trimmed == "--" || trimmed.starts_with('-') {
        return Err(GitError::CommandFailed("工作树路径无效".to_string()));
    }
    if trimmed.bytes().any(|byte| byte.is_ascii_control()) {
        return Err(GitError::CommandFailed("工作树路径无效".to_string()));
    }
    Ok(trimmed.to_string())
}

fn validate_branch_name(cwd: &Path, name: &str) -> Result<String, GitError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 255 {
        return Err(GitError::CommandFailed("分支名无效".to_string()));
    }
    run_git_output(
        cwd,
        &[
            "check-ref-format".to_string(),
            "--branch".to_string(),
            trimmed.to_string(),
        ],
    )
    .map_err(|_| GitError::CommandFailed("分支名无效".to_string()))?;
    Ok(trimmed.to_string())
}

fn branch_exists(cwd: &Path, name: &str) -> bool {
    run_git_output(
        cwd,
        &[
            "show-ref".to_string(),
            "--verify".to_string(),
            format!("refs/heads/{name}"),
        ],
    )
    .is_ok()
}

fn sanitize_error(error: GitError) -> GitError {
    match error {
        GitError::CommandFailed(message) => GitError::CommandFailed(redact_credentials(&message)),
        other => other,
    }
}

/// macOS 上 `/var` 是到 `/private/var` 的符号链接：`tempdir` 给出前者，
/// `git worktree list` 给出后者。先直接比，失败再比 canonicalize。
fn paths_equal(first: &str, second: &str) -> bool {
    if first == second {
        return true;
    }
    let (Ok(a), Ok(b)) = (std::fs::canonicalize(first), std::fs::canonicalize(second)) else {
        return false;
    };
    a == b
}

/// ponytail: 凭据脱敏下限——只遮 `://user:pass@` 中间段，其余原文透出。
fn redact_credentials(message: &str) -> String {
    let mut result = message.to_string();
    let mut search_from = 0;
    while let Some(scheme) = result[search_from..].find("://") {
        let user_start = search_from + scheme + 3;
        let Some(at) = result[user_start..].find('@') else {
            break;
        };
        let at = user_start + at;
        if result[user_start..at].contains(':') {
            result.replace_range(user_start..at, "***");
            search_from = user_start + 3;
        } else {
            search_from = at + 1;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use super::*;

    #[test]
    fn parses_main_linked_detached_and_bare_blocks() {
        let output = b"worktree /repo\nHEAD abc123\nbranch refs/heads/main\n\nworktree /repo/linked\nHEAD def456\nbranch refs/heads/feature\n\nworktree /tmp/detached\nHEAD 123456\ndetached\n\nworktree /tmp/bare\nHEAD abc123\nbare\nbranch refs/heads/main\n";
        let entries = parse_worktrees(output);
        assert_eq!(entries.len(), 4);
        assert!(entries[0].is_main);
        assert_eq!(entries[0].branch.as_deref(), Some("main"));
        assert!(!entries[0].detached && !entries[0].bare);
        assert_eq!(entries[1].branch.as_deref(), Some("feature"));
        assert!(!entries[1].is_main);
        assert!(entries[2].detached && entries[2].branch.is_none());
        assert!(entries[3].bare);
    }

    #[test]
    fn parses_locked_reason_and_prunable_with_spaces_in_path() {
        let output = b"worktree /repo/my work\nHEAD abc123\nbranch refs/heads/main\nlocked my reason with spaces\n\nworktree /tmp/gone\nHEAD abc123\nbranch refs/heads/old\nprunable gitdir file points to non-existent location\n";
        let entries = parse_worktrees(output);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, "/repo/my work");
        assert!(entries[0].locked);
        assert_eq!(
            entries[0].lock_reason.as_deref(),
            Some("my reason with spaces")
        );
        assert!(entries[1].prunable);
        assert!(
            entries[1]
                .prunable_reason
                .as_deref()
                .unwrap()
                .contains("non-existent")
        );
    }

    #[test]
    fn tolerates_old_git_output_without_lock_prunable_bare() {
        let output = b"worktree /repo\nHEAD abc123\nbranch refs/heads/main\n";
        let entries = parse_worktrees(output);
        assert_eq!(entries.len(), 1);
        assert!(!entries[0].locked && !entries[0].prunable && !entries[0].bare);
    }

    #[test]
    fn drops_blocks_missing_worktree_or_head() {
        let output = b"worktree /repo\n\nHEAD abc123\nbranch refs/heads/main\n\nworktree /ok\nHEAD abc123\nbranch refs/heads/main\n";
        let entries = parse_worktrees(output);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "/ok");
    }

    #[test]
    fn redacts_credentials_but_keeps_other_text() {
        let message = "fatal: unable to access 'http://user:s3cret@host/repo.git/': error";
        let redacted = redact_credentials(message);
        assert!(!redacted.contains("s3cret"));
        assert!(redacted.contains("http://***@host"));
    }

    #[test]
    fn rejects_flag_like_paths_and_branches() {
        let dir = repository();
        assert!(add_worktree(&dir, "--", None).is_err());
        assert!(add_worktree(&dir, "-tmp", None).is_err());
        assert!(add_worktree(&dir, "/tmp/x", Some("--all")).is_err());
        assert!(remove_worktree(&dir, "--", false).is_err());
        assert!(lock_worktree(&dir, "-x", None).is_err());
    }

    #[test]
    fn refuses_to_delete_main_and_dirty_without_force() {
        let dir = repository();
        let main = dir.to_string_lossy().to_string();
        assert!(remove_worktree(&dir, &main, false).is_err());
        assert!(remove_worktree(&dir, &main, true).is_err());

        let linked = dir.join("linked");
        add_worktree(&dir, &linked.to_string_lossy(), Some("feature/new")).unwrap();
        std::fs::write(linked.join("dirty.txt"), "dirty\n").unwrap();
        assert!(is_worktree_dirty(&linked).unwrap());
        assert!(remove_worktree(&dir, &linked.to_string_lossy(), false).is_err());
        remove_worktree(&dir, &linked.to_string_lossy(), true).unwrap();
        assert!(list_worktrees(&dir).unwrap().len() == 1);
    }

    #[test]
    fn adds_lists_locks_and_prunes_a_linked_worktree() {
        let dir = repository();
        let linked = dir.join("linked");
        add_worktree(&dir, &linked.to_string_lossy(), Some("feature/a")).unwrap();

        let entries = list_worktrees(&dir).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries[0].is_main);
        // macOS 上 tempdir 与 porcelain 可能分处 /var 与 /private/var：以后者为准。
        let linked_path = entries
            .iter()
            .find(|entry| !entry.is_main)
            .expect("linked entry should exist")
            .path
            .clone();

        lock_worktree(&dir, &linked_path, Some("busy")).unwrap();
        let entries = list_worktrees(&dir).unwrap();
        let locked = entries
            .iter()
            .find(|entry| entry.path == linked_path)
            .unwrap();
        assert!(locked.locked);

        unlock_worktree(&dir, &linked_path).unwrap();
        remove_worktree(&dir, &linked_path, false).unwrap();
        prune_worktrees(&dir).unwrap();
        assert_eq!(list_worktrees(&dir).unwrap().len(), 1);
    }

    fn repository() -> std::path::PathBuf {
        let dir = tempfile::tempdir().unwrap().keep();
        run(&dir, &["init", "-q"]);
        run(&dir, &["branch", "-M", "main"]);
        run(&dir, &["config", "user.email", "test@crossh.local"]);
        run(&dir, &["config", "user.name", "Crossh Test"]);
        std::fs::write(dir.join("base.txt"), "base\n").unwrap();
        run(&dir, &["add", "-A"]);
        run(&dir, &["commit", "-qm", "init"]);
        dir
    }

    fn run(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {:?}", output.stderr);
    }
}
