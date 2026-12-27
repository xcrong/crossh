//! 底部 Git 状态的进程级共享缓存：以 `(DataTarget, 路径)` 为 key 去重与广播。
//!
//! 每个窗口的 `AppShell` 各自持有按 `PaneId` 的 `git_status` / `git_status_error`
//! 映射做渲染，跨窗口/跨分屏的收敛靠这里：同一目标的同一路径同时只跑一个查询，
//! 完成后写回缓存并通知所有 `observe_global` 的窗口各自扇出更新。查询失败保留上次
//! 成功状态并单独记录错误，不把失败当作「非仓库」清空状态栏。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use gpui::{App, Global};

use crossh_core::git_status::GitStatus;
use crossh_session::data::DataTarget;

/// 缓存 key：目标身份 + 路径。本地路径经过 canonicalize，远端路径保持原字符串。
pub(crate) type GitStatusKey = (DataTarget, String);

/// 一次查询的结果：`status` 是最近一次成功状态（`None` 表示非仓库），
/// `error` 是最近一次查询失败原因（成功后清空）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CachedGitStatus {
    pub(crate) status: Option<GitStatus>,
    pub(crate) error: Option<String>,
}

#[derive(Default)]
pub(crate) struct GitStatusCache {
    entries: BTreeMap<GitStatusKey, CachedGitStatus>,
    in_flight: BTreeSet<GitStatusKey>,
}

impl Global for GitStatusCache {}

impl GitStatusCache {
    /// 本地 cwd 可能拿到 `/tmp` 与 `/private/tmp` 两种写法，canonicalize 后再当 key；
    /// 路径已删除等极端情况回退原文，宁可多查一次也不丢更新。
    pub(crate) fn canonical_key(cwd: &Path) -> PathBuf {
        dunce::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf())
    }

    /// 生成缓存 key：远端目标不做任何本机路径规范化，原样保留 daemon 侧路径。
    pub(crate) fn key(target: &DataTarget, path: &str) -> GitStatusKey {
        let path = match target {
            DataTarget::Local => Self::canonical_key(Path::new(path))
                .to_string_lossy()
                .into_owned(),
            DataTarget::Remote { .. } => path.to_string(),
        };
        (target.clone(), path)
    }

    pub(crate) fn ensure(cx: &mut App) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
    }

    /// 已落盘的共享结果；外层 `None` 表示还没人查过。
    pub(crate) fn cached(cx: &App, key: &GitStatusKey) -> Option<CachedGitStatus> {
        if !cx.has_global::<Self>() {
            return None;
        }
        cx.global::<Self>().entries.get(key).cloned()
    }

    pub(crate) fn is_in_flight(cx: &App, key: &GitStatusKey) -> bool {
        cx.has_global::<Self>() && cx.global::<Self>().in_flight.contains(key)
    }

    /// 抢到返回 true（调用方负责后台查询）；抢不到说明已有在途请求，等广播即可。
    pub(crate) fn try_start(cx: &mut App, key: GitStatusKey) -> bool {
        Self::ensure(cx);
        cx.global_mut::<Self>().in_flight.insert(key)
    }

    /// 落盘并释放占位；失败保留最近一次成功状态并记录 error，成功后清 error。
    /// `global_mut` 自带全局通知，各窗口的 `observe_global` 会被唤醒。
    pub(crate) fn complete(
        cx: &mut App,
        key: &GitStatusKey,
        result: Result<Option<GitStatus>, String>,
    ) {
        Self::ensure(cx);
        let cache = cx.global_mut::<Self>();
        cache.in_flight.remove(key);
        match result {
            Ok(status) => {
                cache.entries.insert(
                    key.clone(),
                    CachedGitStatus {
                        status,
                        error: None,
                    },
                );
            }
            Err(error) => {
                let previous = cache.entries.get(key).cloned().unwrap_or_default();
                cache.entries.insert(
                    key.clone(),
                    CachedGitStatus {
                        status: previous.status,
                        error: Some(error),
                    },
                );
            }
        }
    }

    /// 槽位绑定（含指纹）变化时清理旧目标的状态缓存与在途占位。
    pub(crate) fn remove_target(cx: &mut App, target: &DataTarget) {
        if !cx.has_global::<Self>() {
            return;
        }
        let cache = cx.global_mut::<Self>();
        cache
            .entries
            .retain(|(key_target, _), _| key_target != target);
        cache
            .in_flight
            .retain(|(key_target, _)| key_target != target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn same_cwd_shares_one_flight_slot(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let target = DataTarget::Local;
            let same = GitStatusCache::key(&target, "/repo");
            let other = GitStatusCache::key(&target, "/other");
            assert!(GitStatusCache::try_start(cx, same.clone()));
            // 同一目标同一路径第二次抢不到：在途合并，不再查询。
            assert!(!GitStatusCache::try_start(cx, same.clone()));
            // 不同 cwd 互不干扰。
            assert!(GitStatusCache::try_start(cx, other.clone()));
            assert!(GitStatusCache::is_in_flight(cx, &same));

            GitStatusCache::complete(cx, &same, Ok(None));
            assert!(!GitStatusCache::is_in_flight(cx, &same));
            // 非仓库的 `None` 同样落盘广播，下次 observer 直接复用。
            assert_eq!(
                GitStatusCache::cached(cx, &same),
                Some(CachedGitStatus {
                    status: None,
                    error: None,
                })
            );
            // 没查过的路径返回外层 `None`，调用方照常查询。
            let unknown = GitStatusCache::key(&target, "/unknown");
            assert_eq!(GitStatusCache::cached(cx, &unknown), None);
        });
    }

    #[gpui::test]
    fn failure_keeps_previous_status_and_target_identity_isolates(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let local = DataTarget::Local;
            let remote_a = DataTarget::Remote {
                name: "mac".to_string(),
                fingerprint: "a".repeat(64),
            };
            let remote_b = DataTarget::Remote {
                name: "mac".to_string(),
                fingerprint: "b".repeat(64),
            };
            // 远端路径原样作为 key（不做本机 canonicalize / 相对路径解析）。
            let raw = "/srv/../repo";
            let key_a = GitStatusCache::key(&remote_a, raw);
            assert_eq!(key_a.1, raw);
            assert_ne!(key_a, GitStatusCache::key(&remote_b, raw));
            assert_ne!(key_a, GitStatusCache::key(&local, "/srv/repo"));

            assert!(GitStatusCache::try_start(cx, key_a.clone()));
            assert!(GitStatusCache::try_start(
                cx,
                GitStatusCache::key(&remote_b, raw)
            ));

            let status = GitStatus::default();
            GitStatusCache::complete(cx, &key_a, Ok(Some(status.clone())));
            assert_eq!(
                GitStatusCache::cached(cx, &key_a).unwrap().status.as_ref(),
                Some(&status)
            );
            // 查询失败：保留旧状态，单独记录错误，不把状态当作非仓库清掉。
            GitStatusCache::complete(cx, &key_a, Err("timeout".to_string()));
            let cached = GitStatusCache::cached(cx, &key_a).unwrap();
            assert_eq!(cached.status.as_ref(), Some(&status));
            assert_eq!(cached.error.as_deref(), Some("timeout"));
            // 成功刷新清掉错误。
            GitStatusCache::complete(cx, &key_a, Ok(Some(status.clone())));
            assert_eq!(GitStatusCache::cached(cx, &key_a).unwrap().error, None);

            let key_b = GitStatusCache::key(&remote_b, raw);
            GitStatusCache::complete(cx, &key_b, Ok(None));
            // 同名绑定更换指纹后旧目标缓存可整体清理，不影响其它目标。
            GitStatusCache::remove_target(cx, &remote_a);
            assert_eq!(GitStatusCache::cached(cx, &key_a), None);
            assert!(
                GitStatusCache::cached(cx, &GitStatusCache::key(&remote_b, raw)).is_some(),
                "清理旧目标不得波及其它远端"
            );
        });
    }

    #[test]
    fn canonical_key_falls_back_when_path_is_gone() {
        let missing = PathBuf::from("/crossh-definitely-missing-dir-12345");
        assert_eq!(GitStatusCache::canonical_key(&missing), missing);
    }
}
