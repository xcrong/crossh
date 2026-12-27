//! Git Viewer 的命令行解析与独立进程启动器。
//!
//! 该模块保持轻量，使主工作区只需携带启动入口，不必编译完整 Git UI。
//! `crossh git` CLI 只接受本地路径；远端目标参数 `--remote-binding` 仅由
//! 主 GUI 在启动独立查看器二进制 `crossh-git` 时内部传入，不携带令牌。

use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitCliCommand {
    Open(PathBuf),
    /// 独立查看器内部远端目标：绑定名 + 远端路径（不经过本机路径解析）。
    OpenRemote {
        binding: String,
        path: String,
    },
    Help,
}

/// `crossh git` / 本地 `crossh-git` 参数解析：拒绝远端参数（仅内部查看器支持）。
pub fn parse_cli(
    mut args: impl Iterator<Item = String>,
    current_dir: Result<PathBuf, String>,
) -> Result<GitCliCommand, String> {
    match args.next().as_deref() {
        None => current_dir.map(GitCliCommand::Open),
        Some("--help" | "-h" | "help") if args.next().is_none() => Ok(GitCliCommand::Help),
        Some(argument) if args.next().is_none() => {
            let path = PathBuf::from(argument);
            if path.is_absolute() {
                Ok(GitCliCommand::Open(path))
            } else {
                current_dir.map(|directory| GitCliCommand::Open(directory.join(path)))
            }
        }
        Some(argument) => Err(format!("unexpected argument: {argument}")),
    }
}

/// 独立查看器 `crossh-git` 参数解析：`--remote-binding <name> <remote-path>` 为内部
/// 远端目标参数；其余输入保持本地 CLI 语义不变。
pub fn parse_viewer_cli(
    mut args: impl Iterator<Item = String>,
    current_dir: Result<PathBuf, String>,
) -> Result<GitCliCommand, String> {
    let Some(first) = args.next() else {
        return current_dir.map(GitCliCommand::Open);
    };
    if first == "--remote-binding" {
        let binding = args
            .next()
            .ok_or_else(|| "--remote-binding requires a name".to_string())?;
        crate::process::validate_binding_name(&binding)?;
        let path = args
            .next()
            .ok_or_else(|| "--remote-binding requires a remote path".to_string())?;
        if let Some(extra) = args.next() {
            return Err(format!("unexpected argument: {extra}"));
        }
        crate::process::validate_remote_path(&path)?;
        return Ok(GitCliCommand::OpenRemote { binding, path });
    }
    parse_cli(std::iter::once(first).chain(args), current_dir)
}

pub fn print_help(command: &str) {
    println!(
        "Usage: {command} [DIRECTORY]\n\nOpen the Git Viewer for DIRECTORY, or the current directory when omitted."
    );
}

pub fn spawn_git_process(cwd: &Path) -> std::io::Result<()> {
    git_process_command(cwd)?.spawn().map(|_| ())
}

fn git_process_command(cwd: &Path) -> std::io::Result<Command> {
    let mut cmd = crate::process::sibling_command("crossh-git");
    cmd.arg(cwd).current_dir(cwd);
    Ok(cmd)
}

/// 启动远端目标查看器：只传绑定名与远端路径，不传令牌；子进程 cwd 固定在系统临时目录，
/// 不把远端路径交给 `Command::current_dir`，也不在本机做 `is_dir`/`canonicalize`/`is_absolute`。
pub fn spawn_git_process_remote(binding: &str, path: &str) -> std::io::Result<()> {
    git_process_command_remote(binding, path)?
        .spawn()
        .map(|_| ())
}

fn git_process_command_remote(binding: &str, path: &str) -> std::io::Result<Command> {
    crate::process::validate_binding_name(binding)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
    crate::process::validate_remote_path(path)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
    let mut cmd = crate::process::sibling_command("crossh-git");
    cmd.arg("--remote-binding").arg(binding).arg(path);
    cmd.current_dir(std::env::temp_dir());
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        GitCliCommand, git_process_command, git_process_command_remote, parse_cli, parse_viewer_cli,
    };

    /// 单个 `parse_cli` 用例：(命令行参数, 当前目录, 期望结果)。
    type ParseCliCase<'a> = (
        Vec<&'a str>,
        Result<PathBuf, String>,
        Result<GitCliCommand, String>,
    );

    #[test]
    fn parse_cli_routes_known_inputs() {
        let current = Ok(PathBuf::from("/repo"));
        let cases: Vec<ParseCliCase<'_>> = vec![
            (
                vec![],
                current.clone(),
                Ok(GitCliCommand::Open(PathBuf::from("/repo"))),
            ),
            (vec!["--help"], current.clone(), Ok(GitCliCommand::Help)),
            (
                vec!["first", "second"],
                current.clone(),
                Err("unexpected argument: first".to_string()),
            ),
            (
                vec!["other"],
                current.clone(),
                Ok(GitCliCommand::Open(PathBuf::from("/repo/other"))),
            ),
            (
                vec!["/repo/other"],
                current.clone(),
                Ok(GitCliCommand::Open(PathBuf::from("/repo/other"))),
            ),
            (
                vec![],
                Err("cwd unavailable".to_string()),
                Err("cwd unavailable".to_string()),
            ),
        ];
        for (arguments, cwd, expected) in cases {
            assert_eq!(
                parse_cli(arguments.into_iter().map(str::to_string), cwd),
                expected
            );
        }
    }

    #[test]
    fn crossh_git_cli_rejects_remote_binding_argument() {
        let args = ["--remote-binding", "mac", "/repo"].map(str::to_string);
        assert!(parse_cli(args.into_iter(), Ok(PathBuf::from("/cwd"))).is_err());
    }

    #[test]
    fn viewer_cli_accepts_remote_binding_and_keeps_remote_path_verbatim() {
        let args = ["--remote-binding", "mac", "/remote/repo"].map(str::to_string);
        let parsed = parse_viewer_cli(args.into_iter(), Ok(PathBuf::from("/cwd")));
        assert_eq!(
            parsed,
            Ok(GitCliCommand::OpenRemote {
                binding: "mac".to_string(),
                path: "/remote/repo".to_string(),
            })
        );
        // 相对远端路径不做本机 cwd join，也不做本机存在性校验。
        let relative = ["--remote-binding", "mac", "repo"].map(str::to_string);
        assert_eq!(
            parse_viewer_cli(relative.into_iter(), Err("no cwd".to_string())),
            Ok(GitCliCommand::OpenRemote {
                binding: "mac".to_string(),
                path: "repo".to_string(),
            })
        );
    }

    #[test]
    fn viewer_cli_rejects_missing_and_control_char_remote_paths() {
        let missing = ["--remote-binding", "mac"].map(str::to_string);
        assert!(parse_viewer_cli(missing.into_iter(), Ok(PathBuf::from("/cwd"))).is_err());
        let control = ["--remote-binding", "mac", "/repo\nx"].map(str::to_string);
        assert!(parse_viewer_cli(control.into_iter(), Ok(PathBuf::from("/cwd"))).is_err());
        let extra = ["--remote-binding", "mac", "/repo", "extra"].map(str::to_string);
        assert!(parse_viewer_cli(extra.into_iter(), Ok(PathBuf::from("/cwd"))).is_err());
    }

    #[test]
    fn detached_git_process_receives_requested_directory() {
        let command = git_process_command(Path::new("/repo")).expect("command should build");

        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [Path::new("/repo").as_os_str()]
        );
        assert_eq!(command.get_current_dir(), Some(Path::new("/repo")));
        assert_eq!(
            Path::new(command.get_program())
                .file_name()
                .and_then(|name| name.to_str()),
            Some("crossh-git")
        );
    }

    #[test]
    fn remote_git_process_uses_temp_cwd_and_no_token_in_argv() {
        let command = git_process_command_remote("mac", "/remote/repo").unwrap();
        let args = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            args,
            vec![
                "--remote-binding".to_string(),
                "mac".to_string(),
                "/remote/repo".to_string()
            ]
        );
        assert_eq!(
            command.get_current_dir(),
            Some(std::env::temp_dir().as_path())
        );
        assert!(args.iter().all(|arg| !arg.contains("token")));
        assert!(git_process_command_remote("mac", "/repo\nbad").is_err());
        assert!(git_process_command_remote("", "/repo").is_err());
    }
}
