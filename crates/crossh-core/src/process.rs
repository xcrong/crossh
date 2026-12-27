//! Process-level helpers shared by the application binaries.

use std::path::{Path, PathBuf};

/// 远端路径校验：只拒绝空串与控制字符；存在性/绝对性由仓库所在端判定。
/// 客户端不得对远端路径做本机 `is_absolute` / `is_dir` / `canonicalize`。
pub fn validate_remote_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("remote path must not be empty".to_string());
    }
    if path
        .chars()
        .any(|c| matches!(c, '\n' | '\r' | '\0') || c.is_control())
    {
        return Err("remote path contains control characters".to_string());
    }
    Ok(())
}

/// 远端绑定名校验：非空、无控制字符、首尾无空白（命令行/单实例转发共享）。
pub fn validate_binding_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.trim() != name {
        return Err("remote binding name must not be empty or padded".to_string());
    }
    if name.chars().any(char::is_control) {
        return Err("remote binding name contains control characters".to_string());
    }
    Ok(())
}

/// 在当前可执行文件旁查找同伴二进制，找不到时回退为按名称执行（交给 PATH）。
///
/// 发布包会把所有二进制放在同一目录（app bundle `MacOS/`、Linux tar 根目录、
/// Windows zip 根目录），因此同伴二进制优先；开发环境中直接 `cargo build`
/// 即可让主程序委托到同目录产物。
pub fn sibling_executable(name: &str) -> PathBuf {
    let filename = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::current_exe()
        .ok()
        .and_then(|current| current.parent().map(|directory| directory.join(filename)))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// 将命令的标准输入输出重定向到 null，避免抢占前台终端或落盘输出。
pub fn null_stdio(cmd: &mut std::process::Command) -> &mut std::process::Command {
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
}

/// 让命令脱离当前进程组/会话，适用于后台/同伴进程。
pub fn detach(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
    }
    #[allow(unreachable_code)]
    {
        cmd
    }
}

/// Windows 上为命令加上 CREATE_NO_WINDOW，使控制台子系统程序
/// （如 git.exe、tasklist.exe）在 GUI 会话里不闪出黑窗口；
/// 其他平台无操作。所有输出捕获类调用（`output()` / `spawn()`）都应先调它。
/// 注意：这不是 `detach` 的替代品——后台常驻的同伴进程继续用 `detach`。
pub fn no_window(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[allow(unreachable_code)]
    {
        cmd
    }
}

/// Windows GUI 入口在 `windows` 子系统下运行（无控制台），启动时调用此函数
/// 尝试挂回父控制台，使终端里 `crossh --help` 等 CLI 输出仍然可见。
/// 从资源管理器/开始菜单启动时没有父控制台，挂接失败是预期的，直接忽略。
/// 非 Windows 上无操作。必须在任何打印输出之前调用。
pub fn attach_parent_console() {
    #[cfg(windows)]
    {
        const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            unsafe fn AttachConsole(process_id: u32) -> i32;
        }
        // 有父控制台时恢复 CLI 输出；无父控制台时返回 0，不创建任何窗口。
        unsafe {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// 构造一个分离的同伴进程命令：stdin/stdout/stderr 均重定向到 null，
/// Unix 上脱离前台进程组，Windows 上以独立进程组/DETACHED 方式创建。
pub fn sibling_command(name: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new(sibling_executable(name));
    null_stdio(&mut cmd);
    detach(&mut cmd);
    cmd
}
/// 在系统文件管理器中展示给定路径：macOS `open`、Linux `xdg-open`、
/// Windows `explorer`，其他平台无等价动作。
///
/// 返回是否成功启动了展示进程。进程启动成功不代表展示必然可见（例如
/// 某些 Linux 桌面缺少 `xdg-open`），调用方按静默失败处理即可。
pub fn reveal_in_finder(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(target_os = "linux")]
    let program = "xdg-open";
    #[cfg(target_os = "windows")]
    let program = "explorer";
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = path;
        return false;
    }
    std::process::Command::new(program)
        .arg(path)
        .spawn()
        .is_ok()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn missing_sibling_falls_back_to_path_syntax() {
        let name = "crossh-core-test-no-such-sibling";
        let current = std::env::current_exe().expect("current exe should resolve");
        let directory = current.parent().expect("exe should have a parent");
        let sibling = if cfg!(windows) {
            directory.join(format!("{name}.exe"))
        } else {
            directory.join(name)
        };
        assert!(
            !sibling.exists(),
            "test fixture name collides with a real file: {}",
            sibling.display()
        );
        assert_eq!(sibling_executable(name), PathBuf::from(name));
    }

    #[test]
    fn no_window_keeps_program_and_never_panics() {
        let mut cmd = std::process::Command::new("git");
        let program = no_window(&mut cmd)
            .get_program()
            .to_string_lossy()
            .into_owned();
        assert_eq!(program, "git");
    }

    #[test]
    fn attach_parent_console_never_panics() {
        // 无论有无父控制台（CI/本地通常都没有），调用必须直接返回。
        attach_parent_console();
    }
}
