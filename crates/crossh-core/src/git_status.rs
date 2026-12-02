//! Lightweight Git worktree inspection for the workspace bottom bar.
//!
//! This module owns the porcelain-v2 status contract. The Git window reuses
//! [`parse_status`] on its own `--untracked-files=all` scan output. Consumers
//! may choose their own refresh cadence, but they must not implement a second
//! parser.

use std::path::Path;

use crate::git::command::try_git_output;
use crate::git::numstat::numstat_map;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitStatus {
    pub branch: String,
    /// HEAD commit 短 hash（7 位）；空仓库等取不到时为空。
    pub commit: String,
    pub ahead: usize,
    pub behind: usize,
    pub staged: usize,
    pub modified: usize,
    pub untracked: usize,
    pub conflicts: usize,
    /// 已追踪文件的新增总行数（暂存 + 未暂存 `numstat` 求和）。
    pub insertions: usize,
    /// 已追踪文件的删除总行数（暂存 + 未暂存 `numstat` 求和）。
    pub deletions: usize,
}

impl GitStatus {
    pub fn is_clean(&self) -> bool {
        self.staged == 0 && self.modified == 0 && self.untracked == 0 && self.conflicts == 0
    }
}

pub fn inspect(cwd: &Path) -> Option<GitStatus> {
    let output = try_git_output(
        cwd,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
        ],
    )?;
    let mut status = parse_status(&output)?;
    // 行数摘要复用 Git 窗口的 `numstat` 口径：已暂存 + 未暂存求和；
    // 未追踪/冲突文件无 `numstat` 行（`scan.rs` 里为 0），此处同样不计。
    // 后台刷新节拍内与 `porcelain` 一起取，不在渲染时每帧跑。
    let (insertions, deletions) = diff_line_totals(cwd);
    status.insertions = insertions;
    status.deletions = deletions;
    Some(status)
}

/// 已暂存 `diff --cached --numstat` 与未暂存 `diff --numstat` 的行数求和。
/// 任一失败按 0 计（`try_git_output` 返回 `None`），不让行数缺失拖累分支状态。
fn diff_line_totals(cwd: &Path) -> (usize, usize) {
    let mut insertions = 0;
    let mut deletions = 0;
    for args in [
        &["diff", "--cached", "--numstat", "-z"][..],
        &["diff", "--numstat", "-z"][..],
    ] {
        let Some(output) = try_git_output(cwd, args) else {
            continue;
        };
        for (_, (added, removed)) in numstat_map(&output) {
            insertions += added;
            deletions += removed;
        }
    }
    (insertions, deletions)
}

/// 取短 hash：仅接受十六进制 oid，`(initial)` 等占位直接丢弃。
fn short_oid(oid: &str) -> Option<&str> {
    (oid.len() >= 7 && oid.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| &oid[..7])
}

/// 解析 `git status --porcelain=v2 --branch -z` 输出。
/// 只填文件计数与分支；行数摘要（`insertions`/`deletions`）由 `inspect`/`scan_changes`
/// 从 `numstat` 另行补齐，此处保持 0。
pub fn parse_status(output: &[u8]) -> Option<GitStatus> {
    let mut status = GitStatus::default();
    let mut oid = None;

    for record in output
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
    {
        let record = String::from_utf8_lossy(record);
        if let Some(value) = record.strip_prefix("# branch.head ") {
            if value != "(detached)" {
                status.branch = value.to_string();
            }
            continue;
        }
        if let Some(value) = record.strip_prefix("# branch.oid ") {
            oid = Some(value.to_string());
            continue;
        }
        if let Some(value) = record.strip_prefix("# branch.ab ") {
            for part in value.split_whitespace() {
                if let Some(value) = part.strip_prefix('+') {
                    status.ahead = value.parse().unwrap_or(0);
                } else if let Some(value) = part.strip_prefix('-') {
                    status.behind = value.parse().unwrap_or(0);
                }
            }
            continue;
        }

        match record.as_bytes().first().copied() {
            Some(b'1' | b'2') => count_xy(&mut status, record.as_bytes().get(2..4)),
            Some(b'u') => status.conflicts += 1,
            Some(b'?') => status.untracked += 1,
            _ => {}
        }
    }

    if status.branch.is_empty() {
        let oid = oid.as_deref()?;
        status.branch = "detached".to_string();
        status.commit = short_oid(oid).unwrap_or_default().to_string();
    } else {
        status.commit = oid
            .as_deref()
            .and_then(short_oid)
            .unwrap_or_default()
            .to_string();
    }
    Some(status)
}

fn count_xy(status: &mut GitStatus, xy: Option<&[u8]>) {
    let Some([index, worktree]) = xy else {
        return;
    };
    if *index != b'.' {
        status.staged += 1;
    }
    if *worktree != b'.' {
        status.modified += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_branch_tracking_and_worktree_counts() {
        let output = b"# branch.oid abcdef123456\0# branch.head feature/status\0# branch.upstream origin/feature/status\0# branch.ab +2 -3\0\
1 M. N... 100644 100644 100644 aaa bbb staged.txt\0\
1 .M N... 100644 100644 100644 aaa bbb modified.txt\0\
2 RM N... 100644 100644 100644 aaa bbb R100 renamed.txt\0old.txt\0\
u UU N... 100644 100644 100644 100644 aaa bbb ccc conflict.txt\0\
? new.txt\0";
        let status = parse_status(output).unwrap();

        assert_eq!(status.branch, "feature/status");
        assert_eq!(status.commit, "abcdef1");
        assert_eq!(status.ahead, 2);
        assert_eq!(status.behind, 3);
        assert_eq!(status.staged, 2);
        assert_eq!(status.modified, 2);
        assert_eq!(status.untracked, 1);
        assert_eq!(status.conflicts, 1);
        assert!(!status.is_clean());
        // 纯 `porcelain` 解析不行数：由 `inspect`/`scan_changes` 从 `numstat` 补齐。
        assert_eq!((status.insertions, status.deletions), (0, 0));
    }

    #[test]
    fn labels_detached_head_with_short_oid() {
        let output = b"# branch.oid abcdef123456\0# branch.head (detached)\0";
        let status = parse_status(output).unwrap();
        assert_eq!(status.branch, "detached");
        assert_eq!(status.commit, "abcdef1");
        assert!(status.is_clean());
    }

    #[test]
    fn unborn_head_leaves_commit_empty() {
        let output = b"# branch.oid (initial)\0# branch.head main\0";
        let status = parse_status(output).unwrap();
        assert_eq!(status.branch, "main");
        assert!(status.commit.is_empty());
        assert!(status.is_clean());
    }

    #[test]
    fn counts_each_untracked_file_in_a_new_directory() {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {:?}", output.stderr);
        };
        run(&["init", "-q"]);
        std::fs::create_dir_all(dir.path().join("new/sub")).unwrap();
        for (path, content) in [
            ("new/a.txt", "a"),
            ("new/b.txt", "b"),
            ("new/sub/c.txt", "c"),
        ] {
            std::fs::write(dir.path().join(path), content).unwrap();
        }

        // `--untracked-files=normal` 会把整个目录折叠成一条 `? new/`，
        // 与 Git 窗口的逐文件口径不一致。
        let status = inspect(dir.path()).expect("git status");
        assert_eq!(status.untracked, 3);
    }

    #[test]
    fn inspect_sums_tracked_lines_and_skips_untracked() {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {:?}", output.stderr);
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@t"]);
        run(&["config", "user.name", "t"]);
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-qm", "init"]);
        // 已追踪文件改 1 删 1 加 1：deletions=1（two→TWO）、insertions=2（TWO、four）。
        std::fs::write(dir.path().join("a.txt"), "one\nTWO\nfour\n").unwrap();
        // 未追踪文件不计行数（与 Git 窗口每文件口径一致）。
        std::fs::write(dir.path().join("new.txt"), "x\ny\nz\n").unwrap();

        let status = inspect(dir.path()).expect("git status");
        assert_eq!(status.modified, 1);
        assert_eq!(status.untracked, 1);
        assert_eq!((status.insertions, status.deletions), (2, 1));
    }
}
