//! Git domain types.

use serde::{Deserialize, Serialize};

use crate::git_status::GitStatus;

pub const MAX_DIFF_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_DIFF_LINES: usize = 10_000;
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("无法执行 git：{0}")]
    Spawn(#[from] std::io::Error),
    #[error("{0}")]
    CommandFailed(String),
    #[error("差异内容超过 {MAX_DIFF_BYTES} 字节，未加载以保持界面可用")]
    DiffTooLarge,
}

/// 单个文件在索引（已暂存）或工作区（未暂存）中的变更状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChangeStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
    Conflict,
    Untracked,
}

impl ChangeStatus {
    /// 列表行首的状态字形（VS Code 风格）。
    pub fn glyph(self) -> &'static str {
        match self {
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Conflict => "!",
            Self::Untracked => "?",
        }
    }
}

/// 一条（路径，暂存态）上的改动。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    /// 当前磁盘上的路径（重命名的目标路径）。
    pub path: String,
    /// 重命名/复制的源路径。
    pub orig_path: Option<String>,
    pub status: ChangeStatus,
    /// true = 已暂存（相对 HEAD），false = 工作区未暂存（相对索引）。
    pub staged: bool,
    pub insertions: usize,
    pub deletions: usize,
}

/// 校验仓库内相对文件路径，作为 Git 结构化操作的信任边界：
/// 拒绝空串、控制字符、绝对路径/盘符/UNC、`.` / `..` 组件、空组件与 `.git` 元数据目录。
pub fn validate_repo_relative_path(path: &str) -> Result<(), &'static str> {
    if path.is_empty() {
        return Err("路径不能为空");
    }
    if path.len() > 4096 {
        return Err("路径过长");
    }
    if path.chars().any(char::is_control) {
        return Err("路径包含控制字符");
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Err("路径必须为仓库内相对路径");
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        // Windows 语义的盘符前缀才危险：`C:/...` / `C:\...` 在所有平台都拒绝，
        // `C:relative` 仅在 Windows 上拒绝；非 Windows 的 `a:note.txt` 是合法文件名。
        let after = bytes.get(2).copied();
        if cfg!(windows) || matches!(after, Some(b'/') | Some(b'\\')) {
            return Err("路径必须为仓库内相对路径");
        }
    }
    for part in path.split(['/', '\\']) {
        if part.is_empty() {
            return Err("路径不能包含空组件");
        }
        if part == "." || part == ".." {
            return Err("路径不能越出仓库范围");
        }
        if part.eq_ignore_ascii_case(".git") {
            return Err("路径不能指向 .git");
        }
    }
    Ok(())
}

/// 校验 `FileChange` 携带的目标/源路径都限制在仓库相对范围内。
pub fn validate_file_change_paths(entry: &FileChange) -> Result<(), &'static str> {
    validate_repo_relative_path(&entry.path)?;
    if let Some(orig) = entry.orig_path.as_deref() {
        validate_repo_relative_path(orig)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffLineKind {
    /// `@@ -a,b +c,d @@` 的 hunk 头。
    Hunk,
    Context,
    Added,
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    /// 所属 Hunk 的索引；未跟踪文件的合成新增行没有 Hunk。
    pub hunk_index: Option<usize>,
    /// 旧文件行号（`-` / 上下文行有值，新增行为 None）。
    pub old_ln: Option<u32>,
    /// 新文件行号（`+` / 上下文行有值，删除行为 None）。
    pub new_ln: Option<u32>,
    pub text: String,
}

/// 一个文件的完整 diff 内容（选中行渲染用）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub lines: Vec<DiffLine>,
    /// 二进制文件：无文本 hunk。
    pub binary: bool,
}

/// 一次工作区扫描的变更列表与分支状态。
///
/// 两者来自同一份 porcelain 输出，避免界面层为状态栏额外启动一次 `git status`。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeScan {
    pub changes: Vec<FileChange>,
    pub status: Option<GitStatus>,
}

#[cfg(test)]
mod path_validation_tests {
    use super::*;

    #[test]
    fn repo_relative_path_validation_rejects_escape_and_git_metadata() {
        for valid in ["a.txt", "src/lib.rs", "dir/.gitignore", "a..b"] {
            assert!(
                validate_repo_relative_path(valid).is_ok(),
                "应接受仓库内相对路径: {valid}"
            );
        }
        for invalid in [
            "",
            "/etc/passwd",
            "\\server\\share",
            "C:\\Windows\\win.ini",
            "../outside",
            "a/../b",
            ".git/config",
            "sub/.GIT/index",
            "a//b",
            "a\nb",
            "a\0b",
        ] {
            assert!(
                validate_repo_relative_path(invalid).is_err(),
                "必须拒绝越界/元数据路径: {invalid:?}"
            );
        }
    }

    #[test]
    fn file_change_validation_checks_both_paths() {
        let mut entry = FileChange {
            path: "renamed.txt".to_string(),
            orig_path: Some("old.txt".to_string()),
            status: ChangeStatus::Renamed,
            staged: false,
            insertions: 0,
            deletions: 0,
        };
        assert!(validate_file_change_paths(&entry).is_ok());
        entry.orig_path = Some("../old.txt".to_string());
        assert!(validate_file_change_paths(&entry).is_err());
    }

    #[test]
    fn colon_filenames_are_valid_on_unix() {
        #[cfg(not(windows))]
        for path in ["a:note.txt", "v:x", "dir/a:b.txt"] {
            assert!(
                validate_repo_relative_path(path).is_ok(),
                "Unix 冒号文件名必须可用: {path}"
            );
        }
        assert!(validate_repo_relative_path("C:/Windows/win.ini").is_err());
        assert!(validate_repo_relative_path("C:\\Windows\\win.ini").is_err());
        #[cfg(windows)]
        assert!(validate_repo_relative_path("C:relative.txt").is_err());
    }
}
