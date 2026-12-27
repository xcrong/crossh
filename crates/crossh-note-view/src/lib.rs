//! Note Viewer UI：由独立的 `crossh-note` 进程承载。

rust_i18n::i18n!("../../locales", fallback = "en");

use crossh_shortcuts::note as shortcuts;
use gpui::{App, KeyBinding, actions};

/// 查找面板自己的 key context。查找框获得焦点后，Enter / Shift+Enter / Escape
/// 都要归查找面板管（翻匹配、关面板），不能冒泡到窗口或编辑器。
pub const FIND_CONTEXT: &str = "NoteFind";

actions!(
    note_window,
    [
        CloseNoteWindow,
        NewNote,
        DeleteNote,
        TogglePreview,
        SaveNote,
        SelectNextNote,
        SelectPrevNote,
        SelectPageNextNote,
        SelectPagePrevNote,
        SelectFirstNote,
        SelectLastNote,
        EscapePreview,
        ToggleFind,
        FindNext,
        FindPrev,
        CloseFind
    ]
);

const NOTE_WINDOW_CONTEXT: &str = "NoteWindow";

pub fn init(cx: &mut App) {
    // 初始化 crossh-editor 的 Input 键位（TextArea/Input 的 undo/移动/选择等）
    crossh_editor::init(cx);
    cx.bind_keys([
        // 关闭走平台主修饰键 + W（与平台惯例一致）。Escape 不再关窗：旧绑定会让
        // 冒泡上来的 Escape 直接 remove_window，绕过窗口的脏保护、丢掉草稿。
        KeyBinding::new(
            shortcuts::CLOSE.chord(),
            CloseNoteWindow,
            Some(NOTE_WINDOW_CONTEXT),
        ),
        KeyBinding::new(
            shortcuts::TOGGLE_PREVIEW.chord(),
            TogglePreview,
            Some(NOTE_WINDOW_CONTEXT),
        ),
        // 列表导航：Up/Down 与 ctrl-p/ctrl-n。
        // 说明：编辑器聚焦时 Input context 更具体（它自带 Up/Down 移动光标），
        // 因此 Up/Down 只在焦点不在编辑器时切列表；ctrl-p/ctrl-n 编辑器未占用，
        // 通过祖先 NoteWindow context 冒泡，编辑时也能用。
        KeyBinding::new("up", SelectPrevNote, Some(NOTE_WINDOW_CONTEXT)),
        KeyBinding::new("down", SelectNextNote, Some(NOTE_WINDOW_CONTEXT)),
        KeyBinding::new("ctrl-p", SelectPrevNote, Some(NOTE_WINDOW_CONTEXT)),
        KeyBinding::new("ctrl-n", SelectNextNote, Some(NOTE_WINDOW_CONTEXT)),
        // PageUp/PageDown/Home/End 与 Up/Down 同理：只绑 NoteWindow context，
        // 编辑器聚焦时由编辑器自己的 Input context 接管光标翻页/行首尾。
        KeyBinding::new("pageup", SelectPagePrevNote, Some(NOTE_WINDOW_CONTEXT)),
        KeyBinding::new("pagedown", SelectPageNextNote, Some(NOTE_WINDOW_CONTEXT)),
        KeyBinding::new("home", SelectFirstNote, Some(NOTE_WINDOW_CONTEXT)),
        KeyBinding::new("end", SelectLastNote, Some(NOTE_WINDOW_CONTEXT)),
        // Escape 只退出预览：预览是只读视图，退回编辑是安全且可逆的。
        // 关窗改用平台主修饰键 + W（见上），由 request_close 的脏检查把关。
        KeyBinding::new("escape", EscapePreview, Some(NOTE_WINDOW_CONTEXT)),
        KeyBinding::new("escape", EscapePreview, Some("Input")),
        // 当 Input/Textarea 聚焦时（context=Input），仍允许窗口级动作冒泡
        KeyBinding::new(shortcuts::CLOSE.chord(), CloseNoteWindow, Some("Input")),
        // Ctrl+N 已被列表导航 SelectNextNote 占用，非 mac 新建走 Ctrl+Shift+N。
        KeyBinding::new(shortcuts::NEW_NOTE.chord(), NewNote, Some("Input")),
        KeyBinding::new(shortcuts::SAVE.chord(), SaveNote, Some("Input")),
        KeyBinding::new(shortcuts::DELETE.chord(), DeleteNote, Some("Input")),
        KeyBinding::new(
            shortcuts::TOGGLE_PREVIEW.chord(),
            TogglePreview,
            Some("Input"),
        ),
        // 笔记内查找：平台主修饰键 + F 开面板，F3 / 平台主修饰键 + G 翻匹配。
        KeyBinding::new(
            shortcuts::FIND.chord(),
            ToggleFind,
            Some(NOTE_WINDOW_CONTEXT),
        ),
        KeyBinding::new(shortcuts::FIND.chord(), ToggleFind, Some("Input")),
        KeyBinding::new("f3", FindNext, Some(NOTE_WINDOW_CONTEXT)),
        KeyBinding::new(
            shortcuts::FIND_NEXT.chord(),
            FindNext,
            Some(NOTE_WINDOW_CONTEXT),
        ),
        KeyBinding::new("f3", FindNext, Some("Input")),
        KeyBinding::new(shortcuts::FIND_NEXT.chord(), FindNext, Some("Input")),
        KeyBinding::new("shift-f3", FindPrev, Some(NOTE_WINDOW_CONTEXT)),
        KeyBinding::new(
            shortcuts::FIND_PREV.chord(),
            FindPrev,
            Some(NOTE_WINDOW_CONTEXT),
        ),
        KeyBinding::new("shift-f3", FindPrev, Some("Input")),
        KeyBinding::new(shortcuts::FIND_PREV.chord(), FindPrev, Some("Input")),
        // 查找框聚焦时：Enter 下一个、Shift+Enter 上一个、Escape 关面板。
        KeyBinding::new("enter", FindNext, Some(FIND_CONTEXT)),
        KeyBinding::new("shift-enter", FindPrev, Some(FIND_CONTEXT)),
        KeyBinding::new("escape", CloseFind, Some(FIND_CONTEXT)),
    ]);
}
mod context_menu;
mod find_panel;
mod format;
mod markdown;
mod nav;
mod window;
pub use window::{open_note_window, open_note_window_with_backend};

/// 远端 Note Viewer 窗口标题：带绑定名，区分本机与不同远端目标窗口。
pub fn remote_window_title(binding: &str) -> String {
    rust_i18n::t!("note.remote.title", binding = binding).to_string()
}

/// 测试用的期望文案。
///
/// 不走这一步就是假绿：`t!` 查不到键时**原样回吐键名**，而期望值若也调同一个
/// `t!(key)`，两边同时变成键名，断言就成了自我满足——生产里把键名显示给用户，
/// 测试却全绿。所以先取值、再断言键确实在 `locales/*.yml` 里，最后才返回。
#[cfg(test)]
pub(crate) mod test_support {
    /// 与生产代码同形：不显式传 locale（测试里没人改全局 `set_locale`，默认 en），
    /// 断言因此不绑定某一种语言的原文。
    pub(crate) fn expected(key: &str) -> String {
        let value = rust_i18n::t!(key).to_string();
        assert_ne!(value, key, "locales/ 缺少键：{key}");
        value
    }
}
