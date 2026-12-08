//! 笔记库路径：新配置根优先，无旧库回退。
//! - CROSSH_CONFIG_DIR 非空即隔离，直接用该根，不碰真实库；
//! - 默认新落点为 config_root 下的 note.db；
//! - 无配置根时回退到当前目录下的 `crossh/note.db`。

use std::path::PathBuf;

pub fn note_db_path() -> PathBuf {
    if let Some(path) = test_path_override() {
        return path;
    }
    if let Some(root) = custom_config_root() {
        return root.join("note.db");
    }
    default_note_path()
}

fn custom_config_root() -> Option<PathBuf> {
    let raw = std::env::var_os(crossh_core::config::CONFIG_DIR_ENV)?;
    if raw.is_empty() {
        return None;
    }
    crossh_core::config::config_root()
}

fn default_note_path() -> PathBuf {
    if let Some(root) = crossh_core::config::config_root() {
        return root.join("note.db");
    }
    PathBuf::from(".").join("crossh").join("note.db")
}

thread_local! {
    static TEST_PATH: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

fn test_path_override() -> Option<PathBuf> {
    TEST_PATH.with(|c| c.borrow().clone())
}

#[cfg(test)]
pub fn set_test_path(path: PathBuf) {
    TEST_PATH.with(|c| *c.borrow_mut() = Some(path));
}

#[cfg(test)]
pub fn clear_test_path() {
    TEST_PATH.with(|c| *c.borrow_mut() = None);
}
