//! 本地系统相关配置与工具。
//!
//! crossh 的配置根只有一个解析器：
//!
//! - `CROSSH_CONFIG_DIR` 的值**直接就是**配置根（debug/release 都不加后缀），
//!   须为绝对路径；相对路径按进程当前工作目录解析后做词法规范化
//!   （会随 cwd 漂移，仅为兼容兜底，请改用绝对路径）；
//! - 未设置时取 `home_dir()/.config/crossh[-dev]`（debug 加 `-dev`）；
//! - settings 写入与读取落点都是 `settings.toml`，无旧路径回退；
//! - 工作区文件是 `daemon/workspace.json`。
//!
//! 权限说明：Unix 下目录收敛为 `0700` / 文件为 `0600`；
//! Windows 下 `restrict_dir` / `restrict_file` 目前是空操作，
//! 不显式设置 DACL（与旧行为一致，仅文档化，不在此做 ACL）。
//!
//! 不使用 `dirs::config_dir()`：macOS 会返回 `~/Library/Application Support`，
//! 与现有文档、用户预期和旧 settings 路径不一致。

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// 配置根环境变量。值直接作为根，不再拼接 `crossh`。
pub const CONFIG_DIR_ENV: &str = "CROSSH_CONFIG_DIR";

/// 由显式输入解析配置根（便于单元测试）。
///
/// `home` 缺失且未设置 `CROSSH_CONFIG_DIR` 时返回 `None`；`config_dir`
/// 为空字符串视为未设置。`config_dir` 须为绝对路径并做词法规范化
/// （`.` / `..` / 重复分隔符，不触碰文件系统）；相对路径按
/// `std::env::current_dir()` 解析后规范化并打印警告（会随 cwd 漂移，
/// 仅为兼容兜底）。
pub fn config_root_with(
    home: Option<&Path>,
    config_dir: Option<&OsStr>,
    debug: bool,
) -> Option<PathBuf> {
    if let Some(dir) = config_dir.filter(|value| !value.is_empty()) {
        let raw = PathBuf::from(dir);
        if raw.is_absolute() {
            return Some(normalize_lexically(&raw));
        }
        let absolute = match std::env::current_dir() {
            Ok(cwd) => cwd.join(&raw),
            Err(_) => raw.clone(),
        };
        let normalized = normalize_lexically(&absolute);
        eprintln!(
            "[crossh] {} 使用相对路径 {:?}，已按当前工作目录解析为 {:?}，请改用绝对路径",
            CONFIG_DIR_ENV, raw, normalized
        );
        return Some(normalized);
    }
    let home = home?;
    let suffix = if debug { "-dev" } else { "" };
    Some(home.join(".config").join(format!("crossh{suffix}")))
}

/// 词法规范化路径：消解 `.` / `..` / 重复分隔符，不访问文件系统。
/// `..` 超出根时停在根上；空结果回退为 `.`。
fn normalize_lexically(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            _ => out.push(component.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// 当前进程的配置根。
pub fn config_root() -> Option<PathBuf> {
    let home = dirs::home_dir();
    let env = std::env::var_os(CONFIG_DIR_ENV);
    config_root_with(home.as_deref(), env.as_deref(), cfg!(debug_assertions))
}

/// 新版 settings 的唯一落点（读写同路径，无旧路径回退）。
pub fn settings_path() -> Option<PathBuf> {
    config_root().map(|root| root.join("settings.toml"))
}

/// settings 读取路径：直接读新落点。
pub fn settings_read_path() -> Option<PathBuf> {
    settings_path()
}

/// 工作区文件路径。
pub fn workspace_path() -> Option<PathBuf> {
    config_root().map(|root| root.join("daemon").join("workspace.json"))
}

/// `daemon.error` 路径（与 `workspace.json` 同目录）。
pub fn daemon_error_path() -> Option<PathBuf> {
    config_root().map(|root| root.join("daemon").join("daemon.error"))
}

/// Unix 下把目录权限收敛为 `0700` / 文件为 `0600`。
#[cfg(unix)]
pub fn restrict_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

/// 非 Unix 平台：空操作，不显式设置 Windows DACL（见模块文档）。
#[cfg(not(unix))]
pub fn restrict_dir(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Unix 下把文件权限收敛为 `0600`。
#[cfg(unix)]
pub fn restrict_file(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

/// 非 Unix 平台：空操作，不显式设置 Windows DACL（见模块文档）。
#[cfg(not(unix))]
pub fn restrict_file(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// 原子落盘：tmp 写全 + sync → 主文件转 `.bak` → rename。
///
/// 只收敛两处完全一致的步骤；权限收敛与目录同步留在调用方
/// （两处错误语义不同：settings 是 warn 忽略，workspace 是 `?` 上抛，不强行统一）。
///
/// `unique_tmp` 为真用唯一临时名 + O_EXCL（workspace 语义，防可预测 tmp 抢占），
/// 为假用固定 `.tmp` 名截断写（settings 语义：`settings.toml.tmp`，与旧
/// `with_extension("toml.tmp")` 落点一致）。
pub fn atomic_write(path: &Path, bytes: &[u8], unique_tmp: bool) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = if unique_tmp {
        unique_tmp_path(path)
    } else {
        with_suffix(path, ".tmp")
    };
    let result: std::io::Result<()> = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true);
        if unique_tmp {
            options.create_new(true);
        } else {
            options.create(true).truncate(true);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        if path.is_file() {
            let backup = with_suffix(path, ".bak");
            // Windows 的 rename 不覆盖目标文件；先删旧备份。
            let _ = std::fs::remove_file(&backup);
            std::fs::rename(path, &backup)?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    // 失败清 tmp：固定名下次本来就要截断重建，留着只是垃圾。
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// 同步父目录，保证 rename 落盘。Unix 才有意义，其他平台空操作
/// （用 `cfg!` 让 Windows 也类型检查这条路径）。
pub fn sync_dir(path: &Path) -> std::io::Result<()> {
    if cfg!(unix) {
        let dir = std::fs::File::open(path)?;
        dir.sync_all()?;
    }
    Ok(())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_tmp_path(path: &Path) -> PathBuf {
    let count = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    with_suffix(
        path,
        &format!(".tmp-{}-{}-{count}", std::process::id(), now_nanos()),
    )
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_config_dir_is_the_root_without_extra_crossh() {
        let root = config_root_with(
            Some(Path::new("/home/me")),
            Some(OsStr::new("/tmp/cfg")),
            false,
        )
        .unwrap();
        assert_eq!(root, PathBuf::from("/tmp/cfg"));
        assert_eq!(
            root.join("settings.toml"),
            PathBuf::from("/tmp/cfg/settings.toml")
        );
        assert_eq!(
            root.join("daemon").join("workspace.json"),
            PathBuf::from("/tmp/cfg/daemon/workspace.json")
        );
    }

    #[test]
    fn default_root_uses_home_and_debug_suffix() {
        let debug = config_root_with(Some(Path::new("/home/me")), None, true).unwrap();
        let release = config_root_with(Some(Path::new("/home/me")), None, false).unwrap();
        assert_eq!(debug, PathBuf::from("/home/me/.config/crossh-dev"));
        assert_eq!(release, PathBuf::from("/home/me/.config/crossh"));
        assert_eq!(
            debug.join("settings.toml"),
            PathBuf::from("/home/me/.config/crossh-dev/settings.toml")
        );
    }

    #[test]
    fn empty_env_is_treated_as_unset() {
        let root =
            config_root_with(Some(Path::new("/home/me")), Some(OsStr::new("")), false).unwrap();
        assert_eq!(root, PathBuf::from("/home/me/.config/crossh"));
    }

    #[test]
    fn missing_home_and_env_yields_none() {
        assert_eq!(config_root_with(None, None, false), None);
    }

    #[test]
    fn absolute_env_is_normalized_lexically() {
        let root = config_root_with(
            Some(Path::new("/home/me")),
            Some(OsStr::new("/tmp/a/../cfg")),
            false,
        )
        .unwrap();
        assert_eq!(root, PathBuf::from("/tmp/cfg"));
        let dotted = config_root_with(
            Some(Path::new("/home/me")),
            Some(OsStr::new("/tmp/./cfg")),
            false,
        )
        .unwrap();
        assert_eq!(dotted, PathBuf::from("/tmp/cfg"));
    }

    #[test]
    fn relative_env_resolves_against_cwd_to_absolute() {
        let root = config_root_with(
            Some(Path::new("/home/me")),
            Some(OsStr::new("relative-root/../cfg")),
            false,
        )
        .unwrap();
        assert!(root.is_absolute());
        assert_eq!(
            root,
            normalize_lexically(&std::env::current_dir().unwrap().join("cfg"))
        );
    }
}
