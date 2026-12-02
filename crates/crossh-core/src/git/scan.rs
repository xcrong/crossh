use std::collections::HashMap;
use std::path::Path;

use crate::git::command::git_output;
use crate::git::numstat::{numstat_map, untracked_file_insertions};
use crate::git::types::{ChangeScan, ChangeStatus, FileChange, GitError};
use crate::git_status::parse_status;

/// 扫描目录下的变更与分支状态。
pub fn scan_changes(cwd: &Path) -> Result<ChangeScan, GitError> {
    let output = git_output(
        cwd,
        // 逐个列出未追踪文件（而非折叠成 `dir/`），使其真正可见。
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
        ],
    )?;
    let staged_counts = numstat_map(&git_output(cwd, &["diff", "--cached", "--numstat", "-z"])?);
    let working_counts = numstat_map(&git_output(cwd, &["diff", "--numstat", "-z"])?);

    let mut changes = Vec::new();
    let mut untracked_insertions = 0;
    let records = output.split(|byte| *byte == 0).collect::<Vec<_>>();
    let mut index = 0;
    while index < records.len() {
        let record = records[index];
        index += 1;
        if record.is_empty() || record.first() == Some(&b'#') {
            continue;
        }

        match record.first().copied() {
            Some(b'1' | b'2') => parse_change_record(
                record,
                &records,
                &mut index,
                &mut changes,
                &staged_counts,
                &working_counts,
            ),
            Some(b'u') => {
                if let Some((_, path)) = split_after_spaces(record, 10) {
                    push_plain_change(path, ChangeStatus::Conflict, 0, &mut changes);
                }
            }
            Some(b'?') => {
                if let Some(space) = record.iter().position(|byte| *byte == b' ') {
                    let raw_path = &record[space + 1..];
                    // ponytail: 未追踪无 `numstat`，直接读文件计新增行，一次 `fs::read` 不另起进程。
                    let lines = untracked_file_insertions(cwd, raw_path);
                    untracked_insertions += lines;
                    push_plain_change(raw_path, ChangeStatus::Untracked, lines, &mut changes);
                }
            }
            _ => {}
        }
    }

    changes.sort_by_key(|entry| (!entry.staged, entry.status.rank(), entry.path.clone()));
    let mut status = parse_status(&output);
    // 行数摘要：已追踪 `numstat`（暂存 + 未暂存）+ 未追踪文件新增行数，不另起 git 进程；
    // 冲突文件无行数（0），与状态栏口径一致。
    if let Some(status) = status.as_mut() {
        let (insertions, deletions) =
            line_totals(&staged_counts, &working_counts, untracked_insertions);
        status.insertions = insertions;
        status.deletions = deletions;
    }
    Ok(ChangeScan { changes, status })
}

/// 已追踪 `numstat` 求和（已暂存 + 未暂存）再加未追踪文件新增行数。
fn line_totals(
    staged: &HashMap<Vec<u8>, (usize, usize)>,
    working: &HashMap<Vec<u8>, (usize, usize)>,
    untracked_insertions: usize,
) -> (usize, usize) {
    let mut insertions = untracked_insertions;
    let mut deletions = 0;
    for (_, (added, removed)) in staged.iter().chain(working.iter()) {
        insertions += added;
        deletions += removed;
    }
    (insertions, deletions)
}

/// 解析 porcelain v2 的 `1`/`2` 记录，并在需要时消费其后的 rename 源路径片段。
fn parse_change_record(
    record: &[u8],
    records: &[&[u8]],
    index: &mut usize,
    changes: &mut Vec<FileChange>,
    staged_counts: &HashMap<Vec<u8>, (usize, usize)>,
    working_counts: &HashMap<Vec<u8>, (usize, usize)>,
) {
    let field_count = if record[0] == b'2' { 9 } else { 8 };
    let Some((prefix, raw_path)) = split_after_spaces(record, field_count) else {
        return;
    };
    let mut fields = prefix.split(|byte| *byte == b' ');
    let _kind = fields.next();
    let Some(xy) = fields.next() else {
        return;
    };
    let mut orig_raw = None;
    if record[0] == b'2' {
        // -z 模式下源路径是记录后的下一个 NUL 片段。
        if let Some(extra) = records.get(*index)
            && !extra.is_empty()
        {
            orig_raw = Some(*extra);
            *index += 1;
        }
    }
    let index_status = xy.first().copied().unwrap_or(b'.');
    let worktree_status = xy.get(1).copied().unwrap_or(b'.');
    if index_status != b'.' {
        changes.push(file_change(
            raw_path,
            orig_raw,
            index_status,
            true,
            staged_counts,
        ));
    }
    if worktree_status != b'.' {
        changes.push(file_change(
            raw_path,
            if is_rename(index_status) {
                orig_raw
            } else {
                None
            },
            worktree_status,
            false,
            working_counts,
        ));
    }
}

/// 追加一条无 diff 统计的变更：未追踪带实计新增行，冲突为 0。
fn push_plain_change(
    path: &[u8],
    status: ChangeStatus,
    insertions: usize,
    changes: &mut Vec<FileChange>,
) {
    changes.push(FileChange {
        path: String::from_utf8_lossy(path).into_owned(),
        orig_path: None,
        status,
        staged: false,
        insertions,
        deletions: 0,
    });
}

/// 拆出 v2 状态记录的所有空白字段。
fn split_after_spaces(record: &[u8], spaces: usize) -> Option<(&[u8], &[u8])> {
    let mut seen = 0;
    for (index, byte) in record.iter().enumerate() {
        if *byte == b' ' {
            seen += 1;
            if seen == spaces {
                return Some((&record[..index], &record[index + 1..]));
            }
        }
    }
    None
}

fn is_rename(status: u8) -> bool {
    matches!(status, b'R' | b'C')
}

fn file_change(
    raw_path: &[u8],
    orig_raw: Option<&[u8]>,
    status: u8,
    staged: bool,
    counts: &HashMap<Vec<u8>, (usize, usize)>,
) -> FileChange {
    // 原始字节透传查表，展示才 lossy：不同非 UTF8 文件名不再合流。
    let (insertions, deletions) = counts.get(raw_path).copied().unwrap_or((0, 0));
    FileChange {
        path: String::from_utf8_lossy(raw_path).into_owned(),
        orig_path: orig_raw.map(|bytes| String::from_utf8_lossy(bytes).into_owned()),
        status: match status {
            b'A' => ChangeStatus::Added,
            b'D' => ChangeStatus::Deleted,
            b'R' | b'C' => ChangeStatus::Renamed,
            b'U' => ChangeStatus::Conflict,
            _ => ChangeStatus::Modified,
        },
        staged,
        insertions,
        deletions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_totals_include_untracked() {
        let mut staged = HashMap::new();
        staged.insert(b"a.txt".to_vec(), (2, 1));
        let working = HashMap::new();
        assert_eq!(line_totals(&staged, &working, 0), (2, 1));
        assert_eq!(line_totals(&staged, &working, 3), (5, 1));
    }

    #[test]
    fn scan_counts_untracked_lines_in_entries_and_status() {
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
        std::fs::write(dir.path().join("a.txt"), "one\nTWO\nfour\n").unwrap();
        // 未追踪 3 行应计入每文件与总数。
        std::fs::write(dir.path().join("new.txt"), "x\ny\nz\n").unwrap();

        let scan = scan_changes(dir.path()).expect("scan");
        let untracked = scan
            .changes
            .iter()
            .find(|entry| entry.path == "new.txt")
            .expect("untracked entry");
        assert_eq!((untracked.insertions, untracked.deletions), (3, 0));
        let status = scan.status.expect("status");
        assert_eq!((status.insertions, status.deletions), (5, 1));
    }
}
