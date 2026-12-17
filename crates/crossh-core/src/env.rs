//! 环境变量的唯一真相来源（终端与「打开 editor」按钮共用）。
//!
//! macOS GUI 进程（dock/访达启动）继承的 PATH 仅为
//! `/usr/bin:/bin:/usr/sbin:/sbin`，Homebrew 安装的命令
//! （`/opt/homebrew/bin`、`/usr/local/bin`）天然缺失。
//! 本模块是唯一的补全点：登录 shell 探查 + 固定回退目录合并。
//! 调用方（终端会话基线、编辑器检测、单实例转发）只调这里，
//! 不得各自再拼一份 FALLBACK（用户已确认：两端不能各一套）。
//!
//! 本模块纯逻辑，零 `gpui`、零 `tokio`，只用 `std::process` 探查。

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
#[cfg(unix)]
use std::process::Command;
use std::sync::OnceLock;

/// GUI 最小 PATH 下的固定回退目录：只补 Homebrew 默认前缀，不做他用。
#[cfg(unix)]
const FALLBACK_PATH_DIRS: &[&str] = &[
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/opt/homebrew/sbin",
    "/usr/local/sbin",
];
#[cfg(windows)]
const FALLBACK_PATH_DIRS: &[&str] = &[];

static CACHED_LOGIN_SHELL_PATH: OnceLock<Option<OsString>> = OnceLock::new();

/// 合并 `env_path`、登录 shell 的 PATH 与固定回退目录，去重且保持顺序：
/// env 优先，其次 shell，最后回退。纯函数便于测试注入。
pub fn merge_paths(env_path: &OsStr, shell_path: Option<&OsStr>) -> OsString {
    let mut seen = HashSet::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in std::env::split_paths(env_path) {
        if seen.insert(dir.clone()) {
            dirs.push(dir);
        }
    }
    if let Some(shell) = shell_path {
        for dir in std::env::split_paths(shell) {
            if seen.insert(dir.clone()) {
                dirs.push(dir);
            }
        }
    }
    for fallback in FALLBACK_PATH_DIRS {
        let pb = PathBuf::from(fallback);
        if seen.insert(pb.clone()) {
            dirs.push(pb);
        }
    }
    std::env::join_paths(dirs).unwrap_or_default()
}

#[cfg(unix)]
#[allow(clippy::collapsible_if)]
fn login_shell_path() -> Option<OsString> {
    let mut candidates: Vec<OsString> = Vec::new();
    if let Some(shell) = std::env::var_os("SHELL")
        && !shell.is_empty()
    {
        candidates.push(shell);
    }
    candidates.push(OsString::from("/bin/zsh"));
    candidates.push(OsString::from("/bin/bash"));
    for shell in candidates {
        let output = Command::new(&shell)
            .arg("-l")
            .arg("-c")
            .arg("printf '%s' \"$PATH\"")
            .output();
        if let Ok(out) = output
            && out.status.success()
            && let Ok(s) = String::from_utf8(out.stdout)
        {
            let trimmed = s.trim().to_string();
            if !trimmed.is_empty() {
                return Some(OsString::from(trimmed));
            }
        }
    }
    None
}

#[cfg(windows)]
fn login_shell_path() -> Option<OsString> {
    None
}

fn cached_login_shell_path() -> Option<OsString> {
    CACHED_LOGIN_SHELL_PATH
        .get_or_init(login_shell_path)
        .clone()
}

/// 给定 `env_path` 的合并后 PATH（自动补全 shell 与回退目录）。
/// 调用方已有 PATH 快照（会话基线、转发来的 PATH）时用此函数，
/// 而非直接拼回退目录。
pub fn effective_path_for(env_path: &OsStr) -> OsString {
    let shell = cached_login_shell_path();
    merge_paths(env_path, shell.as_deref())
}

/// 当前进程的合并后 PATH，自动补全 shell 与回退目录。
/// 调用方应使用此函数而非直接 `var_os("PATH")`。
pub fn effective_path() -> OsString {
    let env_path = std::env::var_os("PATH").unwrap_or_default();
    effective_path_for(&env_path)
}

/// 合并基线 env 的 PATH 并保留其余变量（只增不减：其余键原样保留）。
/// 终端会话基线（调用方快照 / daemon 自身）经此函数再进 PTY。
///
/// PATH 键大小写不敏感查找（Windows 环境块里通常是 `Path`）：既要读到原值，
/// 也要移除旧键，避免 `Path` 与空 `PATH` 同时进子进程、按哈希顺序随机覆盖。
pub fn effective_env(base: &HashMap<String, String>) -> HashMap<String, String> {
    let mut merged = base.clone();
    let path_key = merged
        .keys()
        .find(|k| k.eq_ignore_ascii_case("PATH"))
        .cloned();
    let path = path_key
        .as_ref()
        .and_then(|k| merged.get(k))
        .map(OsString::from)
        .unwrap_or_default();
    if let Some(key) = &path_key {
        merged.remove(key);
    }
    merged.insert(
        "PATH".to_string(),
        effective_path_for(&path).to_string_lossy().into_owned(),
    );
    merged
}

/// 当前进程的环境快照（PATH 已合并）：发往 daemon 的 `CreateRequest.env`
/// 与 daemon 内 spawn 的回退基线都用此函数，不再裸 `vars_os`。
pub fn snapshot() -> Vec<(String, String)> {
    let base: HashMap<String, String> = std::env::vars_os()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();
    effective_env(&base).into_iter().collect()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};

    #[test]
    fn spec_gui_minimal_path_augmented_with_homebrew_fallback() {
        let gui_path = OsStr::new("/usr/bin:/bin:/usr/sbin:/sbin");
        let merged = super::effective_path_for(gui_path);
        let dirs: Vec<PathBuf> = std::env::split_paths(&merged).collect();
        assert!(dirs.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(dirs.contains(&PathBuf::from("/usr/local/bin")));
        let pos_bin = dirs
            .iter()
            .position(|p| p == &PathBuf::from("/usr/bin"))
            .unwrap();
        let pos_brew = dirs
            .iter()
            .position(|p| p == &PathBuf::from("/opt/homebrew/bin"))
            .unwrap();
        assert!(pos_brew > pos_bin);
    }

    #[test]
    fn spec_merge_dedup_shell_path() {
        let env = OsStr::new("/opt/homebrew/bin:/usr/bin");
        let shell = Some(OsStr::new("/opt/homebrew/bin:/usr/local/bin:/usr/bin"));
        let merged = super::merge_paths(env, shell);
        let dirs: Vec<PathBuf> = std::env::split_paths(&merged).collect();
        assert_eq!(dirs[0], PathBuf::from("/opt/homebrew/bin"));
        assert_eq!(dirs[1], PathBuf::from("/usr/bin"));
        assert!(dirs.contains(&PathBuf::from("/usr/local/bin")));
        assert_eq!(
            dirs.iter()
                .filter(|p| p.as_path() == Path::new("/opt/homebrew/bin"))
                .count(),
            1
        );
    }

    #[test]
    fn spec_effective_env_merges_path_and_keeps_other_vars() {
        let mut base = std::collections::HashMap::new();
        base.insert("PATH".to_string(), "/usr/bin".to_string());
        base.insert("CROSSH_ENV_PROBE".to_string(), "probe-ok".to_string());
        let merged = super::effective_env(&base);
        assert_eq!(
            merged.get("CROSSH_ENV_PROBE").map(String::as_str),
            Some("probe-ok")
        );
        let path = merged.get("PATH").expect("PATH should survive");
        let dirs: Vec<PathBuf> = std::env::split_paths(OsStr::new(path)).collect();
        assert_eq!(dirs[0], PathBuf::from("/usr/bin"));
        assert!(dirs.contains(&PathBuf::from("/opt/homebrew/bin")));
        // 快照只是 effective_env 的薄封装：覆盖合并语义即覆盖快照语义，不再单测 snapshot。
    }

    #[test]
    fn spec_effective_env_path_key_is_case_insensitive() {
        let mut base = std::collections::HashMap::new();
        base.insert("Path".to_string(), "probe-bin-dir".to_string());
        let merged = super::effective_env(&base);
        assert!(!merged.contains_key("Path"), "old Path key must be removed");
        let path = merged.get("PATH").expect("PATH should be present");
        let dirs: Vec<PathBuf> = std::env::split_paths(OsStr::new(path)).collect();
        assert!(dirs.contains(&PathBuf::from("probe-bin-dir")));
    }
}
