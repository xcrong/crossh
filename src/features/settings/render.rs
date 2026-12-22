use super::*;

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.compact_layout = uses_compact_settings_layout(window.viewport_size().width);
        let section = self.section;
        let settings = self.shell_settings(cx);
        self.updates
            .update(cx, |updates, cx| updates.start_startup_check(cx));

        let section_content = self.render_section_content(section, &settings, cx);
        let navigation = self.render_navigation(section, cx);

        // mx_auto:窗口宽于最大内容宽时居中,而非贴着导航栏左对齐。
        let content_container = scroll_y(&self.scroll)
            .id("settings-content")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .py_5()
            .child(
                div()
                    .w_full()
                    .max_w(px(SETTINGS_CONTENT_MAX_WIDTH))
                    .mx_auto()
                    .child(section_content),
            );
        let content_container = if self.compact_layout {
            content_container.px_4()
        } else {
            content_container.px_6()
        };
        let main = if self.compact_layout {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(navigation)
                .child(content_container)
        } else {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(navigation)
                .child(content_container)
        };

        let linux_titlebar = crossh_ui::linux_titlebar::render_linux_titlebar(
            window,
            cx,
            gpui::SharedString::from(i18n::text("settings.title")),
        );

        let root = div()
            .id("settings-window")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::canvas())
            .children(linux_titlebar)
            .child(main);
        crossh_ui::client_decorations::client_side_decorations(root, window, cx)
    }
}

impl SettingsWindow {
    fn render_section_content(
        &mut self,
        section: SettingsSection,
        settings: &SettingsSnapshot,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match section {
            SettingsSection::General => self.render_general_settings(settings, cx),
            SettingsSection::Terminal => self.render_terminal_settings(settings, cx),
            SettingsSection::Remote => self.render_remote_settings(cx),
            SettingsSection::Updates => self.render_updates_settings(settings, cx),
            SettingsSection::About => self.render_about_settings(),
        }
    }

    fn render_navigation(&mut self, section: SettingsSection, cx: &mut Context<Self>) -> gpui::Div {
        let general = nav_button(
            "settings-section-general",
            icons::IconName::Settings,
            i18n::text("settings.general"),
            section == SettingsSection::General,
            cx.listener(|this, _ev, _window, cx| {
                this.select_section(SettingsSection::General, cx);
            }),
        );
        let terminal = nav_button(
            "settings-section-terminal",
            icons::IconName::Terminal,
            i18n::text("settings.terminal"),
            section == SettingsSection::Terminal,
            cx.listener(|this, _ev, _window, cx| {
                this.select_section(SettingsSection::Terminal, cx);
            }),
        );
        let remote = nav_button(
            "settings-section-remote",
            icons::IconName::Server,
            i18n::text("settings.remote"),
            section == SettingsSection::Remote,
            cx.listener(|this, _ev, _window, cx| {
                this.select_section(SettingsSection::Remote, cx);
            }),
        );
        let updates = nav_button(
            "settings-section-updates",
            icons::IconName::RefreshCw,
            i18n::text("settings.updates"),
            section == SettingsSection::Updates,
            cx.listener(|this, _ev, _window, cx| {
                this.select_section(SettingsSection::Updates, cx);
            }),
        );
        let about = nav_button(
            "settings-section-about",
            icons::IconName::Info,
            i18n::text("settings.about"),
            section == SettingsSection::About,
            cx.listener(|this, _ev, _window, cx| {
                this.select_section(SettingsSection::About, cx);
            }),
        );

        if self.compact_layout {
            div()
                .w_full()
                .flex_shrink_0()
                .p_2()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .bg(theme::sidebar())
                .border_b_1()
                .border_color(theme::border())
                .child(general)
                .child(terminal)
                .child(remote)
                .child(updates)
                .child(about)
        } else {
            div()
                .w(px(SETTINGS_NAV_WIDTH))
                .flex_shrink_0()
                .p_3()
                .flex()
                .flex_col()
                .gap_1()
                .bg(theme::sidebar())
                .border_r_1()
                .border_color(theme::border())
                .child(general)
                .child(terminal)
                .child(remote)
                .child(updates)
                .child(div().flex_1())
                .child(about)
        }
    }
}
