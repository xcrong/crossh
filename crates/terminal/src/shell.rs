//! Shell 装配：共享契约下沉到 `crossh-core`（tasks 2.1），本模块只保留
//! re-export，避免 5974 行文件的调用点扩散。
//!
//! `Shell` / `ShellKind` / `get_system_shell` / `ShellBuilder` /
//! `insert_zed_terminal_env` 的 canonical 定义见
//! `crossh_core::terminal::shell_select`。`ShellBuilder` 唯一调用方是
//! `crossh-terminal-view` 的单测（`shell_builder_quotes_task_commands`），
//! 生产路径经 `crossh-core` 直调；re-export 保留单行以免下游接线扩散。

pub use crossh_core::terminal::{
    Shell, ShellBuilder, ShellKind, get_system_shell, get_windows_system_shell,
    insert_zed_terminal_env,
};
