//! Command K 命令面板：分组命令列表 + 模糊匹配 + 键盘导航。
//!
//! 查询为空时按分组展示全部命令；输入查询后按匹配得分排序并高亮命中字符，
//! 底部常驻键位提示。列表与输入框共用同一套 `TextEditingState` 编辑语义。

use gpui::prelude::FluentBuilder;
use gpui::{
    AnimationExt, AnyElement, ClipboardEntry, ClipboardItem, Context, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, MouseMoveEvent, ParentElement, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px, transparent_black,
};

use crossh_core::i18n;
use crossh_core::text_editing::{EditingKeystroke, TextEditingState, handle_text_editing_key};
use crossh_session::handshake::capabilities;
use crossh_shortcuts::global as app_shortcuts;
use crossh_ui::{icons, motion, theme};
use crossh_ui_component::{ModalField, SharedTextState};

use super::AppShell;
use super::shell::workspaces::WorkspaceSlot;

/// 命令分组：查询为空时作为列表小节标题，声明顺序即展示顺序。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaletteGroup {
    Terminal,
    View,
    Tools,
    App,
}

impl PaletteGroup {
    fn label_key(self) -> &'static str {
        match self {
            Self::Terminal => "palette.group.terminal",
            Self::View => "palette.group.view",
            Self::Tools => "palette.group.tools",
            Self::App => "palette.group.app",
        }
    }
}

/// 面板内单条命令的静态定义。
#[derive(Clone, Debug)]
pub(crate) struct PaletteCommand {
    pub id: &'static str,
    pub label: String,
    pub icon: icons::IconName,
    pub kind: PaletteCommandKind,
    pub group: PaletteGroup,
    pub shortcut: Option<String>,
    /// 额外的英文搜索关键词（如 `zoom` 的 `maximize`）；过滤时与标签/id 同权。
    pub keywords: &'static [&'static str],
}

/// 平台主修饰键字形：chord 与标签统一取 `crossh-shortcuts`。
fn shortcut_label(shortcut: crossh_shortcuts::Shortcut) -> String {
    shortcut.label().to_string()
}

/// 面板可执行的最小命令集（MVP）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaletteCommandKind {
    NewTerminal,
    OpenProject,
    CloseActiveTab,
    CloseFocusedPane,
    ToggleHostSidebar,
    ToggleScratchTerminal,
    OpenSettings,
    SplitRight,
    SplitDown,
    OpenInEditor,
    OpenGitViewer,
    OpenNotes,
    QuitApp,
    ZoomWindow,
}

/// 当前槽位允许的命令能力：本机专用命令看 remote_mode，远端 Git/笔记/临时终端看协商能力。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PaletteAvailability {
    pub(crate) open_in_editor: bool,
    pub(crate) open_git_viewer: bool,
    pub(crate) open_notes: bool,
    pub(crate) toggle_scratch: bool,
}

impl PaletteAvailability {
    /// 从当前槽位的真实协商能力计算命令可用性；本地槽位恒启用本机能力。
    pub(crate) fn for_slot(remote_mode: bool, slot: Option<&WorkspaceSlot>) -> Self {
        let supports = |capability: &str| slot.is_some_and(|slot| slot.supports(capability));
        Self {
            open_in_editor: !remote_mode,
            open_git_viewer: supports(capabilities::GIT_V1),
            open_notes: supports(capabilities::NOTE_V1),
            toggle_scratch: supports(capabilities::REMOTE_SCRATCH_V1),
        }
    }
}

/// 面板状态：输入 + 选中 + 焦点 + 输入框/列表各自滚动。
pub(crate) struct CommandPaletteState {
    pub query: TextEditingState,
    pub focus: FocusHandle,
    pub selected: usize,
    /// 输入框横向滚动（ModalField）。列表纵向滚动独立，避免两者互相抢位。
    pub scroll: ScrollHandle,
    pub list_scroll: ScrollHandle,
    /// 当前槽位允许的命令集合（按 remote_mode / 协商能力计算）。
    pub availability: PaletteAvailability,
}

impl CommandPaletteState {
    pub(crate) fn new(focus: FocusHandle, availability: PaletteAvailability) -> Self {
        Self {
            query: TextEditingState::new(String::new()),
            focus,
            selected: 0,
            scroll: ScrollHandle::new(),
            list_scroll: ScrollHandle::new(),
            availability,
        }
    }

    /// 当前过滤后的命令列表：空查询保持声明顺序；非空按匹配得分降序稳定排序。
    pub(crate) fn filtered(&self) -> Vec<PaletteCommand> {
        let query = self.query.value.trim().to_lowercase();
        let all: Vec<PaletteCommand> = palette_commands()
            .into_iter()
            .filter(|cmd| match cmd.kind {
                PaletteCommandKind::OpenInEditor => self.availability.open_in_editor,
                PaletteCommandKind::OpenGitViewer => self.availability.open_git_viewer,
                PaletteCommandKind::OpenNotes => self.availability.open_notes,
                PaletteCommandKind::ToggleScratchTerminal => self.availability.toggle_scratch,
                _ => true,
            })
            .collect();
        if query.is_empty() {
            return all;
        }
        let mut scored: Vec<(usize, i32, PaletteCommand)> = all
            .into_iter()
            .enumerate()
            .filter_map(|(order, cmd)| cmd.match_score(&query).map(|score| (order, score, cmd)))
            .collect();
        scored.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        scored.into_iter().map(|(_, _, cmd)| cmd).collect()
    }

    pub(crate) fn move_selection(&mut self, delta: i32) {
        let len = self.filtered().len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        let next = (self.selected as i32 + delta).rem_euclid(len as i32);
        self.selected = next as usize;
    }

    pub(crate) fn clamp_selection(&mut self) {
        let len = self.filtered().len();
        if len == 0 {
            self.selected = 0;
        } else if self.selected >= len {
            self.selected = len - 1;
        }
    }
}

/// 模糊匹配结果：`score` 越大越靠前；`indices` 是命中字符在目标文本中的字符下标。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FuzzyMatch {
    pub score: i32,
    pub indices: Vec<usize>,
}

fn char_eq(a: char, b: char) -> bool {
    a.eq_ignore_ascii_case(&b)
}

/// 大小写不敏感的子序列匹配，按连续命中、词边界与起始位置打分。
///
/// 中文按字符精确比较、英文忽略 ASCII 大小写；空查询返回空命中（调用方按全量处理）。
pub(crate) fn fuzzy_match(query: &str, text: &str) -> Option<FuzzyMatch> {
    let query_chars: Vec<char> = query.chars().collect();
    if query_chars.is_empty() {
        return Some(FuzzyMatch {
            score: 0,
            indices: Vec::new(),
        });
    }
    let text_chars: Vec<char> = text.chars().collect();
    let mut indices = Vec::with_capacity(query_chars.len());
    let mut cursor = 0usize;
    let mut score = 0i32;
    let mut prev_match: Option<usize> = None;
    for wanted in &query_chars {
        let found = (cursor..text_chars.len()).find(|&i| char_eq(text_chars[i], *wanted))?;
        let contiguous = prev_match.is_some_and(|prev| found == prev + 1);
        let boundary = found == 0 || !text_chars[found - 1].is_alphanumeric();
        if contiguous {
            score += 16;
        } else if boundary {
            score += 10;
        } else {
            score += 2;
        }
        if let Some(prev) = prev_match {
            score -= (found - prev - 1).min(8) as i32;
        }
        indices.push(found);
        prev_match = Some(found);
        cursor = found + 1;
    }
    let first = indices.first().copied().unwrap_or(0);
    score += (16i32 - first.min(16) as i32) / 2;
    let span = indices.last().copied().unwrap_or(0) - first + 1;
    score -= (span.saturating_sub(query_chars.len()) as i32).min(10);
    Some(FuzzyMatch { score, indices })
}

impl PaletteCommand {
    /// 标签、id 与关键词任一模糊命中即保留。
    #[cfg(test)]
    pub(crate) fn matches_query(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty() || self.match_score(&query).is_some()
    }

    /// 综合得分：标签与关键词同权（+100），其次 id（+40）；都没命中返回 `None`。
    fn match_score(&self, query: &str) -> Option<i32> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Some(0);
        }
        let label = fuzzy_match(&query, &self.label).map(|m| m.score + 100);
        let id = fuzzy_match(&query, self.id).map(|m| m.score + 40);
        let keyword = self
            .keywords
            .iter()
            .filter_map(|k| fuzzy_match(&query, k).map(|m| m.score + 100))
            .max();
        [label, id, keyword].into_iter().flatten().max()
    }

    /// 标签中被查询命中的字符下标（空查询或未命中标签时为空）。
    fn label_match_indices(&self, query: &str) -> Vec<usize> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        fuzzy_match(&query, &self.label)
            .map(|m| m.indices)
            .unwrap_or_default()
    }
}

/// 静态命令列表（MVP）。按分组声明，顺序即空查询时的面板顺序。
pub(crate) fn palette_commands() -> Vec<PaletteCommand> {
    let mut commands = terminal_commands();
    commands.extend(workspace_commands());
    commands.extend(tool_commands());
    commands.extend(app_commands());
    commands
}

/// 终端与项目入口。
fn terminal_commands() -> Vec<PaletteCommand> {
    vec![
        PaletteCommand {
            id: "new_terminal",
            label: i18n::text("app_menu.new_terminal"),
            icon: icons::IconName::Terminal,
            kind: PaletteCommandKind::NewTerminal,
            group: PaletteGroup::Terminal,
            shortcut: Some(shortcut_label(app_shortcuts::NEW_TERMINAL)),
            keywords: &[],
        },
        PaletteCommand {
            id: "open_project",
            label: i18n::text("app_menu.open_project"),
            icon: icons::IconName::FolderOpen,
            kind: PaletteCommandKind::OpenProject,
            group: PaletteGroup::Terminal,
            shortcut: Some(shortcut_label(app_shortcuts::OPEN_PROJECT)),
            keywords: &[],
        },
        PaletteCommand {
            id: "close_tab",
            label: i18n::text("app_menu.close_tab"),
            icon: icons::IconName::X,
            kind: PaletteCommandKind::CloseActiveTab,
            group: PaletteGroup::Terminal,
            shortcut: Some(shortcut_label(app_shortcuts::CLOSE_TAB)),
            keywords: &[],
        },
        PaletteCommand {
            id: "close_pane",
            label: i18n::text("palette.close_pane"),
            icon: icons::IconName::X,
            kind: PaletteCommandKind::CloseFocusedPane,
            group: PaletteGroup::Terminal,
            shortcut: Some(shortcut_label(app_shortcuts::CLOSE_PANE)),
            keywords: &["close", "pane"],
        },
    ]
}

/// 视图与窗口开关类命令。
fn workspace_commands() -> Vec<PaletteCommand> {
    vec![
        PaletteCommand {
            id: "toggle_host_sidebar",
            label: i18n::text("app_menu.toggle_host_sidebar"),
            icon: icons::IconName::PanelLeft,
            kind: PaletteCommandKind::ToggleHostSidebar,
            group: PaletteGroup::View,
            shortcut: Some(shortcut_label(app_shortcuts::TOGGLE_SIDEBAR)),
            keywords: &["sidebar"],
        },
        PaletteCommand {
            id: "toggle_scratch_terminal",
            label: i18n::text("tooltip.scratch_terminal"),
            icon: icons::IconName::Terminal,
            kind: PaletteCommandKind::ToggleScratchTerminal,
            group: PaletteGroup::View,
            // 绑定在 main.rs：平台主修饰键 + 反引号（cmd-j/Ctrl+Alt+J 为额外形态，取主形态显示）。
            shortcut: Some(shortcut_label(app_shortcuts::TOGGLE_SCRATCH)),
            keywords: &["scratch"],
        },
        PaletteCommand {
            id: "split_right",
            label: i18n::text("palette.split_right"),
            icon: icons::IconName::Columns2,
            kind: PaletteCommandKind::SplitRight,
            group: PaletteGroup::View,
            shortcut: Some(shortcut_label(app_shortcuts::SPLIT_HORIZONTAL)),
            keywords: &["right"],
        },
        PaletteCommand {
            id: "split_down",
            label: i18n::text("palette.split_down"),
            icon: icons::IconName::Rows2,
            kind: PaletteCommandKind::SplitDown,
            group: PaletteGroup::View,
            shortcut: Some(shortcut_label(app_shortcuts::SPLIT_VERTICAL)),
            keywords: &["down"],
        },
        PaletteCommand {
            id: "zoom_window",
            label: i18n::text("palette.zoom_window"),
            icon: icons::IconName::Square,
            kind: PaletteCommandKind::ZoomWindow,
            group: PaletteGroup::View,
            shortcut: None,
            keywords: &["maximize", "zoom"],
        },
    ]
}

/// 工具与外部程序入口。
fn tool_commands() -> Vec<PaletteCommand> {
    vec![
        PaletteCommand {
            id: "open_in_editor",
            label: i18n::text("palette.open_in_editor"),
            icon: icons::IconName::SquarePen,
            kind: PaletteCommandKind::OpenInEditor,
            group: PaletteGroup::Tools,
            shortcut: None,
            keywords: &["editor"],
        },
        PaletteCommand {
            id: "open_git_viewer",
            label: i18n::text("palette.open_git_viewer"),
            icon: icons::IconName::GitBranch,
            kind: PaletteCommandKind::OpenGitViewer,
            group: PaletteGroup::Tools,
            shortcut: None,
            keywords: &["git", "viewer"],
        },
        PaletteCommand {
            id: "open_notes",
            label: i18n::text("palette.open_notes"),
            icon: icons::IconName::FileText,
            kind: PaletteCommandKind::OpenNotes,
            group: PaletteGroup::Tools,
            shortcut: None,
            keywords: &["note", "notes"],
        },
        PaletteCommand {
            id: "open_settings",
            label: i18n::text("app_menu.settings"),
            icon: icons::IconName::Settings,
            kind: PaletteCommandKind::OpenSettings,
            group: PaletteGroup::Tools,
            shortcut: Some(shortcut_label(app_shortcuts::OPEN_SETTINGS)),
            keywords: &["preferences"],
        },
    ]
}

/// 应用级命令。
fn app_commands() -> Vec<PaletteCommand> {
    vec![PaletteCommand {
        id: "quit_app",
        label: i18n::text("quit.menu"),
        icon: icons::IconName::CircleX,
        kind: PaletteCommandKind::QuitApp,
        group: PaletteGroup::App,
        shortcut: Some(shortcut_label(app_shortcuts::QUIT)),
        keywords: &["exit"],
    }]
}

impl AppShell {
    pub(crate) fn toggle_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.command_palette.is_some() {
            self.close_command_palette(cx);
        } else {
            self.open_command_palette(window, cx);
        }
    }

    pub(crate) fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 与其他浮层互斥：全部走各自的 cancel/hide 路径（编辑器取消而非 take()，
        // 避免静默丢弃已输入的文本），不叠层打开。
        self.close_context_menu(cx);
        if self.scratch_visible {
            self.hide_scratch_terminal(cx);
        }
        if self.link_preview_visible {
            self.hide_link_preview(cx);
        }
        if self.rename_editor.is_some() {
            self.cancel_rename_tab(cx);
        }
        if self.default_command_editor.is_some() {
            self.cancel_default_command(cx);
        }
        let focus = cx.focus_handle();
        let availability = PaletteAvailability::for_slot(
            self.remote_mode,
            self.workspaces.get(self.active_workspace),
        );
        let state = CommandPaletteState::new(focus.clone(), availability);
        self.command_palette = Some(state);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn close_command_palette(&mut self, cx: &mut Context<Self>) {
        if self.command_palette.take().is_some() {
            // 关闭后把焦点还给活动终端，否则 Esc/scrim 关面板后键盘无处可去。
            self.refocus_active_terminal(cx);
            cx.notify();
        }
    }

    pub(crate) fn execute_palette_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(palette) = self.command_palette.as_ref() else {
            return;
        };
        let filtered = palette.filtered();
        let Some(cmd) = filtered.get(palette.selected).cloned() else {
            return;
        };
        let kind = cmd.kind;
        self.close_command_palette(cx);
        self.execute_palette_kind(kind, window, cx);
    }

    fn execute_palette_kind(
        &mut self,
        kind: PaletteCommandKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match kind {
            PaletteCommandKind::NewTerminal => {
                self.handle_new_terminal(&crate::NewTerminal, window, cx);
            }
            PaletteCommandKind::OpenProject => {
                self.choose_project_directory(cx);
            }
            PaletteCommandKind::CloseActiveTab => {
                self.handle_close_active_tab(&crate::CloseActiveTab, window, cx);
            }
            PaletteCommandKind::ToggleHostSidebar => {
                self.toggle_host_sidebar(cx);
            }
            PaletteCommandKind::ToggleScratchTerminal => {
                self.toggle_scratch_terminal(window, cx);
            }
            PaletteCommandKind::OpenSettings => {
                self.toggle_settings(cx);
            }
            PaletteCommandKind::CloseFocusedPane => {
                self.close_focused_pane(window, cx);
            }
            PaletteCommandKind::SplitRight => {
                self.split_terminal_horizontal(window, cx);
            }
            PaletteCommandKind::SplitDown => {
                self.split_terminal_vertical(window, cx);
            }
            PaletteCommandKind::OpenInEditor => {
                self.open_focused_project_in_editor(cx);
            }
            PaletteCommandKind::OpenGitViewer => {
                self.open_focused_project_git_viewer();
            }
            PaletteCommandKind::OpenNotes => {
                if !self.active_slot_supports_note() {
                    return;
                }
                let binding = self.active_slot_binding_name().map(str::to_string);
                let result = match binding.as_deref() {
                    Some(binding) => crossh_core::note_launcher::spawn_note_process_remote(binding),
                    None => crossh_core::note_launcher::spawn_note_process(),
                };
                if let Err(error) = result {
                    log::warn!("spawn note failed: {error}");
                }
            }
            PaletteCommandKind::QuitApp => {
                self.request_app_quit(window, cx);
            }
            PaletteCommandKind::ZoomWindow => {
                window.zoom_window();
            }
        }
    }

    /// 在外部编辑器中打开聚焦 pane 所属的项目；无聚焦 pane 时空操作。
    fn open_focused_project_in_editor(&mut self, cx: &mut Context<Self>) {
        let Some(pane_id) = self.workspace.focused_pane() else {
            return;
        };
        let Some(directory) = crate::features::workspace::projection::project_of_pane(
            &self.workspace.snapshot,
            pane_id,
        )
        .map(|project| project.root.clone()) else {
            return;
        };
        if self.remote_mode {
            return;
        }
        self.open_project_in_editor(&directory, cx);
    }
    /// 在聚焦 pane 的 cwd 打开 Git Viewer；无聚焦 pane 时空操作（复用状态栏 Git 按钮逻辑）。
    fn open_focused_project_git_viewer(&mut self) {
        if !self.active_slot_supports_git() {
            return;
        }
        let Some(pane_id) = self.workspace.focused_pane() else {
            return;
        };
        let Some(cwd) = self.workspace.pane(pane_id).map(|pane| pane.cwd.clone()) else {
            return;
        };
        let binding = self.active_slot_binding_name().map(str::to_string);
        let result = match binding.as_deref() {
            Some(binding) => {
                let path = cwd.to_string_lossy();
                crossh_core::git_launcher::spawn_git_process_remote(binding, &path)
            }
            None => crossh_core::git_launcher::spawn_git_process(&cwd),
        };
        if let Err(error) = result {
            log::error!("failed to start crossh-git for {}: {error}", cwd.display());
        }
    }

    /// 命令面板键盘处理的唯一归属：消费即截断，所有已处理分支在内部
    /// `stop_propagation`，调用点不得重复分发同一事件（曾因此出现 `new` 变
    /// `nneeww` 的双倍插入）。根节点的同名调用仅作失焦兜底。
    pub(crate) fn handle_command_palette_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.command_palette.is_none() {
            return;
        }
        let key = ev.keystroke.key.as_str();
        match key {
            "escape" => {
                // Esc 分级：查询非空先清空，第二次 Esc 才真正关闭面板。
                let cleared = self.command_palette.as_mut().is_some_and(|p| {
                    if p.query.value.is_empty() {
                        false
                    } else {
                        p.query.clear();
                        p.selected = 0;
                        true
                    }
                });
                if cleared {
                    cx.notify();
                } else {
                    self.close_command_palette(cx);
                }
                cx.stop_propagation();
                return;
            }
            "enter" | "return" => {
                // 需先释放可变借用再执行
                let has_selection = {
                    if let Some(p) = self.command_palette.as_ref() {
                        !p.filtered().is_empty()
                    } else {
                        false
                    }
                };
                if has_selection {
                    self.execute_palette_selected(window, cx);
                }
                cx.stop_propagation();
                return;
            }
            "arrowup" | "up" => {
                if let Some(p) = self.command_palette.as_mut() {
                    p.move_selection(-1);
                }
                cx.notify();
                cx.stop_propagation();
                return;
            }
            "arrowdown" | "down" => {
                if let Some(p) = self.command_palette.as_mut() {
                    p.move_selection(1);
                }
                cx.notify();
                cx.stop_propagation();
                return;
            }
            // Tab 与 ↑/↓ 同义移动选择（焦点仍留在输入框，不做焦点环游）。
            "tab" => {
                let delta = if ev.keystroke.modifiers.shift { -1 } else { 1 };
                if let Some(p) = self.command_palette.as_mut() {
                    p.move_selection(delta);
                }
                cx.notify();
                cx.stop_propagation();
                return;
            }
            _ => {}
        }

        self.handle_palette_text_key(ev, cx);
    }

    /// 文本编辑尾段（IME/粘贴）：查询变化时选中重置到首项。
    fn handle_palette_text_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        // 文本编辑（包括 IME）
        let ks = &ev.keystroke;
        let primary = ks.modifiers.control || ks.modifiers.platform;
        let paste_text = if primary && ks.key == "v" {
            cx.read_from_clipboard().and_then(|item| {
                item.into_entries().find_map(|entry| match entry {
                    ClipboardEntry::String(value) => Some(value.text),
                    _ => None,
                })
            })
        } else {
            None
        };
        // 记录编辑前的 query 以检测是否变化后重置选中
        let before = self
            .command_palette
            .as_ref()
            .map(|p| p.query.value.clone())
            .unwrap_or_default();
        if let Some(palette) = self.command_palette.as_mut() {
            let editing_ks = EditingKeystroke {
                key: ks.key.clone(),
                key_char: ks.key_char.clone(),
                control: ks.modifiers.control,
                platform: ks.modifiers.platform,
                shift: ks.modifiers.shift,
            };
            let result =
                handle_text_editing_key(&mut palette.query, &editing_ks, paste_text.as_deref());
            if let Some(text) = result.copy_text {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            if result.handled {
                // 查询变化后重置选中到首项
                if palette.query.value != before {
                    palette.selected = 0;
                }
                palette.clamp_selection();
                cx.notify();
                cx.stop_propagation();
            }
        }
    }
}

/// 搜索输入（焦点归属）：截断由 handle_command_palette_key 内部保证，
/// 此处不再重复 stop；未处理键继续冒泡到 shell 根节点作失焦兜底与屏蔽。
fn render_palette_input(
    focus: FocusHandle,
    scroll: ScrollHandle,
    query_state: &SharedTextState,
    cx: &mut Context<AppShell>,
) -> impl IntoElement + use<> {
    ModalField::new("command-palette-input", focus, query_state)
        .placeholder(i18n::text("palette.placeholder"))
        .prefix_icon(icons::IconName::Search)
        .entity(cx.entity())
        .scrollable(scroll)
        .on_key_down(cx.listener(|this, ev, window, cx| {
            this.handle_command_palette_key(ev, window, cx);
        }))
}

/// 选中行在列表子元素中的下标（计入分组标题）。用于保持选中项滚动可见。
fn palette_selected_child_index(
    filtered: &[PaletteCommand],
    selected: usize,
    show_groups: bool,
) -> Option<usize> {
    let mut child = 0usize;
    let mut last_group: Option<PaletteGroup> = None;
    for (idx, cmd) in filtered.iter().enumerate() {
        if show_groups && last_group != Some(cmd.group) {
            last_group = Some(cmd.group);
            child += 1;
        }
        if idx == selected {
            return Some(child);
        }
        child += 1;
    }
    None
}

/// 键帽样式的小标签：命令快捷键与底部键位提示共用。
fn keycap(label: impl Into<SharedString>) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(theme::RADIUS_XS))
        .border_1()
        .border_color(theme::border())
        .bg(theme::canvas())
        .font_family("Lilex")
        .text_size(px(10.))
        .text_color(theme::faint_text())
        .child(label.into())
}

fn render_palette_group_header(group: PaletteGroup) -> AnyElement {
    div()
        .flex_shrink_0()
        .px_3()
        .pt_2()
        .pb_1()
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::faint_text())
        .child(SharedString::from(i18n::text(group.label_key())))
        .into_any_element()
}

/// 命令标签：命中查询的字符用强调色高亮，其余保持正文色。
fn render_palette_label(label: &str, indices: &[usize]) -> AnyElement {
    if indices.is_empty() {
        return div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_sm()
            .text_color(theme::text())
            .child(SharedString::from(label.to_owned()))
            .into_any_element();
    }
    let mut segments: Vec<(bool, String)> = Vec::new();
    for (char_index, ch) in label.chars().enumerate() {
        let matched = indices.contains(&char_index);
        match segments.last_mut() {
            Some((last_matched, text)) if *last_matched == matched => text.push(ch),
            _ => segments.push((matched, ch.to_string())),
        }
    }
    let mut row = div().flex().items_center();
    for (matched, text) in segments {
        let mut span = div()
            .flex_shrink_0()
            .whitespace_nowrap()
            .text_sm()
            .child(SharedString::from(text));
        span = if matched {
            span.text_color(theme::accent())
        } else {
            span.text_color(theme::text())
        };
        row = row.child(span);
    }
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .child(row)
        .into_any_element()
}

fn render_palette_row(
    idx: usize,
    cmd: &PaletteCommand,
    is_selected: bool,
    query: &str,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let indices = cmd.label_match_indices(query);
    let label = render_palette_label(&cmd.label, &indices);
    let icon = cmd.icon;
    let shortcut = cmd.shortcut.clone();
    let selected_border: gpui::Hsla = theme::accent().into();
    div()
        .id(SharedString::from(format!("palette-row-{idx}")))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_3()
        .px_3()
        .h(px(40.))
        .rounded(px(theme::RADIUS_SM))
        .cursor_pointer()
        .border_1()
        .border_color(if is_selected {
            selected_border
        } else {
            transparent_black()
        })
        .when(is_selected, |el| el.bg(theme::accent_soft()))
        .hover(move |style| {
            style.bg(if is_selected {
                theme::accent_soft()
            } else {
                theme::raised()
            })
        })
        .child(icons::icon(icon, 15.).text_color(if is_selected {
            theme::accent()
        } else {
            theme::muted_text()
        }))
        .child(label)
        .when_some(shortcut, |el, shortcut| {
            el.child(keycap(SharedString::from(shortcut)))
        })
        // hover 同步键盘选中：鼠标行、强调边框与 Enter 目标三者一致。
        .on_mouse_move(cx.listener(move |this, _ev: &MouseMoveEvent, _window, cx| {
            if let Some(palette) = this.command_palette.as_mut()
                && palette.selected != idx
            {
                palette.selected = idx;
                cx.notify();
            }
        }))
        .on_click(cx.listener(move |this, _ev, window, cx| {
            // 点击直接执行该项
            if let Some(palette) = this.command_palette.as_mut() {
                palette.selected = idx;
            }
            this.execute_palette_selected(window, cx);
        }))
        .into_any_element()
}

/// 过滤结果列表：空态提示，或按分组/得分排序的可滚动命令行集合。
fn render_palette_list(
    filtered: &[PaletteCommand],
    selected: usize,
    query: &str,
    scroll: &ScrollHandle,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    if filtered.is_empty() {
        return div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .py_8()
            .child(icons::icon(icons::IconName::Search, 20.).text_color(theme::faint_text()))
            .child(
                div()
                    .text_sm()
                    .text_color(theme::muted_text())
                    .child(SharedString::from(i18n::text("palette.empty"))),
            )
            .into_any_element();
    }

    let show_groups = query.trim().is_empty();
    let mut container = div()
        .id("palette-list")
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .track_scroll(scroll);
    container.style().overflow.y = Some(gpui::Overflow::Scroll);
    let mut last_group: Option<PaletteGroup> = None;
    for (idx, cmd) in filtered.iter().enumerate() {
        if show_groups && last_group != Some(cmd.group) {
            last_group = Some(cmd.group);
            container = container.child(render_palette_group_header(cmd.group));
        }
        container = container.child(render_palette_row(idx, cmd, idx == selected, query, cx));
    }
    container.into_any_element()
}

/// 底部键位提示：↑↓ 选择、↵ 执行、esc 关闭 + 结果计数。
fn render_palette_footer(result_count: usize) -> AnyElement {
    let hint = |keys: &[&'static str], label: &'static str| {
        let mut row = div().flex().items_center().gap_1();
        for key in keys {
            row = row.child(keycap(*key));
        }
        row.child(
            div()
                .text_xs()
                .text_color(theme::faint_text())
                .child(SharedString::from(label)),
        )
    };
    div()
        .flex_shrink_0()
        .px_4()
        .py_2()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap_3()
                .child(hint(&["↑", "↓"], "palette.hint.select"))
                .child(hint(&["↵"], "palette.hint.run"))
                .child(hint(&["esc"], "palette.hint.close")),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(theme::faint_text())
                .child(SharedString::from(
                    rust_i18n::t!("palette.result_count", count = result_count).to_string(),
                )),
        )
        .into_any_element()
}

/// 面板遮罩：点击背景关闭面板，卡片内点击阻止冒泡。
/// 顶部偏移随视口缩放并钳制，最小窗口下卡片不再被顶出可视区。
fn render_palette_scrim(
    card: impl IntoElement,
    viewport: gpui::Size<gpui::Pixels>,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    // 视口高度 15% 作为顶部偏移，上下钳制避免过小贴边或过大溢出。
    let top = (viewport.height.as_f32() * 0.15).clamp(16., 120.);
    div()
        .id("command-palette-scrim")
        .absolute()
        .inset_0()
        .flex()
        .items_start()
        .justify_center()
        .pt(px(top))
        .bg(theme::scrim())
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|this, _ev, _window, cx| {
                this.close_command_palette(cx);
            }),
        )
        .child(
            div()
                .id("command-palette-card")
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|_, _ev, _window, cx| {
                        cx.stop_propagation();
                    }),
                )
                .child(card),
        )
        .into_any_element()
}

/// 弹窗卡片：视口相对尺寸，最小窗口下不溢出。
/// 列表内部保持纵向滚动，卡片自身只做视口钳制。
fn palette_modal_card(
    header: impl IntoElement + 'static,
    list: impl IntoElement + 'static,
    footer: impl IntoElement + 'static,
    viewport: gpui::Size<gpui::Pixels>,
) -> impl IntoElement {
    div()
        .w(px(600.))
        .max_w(px(viewport.width.as_f32() * 0.9))
        .max_h(px(viewport.height.as_f32() * 0.72))
        .flex()
        .flex_col()
        .bg(theme::surface())
        .border_1()
        .border_color(theme::border_strong())
        .rounded(px(theme::RADIUS_LG))
        .shadow(theme::elevation_high())
        .overflow_hidden()
        .child(header)
        .child(div().h(px(1.)).w_full().flex_shrink_0().bg(theme::border()))
        .child(list)
        .child(div().h(px(1.)).w_full().flex_shrink_0().bg(theme::border()))
        .child(footer)
        .with_animation(
            "command-palette-card-enter",
            motion::enter_overlay(),
            |el, t| el.opacity(t).mt(px((1.0 - t) * -8.0)),
        )
}

pub(crate) fn render_command_palette(
    shell: &mut AppShell,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let Some(palette) = shell.command_palette.as_ref() else {
        return div().into_any_element();
    };
    let query = palette.query.value.trim().to_lowercase();
    let filtered = palette.filtered();
    let selected = palette.selected;
    let focus = palette.focus.clone();
    let scroll = palette.scroll.clone();
    let list_scroll = palette.list_scroll.clone();
    let query_state = SharedTextState::new(palette.query.value.clone())
        .with_cursor(palette.query.cursor)
        .with_anchor(palette.query.anchor)
        .with_ime_marked_text(palette.query.ime_marked_text.clone())
        .with_ime_replacement(palette.query.ime_replacement);

    // 键盘移动后把选中行滚进视口：子元素下标含分组标题。
    if let Some(child_index) = palette_selected_child_index(&filtered, selected, query.is_empty()) {
        list_scroll.scroll_to_item(child_index);
    }

    let input = render_palette_input(focus, scroll, &query_state, cx);
    let list = render_palette_list(&filtered, selected, &query, &list_scroll, cx);
    let footer = render_palette_footer(filtered.len());

    let header = div().flex_shrink_0().px_3().pt_3().pb_3().child(input);

    let viewport = window.viewport_size();
    let card = palette_modal_card(header, list, footer, viewport);

    render_palette_scrim(card, viewport, cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_shortcut_matches_platform_modifier() {
        // 标签来自 crossh-shortcuts，命令面板条目与真实绑定共用同一份描述。
        let commands = palette_commands();
        let new_terminal = commands
            .iter()
            .find(|cmd| cmd.kind == PaletteCommandKind::NewTerminal)
            .expect("new terminal command");
        assert_eq!(
            new_terminal.shortcut.as_deref(),
            Some(app_shortcuts::NEW_TERMINAL.label())
        );
        let scratch = commands
            .iter()
            .find(|cmd| cmd.kind == PaletteCommandKind::ToggleScratchTerminal)
            .expect("scratch command");
        assert_eq!(
            scratch.shortcut.as_deref(),
            Some(app_shortcuts::TOGGLE_SCRATCH.label())
        );
    }

    #[test]
    fn palette_availability_uses_real_slot_capabilities() {
        let local = WorkspaceSlot::new(
            super::super::shell::workspaces::WorkspaceKey::Local,
            None,
            true,
        );
        let local_availability = PaletteAvailability::for_slot(false, Some(&local));
        assert!(local_availability.open_in_editor);
        assert!(local_availability.open_git_viewer);
        assert!(local_availability.open_notes);
        assert!(local_availability.toggle_scratch);

        let binding = crossh_session::remote::RemoteBinding {
            name: "mac".to_string(),
            host: "127.0.0.1".to_string(),
            port: 42731,
            fingerprint: "f".repeat(64),
            token: "tok".to_string(),
        };
        let mut remote = WorkspaceSlot::new(
            super::super::shell::workspaces::WorkspaceKey::Remote("mac".to_string()),
            Some(binding),
            true,
        );
        let none = PaletteAvailability::for_slot(true, Some(&remote));
        assert!(!none.open_in_editor);
        assert!(!none.open_git_viewer);
        assert!(!none.open_notes);
        assert!(!none.toggle_scratch);

        remote.apply_capabilities(&[capabilities::GIT_V1.to_string()]);
        let git_only = PaletteAvailability::for_slot(true, Some(&remote));
        assert!(git_only.open_git_viewer);
        assert!(!git_only.open_notes);
        assert!(!git_only.open_in_editor);
        assert!(!git_only.toggle_scratch);

        remote.apply_capabilities(&[capabilities::NOTE_V1.to_string()]);
        let note_only = PaletteAvailability::for_slot(true, Some(&remote));
        assert!(note_only.open_notes);
        assert!(!note_only.open_git_viewer);
        assert!(!note_only.toggle_scratch);

        remote.apply_capabilities(&[capabilities::REMOTE_SCRATCH_V1.to_string()]);
        let scratch_only = PaletteAvailability::for_slot(true, Some(&remote));
        assert!(scratch_only.toggle_scratch);
        assert!(!scratch_only.open_git_viewer);
        assert!(!scratch_only.open_notes);
        assert!(!scratch_only.open_in_editor);
    }

    #[gpui::test]
    fn palette_filters_commands_by_slot_capabilities(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let focus = cx.focus_handle();
            let local = CommandPaletteState::new(
                focus.clone(),
                PaletteAvailability {
                    open_in_editor: true,
                    open_git_viewer: true,
                    open_notes: true,
                    toggle_scratch: true,
                },
            );
            let local_kinds: Vec<PaletteCommandKind> =
                local.filtered().into_iter().map(|cmd| cmd.kind).collect();
            for kind in [
                PaletteCommandKind::OpenInEditor,
                PaletteCommandKind::OpenGitViewer,
                PaletteCommandKind::OpenNotes,
                PaletteCommandKind::ToggleScratchTerminal,
            ] {
                assert!(local_kinds.contains(&kind), "本地槽位应启用 {kind:?}");
            }

            // 远端未协商 git-v1 / note-v1：对应入口隐藏，且本机专用命令不可用。
            let remote_none =
                CommandPaletteState::new(focus.clone(), PaletteAvailability::default());
            let none_kinds: Vec<PaletteCommandKind> = remote_none
                .filtered()
                .into_iter()
                .map(|cmd| cmd.kind)
                .collect();
            for kind in [
                PaletteCommandKind::OpenInEditor,
                PaletteCommandKind::OpenGitViewer,
                PaletteCommandKind::OpenNotes,
                PaletteCommandKind::ToggleScratchTerminal,
            ] {
                assert!(!none_kinds.contains(&kind), "无能力远端不得启用 {kind:?}");
            }
            assert!(none_kinds.contains(&PaletteCommandKind::NewTerminal));

            // 只协商 git-v1：仅 Git 入口可用，笔记仍隐藏。
            let git_only = CommandPaletteState::new(
                focus.clone(),
                PaletteAvailability {
                    open_git_viewer: true,
                    ..Default::default()
                },
            );
            let git_kinds: Vec<PaletteCommandKind> = git_only
                .filtered()
                .into_iter()
                .map(|cmd| cmd.kind)
                .collect();
            assert!(git_kinds.contains(&PaletteCommandKind::OpenGitViewer));
            assert!(!git_kinds.contains(&PaletteCommandKind::OpenNotes));
            assert!(!git_kinds.contains(&PaletteCommandKind::OpenInEditor));

            // 只协商 note-v1：仅笔记入口可用。
            let note_only = CommandPaletteState::new(
                focus.clone(),
                PaletteAvailability {
                    open_notes: true,
                    ..Default::default()
                },
            );
            let note_kinds: Vec<PaletteCommandKind> = note_only
                .filtered()
                .into_iter()
                .map(|cmd| cmd.kind)
                .collect();
            assert!(note_kinds.contains(&PaletteCommandKind::OpenNotes));
            assert!(!note_kinds.contains(&PaletteCommandKind::OpenGitViewer));

            // 只协商 remote-scratch-v1：仅临时终端入口可用。
            let scratch_only = CommandPaletteState::new(
                focus,
                PaletteAvailability {
                    toggle_scratch: true,
                    ..Default::default()
                },
            );
            let scratch_kinds: Vec<PaletteCommandKind> = scratch_only
                .filtered()
                .into_iter()
                .map(|cmd| cmd.kind)
                .collect();
            assert!(scratch_kinds.contains(&PaletteCommandKind::ToggleScratchTerminal));
            assert!(!scratch_kinds.contains(&PaletteCommandKind::OpenGitViewer));
        });
    }

    #[test]
    fn palette_exposes_split_and_editor_commands() {
        let kinds: Vec<PaletteCommandKind> =
            palette_commands().iter().map(|cmd| cmd.kind).collect();
        for kind in [
            PaletteCommandKind::CloseFocusedPane,
            PaletteCommandKind::SplitRight,
            PaletteCommandKind::SplitDown,
            PaletteCommandKind::OpenInEditor,
            PaletteCommandKind::OpenGitViewer,
            PaletteCommandKind::OpenNotes,
            PaletteCommandKind::QuitApp,
            PaletteCommandKind::ZoomWindow,
        ] {
            assert!(kinds.contains(&kind), "missing palette command {kind:?}");
        }
    }

    #[test]
    fn palette_matches_query_covers_zoom_split_git_notes() {
        // 合并 3 个 matches_query 单测为 1 张表：只留关键词检索核心回归。
        let commands = palette_commands();
        let find = |kind| {
            let Some(cmd) = commands.iter().find(|cmd| cmd.kind == kind) else {
                log::error!("palette test: missing command {kind:?}");
                panic!("missing palette command {kind:?}");
            };
            cmd
        };
        // zoom：英文关键词 + 中文标签 + 空串。
        let zoom = find(PaletteCommandKind::ZoomWindow);
        assert_eq!(zoom.keywords, &["maximize", "zoom"]);
        for query in ["max", "MAX", "zoom", "window", ""] {
            assert!(
                zoom.matches_query(query),
                "query {query:?} should match zoom"
            );
        }
        assert!(!zoom.matches_query("退出"));
        let zh = PaletteCommand {
            id: "zoom_window",
            label: "最大化窗口".to_string(),
            icon: icons::IconName::Square,
            kind: PaletteCommandKind::ZoomWindow,
            group: PaletteGroup::View,
            shortcut: None,
            keywords: &["maximize", "zoom"],
        };
        for query in ["最大化", "窗口", "max"] {
            assert!(zh.matches_query(query), "query {query:?} should match zoom");
        }
        // split 方向互斥。
        let right = find(PaletteCommandKind::SplitRight);
        let down = find(PaletteCommandKind::SplitDown);
        for query in ["right", "RIGHT"] {
            assert!(right.matches_query(query));
            assert!(!down.matches_query(query));
        }
        for query in ["down", "DOWN"] {
            assert!(down.matches_query(query));
            assert!(!right.matches_query(query));
        }
        let close_pane = find(PaletteCommandKind::CloseFocusedPane);
        assert!(close_pane.matches_query("pane"));
        assert_eq!(
            close_pane.shortcut.as_deref(),
            Some(app_shortcuts::CLOSE_PANE.label())
        );
        // git / notes 关键词。
        let git = find(PaletteCommandKind::OpenGitViewer);
        assert_eq!(git.keywords, &["git", "viewer"]);
        for query in ["git", "GIT", "viewer"] {
            assert!(git.matches_query(query));
        }
        let notes = find(PaletteCommandKind::OpenNotes);
        assert_eq!(notes.keywords, &["note", "notes"]);
        for query in ["note", "NOTES"] {
            assert!(notes.matches_query(query));
        }
        assert!(!notes.matches_query("git"));
        assert!(!git.matches_query("笔记"));
    }

    #[test]
    fn fuzzy_match_scores_contiguous_and_boundary_hits_higher() {
        // 连续命中 "zoom" 应高于散落命中（z..o..o..m 跨度更大）。
        let contiguous = fuzzy_match("zoom", "zoom window").expect("match");
        assert_eq!(contiguous.indices, vec![0, 1, 2, 3]);
        let scattered = fuzzy_match("zoom", "z-order window mark").expect("match");
        assert!(contiguous.score > scattered.score);
        // 词边界命中（首字母）优于词中命中。
        let boundary = fuzzy_match("win", "Zoom Window").expect("match");
        let middle = fuzzy_match("win", "bawina").expect("match");
        assert!(boundary.score > middle.score);
        // 不匹配返回 None；空查询返回空命中。
        assert!(fuzzy_match("zzz", "zoom").is_none());
        assert_eq!(
            fuzzy_match("", "zoom"),
            Some(FuzzyMatch {
                score: 0,
                indices: Vec::new()
            })
        );
        // CJK 精确命中。
        let cjk = fuzzy_match("最大化", "最大化窗口").expect("match");
        assert_eq!(cjk.indices, vec![0, 1, 2]);
    }

    #[test]
    fn palette_selected_child_index_counts_group_headers() {
        let commands = palette_commands();
        // 空查询展示分组：首项前面有一个 Terminal 标题。
        assert_eq!(palette_selected_child_index(&commands, 0, true), Some(1));
        // 第二组首项：它之前有 2 个标题，child = idx + 2。
        let first_view = commands
            .iter()
            .position(|cmd| cmd.group == PaletteGroup::View)
            .expect("view group");
        assert_eq!(
            palette_selected_child_index(&commands, first_view, true),
            Some(first_view + 2)
        );
        // 查询命中时无标题：下标即行下标。
        assert_eq!(palette_selected_child_index(&commands, 0, false), Some(0));
        assert_eq!(palette_selected_child_index(&[], 0, true), None);
    }

    #[test]
    fn palette_groups_cover_every_command() {
        // 每个命令都有分组，且空查询时同组命令连续出现（分组标题不重复渲染）。
        let commands = palette_commands();
        let mut seen: Vec<PaletteGroup> = Vec::new();
        for cmd in &commands {
            if seen.last() != Some(&cmd.group) {
                assert!(!seen.contains(&cmd.group), "group {:?} split", cmd.group);
                seen.push(cmd.group);
            }
        }
    }
}
