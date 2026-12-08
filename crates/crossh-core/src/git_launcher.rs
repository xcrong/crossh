//! Git Viewer 的命令行解析与独立进程启动器。
//!
//! 该模块保持轻量，使主工作区只需携带启动入口，不必编译完整 Git UI。

use std::path::{Path, PathBuf};
use std::process::Command;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitCliCommand {
    Open(PathBuf),
    Help,
}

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

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{GitCliCommand, git_process_command, parse_cli};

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
}
