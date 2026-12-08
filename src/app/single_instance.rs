//! 主窗口单实例入口：实现已移入 [`crossh_core::single_instance`]，
//! 此处仅做 crate 内重导出，保持 `app::single_instance::` 调用点不动。

pub(crate) use crossh_core::single_instance::{
    ForwardOutcome, resolve_open_path, serve, try_forward,
};
