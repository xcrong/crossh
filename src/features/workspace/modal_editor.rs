//! 模态文本编辑器（tab 重命名弹窗 + 默认命令编辑器）的行为：
//! 打开/提交/取消与统一键盘处理。渲染位于 `view.rs`（两者互斥，
//! 键盘入口合并为一个 handler，避免重复的编辑键分支）。

use gpui::{ClipboardEntry, ClipboardItem, Context, FocusHandle, KeyDownEvent, Window};

use crossh_core::text_editing::{EditingKeystroke, TextEditingState, handle_text_editing_key};
use crossh_session::workspace::TabId;

use super::*;

pub(crate) struct TabEditor {
    pub(crate) tab_id: TabId,
    pub(crate) state: TextEditingState,
    /// 输入框焦点。
    pub(crate) focus: FocusHandle,
    /// Save/Cancel 按钮焦点：模态 Tab 环（输入 → Save → Cancel）与文案渲染共用。
    pub(crate) save_focus: FocusHandle,
    pub(crate) cancel_focus: FocusHandle,
}

impl TabEditor {
    pub(crate) fn new(tab_id: TabId, current: String, cx: &mut Context<AppShell>) -> Self {
        Self {
            tab_id,
            state: TextEditingState::new(current),
            focus: cx.focus_handle(),
            save_focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
        }
    }
}

/// 模态 Tab 环的下一步下标（环长 3：输入 → Save → Cancel → 输入）。
fn modal_tab_next(current: usize, backward: bool) -> usize {
    if backward {
        (current + 2) % 3
    } else {
        (current + 1) % 3
    }
}

pub(crate) type RenameEditor = TabEditor;
pub(crate) type DefaultCommandEditor = TabEditor;

impl AppShell {
    /// 模态文本编辑器的统一键盘处理：tab 重命名与默认命令编辑器共用（两者互斥，最多只有一个打开）。
    /// 唯一归属：`render_single_line_modal` 的输入框与按钮容器各注册一份
    ///（两者是兄弟节点、同一事件只沿一条冒泡路径，不会双触发），
    /// shell 根节点直接吞掉保证一次按键只走一次编辑（见命令面板 `nneeww` 教训）。
    pub(crate) fn handle_modal_editor_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (input_focus, save_focus, cancel_focus) =
            match (&self.default_command_editor, &self.rename_editor) {
                (Some(editor), _) => (
                    editor.focus.clone(),
                    editor.save_focus.clone(),
                    editor.cancel_focus.clone(),
                ),
                (None, Some(editor)) => (
                    editor.focus.clone(),
                    editor.save_focus.clone(),
                    editor.cancel_focus.clone(),
                ),
                (None, None) => return,
            };
        let ks = &ev.keystroke;
        // enter/escape 为模态提交/取消语义，优先于通用编辑分发。
        match ks.key.as_str() {
            // 焦点环：输入 → Save → Cancel → 输入（Shift 反向），不逃出模态。
            "tab" => {
                let ring = [input_focus, save_focus.clone(), cancel_focus.clone()];
                let current = ring.iter().position(|h| h.is_focused(window)).unwrap_or(0);
                let next = modal_tab_next(current, ks.modifiers.shift);
                window.focus(&ring[next], cx);
                cx.stop_propagation();
                return;
            }
            "enter" | "return" => {
                // Cancel 聚焦时 Enter 是取消；其余（输入/Save）是提交。按钮自身
                // 的键盘合成 click 随后到达时编辑器已被 take，重复提交为空操作。
                if cancel_focus.is_focused(window) {
                    if self.default_command_editor.is_some() {
                        self.cancel_default_command(cx);
                    } else {
                        self.cancel_rename_tab(cx);
                    }
                } else if self.default_command_editor.is_some() {
                    self.submit_default_command(cx);
                } else if self.rename_editor.is_some() {
                    self.submit_rename_tab(cx);
                }
                cx.stop_propagation();
                return;
            }
            "escape" => {
                if self.default_command_editor.is_some() {
                    self.cancel_default_command(cx);
                } else if self.rename_editor.is_some() {
                    self.cancel_rename_tab(cx);
                }
                cx.stop_propagation();
                return;
            }
            _ => {}
        }
        // 焦点在按钮上时其余按键不进文本编辑，留给按钮自身的 Enter/Space 合成。
        if save_focus.is_focused(window) || cancel_focus.is_focused(window) {
            cx.stop_propagation();
            return;
        }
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
        if let Some(editor) = self.active_editor_state() {
            let editing_ks = EditingKeystroke {
                key: ks.key.clone(),
                key_char: ks.key_char.clone(),
                control: ks.modifiers.control,
                platform: ks.modifiers.platform,
                shift: ks.modifiers.shift,
            };
            let result = handle_text_editing_key(editor, &editing_ks, paste_text.as_deref());
            if let Some(text) = result.copy_text {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            if result.handled {
                cx.notify();
            }
        }
    }

    /// 当前打开的模态编辑器的文本状态（默认命令 > 重命名；两者互斥）。
    fn active_editor_state(&mut self) -> Option<&mut TextEditingState> {
        if self.default_command_editor.is_some() {
            self.default_command_editor
                .as_mut()
                .map(|editor| &mut editor.state)
        } else {
            self.rename_editor.as_mut().map(|editor| &mut editor.state)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::modal_tab_next;

    #[test]
    fn modal_tab_ring_cycles_input_save_cancel() {
        assert_eq!(modal_tab_next(0, false), 1);
        assert_eq!(modal_tab_next(1, false), 2);
        assert_eq!(modal_tab_next(2, false), 0);
        assert_eq!(modal_tab_next(0, true), 2);
        assert_eq!(modal_tab_next(2, true), 1);
        assert_eq!(modal_tab_next(1, true), 0);
    }
}
