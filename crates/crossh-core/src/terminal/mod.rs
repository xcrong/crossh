//! Transport-neutral terminal contracts and title helpers.

pub mod program_status;
pub mod session;
pub mod shell;
pub mod shell_select;
pub mod title;

pub use program_status::{
    FEATURE_DETECTION_REPLY, Osc7501Scanner, ProgramKind, ProgramSource, ProgramState,
    ProgramStatus, RecordStore, StatusUpdate, parse_program_status,
};
pub use shell::{
    LocalShellEnvironment, RemoteShell, ShellCommandMarker, ShellPromptMarker,
    command_marker_from_title, prompt_marker_from_title, remote_shell_bootstrap_command,
    remote_shell_from_path, remote_shell_setup_script, shell_quote,
};
pub use shell_select::{
    Shell, ShellBuilder, ShellKind, get_system_shell, get_windows_system_shell,
    insert_zed_terminal_env,
};
pub use title::{
    local_terminal_tab_title, local_terminal_title, path_display_name, remote_pane_title,
    remote_terminal_title, strip_shell_host_prefix, truncate_path_title, truncate_title,
};
