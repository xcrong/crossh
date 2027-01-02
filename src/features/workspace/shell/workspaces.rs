//! 多 daemon 工作区：本机与每个远端绑定各自持有连接与工作区状态。
//!
//! 同一 GUI 同时连接本机与全部已配置远端 daemon；切换工作区只替换当前显示与
//! 操作目标，不销毁其它 daemon 的连接或工作区状态。远端绑定变化只增删对应槽位，
//! 不会清空本机项目的会话。

use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui::{Context, Task};

use crossh_core::i18n;
use crossh_session::data::{DataClient, DataTarget, GitBackend};
use crossh_session::handshake::capabilities;
use crossh_session::remote::{self, RemoteBinding, RemoteConfig};
use crossh_session::workspace::{PaneId, WorkspaceSnapshot};
use crossh_session::{DaemonAddr, WorkspaceConnection};
use crossh_terminal::ConnectionState;
use crossh_ui::context_menu::ShellMenuAction;
use crossh_ui_component::context_menu::{MenuEntry, MenuItem};

use crate::features::workspace::git_cache::GitStatusCache;
use crate::features::workspace::projection;
use crate::features::workspace::registry::WorkspaceState;

use super::{AppShell, GitSyncState};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WorkspaceKey {
    Local,
    Remote(String),
}

/// 非活动工作区的客户端状态（含终端视图实体，保持后台链接与回滚缓冲）。
pub(crate) struct ParkedWorkspace {
    pub(crate) state: WorkspaceState,
    pub(crate) git_sync: BTreeMap<PaneId, GitSyncState>,
    pub(crate) git_fetching: HashSet<PaneId>,
}

impl Default for ParkedWorkspace {
    fn default() -> Self {
        Self {
            state: WorkspaceState::new(),
            git_sync: BTreeMap::new(),
            git_fetching: HashSet::new(),
        }
    }
}

static NEXT_WORKSPACE_UID: AtomicU64 = AtomicU64::new(1);

pub(crate) struct WorkspaceSlot {
    /// 进程内稳定标识，用于系统通知 tag 等工作区归属编码。
    pub(crate) uid: u64,
    pub(crate) key: WorkspaceKey,
    pub(crate) binding: Option<RemoteBinding>,
    pub(crate) addr: Option<DaemonAddr>,
    pub(crate) connection: Option<Arc<WorkspaceConnection>>,
    /// 最近一次成功握手协商出的能力集合；本地槽位不依赖它（始终按本机行为启用）。
    pub(crate) capabilities: Vec<String>,
    /// 该远端目标复用的数据连接（状态栏 Git 状态查询等），进程内长连接懒重连。
    pub(crate) data_client: Option<Arc<DataClient>>,
    pub(crate) retry_requested: Rc<Cell<bool>>,
    pub(crate) task: Option<Task<()>>,
    /// 非活动时状态停靠于此；活动槽位为 None，状态在 AppShell.workspace。
    pub(crate) parked: Option<ParkedWorkspace>,
}

impl WorkspaceSlot {
    pub(crate) fn new(key: WorkspaceKey, binding: Option<RemoteBinding>, active: bool) -> Self {
        Self {
            uid: NEXT_WORKSPACE_UID.fetch_add(1, Ordering::Relaxed),
            key,
            binding,
            addr: None,
            connection: None,
            capabilities: Vec::new(),
            data_client: None,
            retry_requested: Rc::new(Cell::new(false)),
            task: None,
            parked: (!active).then(ParkedWorkspace::default),
        }
    }

    pub(crate) fn target(&self) -> DataTarget {
        self.binding
            .as_ref()
            .map(DataTarget::from_binding)
            .unwrap_or(DataTarget::Local)
    }

    /// 本地槽位始终启用本机能力；远端只在握手共同能力包含指定项时启用。
    pub(crate) fn supports(&self, capability: &str) -> bool {
        self.binding.is_none() || self.capabilities.iter().any(|cap| cap == capability)
    }

    pub(crate) fn apply_capabilities(&mut self, negotiated: &[String]) {
        self.capabilities = negotiated.to_vec();
    }

    /// 取槽位对应的 Git 后端：本地走本机函数，远端懒建并复用 DataClient。
    /// 远端未协商 `git-v1` 返回 None（禁止退回本机 Git）。
    pub(crate) fn git_backend(&mut self) -> Option<GitBackend> {
        let Some(binding) = self.binding.clone() else {
            return Some(GitBackend::local());
        };
        if !self
            .capabilities
            .iter()
            .any(|cap| cap == capabilities::GIT_V1)
        {
            return None;
        }
        if self.data_client.is_none() {
            self.data_client = Some(Arc::new(DataClient::new(&binding)));
        }
        Some(GitBackend::with_client(
            DataTarget::from_binding(&binding),
            self.data_client.clone()?,
        ))
    }
}

pub(crate) fn initial_workspace_slots() -> (Vec<WorkspaceSlot>, usize) {
    let cfg = remote::load_config().unwrap_or_default();
    initial_workspace_slots_from(cfg)
}

fn initial_workspace_slots_from(cfg: RemoteConfig) -> (Vec<WorkspaceSlot>, usize) {
    let active_index = cfg
        .active
        .as_deref()
        .and_then(|name| cfg.remotes.iter().position(|binding| binding.name == name))
        .map(|index| index + 1)
        .unwrap_or(0);
    let mut slots = Vec::with_capacity(cfg.remotes.len() + 1);
    slots.push(WorkspaceSlot::new(
        WorkspaceKey::Local,
        None,
        active_index == 0,
    ));
    for (index, binding) in cfg.remotes.into_iter().enumerate() {
        let key = WorkspaceKey::Remote(binding.name.clone());
        let active = active_index == index + 1;
        slots.push(WorkspaceSlot::new(key, Some(binding), active));
    }
    (slots, active_index)
}

fn status_for_connection(state: &ConnectionState) -> Option<String> {
    match state {
        ConnectionState::Connected => None,
        ConnectionState::Connecting => Some(i18n::text("workspace.connecting")),
        ConnectionState::Error(error) => {
            Some(rust_i18n::t!("workspace.connection_failed", error = error.as_str()).to_string())
        }
        ConnectionState::Closed => Some(i18n::text("workspace.connection_closed")),
    }
}

impl AppShell {
    pub(crate) fn start_all_workspace_connections(&mut self, cx: &mut Context<Self>) {
        let keys = self
            .workspaces
            .iter()
            .map(|slot| slot.key.clone())
            .collect::<Vec<_>>();
        for key in keys {
            self.start_slot_connection(key, cx);
        }
    }

    pub(crate) fn slot_index(&self, key: &WorkspaceKey) -> Option<usize> {
        self.workspaces.iter().position(|slot| &slot.key == key)
    }

    /// 当前活动槽位的数据目标身份（本地或绑定名 + 指纹）。
    pub(crate) fn active_slot_target(&self) -> DataTarget {
        self.workspaces
            .get(self.active_workspace)
            .map(WorkspaceSlot::target)
            .unwrap_or(DataTarget::Local)
    }

    pub(crate) fn active_slot_binding_name(&self) -> Option<&str> {
        self.workspaces
            .get(self.active_workspace)
            .and_then(|slot| slot.binding.as_ref())
            .map(|binding| binding.name.as_str())
    }

    /// 按槽位协商能力判断入口是否可用：本地槽位恒为 true（不依赖能力标志）。
    pub(crate) fn active_slot_supports(&self, capability: &str) -> bool {
        self.workspaces
            .get(self.active_workspace)
            .is_some_and(|slot| slot.supports(capability))
    }

    pub(crate) fn active_slot_supports_git(&self) -> bool {
        self.active_slot_supports(capabilities::GIT_V1)
    }

    pub(crate) fn active_slot_supports_note(&self) -> bool {
        self.active_slot_supports(capabilities::NOTE_V1)
    }

    /// 取槽位对应的 Git 后端：本地走本机函数，远端懒建并复用 DataClient。
    /// 远端未协商 `git-v1` 返回 None（禁止退回本机 Git）。
    pub(crate) fn slot_git_backend(&mut self, index: usize) -> Option<GitBackend> {
        self.workspaces.get_mut(index)?.git_backend()
    }

    pub(crate) fn active_connection(&self) -> Option<Arc<WorkspaceConnection>> {
        self.workspaces
            .get(self.active_workspace)
            .and_then(|slot| slot.connection.clone())
    }

    pub(crate) fn active_daemon_addr(&self) -> Option<DaemonAddr> {
        self.workspaces
            .get(self.active_workspace)
            .and_then(|slot| slot.addr.clone())
    }

    pub(crate) fn set_slot_connection_state(
        &mut self,
        key: &WorkspaceKey,
        state: ConnectionState,
        status: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(idx) = self.slot_index(key) else {
            return;
        };
        if idx == self.active_workspace {
            self.workspace.connection = state;
            self.status = status;
        } else if let Some(parked) = self.workspaces[idx].parked.as_mut() {
            parked.state.connection = state;
        }
        cx.notify();
    }

    fn apply_slot_snapshot(
        &mut self,
        key: &WorkspaceKey,
        snapshot: WorkspaceSnapshot,
        cx: &mut Context<Self>,
    ) {
        let Some(idx) = self.slot_index(key) else {
            return;
        };
        if idx == self.active_workspace {
            self.apply_workspace_snapshot(snapshot, cx);
        } else if let Some(parked) = self.workspaces[idx].parked.as_mut() {
            let current = parked.state.snapshot.clone();
            parked.state.snapshot = projection::merge_snapshot(current, snapshot);
            cx.notify();
        }
    }

    /// 每个工作区一条独立连接循环：断线只影响该 daemon，保留最后快照并重试。
    pub(crate) fn start_slot_connection(&mut self, key: WorkspaceKey, cx: &mut Context<Self>) {
        let Some(slot) = self.workspaces.iter_mut().find(|slot| slot.key == key) else {
            return;
        };
        if slot.task.is_some() {
            return;
        }
        let binding = slot.binding.clone();
        let retry = slot.retry_requested.clone();
        slot.task = Some(cx.spawn(async move |weak, cx| {
            run_slot_connection(weak, key, binding, retry, cx).await;
        }));
    }

    /// 按 remote.toml 对账工作区槽位：只增删/重连对应远端，绝不清空本机工作区。
    pub(crate) fn sync_remote_workspaces(&mut self, cx: &mut Context<Self>) {
        let previous_active_target = self.active_slot_target();
        let cfg = remote::load_config().unwrap_or_default();
        let active_key = self
            .workspaces
            .get(self.active_workspace)
            .map(|slot| slot.key.clone())
            .unwrap_or(WorkspaceKey::Local);
        if active_key != WorkspaceKey::Local {
            let still_configured = cfg
                .remotes
                .iter()
                .any(|binding| WorkspaceKey::Remote(binding.name.clone()) == active_key);
            if !still_configured && let Some(local) = self.slot_index(&WorkspaceKey::Local) {
                self.switch_workspace(local, cx);
            }
        }
        let active_key = self
            .workspaces
            .get(self.active_workspace)
            .map(|slot| slot.key.clone())
            .unwrap_or(WorkspaceKey::Local);

        let mut desired = vec![(WorkspaceKey::Local, None)];
        for binding in cfg.remotes {
            desired.push((WorkspaceKey::Remote(binding.name.clone()), Some(binding)));
        }

        let mut old = std::mem::take(&mut self.workspaces);
        let mut next = Vec::with_capacity(desired.len());
        let mut active_index = 0;
        let mut keys_to_start = Vec::new();
        for (key, binding) in desired {
            let existing = old.iter().position(|slot| slot.key == key);
            let mut slot = match existing {
                Some(index) => old.remove(index),
                None => WorkspaceSlot::new(key.clone(), binding.clone(), key == active_key),
            };
            if slot.binding != binding {
                // 绑定（含同名更换指纹）变化：清掉旧目标状态缓存，不复用旧数据。
                if let Some(old_binding) = slot.binding.as_ref() {
                    GitStatusCache::remove_target(cx, &DataTarget::from_binding(old_binding));
                }
                slot.binding = binding;
                slot.connection = None;
                slot.addr = None;
                slot.capabilities.clear();
                slot.data_client = None;
                slot.task = None;
                slot.retry_requested = Rc::new(Cell::new(false));
                if key == active_key {
                    self.workspace = WorkspaceState::new();
                    self.git_sync.clear();
                    self.git_fetching.clear();
                    self.inbox_visible = false;
                    self.inbox_task = None;
                } else {
                    slot.parked = Some(ParkedWorkspace::default());
                }
                keys_to_start.push(key.clone());
            } else if slot.task.is_none() {
                keys_to_start.push(key.clone());
            }
            if key == active_key {
                active_index = next.len();
            }
            next.push(slot);
        }
        // 被移除的槽位：清掉其目标缓存，后台连接与停靠视图随旧槽位一同 drop。
        for removed in &old {
            if let Some(binding) = removed.binding.as_ref() {
                GitStatusCache::remove_target(cx, &DataTarget::from_binding(binding));
            }
        }
        drop(old);
        self.workspaces = next;
        self.active_workspace = active_index;
        if let Some(slot) = self.workspaces.get(self.active_workspace) {
            self.remote_mode = slot.binding.is_some();
            self.status = status_for_connection(&self.workspace.connection);
        }
        if previous_active_target != self.active_slot_target() {
            // 配置移除活动远端或同名换指纹：关闭旧目标临时会话，下次打开重建。
            self.close_scratch_for_shutdown(cx);
        }
        for key in keys_to_start {
            self.start_slot_connection(key, cx);
        }
        self.reconcile_port_forwards(cx);
        cx.notify();
    }

    pub(crate) fn switch_workspace(&mut self, index: usize, cx: &mut Context<Self>) {
        if index == self.active_workspace || index >= self.workspaces.len() {
            return;
        }
        let old_index = self.active_workspace;
        let previous_target = self.active_slot_target();
        let mut incoming = self.workspaces[index].parked.take().unwrap_or_default();
        std::mem::swap(&mut self.workspace, &mut incoming.state);
        std::mem::swap(&mut self.git_sync, &mut incoming.git_sync);
        std::mem::swap(&mut self.git_fetching, &mut incoming.git_fetching);
        // 两边工作区的异步 git 结果会被 active key 守卫丢弃，先清掉残留 in-flight/运行态。
        incoming.state.git_refresh.clear();
        incoming.git_sync.clear();
        incoming.git_fetching.clear();
        self.workspace.git_refresh.clear();
        self.git_sync.clear();
        self.git_fetching.clear();
        self.workspaces[old_index].parked = Some(incoming);
        self.active_workspace = index;
        let target_changed = previous_target != self.active_slot_target();

        self.remote_mode = self.workspaces[index].binding.is_some();
        self.persist_active_workspace_target(cx);
        self.context_menu = None;
        self.command_palette = None;
        self.rename_editor = None;
        self.default_command_editor = None;
        self.search_query.clear();
        self.inbox_visible = false;
        self.inbox_task = None;
        self.hide_link_preview(cx);
        if target_changed {
            // 临时终端单例不跨目标：目标变更即关闭旧会话，下次打开懒创建。
            let _ = self.close_scratch_for_shutdown(cx);
        }
        if self.remote_mode {
            // 本地附属能力不跟随进远端工作区。
            self.system_monitor.visible = false;
            self.system_sampler = None;
            self._system_monitor_task.take();
        }
        self.last_availability_refresh = None;
        self.last_git_status_activation_refresh = None;
        self.status = status_for_connection(&self.workspace.connection);
        self.sync_pane_views(cx);
        self.maybe_refresh_availability(cx);
        // 切回任意工作区都按活动槽位能力刷新 Git 状态（本地恒可用，远端需 git-v1）。
        self.refresh_all_panes(false, cx);
        self.refocus_active_terminal(cx);
        cx.notify();
    }

    pub(crate) fn switch_workspace_by_key(&mut self, key: &WorkspaceKey, cx: &mut Context<Self>) {
        if let Some(index) = self.slot_index(key) {
            self.switch_workspace(index, cx);
        }
    }

    pub(crate) fn retry_all_workspace_connections(&mut self, cx: &mut Context<Self>) {
        for slot in &self.workspaces {
            slot.retry_requested.set(true);
        }
        cx.notify();
    }

    pub(crate) fn active_workspace_key(&self) -> Option<WorkspaceKey> {
        self.workspaces
            .get(self.active_workspace)
            .map(|slot| slot.key.clone())
    }

    pub(crate) fn active_workspace_uid(&self) -> Option<u64> {
        self.workspaces
            .get(self.active_workspace)
            .map(|slot| slot.uid)
    }

    /// 让 remote.toml 的 active 跟随当前 GUI 工作区，保持设置徽标、托盘与 CLI 一致。
    fn persist_active_workspace_target(&self, cx: &mut Context<Self>) {
        let desired = self
            .workspaces
            .get(self.active_workspace)
            .and_then(|slot| slot.binding.as_ref().map(|binding| binding.name.clone()));
        let Some(mut cfg) = remote::load_config() else {
            return;
        };
        if cfg.active == desired {
            return;
        }
        cfg.active = desired;
        if let Err(error) = remote::save_config(&cfg) {
            log::warn!("failed to save active workspace target: {error}");
            return;
        }
        crate::features::settings::window::refresh_remote_config_ui(&cfg, cx);
    }

    pub(crate) fn active_workspace_name(&self) -> String {
        self.workspaces
            .get(self.active_workspace)
            .map(slot_display_name)
            .unwrap_or_else(|| i18n::text("workspace.local_workspace"))
    }

    pub(crate) fn active_workspace_tooltip(&self) -> String {
        let Some(slot) = self.workspaces.get(self.active_workspace) else {
            return String::new();
        };
        let name = slot_display_name(slot);
        let hint = self.slot_status_hint(self.active_workspace);
        match &slot.binding {
            Some(binding) => format!("{name} — {}:{} · {hint}", binding.host, binding.port),
            None => format!("{name} · {hint}"),
        }
    }

    fn slot_snapshot(&self, index: usize) -> Option<&WorkspaceSnapshot> {
        if index == self.active_workspace {
            Some(&self.workspace.snapshot)
        } else {
            self.workspaces
                .get(index)
                .and_then(|slot| slot.parked.as_ref())
                .map(|parked| &parked.state.snapshot)
        }
    }

    fn slot_connection_state(&self, index: usize) -> Option<&ConnectionState> {
        if index == self.active_workspace {
            Some(&self.workspace.connection)
        } else {
            self.workspaces
                .get(index)
                .and_then(|slot| slot.parked.as_ref())
                .map(|parked| &parked.state.connection)
        }
    }

    fn slot_status_hint(&self, index: usize) -> String {
        match self.slot_connection_state(index) {
            Some(ConnectionState::Connected) => {
                let count = self
                    .slot_snapshot(index)
                    .map(|snapshot| snapshot.attached_clients)
                    .unwrap_or(0);
                rust_i18n::t!("workspace.clients", count = count).to_string()
            }
            Some(ConnectionState::Connecting) | None => i18n::text("workspace.connecting_short"),
            Some(ConnectionState::Error(_) | ConnectionState::Closed) => {
                i18n::text("workspace.not_connected")
            }
        }
    }

    pub(crate) fn workspace_menu_entries(&self) -> Vec<MenuEntry<ShellMenuAction>> {
        let mut entries = vec![MenuEntry::SectionHeader(i18n::text(
            "workspace.switch_workspace",
        ))];
        for (index, slot) in self.workspaces.iter().enumerate() {
            let name = slot_display_name(slot);
            let label = if index == self.active_workspace {
                format!("✓ {name}")
            } else {
                format!("  {name}")
            };
            entries.push(MenuEntry::Item(MenuItem {
                id: format!("workspace-switch-{index}"),
                label,
                shortcut_hint: Some(self.slot_status_hint(index)),
                disabled: false,
                danger: false,
                action: ShellMenuAction::SwitchWorkspace(index),
            }));
        }
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::Item(MenuItem {
            id: "workspace-manage-remote".into(),
            label: i18n::text("workspace.manage_workspaces"),
            shortcut_hint: None,
            disabled: false,
            danger: false,
            action: ShellMenuAction::ManageRemoteWorkspaces,
        }));
        entries
    }
}

async fn run_slot_connection(
    weak: gpui::WeakEntity<AppShell>,
    task_key: WorkspaceKey,
    binding: Option<RemoteBinding>,
    retry: Rc<Cell<bool>>,
    cx: &mut gpui::AsyncApp,
) {
    loop {
        let connecting_status = i18n::text("workspace.connecting");
        let proceed = weak
            .update(cx, |this, cx| {
                if this.slot_index(&task_key).is_none() || this.shutdown_in_progress {
                    return false;
                }
                retry.set(false);
                this.set_slot_connection_state(
                    &task_key,
                    ConnectionState::Connecting,
                    Some(connecting_status),
                    cx,
                );
                true
            })
            .unwrap_or(false);
        if !proceed {
            break;
        }

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let binding_for_connect = binding.clone();
        crate::app::bootstrap::runtime().spawn(async move {
            let _ = tx.send(connect_slot_endpoint(binding_for_connect).await);
        });

        let connected = match rx.recv().await {
            Some(Ok((connection, addr))) => {
                let connection = Arc::new(connection);
                let snapshot = connection.current();
                let applied = weak
                    .update(cx, |this, cx| {
                        let Some(idx) = this.slot_index(&task_key) else {
                            return false;
                        };
                        this.workspaces[idx].addr = Some(addr);
                        this.workspaces[idx].connection = Some(connection.clone());
                        this.workspaces[idx].apply_capabilities(connection.capabilities());
                        this.apply_slot_snapshot(&task_key, (*snapshot).clone(), cx);
                        this.set_slot_connection_state(
                            &task_key,
                            ConnectionState::Connected,
                            None,
                            cx,
                        );
                        this.workspace_ready = true;
                        if idx == this.active_workspace {
                            this.refresh_all_panes(false, cx);
                        }
                        this.reconcile_port_forwards(cx);
                        true
                    })
                    .unwrap_or(false);
                applied.then_some(connection)
            }
            Some(Err(error)) => {
                let message = error.to_string();
                let status = rust_i18n::t!("workspace.connection_failed", error = message.as_str())
                    .to_string();
                let _ = weak.update(cx, |this, cx| {
                    this.set_slot_connection_state(
                        &task_key,
                        ConnectionState::Error(message),
                        Some(status),
                        cx,
                    );
                });
                None
            }
            None => None,
        };

        if let Some(connection) = connected {
            forward_slot_snapshots(&weak, &task_key, &connection, cx).await;
            let closed_status = i18n::text("workspace.reconnecting");
            let _ = weak.update(cx, |this, cx| {
                if let Some(idx) = this.slot_index(&task_key) {
                    this.workspaces[idx].connection = None;
                }
                this.set_slot_connection_state(
                    &task_key,
                    ConnectionState::Error(i18n::text("workspace.connection_closed")),
                    Some(closed_status),
                    cx,
                );
            });
        }
        if !wait_slot_retry(&weak, &retry, cx).await {
            break;
        }
    }
}

async fn connect_slot_endpoint(
    binding: Option<RemoteBinding>,
) -> std::io::Result<(WorkspaceConnection, DaemonAddr)> {
    match &binding {
        Some(binding) => {
            let addr = binding.addr();
            WorkspaceConnection::connect_to(addr.clone())
                .await
                .map(|connection| (connection, addr))
        }
        None => {
            let addr = crossh_session::ensure_daemon().await?;
            WorkspaceConnection::connect_to(addr.clone())
                .await
                .map(|connection| (connection, addr))
        }
    }
}

async fn forward_slot_snapshots(
    weak: &gpui::WeakEntity<AppShell>,
    task_key: &WorkspaceKey,
    connection: &Arc<WorkspaceConnection>,
    cx: &mut gpui::AsyncApp,
) {
    let mut snapshots = connection.snapshots();
    loop {
        if snapshots.changed().await.is_err() {
            break;
        }
        let snapshot = snapshots.borrow_and_update().clone();
        let ok = weak
            .update(cx, |this, cx| {
                this.apply_slot_snapshot(task_key, (*snapshot).clone(), cx);
            })
            .is_ok();
        if !ok {
            break;
        }
    }
}

async fn wait_slot_retry(
    weak: &gpui::WeakEntity<AppShell>,
    retry: &Rc<Cell<bool>>,
    cx: &mut gpui::AsyncApp,
) -> bool {
    let still_alive = weak
        .update(cx, |this, _| !this.shutdown_in_progress)
        .unwrap_or(false);
    if !still_alive {
        return false;
    }
    for _ in 0..20 {
        let requested = weak.update(cx, |_, _| retry.replace(false)).unwrap_or(true);
        if requested {
            break;
        }
        cx.background_executor()
            .timer(Duration::from_millis(100))
            .await;
    }
    true
}

fn slot_display_name(slot: &WorkspaceSlot) -> String {
    match &slot.key {
        WorkspaceKey::Local => i18n::text("workspace.local_workspace"),
        WorkspaceKey::Remote(name) => slot
            .binding
            .as_ref()
            .map(|binding| binding.name.clone())
            .unwrap_or_else(|| name.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(name: &str) -> RemoteBinding {
        RemoteBinding {
            name: name.to_string(),
            host: "127.0.0.1".to_string(),
            port: 42731,
            fingerprint: "f".repeat(64),
            token: "t".repeat(64),
        }
    }

    #[test]
    fn initial_slots_restore_configured_active_workspace() {
        let (slots, active) = initial_workspace_slots_from(RemoteConfig {
            remotes: vec![binding("mac"), binding("linux")],
            active: Some("linux".to_string()),
            ..RemoteConfig::default()
        });
        assert_eq!(active, 2);
        assert_eq!(slots.len(), 3);
        assert!(slots[active].parked.is_none());
        assert!(slots[0].parked.is_some());
        assert!(slots[1].parked.is_some());
        assert_eq!(slots[2].key, WorkspaceKey::Remote("linux".to_string()));
    }

    #[test]
    fn remote_git_backend_requires_negotiated_git_capability() {
        let binding = binding("mac");
        let mut remote = WorkspaceSlot::new(
            WorkspaceKey::Remote("mac".into()),
            Some(binding.clone()),
            true,
        );
        // 无能力远端既不能拿远端 backend，也不得退回本机 Git。
        assert!(remote.git_backend().is_none());
        assert!(remote.data_client.is_none());
        remote.apply_capabilities(&[capabilities::GIT_V1.to_string()]);
        let backend = remote
            .git_backend()
            .expect("协商 git-v1 后可取远端 backend");
        assert!(!backend.is_local());
        assert_eq!(backend.target(), &DataTarget::from_binding(&binding));
        assert!(remote.data_client.is_some());
        // 本地槽位不依赖能力，始终拿到本机 backend。
        let mut local = WorkspaceSlot::new(WorkspaceKey::Local, None, true);
        assert!(local.git_backend().unwrap().is_local());
    }

    #[test]
    fn slot_target_and_capabilities_follow_binding_identity() {
        let first = binding("mac");
        let mut slot = WorkspaceSlot::new(
            WorkspaceKey::Remote("mac".into()),
            Some(first.clone()),
            true,
        );
        assert_eq!(slot.target(), DataTarget::from_binding(&first));
        assert!(slot.capabilities.is_empty());
        slot.capabilities.push(capabilities::GIT_V1.to_string());
        assert_eq!(slot.capabilities, vec![capabilities::GIT_V1.to_string()]);
        // 同名绑定更换指纹后目标身份不同。
        let mut rebound = binding("mac");
        rebound.fingerprint = "another".to_string();
        assert_ne!(
            DataTarget::from_binding(&first),
            DataTarget::from_binding(&rebound)
        );
        let local = WorkspaceSlot::new(WorkspaceKey::Local, None, true);
        assert_eq!(local.target(), DataTarget::Local);
        // 本地槽位不依赖协商能力，恒启用 Git / 笔记 / 临时终端。
        assert!(local.supports(capabilities::GIT_V1));
        assert!(local.supports(capabilities::NOTE_V1));
        assert!(local.supports(capabilities::REMOTE_SCRATCH_V1));
        // 远端未协商能力时禁用，协商哪项只开哪项。
        let mut remote = WorkspaceSlot::new(WorkspaceKey::Remote("mac".into()), Some(first), true);
        assert!(!remote.supports(capabilities::GIT_V1));
        assert!(!remote.supports(capabilities::NOTE_V1));
        assert!(!remote.supports(capabilities::REMOTE_SCRATCH_V1));
        remote.capabilities.push(capabilities::GIT_V1.to_string());
        assert!(remote.supports(capabilities::GIT_V1));
        assert!(!remote.supports(capabilities::NOTE_V1));
        remote
            .capabilities
            .push(capabilities::REMOTE_SCRATCH_V1.to_string());
        assert!(remote.supports(capabilities::REMOTE_SCRATCH_V1));
    }

    #[test]
    fn initial_slots_fall_back_to_local_when_active_is_unknown() {
        let (slots, active) = initial_workspace_slots_from(RemoteConfig {
            remotes: vec![binding("mac")],
            active: Some("removed".to_string()),
            ..RemoteConfig::default()
        });
        assert_eq!(active, 0);
        assert!(slots[0].parked.is_none());
        assert!(slots[1].parked.is_some());
    }
}
