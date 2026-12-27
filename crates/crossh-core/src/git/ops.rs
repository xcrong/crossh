use std::io::Write;
use std::path::Path;
use std::process::Stdio;

use crate::git::command::{git_command, git_output_limited, git_result, run_git, run_git_paths};
use crate::git::diff::{diff_args, select_hunk_patch};
use crate::git::types::{
    ChangeStatus, FileChange, GitError, MAX_DIFF_BYTES, validate_file_change_paths,
    validate_repo_relative_path,
};

fn invalid_repo_path(reason: &'static str) -> GitError {
    GitError::CommandFailed(reason.to_string())
}

fn validate_paths(paths: &[String]) -> Result<(), GitError> {
    for path in paths {
        validate_repo_relative_path(path).map_err(invalid_repo_path)?;
    }
    Ok(())
}

/// 将指定工作区路径加入暂存区。
pub fn stage(cwd: &Path, paths: &[String]) -> Result<(), GitError> {
    if paths.is_empty() {
        return Ok(());
    }
    validate_paths(paths)?;
    run_git_paths(cwd, &["add", "-A", "--"], paths)
}

/// 将指定路径从暂存区移回工作区。
pub fn unstage(cwd: &Path, paths: &[String]) -> Result<(), GitError> {
    if paths.is_empty() {
        return Ok(());
    }
    validate_paths(paths)?;
    let has_head = git_command(cwd)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()?
        .status
        .success();
    if has_head {
        run_git_paths(cwd, &["restore", "--staged", "--"], paths)
    } else {
        run_git_paths(cwd, &["rm", "--cached", "-r", "--"], paths)
    }
}

/// 将工作区 Diff 中指定的 Hunk 加入暂存区。
pub fn stage_hunk(cwd: &Path, entry: &FileChange, hunk_index: usize) -> Result<(), GitError> {
    if entry.staged {
        return Err(GitError::CommandFailed(
            "暂存 Hunk 需要选择工作区 Diff".to_string(),
        ));
    }
    apply_hunk(cwd, entry, false, hunk_index)
}

/// 将暂存区 Diff 中指定的 Hunk 移回工作区。
pub fn unstage_hunk(cwd: &Path, entry: &FileChange, hunk_index: usize) -> Result<(), GitError> {
    if !entry.staged {
        return Err(GitError::CommandFailed(
            "取消暂存 Hunk 需要选择暂存区 Diff".to_string(),
        ));
    }
    apply_hunk(cwd, entry, true, hunk_index)
}

/// 丢弃指定路径的工作区修改，但保留索引中的内容。
///
/// 已跟踪文件通过 `git restore --worktree` 还原；未跟踪文件通过 `git clean -f -d`
/// 删除，必要时回退到文件系统直接删除以覆盖被忽略文件的边界情况。
pub fn discard_worktree(cwd: &Path, paths: &[String]) -> Result<(), GitError> {
    if paths.is_empty() {
        return Ok(());
    }
    // 先整体校验路径，避免部分删除后才发现越界/`.git` 请求。
    validate_paths(paths)?;
    // 混合批次（已跟踪 + 未跟踪）下，批量 restore 会因未跟踪路径而整体失败，
    // 因此逐路径处理，确保已跟踪文件的还原不受未跟踪文件影响。
    for path in paths {
        let single = vec![path.clone()];
        let restore = run_git_paths(cwd, &["restore", "--worktree", "--"], &single);
        if restore.is_ok() {
            continue;
        }
        let clean = run_git_paths(cwd, &["clean", "-f", "-d", "--"], &single);
        if clean.is_ok() {
            let full = cwd.join(path);
            if !full.exists() {
                continue;
            }
            // 直接删除前再确认父目录规范化后仍在仓库根内；`git clean` 对 `.git`/
            // 忽略目录不生效时也不能越过仓库边界。
            let root = dunce::canonicalize(cwd).map_err(|_| invalid_repo_path("仓库路径无效"))?;
            let parent = full.parent().unwrap_or(cwd);
            let real_parent =
                dunce::canonicalize(parent).map_err(|_| invalid_repo_path("文件路径无效"))?;
            if !real_parent.starts_with(&root) {
                return Err(invalid_repo_path("文件路径越出仓库范围"));
            }
            let metadata = std::fs::symlink_metadata(&full)?;
            // `git clean` 对被忽略的未跟踪文件可能不生效，回退到直接文件系统删除；
            // 符号链接只删除链接本身，绝不跟随目标目录。
            let fs_result = if metadata.file_type().is_symlink() || metadata.is_file() {
                std::fs::remove_file(&full)
            } else if metadata.is_dir() {
                std::fs::remove_dir_all(&full)
            } else {
                continue;
            };
            if fs_result.is_ok() && !full.exists() {
                continue;
            }
        }
        // 两种方式均未成功，返回 restore 的原始错误以保留可诊断信息。
        restore?;
    }
    Ok(())
}
/// 提交当前暂存区。
pub fn commit(cwd: &Path, message: &str) -> Result<(), GitError> {
    let message = message.trim();
    if message.is_empty() {
        return Err(GitError::CommandFailed("提交信息不能为空".to_string()));
    }
    run_git(cwd, &["commit", "-m", message])
}

/// 状态栏 push/pull 的同步原语：viewer 与 workspace 共用，行为不变只收敛入口。
/// `GitOperation::Push/Pull` 与工作区状态栏只调这里，不直调 `push`/`pull`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitSyncOperation {
    Push,
    Pull,
}

/// 同步操作的统一阻塞入口：viewer `run_git_blocking` 的 Push/Pull 分支与
/// 工作区 `run_git_sync` 共用，改重试/上游口径只改 `push`/`pull` 本体。
pub fn run_git_sync_blocking(cwd: &Path, operation: GitSyncOperation) -> Result<(), GitError> {
    match operation {
        GitSyncOperation::Push => push(cwd),
        GitSyncOperation::Pull => pull(cwd),
    }
}

/// 推送当前分支到已配置的上游；尚无上游时以 `origin` 为远程并建立跟踪。
pub fn push(cwd: &Path) -> Result<(), GitError> {
    if has_upstream(cwd)? {
        run_git(cwd, &["push"])
    } else {
        run_git(cwd, &["push", "-u", "origin", "HEAD"])
    }
}

/// 拉取上游变更并入当前分支；尚无上游时以 `origin` 的对应分支建立跟踪。
pub fn pull(cwd: &Path) -> Result<(), GitError> {
    if has_upstream(cwd)? {
        run_git(cwd, &["pull"])
    } else if let Some(branch) = current_branch(cwd)? {
        run_git(cwd, &["pull", "--set-upstream", "origin", &branch])
    } else {
        Err(GitError::CommandFailed(
            "当前不在任何分支上，无法拉取。请先切换到一个分支。".to_string(),
        ))
    }
}

fn has_upstream(cwd: &Path) -> Result<bool, GitError> {
    let output = git_command(cwd)
        .args([
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ])
        .output()?;
    Ok(output.status.success())
}

/// 当前分支名；分离头指针或出错时返回 None。
fn current_branch(cwd: &Path) -> Result<Option<String>, GitError> {
    let output = git_command(cwd)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()?;
    if !output.status.success() {
        return Ok(None);
    }
    let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok((branch != "HEAD").then_some(branch))
}

fn apply_hunk(
    cwd: &Path,
    entry: &FileChange,
    staged_diff: bool,
    hunk_index: usize,
) -> Result<(), GitError> {
    validate_file_change_paths(entry).map_err(invalid_repo_path)?;
    if matches!(
        entry.status,
        ChangeStatus::Untracked | ChangeStatus::Conflict
    ) {
        return Err(GitError::CommandFailed(
            "未跟踪文件和冲突文件暂不支持 Hunk 操作".to_string(),
        ));
    }

    let args = diff_args(entry, staged_diff);
    let output = git_output_limited(cwd, &args, MAX_DIFF_BYTES)?;
    let patch = select_hunk_patch(&output, hunk_index).ok_or_else(|| {
        GitError::CommandFailed(format!("找不到第 {} 个 Diff Hunk", hunk_index + 1))
    })?;

    let mut command = git_command(cwd);
    command
        .args(["apply", "--cached", "--recount"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if staged_diff {
        command.arg("--reverse");
    }
    let mut child = command.spawn()?;
    child
        .stdin
        .take()
        .expect("git apply stdin must be piped")
        .write_all(&patch)?;
    git_result(child.wait_with_output()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {:?}", output.stderr);
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "test@crossh.local"]);
        run(&["config", "user.name", "Crossh Test"]);
        fs::write(dir.path().join("a.txt"), "base\n").unwrap();
        run(&["add", "a.txt"]);
        run(&["commit", "-qm", "initial"]);
        dir
    }

    #[test]
    fn discard_rejects_git_metadata_and_outside_paths_without_deleting() {
        let dir = repo();
        for bad in [
            ".git",
            ".git/config",
            "../outside",
            "/etc/passwd",
            "a/../b",
            "C:\\Windows\\win.ini",
        ] {
            assert!(
                discard_worktree(dir.path(), &[bad.to_string()]).is_err(),
                "必须拒绝: {bad}"
            );
        }
        assert!(dir.path().join(".git").is_dir(), ".git 不得被删除");
        assert!(dir.path().join("a.txt").is_file());

        fs::write(dir.path().join("untracked.txt"), "temp\n").unwrap();
        discard_worktree(dir.path(), &["untracked.txt".to_string()]).unwrap();
        assert!(!dir.path().join("untracked.txt").exists());
    }

    #[test]
    fn stage_and_unstage_reject_escape_paths() {
        let dir = repo();
        assert!(stage(dir.path(), &["../outside".to_string()]).is_err());
        assert!(stage(dir.path(), &[".git/config".to_string()]).is_err());
        assert!(unstage(dir.path(), &["/etc/passwd".to_string()]).is_err());
        assert!(unstage(dir.path(), &[".git".to_string()]).is_err());
        assert!(dir.path().join(".git").is_dir());
    }
}
