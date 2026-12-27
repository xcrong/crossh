use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::git::GitError;

/// `porcelain=v2` 状态扫描共用参数：逐文件列出未追踪（不折叠目录），`-z` 以 NUL 分隔。
/// `git_status::inspect` 与 `git::scan::scan_changes` 共用，改口径只改一处。
pub const PORCELAIN_STATUS_ARGS: &[&str] = &[
    "status",
    "--porcelain=v2",
    "--branch",
    "-z",
    "--untracked-files=all",
];

/// 按 NUL 切分 git `-z` 输出：空记录由调用方过滤（rename 后的源路径以空 NUL 段呈现）。
pub fn split_nul(output: &[u8]) -> impl Iterator<Item = &[u8]> + '_ {
    output.split(|byte| *byte == 0)
}

/// 从第 `nth` 个分隔符后拆分记录：路径含分隔符时仍正确（只切前 N 个）。
/// `scan` 的空格切分与 `numstat` 的 TAB 切分共用；rename 的多记录消费仍由调用方特化处理。
pub fn split_fields(record: &[u8], sep: u8, nth: usize) -> Option<(&[u8], &[u8])> {
    let mut seen = 0;
    for (index, byte) in record.iter().enumerate() {
        if *byte == sep {
            seen += 1;
            if seen == nth {
                return Some((&record[..index], &record[index + 1..]));
            }
        }
    }
    None
}

/// 所有 git 调用的唯一入口：`git -C <cwd>`，Windows 上带 CREATE_NO_WINDOW，
/// 防止 git.exe（控制台子系统）在 GUI 会话里闪出黑窗口。
pub fn git_command(cwd: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(cwd);
    crate::process::no_window(&mut cmd);
    cmd
}

/// Runs `git -C <cwd> <args>` and maps non-zero exit to `GitError::CommandFailed`.
pub fn run_git(cwd: &Path, args: &[&str]) -> Result<(), GitError> {
    let output = git_command(cwd).args(args).output()?;
    git_result(output)
}

/// Runs `git -C <cwd> <args> -- <paths>` and maps failure to `GitError`.
pub fn run_git_paths(cwd: &Path, args: &[&str], paths: &[String]) -> Result<(), GitError> {
    let output = git_command(cwd).args(args).args(paths).output()?;
    git_result(output)
}

/// Single-path variant used by conflict resolution.
pub fn run_git_path(cwd: &Path, args: &[&str], path: &str) -> Result<(), GitError> {
    let output = git_command(cwd)
        .args(args)
        .arg(path)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(command_error(output.status, &output.stderr))
    }
}

/// Runs `git -C <cwd> <args>` where args are owned `String`s and returns stdout.
/// Used by `git_branch` / `git_history` / `git_stash` which build `Vec<String>`.
pub fn run_git_output(cwd: &Path, args: &[String]) -> Result<Vec<u8>, GitError> {
    let output = git_command(cwd)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        // 后台调用无 TTY：禁止鉴权弹窗，否则需密码的远端会挂住线程。
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(command_error(output.status, &output.stderr))
    }
}

/// Read-only helper that adds `GIT_OPTIONAL_LOCKS=0` and returns stdout.
pub fn git_output(cwd: &Path, args: &[&str]) -> Result<Vec<u8>, GitError> {
    let output = git_command(cwd)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()?;
    git_stdout(output)
}

/// Best-effort variant for status probing where failure is mapped to `None`.
pub fn try_git_output(cwd: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let output = git_command(cwd)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

/// Limited variant that caps stdout at `limit + 1` bytes to detect overflow.
pub fn git_output_limited(cwd: &Path, args: &[&str], limit: u64) -> Result<Vec<u8>, GitError> {
    let mut child = git_command(cwd)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stderr = child.stderr.take().expect("piped stderr must exist");
    let stderr_reader = std::thread::spawn(move || {
        let mut stderr_bytes = Vec::new();
        let _ = stderr.take(64 * 1024).read_to_end(&mut stderr_bytes);
        stderr_bytes
    });
    let mut stdout = child.stdout.take().expect("piped stdout must exist");
    let mut bytes = Vec::new();
    stdout.by_ref().take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        let _ = child.kill();
        let _ = child.wait();
        let _ = stderr_reader.join();
        return Err(GitError::DiffTooLarge);
    }
    let status = child.wait()?;
    let stderr_bytes = stderr_reader.join().unwrap_or_default();
    if status.success() {
        Ok(bytes)
    } else {
        Err(command_error(status, &stderr_bytes))
    }
}

pub fn git_result(output: std::process::Output) -> Result<(), GitError> {
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let message = if stderr.is_empty() {
        format!("git 命令失败：{}", output.status)
    } else {
        stderr
    };
    Err(GitError::CommandFailed(redact_credentials(&message)))
}

pub fn git_stdout(output: std::process::Output) -> Result<Vec<u8>, GitError> {
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(command_error(output.status, &output.stderr))
    }
}

pub fn command_error(status: std::process::ExitStatus, stderr: &[u8]) -> GitError {
    let stderr = String::from_utf8_lossy(stderr).trim().to_string();
    let message = if stderr.is_empty() {
        format!("git 命令失败：{status}")
    } else {
        stderr
    };
    GitError::CommandFailed(redact_credentials(&message))
}

/// 凭据脱敏唯一入口：本地与远端 Git 错误共用。
///
/// 对错误文本中带 `scheme://` 的 URL：authority 内的任意 userinfo（`user:pass@`
/// 或 `token@`）折叠为 `***`，查询串/片段整体折叠为 `?***` / `#***`；
/// 无 userinfo/query 的普通 URL 保持不变。
pub fn redact_credentials(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut cursor = 0;
    while let Some(relative) = message[cursor..].find("://") {
        let auth_start = cursor + relative + 3;
        out.push_str(&message[cursor..auth_start]);
        let rest = &message[auth_start..];
        let auth_len = rest
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(c, '/' | '?' | '#' | '\'' | '"' | '<' | '>' | ')' | ']')
            })
            .unwrap_or(rest.len());
        let authority = &rest[..auth_len];
        if let Some(at) = authority.find('@') {
            out.push_str("***");
            out.push_str(&authority[at..]);
        } else {
            out.push_str(authority);
        }
        let after_auth = auth_start + auth_len;
        let tail = &message[after_auth..];
        let url_end_len = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '<' | '>' | ')' | ']'))
            .unwrap_or(tail.len());
        let url_tail = &tail[..url_end_len];
        if let Some(mark) = url_tail.find(['?', '#']) {
            out.push_str(&url_tail[..mark]);
            out.push_str(&url_tail[mark..mark + 1]);
            out.push_str("***");
        } else {
            out.push_str(url_tail);
        }
        cursor = after_auth + url_end_len;
    }
    out.push_str(&message[cursor..]);
    out
}

/// Shared `field` helper: trims `\r`/`\n` on both ends.
pub fn field(value: &[u8]) -> String {
    String::from_utf8_lossy(value)
        .trim_matches(['\r', '\n'])
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_credentials_but_keeps_other_text() {
        let message = "fatal: unable to access 'http://user:s3cret@host/repo.git/': error";
        let redacted = redact_credentials(message);
        assert!(!redacted.contains("s3cret"));
        assert!(redacted.contains("http://***@host"));
        // 没有 `user:pass@` 的普通 URL 保持原样（路径中的 @ 不是 userinfo）。
        assert_eq!(redact_credentials("http://host/repo"), "http://host/repo");
        assert_eq!(
            redact_credentials("http://host/user@host"),
            "http://host/user@host"
        );
    }

    #[test]
    fn redacts_query_tokens_and_userinfo_without_colon() {
        let cases = [
            (
                "fatal: unable to access 'https://host/repo.git?access_token=SECRET': failed",
                "https://host/repo.git?***",
            ),
            (
                "fatal: unable to access 'https://tokenvalue@host/repo.git': failed",
                "https://***@host/repo.git",
            ),
            (
                "fatal: unable to access 'https://host/repo.git#token=SECRET': failed",
                "https://host/repo.git#***",
            ),
        ];
        for (message, expected) in cases {
            let redacted = redact_credentials(message);
            assert!(!redacted.contains("SECRET"), "secret leaked: {redacted}");
            assert!(
                !redacted.contains("tokenvalue"),
                "userinfo leaked: {redacted}"
            );
            assert!(redacted.contains(expected), "got: {redacted}");
        }
        // 多个 URL 都要处理。
        let redacted = redact_credentials(
            "failed 'https://a.example/x?access_token=one' and 'https://two@b.example/y'",
        );
        assert!(!redacted.contains("one"));
        assert!(!redacted.contains("two@"));
        assert!(redacted.contains("https://a.example/x?***"));
        assert!(redacted.contains("https://***@b.example/y"));
    }
}
