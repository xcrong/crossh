//! Note Viewer 的命令行解析与独立进程启动器。
//!
//! 该模块保持轻量，使主工作区只需携带启动入口，不必编译完整 Note UI。
//! `crossh note` CLI 保持本地语义并拒绝远端参数；远端目标参数 `--remote-binding`
//! 仅由主 GUI 在启动独立查看器二进制 `crossh-note` 时内部传入，不携带令牌。

use std::process::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoteCliCommand {
    Open,
    /// 独立查看器内部远端目标：绑定名（凭证由查看器从保存的绑定读取）。
    OpenRemote {
        binding: String,
    },
    Help,
}

/// `crossh note` / 本地 `crossh-note` 参数解析：拒绝远端参数。
pub fn parse_cli(mut args: impl Iterator<Item = String>) -> Result<NoteCliCommand, String> {
    match args.next().as_deref() {
        None => Ok(NoteCliCommand::Open),
        Some("--help" | "-h" | "help") => Ok(NoteCliCommand::Help),
        Some(other) => Err(format!("unknown argument: {other}")),
    }
}

/// 独立查看器 `crossh-note` 参数解析：仅额外接受 `--remote-binding <name>`。
pub fn parse_viewer_cli(mut args: impl Iterator<Item = String>) -> Result<NoteCliCommand, String> {
    match args.next().as_deref() {
        None => Ok(NoteCliCommand::Open),
        Some("--help" | "-h" | "help") => Ok(NoteCliCommand::Help),
        Some("--remote-binding") => {
            let binding = args
                .next()
                .ok_or_else(|| "--remote-binding requires a name".to_string())?;
            if let Some(extra) = args.next() {
                return Err(format!("unexpected argument: {extra}"));
            }
            crate::process::validate_binding_name(&binding)?;
            Ok(NoteCliCommand::OpenRemote { binding })
        }
        Some(other) => Err(format!("unknown argument: {other}")),
    }
}

pub fn print_help(command: &str) {
    println!("Usage: {command}\n\nOpen the Note Viewer.");
}

pub fn spawn_note_process() -> std::io::Result<()> {
    note_process_command()?.spawn().map(|_| ())
}

/// 启动远端目标笔记查看器：只传绑定名（不传令牌），cwd 固定在系统临时目录。
pub fn spawn_note_process_remote(binding: &str) -> std::io::Result<()> {
    note_process_command_remote(binding)?.spawn().map(|_| ())
}

fn note_process_command() -> std::io::Result<Command> {
    let mut cmd = crate::process::sibling_command("crossh-note");
    // 常驻同伴进程的 cwd 必须离开安装目录：Windows 上它会把目录 rename 锁住，
    // 自更新整树切换报 os error 32。Note 不依赖 cwd。
    cmd.current_dir(std::env::temp_dir());
    Ok(cmd)
}

fn note_process_command_remote(binding: &str) -> std::io::Result<Command> {
    crate::process::validate_binding_name(binding)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
    let mut cmd = note_process_command()?;
    cmd.arg("--remote-binding").arg(binding);
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cli_defaults_to_open() {
        assert_eq!(parse_cli([].into_iter()).unwrap(), NoteCliCommand::Open);
    }

    #[test]
    fn parse_cli_help() {
        assert_eq!(
            parse_cli(["--help".to_string()].into_iter()).unwrap(),
            NoteCliCommand::Help
        );
        assert_eq!(
            parse_cli(["-h".to_string()].into_iter()).unwrap(),
            NoteCliCommand::Help
        );
    }

    #[test]
    fn parse_cli_unknown_fails() {
        assert!(parse_cli(["--unknown".to_string()].into_iter()).is_err());
        // `crossh note` CLI 拒绝远端参数。
        assert!(
            parse_cli(["--remote-binding".to_string(), "mac".to_string()].into_iter()).is_err()
        );
    }

    #[test]
    fn viewer_cli_accepts_remote_binding_and_rejects_extras() {
        assert_eq!(
            parse_viewer_cli(["--remote-binding".to_string(), "mac".to_string()].into_iter())
                .unwrap(),
            NoteCliCommand::OpenRemote {
                binding: "mac".to_string()
            }
        );
        assert!(
            parse_viewer_cli(
                [
                    "--remote-binding".to_string(),
                    "mac".to_string(),
                    "extra".to_string()
                ]
                .into_iter()
            )
            .is_err()
        );
        assert!(parse_viewer_cli(["--remote-binding".to_string()].into_iter()).is_err());
        assert!(parse_viewer_cli(["".to_string()].into_iter()).is_err());
    }

    #[test]
    fn note_process_command_uses_sibling_or_path() {
        let cmd = note_process_command().unwrap();
        let prog = cmd.get_program().to_string_lossy().to_string();
        assert!(prog.contains("crossh-note"));
    }

    #[test]
    fn remote_note_process_passes_only_binding_name_in_temp_cwd() {
        let cmd = note_process_command_remote("mac").unwrap();
        let args = cmd
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            args,
            vec!["--remote-binding".to_string(), "mac".to_string()]
        );
        assert_eq!(cmd.get_current_dir(), Some(std::env::temp_dir().as_path()));
        assert!(note_process_command_remote("bad\nname").is_err());
        assert!(note_process_command_remote("").is_err());
    }
}
