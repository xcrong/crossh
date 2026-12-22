//! daemon 工作区连接：attach、快照同步与 pane 终端视图生命周期。

use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, EntityId};

use crossh_session::WorkspaceConnection;
use crossh_session::workspace::{PaneId, ProjectId, TabId, WorkspaceOp};
use crossh_terminal::ConnectionState;
use crossh_terminal_view::{TerminalEvent, TerminalItem as _, TerminalView};

use crate::features::workspace::projection;
use crate::features::workspace::status::{program_notification_tag, should_notify, throttle_key};
use crate::features::workspace::toaster::{ToastNotice, ToastTone};

use super::AppShell;

impl AppShell {
    /// 启动工作区连接：成功后订阅快照；断开后保留最后布局并每 2 s 重连。
    pub(crate) fn start_workspace_connection(&mut self, cx: &mut Context<Self>) {
        if self._workspace_connection_task.is_some() {
            return;
        }
        self._workspace_connection_task = Some(cx.spawn(async move |weak, cx| {
            loop {
                let connecting = weak
                    .update(cx, |this, cx| {
                        this.workspace_retry_requested.set(false);
                        this.workspace.connection = ConnectionState::Connecting;
                        this.status = Some(crossh_core::i18n::text("workspace.connecting"));
                        cx.notify();
                        !this.shutdown_in_progress
                    })
                    .unwrap_or(false);
                if !connecting {
                    break;
                }

                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                crate::app::bootstrap::runtime().spawn(async move {
                    let _ = tx.send(WorkspaceConnection::connect().await);
                });
                let connected = match rx.recv().await {
                    Some(Ok(connection)) => {
                        let connection = Arc::new(connection);
                        let snapshot = connection.current();
                        let applied = weak
                            .update(cx, |this, cx| {
                                this.workspace.connection = ConnectionState::Connected;
                                this.workspace_ready = true;
                                this.workspace_connection = Some(connection.clone());
                                this.status = None;
                                this.apply_workspace_snapshot((*snapshot).clone(), cx);
                                cx.notify();
                            })
                            .is_ok();
                        applied.then_some(connection)
                    }
                    Some(Err(error)) => {
                        let message = error.to_string();
                        let _ = weak.update(cx, |this, cx| {
                            this.workspace.connection = ConnectionState::Error(message.clone());
                            this.workspace_connection = None;
                            this.status = Some(
                                rust_i18n::t!(
                                    "workspace.connection_failed",
                                    error = message.as_str()
                                )
                                .to_string(),
                            );
                            cx.notify();
                        });
                        None
                    }
                    None => None,
                };

                if let Some(connection) = connected {
                    let mut snapshots = connection.snapshots();
                    loop {
                        // ponytail: 事件驱动等 watch 推送，不再 100ms 空转轮询。
                        if snapshots.changed().await.is_err() {
                            break;
                        }
                        let snapshot = snapshots.borrow_and_update().clone();
                        let _ = weak.update(cx, |this, cx| {
                            this.apply_workspace_snapshot((*snapshot).clone(), cx);
                        });
                    }
                    let _ = weak.update(cx, |this, cx| {
                        this.workspace.connection = ConnectionState::Error(
                            crossh_core::i18n::text("workspace.connection_closed"),
                        );
                        this.workspace_connection = None;
                        this.status = Some(crossh_core::i18n::text("workspace.reconnecting"));
                        cx.notify();
                    });
                }

                let retry = weak
                    .update(cx, |this, _| !this.shutdown_in_progress)
                    .unwrap_or(false);
                if !retry {
                    break;
                }
                // 2s 等待拆成 100ms 步进：点「立即重试」置位即跳出，不等满节拍。
                for _ in 0..20 {
                    let requested = weak
                        .update(cx, |this, _cx| {
                            this.workspace_retry_requested.replace(false)
                        })
                        .unwrap_or(true);
                    if requested {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                }
            }
        }));
    }

    pub(crate) fn apply_workspace_snapshot(
        &mut self,
        snapshot: crossh_session::workspace::WorkspaceSnapshot,
        cx: &mut Context<Self>,
    ) {
        let current = self.workspace.snapshot.clone();
        self.workspace.snapshot = projection::merge_snapshot(current, snapshot);
        self.sync_pane_views(cx);
        cx.notify();
    }

    /// 按快照对齐终端视图：会话 id 变化（daemon 重启）时重建同一 pane 的视图。
    fn sync_pane_views(&mut self, cx: &mut Context<Self>) {
        let live = self.workspace.live_panes();
        self.retain_live_panes(&live);

        let panes = self
            .workspace
            .snapshot
            .projects
            .iter()
            .flat_map(|project| &project.tabs)
            .flat_map(|tab| tab.layout.leaves())
            .cloned()
            .collect::<Vec<_>>();

        for pane in panes {
            let Some(session_id) = pane.session.clone() else {
                self.workspace.pane_views.remove(&pane.id);
                self.workspace.pane_sessions.remove(&pane.id);
                self.workspace.pane_subscriptions.remove(&pane.id);
                continue;
            };
            let needs_view = match self.workspace.pane_sessions.get(&pane.id) {
                Some(existing) => existing != &session_id,
                None => true,
            };
            if !needs_view {
                continue;
            }
            self.workspace.pane_views.remove(&pane.id);
            self.workspace.pane_subscriptions.remove(&pane.id);
            self.workspace
                .pane_sessions
                .insert(pane.id, session_id.clone());
            let terminal = TerminalView::from_daemon_attach(
                session_id,
                pane.cwd.clone(),
                self.terminal_settings.clone(),
                cx,
            );
            let pane_id = pane.id;
            let subscription = cx.subscribe(
                &terminal,
                move |this, terminal, event: &TerminalEvent, cx| {
                    this.handle_pane_terminal_event(pane_id, terminal.entity_id(), event, cx);
                },
            );
            self.workspace
                .pane_subscriptions
                .insert(pane.id, subscription);
            self.workspace.pane_views.insert(pane.id, terminal);
        }
    }

    fn handle_pane_terminal_event(
        &mut self,
        pane_id: PaneId,
        terminal_id: EntityId,
        event: &TerminalEvent,
        cx: &mut Context<Self>,
    ) {
        if self
            .workspace
            .pane_view(pane_id)
            .is_none_or(|view| view.entity_id() != terminal_id)
        {
            return;
        }
        match event {
            // 布局关闭只由快照 diff 驱动；进程退出后 daemon 会把 pane 转回可物化状态。
            TerminalEvent::Closed => {
                cx.notify();
            }
            TerminalEvent::CwdChanged => {
                self.refresh_git_status(pane_id, true, cx);
                cx.notify();
            }
            TerminalEvent::PromptReached => {
                self.refresh_git_status(pane_id, false, cx);
                self.maybe_run_default_command(pane_id, cx);
            }
            TerminalEvent::SessionAttached => {
                self.schedule_default_command(pane_id, cx);
            }
            TerminalEvent::CommandStarted { .. } => {}
            TerminalEvent::CommandFinished { status } => {
                log::debug!("pane {pane_id} command finished with status {status:?}");
                // 命令行里的 git commit/push 等同样改变状态；与 PromptReached 合并去重，同时只 fork 一次。
                self.refresh_git_status(pane_id, false, cx);
            }
            TerminalEvent::ClipboardCopied => {
                self.show_toast(
                    ToastNotice::new(crossh_core::i18n::text("toast.copied"), ToastTone::Success),
                    cx,
                );
            }
            TerminalEvent::ClipboardPasted => {
                self.show_toast(
                    ToastNotice::new(crossh_core::i18n::text("toast.pasted"), ToastTone::Success),
                    cx,
                );
            }
            TerminalEvent::TitleChanged | TerminalEvent::Notification => cx.notify(),
            TerminalEvent::ProgramStatusChanged => {
                self.maybe_notify_program_status(pane_id, cx);
                cx.notify();
            }
        }
    }

    fn schedule_default_command(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.maybe_run_default_command(pane_id, cx);
            });
        })
        .detach();
    }

    /// 程序状态通知：新 `blocked/done/error` 首达发原生通知，窗口级 focus 静默。
    /// 前景代理：活跃 pane 即前景（窗口级需 `Window`，此处用 active-pane 近似，手动验收窗口聚焦）。
    fn maybe_notify_program_status(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        let Some(view) = self.workspace.pane_view(pane_id).cloned() else {
            return;
        };
        let new = view.program_status(cx);
        let old = self.workspace.program_last.get(&pane_id).cloned();
        if !should_notify(old.as_ref(), new.as_ref()) {
            if let Some(new) = new {
                self.workspace.program_last.insert(pane_id, new);
            } else {
                self.workspace.program_last.remove(&pane_id);
            }
            return;
        }
        let Some(new) = new else {
            return;
        };
        // 前景 pane 不打扰（窗口级 focus 的 active-pane 近似）
        if self.workspace.focused_pane() == Some(pane_id) {
            self.workspace.program_last.insert(pane_id, new);
            return;
        }
        let key = throttle_key(pane_id, new.id.as_deref());
        let now = std::time::Instant::now();
        let last = self.workspace.program_throttle.get(&key).copied();
        if last.is_some_and(|t| now.duration_since(t) < std::time::Duration::from_secs(5)) {
            self.workspace.program_last.insert(pane_id, new);
            return;
        }
        self.workspace.program_throttle.insert(key.clone(), now);
        self.workspace.program_last.insert(pane_id, new.clone());
        let app = new.app.clone().unwrap_or_default();
        let msg = new.msg.clone().unwrap_or_default();
        let (title_key, body_key) = match new.state {
            crossh_terminal::ProgramState::Blocked => (
                "notify.program.blocked.title",
                "notify.program.blocked.body",
            ),
            crossh_terminal::ProgramState::Done => {
                ("notify.program.done.title", "notify.program.done.body")
            }
            crossh_terminal::ProgramState::Error => {
                ("notify.program.error.title", "notify.program.error.body")
            }
            _ => return,
        };
        let title = crossh_core::i18n::text(title_key).replace("{app}", &app);
        let body = crossh_core::i18n::text(body_key).replace("{msg}", &msg);
        cx.show_system_notification(gpui::SystemNotification {
            tag: program_notification_tag(pane_id, new.id.as_deref()).into(),
            title: title.into(),
            body: body.into(),
            actions: Vec::new(),
        });
    }

    /// tab 的默认命令只在本次 attach 后执行一次；daemon 只负责持久化。
    fn maybe_run_default_command(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        let Some(location) = projection::locate_pane(&self.workspace.snapshot, pane_id) else {
            return;
        };
        let tab_id = location.tab.id;
        let Some(command) = location
            .tab
            .default_command
            .clone()
            .filter(|command| !command.trim().is_empty())
        else {
            return;
        };
        if self.workspace.default_command_runs.contains(&tab_id) {
            return;
        }
        let Some(view) = self.workspace.pane_view(pane_id).cloned() else {
            return;
        };
        if view.is_command_running(cx) {
            return;
        }
        self.workspace.default_command_runs.insert(tab_id);
        view.run_command(&command, cx);
    }

    pub(crate) fn open_project_root(&mut self, root: std::path::PathBuf, cx: &mut Context<Self>) {
        // 远端模式：路径存在性由远端 daemon 判定，当前设备可能根本没有该目录。
        let Some(root) = workspace_root_for_open(root, self.remote_mode) else {
            self.show_toast(
                ToastNotice::new(
                    crossh_core::i18n::text("workspace.path_missing"),
                    ToastTone::Error,
                ),
                cx,
            );
            return;
        };
        self.send_workspace_op(WorkspaceOp::OpenProject { root }, cx);
    }

    /// 切换本地/远端目标后重建连接与 pane 视图（旧 DaemonLink 不能跨 daemon 复用）。
    pub(crate) fn switch_remote_target(&mut self, cx: &mut Context<Self>) {
        self.remote_mode = crossh_session::configured_is_remote();
        // Scratch 终端持常驻 DaemonLink：必须关闭实体而不是仅隐藏，否则会留在新旧 daemon 间串连。
        self.close_scratch_for_shutdown(cx);
        self.system_monitor.visible = false;
        self.hide_link_preview(cx);
        self.workspace_connection = None;
        self.workspace.pane_views.clear();
        self.workspace.pane_sessions.clear();
        self.workspace.pane_subscriptions.clear();
        self.workspace.compose.clear();
        self.workspace.git_status.clear();
        self.workspace.git_refresh.clear();
        self.workspace.default_command_runs.clear();
        self.workspace.program_last.clear();
        self.workspace.program_throttle.clear();
        self.workspace.snapshot = crossh_session::workspace::WorkspaceSnapshot {
            revision: 0,
            active_project: None,
            projects: Vec::new(),
            storage_error: None,
        };
        self.workspace_ready = false;
        self._workspace_connection_task.take();
        self.start_workspace_connection(cx);
        cx.notify();
    }

    pub(crate) fn focus_pane(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        // 本地乐观：先切快照活动位置，tab 标题/状态点/后缀/tooltip 立刻跟随被点
        // pane，不等 daemon 新 revision 回放（到达后自然收敛，同 revision 合并
        // 本就保留本地活动位置）。先记是否需远端同步，避免乐观写入后误判为已同步。
        let needs_remote = self.workspace.focused_pane() != Some(pane_id);
        if projection::set_active_pane(&mut self.workspace.snapshot, pane_id) {
            cx.notify();
        }
        if needs_remote {
            self.send_workspace_op(WorkspaceOp::ActivatePane { pane_id }, cx);
        }
        if let Some(view) = self.workspace.pane_view(pane_id) {
            view.request_focus(cx);
        }
    }

    pub(crate) fn ensure_pane_session(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        self.send_workspace_op(WorkspaceOp::EnsurePaneSession { pane_id }, cx);
    }

    pub(crate) fn create_tab(&mut self, project_id: Option<ProjectId>, cx: &mut Context<Self>) {
        self.send_workspace_op(
            WorkspaceOp::CreateTab {
                project_id,
                title: None,
                cwd: None,
                default_command: None,
            },
            cx,
        );
    }

    /// 手动确认单个 pane 的程序状态（如 Blocked）：daemon 全局已读 + 本地视图即时清。
    pub(crate) fn acknowledge_pane_program_status(
        &mut self,
        pane_id: PaneId,
        cx: &mut Context<Self>,
    ) {
        self.send_workspace_op(WorkspaceOp::AcknowledgeProgramStatus { pane_id }, cx);
        if let Some(view) = self.workspace.pane_view(pane_id).cloned() {
            view.acknowledge_program_status(cx);
        }
    }

    /// 错误 pill / 状态栏连接指示器的「立即重试」：唤醒重连等待，不等 2s 节拍。
    pub(crate) fn retry_workspace_connection_now(&mut self, cx: &mut Context<Self>) {
        self.workspace_retry_requested.set(true);
        cx.notify();
    }

    pub(crate) fn activate_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        self.scroll_tab_into_view(tab_id);
        self.send_workspace_op(WorkspaceOp::ActivateTab { tab_id }, cx);
        // 切 tab 自动确认 `done/error`（全局已读，revision-neutral；`blocked` 需手动）
        let panes: Vec<PaneId> = self
            .workspace
            .snapshot
            .projects
            .iter()
            .find_map(|p| p.tabs.iter().find(|t| t.id == tab_id))
            .map(|tab| tab.layout.leaves().map(|pane| pane.id).collect())
            .unwrap_or_default();
        for pane_id in panes {
            let needs_ack = self.workspace.snapshot.projects.iter().any(|p| {
                p.tabs.iter().any(|t| {
                    t.layout.find_pane(pane_id).is_some_and(|pane| {
                        pane.has_unread
                            && pane.program_status.as_ref().is_some_and(|s| {
                                matches!(
                                    s.state,
                                    crossh_terminal::ProgramState::Done
                                        | crossh_terminal::ProgramState::Error
                                )
                            })
                    })
                })
            });
            if needs_ack {
                self.send_workspace_op(WorkspaceOp::AcknowledgeProgramStatus { pane_id }, cx);
            }
            // 本地视图即时清（远端由 daemon 回写全局清）
            if let Some(view) = self.workspace.pane_view(pane_id).cloned() {
                view.acknowledge_program_status(cx);
            }
        }
    }

    pub(crate) fn activate_project(&mut self, project_id: ProjectId, cx: &mut Context<Self>) {
        self.send_workspace_op(WorkspaceOp::ActivateProject { project_id }, cx);
    }

    /// 侧栏/空状态的项目入口：激活项目；项目还没有 tab 时补一个。
    pub(crate) fn open_project_entry(&mut self, project_id: ProjectId, cx: &mut Context<Self>) {
        let empty = self
            .workspace
            .project(project_id)
            .is_some_and(|project| project.tabs.is_empty());
        self.activate_project(project_id, cx);
        if empty {
            self.create_tab(Some(project_id), cx);
        }
    }
}

/// 远端模式跳过本机 `is_dir` 检查，直接把路径交给远端 daemon 判定。
fn workspace_root_for_open(
    root: std::path::PathBuf,
    remote_mode: bool,
) -> Option<std::path::PathBuf> {
    if remote_mode {
        return Some(root);
    }
    super::normalize_local_cwd(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_root_skips_local_dir_check_but_local_rejects_missing() {
        let missing =
            std::env::temp_dir().join(format!("crossh-remote-root-absent-{}", std::process::id()));
        assert_eq!(
            workspace_root_for_open(missing.clone(), true),
            Some(missing.clone())
        );
        assert_eq!(workspace_root_for_open(missing, false), None);
        let existing = std::env::temp_dir();
        assert_eq!(
            workspace_root_for_open(existing.clone(), false),
            Some(dunce::canonicalize(existing).unwrap())
        );
    }
}
