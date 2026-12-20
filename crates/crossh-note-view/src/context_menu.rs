//! 编辑器右键菜单：条目定义、快捷键提示与动作分发。
//!
//! 从 `window.rs` 拆出——菜单内容只依赖编辑器的 context-menu 能力探测结果，
//! 与窗口的列表/脏保护状态无关，单独成文件后 `window.rs` 仍保持在
//! `scripts/check-architecture.sh` 的 2000 行上限内。

use crossh_core::i18n::text;
use crossh_shortcuts::editor as shortcuts;
use crossh_ui_component::context_menu::{ContextMenuState, MenuEntry, MenuItem};
use gpui::{Context, Pixels, Point, Window};

use super::window::NoteWindow;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum NoteMenuAction {
    Copy,
    Cut,
    Paste,
    SelectAll,
    Undo,
    Redo,
}

impl NoteWindow {
    pub(super) fn open_context_menu(
        &mut self,
        position: Point<Pixels>,
        cap: crossh_editor::input::InputContextMenuCapabilities,
        cx: &mut Context<Self>,
    ) {
        let has_selection = cap.has_selection();
        let editable = cap.is_editable();
        let item = |id: &'static str,
                    label: String,
                    shortcut_hint: String,
                    disabled: bool,
                    action: NoteMenuAction| {
            MenuEntry::Item(MenuItem {
                id: id.to_string(),
                label,
                shortcut_hint: Some(shortcut_hint),
                disabled,
                danger: false,
                action,
            })
        };
        let entries = vec![
            item(
                "copy",
                text("note.menu.copy"),
                shortcuts::COPY.label().to_string(),
                !has_selection,
                NoteMenuAction::Copy,
            ),
            item(
                "cut",
                text("note.menu.cut"),
                shortcuts::CUT.label().to_string(),
                !has_selection || !editable,
                NoteMenuAction::Cut,
            ),
            item(
                "paste",
                text("note.menu.paste"),
                shortcuts::PASTE.label().to_string(),
                !editable,
                NoteMenuAction::Paste,
            ),
            MenuEntry::Separator,
            item(
                "select-all",
                text("note.menu.select_all"),
                shortcuts::SELECT_ALL.label().to_string(),
                false,
                NoteMenuAction::SelectAll,
            ),
            MenuEntry::Separator,
            item(
                "undo",
                text("note.menu.undo"),
                shortcuts::UNDO.label().to_string(),
                !editable,
                NoteMenuAction::Undo,
            ),
            item(
                "redo",
                text("note.menu.redo"),
                shortcuts::REDO.label().to_string(),
                !editable,
                NoteMenuAction::Redo,
            ),
        ];
        self.context_menu = Some(ContextMenuState { position, entries });
        cx.notify();
    }

    pub(super) fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    /// 菜单项动作转成编辑器动作：菜单本身不实现编辑语义，
    /// 全部下发给 `crossh-editor`（与快捷键走同一条路径，行为一致）。
    pub(super) fn handle_context_menu_action(
        &mut self,
        action: NoteMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_context_menu(cx);
        match action {
            NoteMenuAction::Copy => {
                window.dispatch_action(Box::new(crossh_editor::input::Copy), cx)
            }
            NoteMenuAction::Cut => window.dispatch_action(Box::new(crossh_editor::input::Cut), cx),
            NoteMenuAction::Paste => {
                window.dispatch_action(Box::new(crossh_editor::input::Paste), cx)
            }
            NoteMenuAction::SelectAll => {
                window.dispatch_action(Box::new(crossh_editor::input::SelectAll), cx)
            }
            NoteMenuAction::Undo => {
                window.dispatch_action(Box::new(crossh_editor::input::Undo), cx)
            }
            NoteMenuAction::Redo => {
                window.dispatch_action(Box::new(crossh_editor::input::Redo), cx)
            }
        }
    }
}
