use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::command::{split_fields, split_nul};

/// Parses `--numstat -z` output where each record is `added<TAB>deleted<TAB>path`
/// and renames are encoded as an empty `path` followed by `old` and `new` NUL records.
fn parse_numstat_entries<F>(output: &[u8], mut on_entry: F)
where
    F: FnMut(&[u8], &[u8], &[u8], Option<&[u8]>),
{
    let records = split_nul(output).collect::<Vec<_>>();
    let mut index = 0;
    while let Some(record) = records.get(index) {
        index += 1;
        if record.is_empty() {
            continue;
        }
        let Some((added, rest)) = split_fields(record, b'\t', 1) else {
            continue;
        };
        let Some((deleted, path)) = split_fields(rest, b'\t', 1) else {
            continue;
        };
        if path.is_empty() {
            let old = records.get(index).copied();
            let new = records.get(index + 1).copied();
            if let (Some(old), Some(new)) = (old, new) {
                index += 2;
                on_entry(added, deleted, new, Some(old));
            }
        } else {
            on_entry(added, deleted, path, None);
        }
    }
}

/// Builds `path -> (insertions, deletions)` map for working-tree scans.
///
/// Keys are raw `-z` bytes (`Vec<u8>`) so distinct non-UTF8 filenames that share
/// the same lossy display never collapse into one entry; lossy conversion
/// happens only at display time in `scan.rs`.
pub fn numstat_map(output: &[u8]) -> HashMap<Vec<u8>, (usize, usize)> {
    let mut map = HashMap::new();
    parse_numstat_entries(output, |added, deleted, path, _old| {
        let key = path.to_vec();
        let insertions = parse_count(added);
        let deletions = parse_count(deleted);
        map.insert(key, (insertions, deletions));
    });
    map
}

/// Parses per-commit file changes for `git show --numstat -z`.
pub fn parse_numstat_vec(output: &[u8]) -> Vec<crate::git_history::CommitFileChange> {
    let mut out = Vec::new();
    parse_numstat_entries(output, |added, deleted, path, old| {
        let binary = added == b"-" || deleted == b"-";
        out.push(crate::git_history::CommitFileChange {
            path: String::from_utf8_lossy(path).into_owned(),
            old_path: old.map(|v| String::from_utf8_lossy(v).into_owned()),
            insertions: parse_count(added),
            deletions: parse_count(deleted),
            binary,
        });
    });
    out
}

/// 已追踪 `numstat` 求和（已暂存 + 未暂存）再加未追踪文件新增行数。
/// `scan_changes` 与 `git_status::inspect` 共用同一函数，口径只改一处。
pub fn line_totals(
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

pub fn parse_count(value: &[u8]) -> usize {
    std::str::from_utf8(value)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// 新增文件（未追踪）的行数统计：空文件为 0，非空按 `\n` 个数 +（末尾非 `\n` 则 +1）。
/// 例：`a\n`→1，`a\nb\nc`→3，`a`→1。
/// 前 8KB 含 NUL 按二进制计 0，与 `numstat` 的 `- -`→0 口径一致。
pub fn count_new_file_lines(bytes: &[u8]) -> usize {
    if bytes.is_empty() {
        return 0;
    }
    let head = &bytes[..bytes.len().min(8192)];
    if head.contains(&0) {
        return 0;
    }
    let mut lines = bytes.iter().filter(|&&byte| byte == b'\n').count();
    if bytes[bytes.len() - 1] != b'\n' {
        lines += 1;
    }
    lines
}

/// 读未追踪文件并计入新增行数：读失败、目录、坏 symlink 一律按 0 计，不抛错。
/// ponytail: 一次 `fs::read` 后内存计数，不另起 git 进程；14 个小文件场景下最省，
/// 大文件也不设上限，保持口径简单可预测。
pub fn untracked_file_insertions(cwd: &Path, raw_path: &[u8]) -> usize {
    let full = join_raw_path(cwd, raw_path);
    let (Ok(root), Ok(real)) = (dunce::canonicalize(cwd), dunce::canonicalize(&full)) else {
        return 0;
    };
    if !real.starts_with(&root) {
        return 0;
    }
    let Ok(bytes) = std::fs::read(&real) else {
        return 0;
    };
    count_new_file_lines(&bytes)
}

/// 原始字节 join `cwd`：展示才 lossy，不同非 UTF-8 文件名不合流，与 `scan.rs` 一致。
fn join_raw_path(cwd: &Path, raw_path: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        cwd.join(OsStr::from_bytes(raw_path))
    }
    #[cfg(not(unix))]
    {
        cwd.join(String::from_utf8_lossy(raw_path).as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_numstat_with_renames_and_binaries() {
        let bytes = b"2\t1\trenamed.txt\0-\t-\tb.bin\x000\t0\t\0old name\0new name\0";
        let map = numstat_map(bytes);
        assert_eq!(map.get(b"renamed.txt".as_slice()), Some(&(2, 1)));
        assert_eq!(map.get(b"new name".as_slice()), Some(&(0, 0)));
        assert_eq!(map.get(b"b.bin".as_slice()), Some(&(0, 0)));
    }

    #[test]
    fn non_utf8_paths_do_not_merge_counts() {
        // `a\xff` 与 `a\xfe` 的 lossy 显示同为 `a�`，但原始字节不同，统计必须各自保留。
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"2\t1\t");
        bytes.extend_from_slice(b"a\xff");
        bytes.push(0);
        bytes.extend_from_slice(b"3\t4\t");
        bytes.extend_from_slice(b"a\xfe");
        bytes.push(0);
        let map = numstat_map(&bytes);
        assert_eq!(map.len(), 2);
        assert_eq!(map.get(b"a\xff".as_slice()), Some(&(2, 1)));
        assert_eq!(map.get(b"a\xfe".as_slice()), Some(&(3, 4)));
    }

    #[test]
    fn counts_new_file_lines() {
        assert_eq!(count_new_file_lines(b""), 0);
        assert_eq!(count_new_file_lines(b"a\n"), 1);
        assert_eq!(count_new_file_lines(b"a\nb\nc"), 3);
        assert_eq!(count_new_file_lines(b"a"), 1);
        assert_eq!(count_new_file_lines(b"x\ny\nz\n"), 3);
    }

    #[test]
    fn binary_prefix_counts_as_zero() {
        let mut bytes = vec![b'a', b'\n', 0, b'b', b'\n'];
        assert_eq!(count_new_file_lines(&bytes), 0);
        bytes = vec![0; 10];
        assert_eq!(count_new_file_lines(&bytes), 0);
    }

    #[test]
    fn missing_file_counts_as_zero() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(untracked_file_insertions(dir.path(), b"nope.txt"), 0);
    }

    #[test]
    fn directory_and_empty_file_count_as_zero() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        assert_eq!(untracked_file_insertions(dir.path(), b"sub"), 0);
        std::fs::write(dir.path().join("empty.txt"), b"").unwrap();
        assert_eq!(untracked_file_insertions(dir.path(), b"empty.txt"), 0);
    }

    #[test]
    fn file_without_trailing_newline_counts_last_line() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"a\nb\nc").unwrap();
        assert_eq!(untracked_file_insertions(dir.path(), b"a.txt"), 3);
    }
}
