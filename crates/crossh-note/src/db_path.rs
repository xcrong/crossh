//! 笔记库路径:新配置根优先、旧库只读回退+一次性搬迁。
//! - CROSSH_CONFIG_DIR 非空即隔离,直接用该根,不碰真实库;
//! - 默认新落点为 config_root 下的 note.db;
//! - 旧落点仅作迁移源:新库不存在且旧库是文件时拷过去;
//!   拷后校验可用才算成功,旧文件永不删除,失败回退旧库。

use std::path::{Path, PathBuf};

use crate::{open_usable_sqlite, sidecar_path};

pub fn note_db_path() -> PathBuf {
    if let Some(path) = test_path_override() {
        return path;
    }
    if let Some(root) = custom_config_root() {
        return root.join("note.db");
    }
    let new_path = default_note_path();
    if let Some(old) = legacy_note_db_path() {
        if should_migrate(&new_path, &old) && migrate_legacy_db(&new_path, &old) {
            log::info!("note.db migrated, old kept");
        }
    }
    if !new_path.exists() {
        if let Some(old) = legacy_note_db_path() {
            if old.is_file() && !paths_equal(&new_path, &old) {
                return old;
            }
        }
    }
    new_path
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
    match legacy_note_db_path() {
        Some(old) => old,
        None => PathBuf::from(".").join("crossh").join("note.db"),
    }
}

fn legacy_note_db_path() -> Option<PathBuf> {
    let base = dirs::config_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    let old = base.join("crossh").join("note.db");
    if let Some(root) = crossh_core::config::config_root() {
        let new_path = root.join("note.db");
        if paths_equal(&new_path, &old) {
            return None;
        }
    }
    Some(old)
}

fn paths_equal(left: &Path, right: &Path) -> bool {
    left == right
}

fn should_migrate(new_path: &Path, old: &Path) -> bool {
    !new_path.exists() && old.is_file()
}

fn migrate_legacy_db(new_path: &Path, old: &Path) -> bool {
    if !old.is_file() {
        return false;
    }
    if let Some(parent) = new_path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let suffixes = ["", "-wal", "-shm"];
    let mut i = 0;
    while i < suffixes.len() {
        let suffix = suffixes[i];
        let from = if suffix.is_empty() {
            old.to_path_buf()
        } else {
            sidecar_path(old, suffix)
        };
        let to = if suffix.is_empty() {
            new_path.to_path_buf()
        } else {
            sidecar_path(new_path, suffix)
        };
        if from.is_file() && std::fs::copy(&from, &to).is_err() {
            remove_partial(new_path);
            return false;
        }
        i += 1;
    }
    if open_usable_sqlite(new_path).is_err() {
        remove_partial(new_path);
        return false;
    }
    true
}

fn remove_partial(new_path: &Path) {
    let _ = std::fs::remove_file(new_path);
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(sidecar_path(new_path, suffix));
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn legacy_migration_copies_once_and_keeps_old_library() {
        let old_dir = TempDir::new().unwrap();
        let new_dir = TempDir::new().unwrap();
        let old = old_dir.path().join("note.db");
        let new_path = new_dir.path().join("nested").join("note.db");
        rusqlite::Connection::open(&old)
            .unwrap()
            .execute("CREATE TABLE t(x TEXT)", [])
            .unwrap();
        assert!(should_migrate(&new_path, &old));
        assert!(migrate_legacy_db(&new_path, &old));
        assert!(new_path.is_file());
        assert!(old.is_file());
        assert!(open_usable_sqlite(&new_path).is_ok());
        assert!(!should_migrate(&new_path, &old));
    }

    #[test]
    fn legacy_migration_falls_back_when_copy_is_unusable() {
        let new_dir = TempDir::new().unwrap();
        let new_path = new_dir.path().join("note.db");
        let missing = new_dir.path().join("missing.db");
        assert!(!should_migrate(&new_path, &missing));
        assert!(!migrate_legacy_db(&new_path, &missing));
        assert!(!new_path.exists());
    }
}
