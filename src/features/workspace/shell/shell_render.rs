use crate::features::workspace::command_palette::render_command_palette;

use super::*;

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // compose 展开时自动聚焦输入框（终端级，仅在对应终端可见性翻转时触发）
        if let Some(pane_id) = self.workspace.focused_pane() {
            let entry = self.workspace.compose_entry_mut(pane_id);
            if entry.visible && !entry.last_visible {
                self.compose_focus.focus(window, cx);
            }
            entry.last_visible = entry.visible;
        }

        // 保持根焦点：首次渲染且无人聚焦时认领一次，让按键/动作能沿 dispatch
        // 路径到达 #app-shell 的动作处理器（否则 Cmd+Q 等会被静默丢弃）。
        // 原生文件选择器/模态期间焦点会短暂为 None：若每帧都抢回 shell_focus，
        // 会把焦点从模态上拉走并吞掉 Esc/Cmd+Q，因此只认领一次，后续由系统恢复焦点。
        if window.focused(cx).is_none() && !self.shell_focus_claimed {
            self.shell_focus_claimed = true;
            self.shell_focus.focus(window, cx);
        }

        // Materialize opaque elements before attaching the root listener so Rust 2024 does not
        // keep `cx` borrowed through the render helpers.
        let sidebar_width = if self.workspace_settings.show_host_sidebar {
            // 按视口收紧：小窗口下保住主区最小宽度（见 effective_sidebar_width）。
            super::effective_sidebar_width(
                self.sidebar_width.get(),
                window.viewport_size().width.as_f32(),
            )
        } else {
            theme::SIDEBAR_RAIL_WIDTH
        };
        let available_main_width = crossh_ui_component::panel_available_main_width(
            window.viewport_size().width,
            sidebar_width,
            0.,
        );
        // ponytail: 高度单源在此一次计算，render_main 只接收不再重算，避免双定义分叉。
        let available_height = crossh_ui_component::panel_available_main_height(
            window.viewport_size().height,
            theme::TAB_HEIGHT + theme::STATUS_BAR_HEIGHT,
            120.,
        );
        let main = render_main(self, available_main_width, available_height, cx);
        let sidebar = if self.workspace_settings.show_host_sidebar {
            render_sidebar(self, window, cx)
        } else {
            render_sidebar_rail(self, cx)
        };
        let compose_bar = self
            .workspace
            .compose_visible_for_focused()
            .then(|| crate::features::workspace::compose_bar::render_compose_bar(self, window, cx));
        let main_column = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(main)
            .children(compose_bar);
        let workspace = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_row()
            .child(sidebar)
            .child(main_column);
        let status_bar =
            render_workspace_status_bar(self, available_main_width, available_height, cx);
        let linux_titlebar =
            crate::features::workspace::linux_titlebar::render_linux_titlebar(window, cx);

        let root = configure_shell_root(
            div()
                .id("app-shell")
                .key_context("AppShell")
                .track_focus(&self.shell_focus)
                .flex()
                .flex_col()
                .relative()
                .size_full()
                .bg(theme::canvas())
                .text_color(theme::text()),
            cx,
        )
        .children(linux_titlebar)
        .child(workspace)
        .child(status_bar);

        let root = self.render_shell_overlays(root, window, cx);
        crossh_ui::client_decorations::client_side_decorations(root, window, cx)
    }
}

/// 挂载 `#app-shell` 的动作与按键监听。
///
/// 只有在所有不透明元素 materialize 之后才能调用：监听器会借用 `cx`，
/// 提前挂载会让 Rust 2024 的借用检查卡住后续渲染 helper。
fn configure_shell_root(
    root: gpui::Stateful<gpui::Div>,
    cx: &mut Context<AppShell>,
) -> gpui::Stateful<gpui::Div> {
    root.on_action(cx.listener(AppShell::handle_new_terminal))
        .on_action(cx.listener(AppShell::handle_close_active_tab))
        .on_action(cx.listener(AppShell::handle_cycle_next_tab))
        .on_action(cx.listener(AppShell::handle_cycle_prev_tab))
        .on_action(cx.listener(AppShell::handle_switch_to_tab1))
        .on_action(cx.listener(AppShell::handle_switch_to_tab2))
        .on_action(cx.listener(AppShell::handle_switch_to_tab3))
        .on_action(cx.listener(AppShell::handle_switch_to_tab4))
        .on_action(cx.listener(AppShell::handle_switch_to_tab5))
        .on_action(cx.listener(AppShell::handle_switch_to_tab6))
        .on_action(cx.listener(AppShell::handle_switch_to_tab7))
        .on_action(cx.listener(AppShell::handle_switch_to_tab8))
        .on_action(cx.listener(AppShell::handle_switch_to_tab9))
        .on_action(cx.listener(AppShell::handle_split_terminal_horizontal))
        .on_action(cx.listener(AppShell::handle_split_terminal_vertical))
        .on_action(cx.listener(AppShell::handle_focus_split_left))
        .on_action(cx.listener(AppShell::handle_focus_split_right))
        .on_action(cx.listener(AppShell::handle_focus_split_up))
        .on_action(cx.listener(AppShell::handle_focus_split_down))
        .on_action(cx.listener(AppShell::handle_resize_split_left))
        .on_action(cx.listener(AppShell::handle_resize_split_right))
        .on_action(cx.listener(AppShell::handle_resize_split_up))
        .on_action(cx.listener(AppShell::handle_resize_split_down))
        .on_action(
            cx.listener(|this, _: &crate::OpenProject, _, cx| this.choose_project_directory(cx)),
        )
        .on_action(
            cx.listener(|this, _: &crate::ToggleHostSidebar, _, cx| this.toggle_host_sidebar(cx)),
        )
        .on_action(
            cx.listener(|this, _: &crate::ToggleScratchTerminal, window, cx| {
                this.toggle_scratch_terminal(window, cx)
            }),
        )
        .on_action(
            cx.listener(|this, _: &crate::ToggleTimestamps, _, cx| this.toggle_timestamps(cx)),
        )
        .on_action(cx.listener(AppShell::handle_quit))
        .on_key_down(cx.listener(AppShell::handle_shell_key_down))
}

impl AppShell {
    /// 把浮层按既有层级顺序叠加到已 materialize 的根节点上。
    fn render_shell_overlays(
        &mut self,
        mut root: gpui::Stateful<gpui::Div>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let system_monitor_card =
            crate::features::workspace::system_monitor::render_system_monitor_card(
                self, window, cx,
            );
        root = root.children(system_monitor_card);
        if self.scratch_visible {
            root = root.child(
                crate::features::workspace::scratch_bar::render_scratch_panel(self, window, cx),
            );
        }
        if self.link_preview_visible {
            root = root.child(super::link_preview::render_link_preview(self, window, cx));
        }
        if self.command_palette.is_some() {
            root = root.child(render_command_palette(self, window, cx));
        }
        if self.rename_editor.is_some() {
            root = root.child(render_rename_editor(self, window, cx));
        }
        if self.default_command_editor.is_some() {
            root = root.child(render_default_command_editor(self, window, cx));
        }
        if let Some(menu) = self.context_menu.clone() {
            root = root.child(render_context_menu(
                &menu,
                Point::new(px(0.), px(0.)),
                window,
                cx,
                |this, action, window, cx| {
                    this.dispatch_shell_menu_action(action, window, cx);
                },
                |this, cx| this.close_context_menu(cx),
            ));
        }
        // 提示层最后挂载：压在所有浮层（及其 scrim）之上，避免打开面板时错误提示被盖住。
        root = root.children(self.render_toaster(cx));
        root
    }
}
