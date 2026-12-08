//! 文本编辑状态机与 UTF-8 字符边界工具（纯逻辑，零 UI 依赖）。
//!
//! 本模块是应用程序"文本编辑"的共享纯逻辑层，遵循架构红线：
//! **逻辑不依赖 UI**——除标准库文本处理外，这里不允许出现任何 UI 框架
//! 依赖（`scripts/check-architecture.sh` 亦会拦截）。焦点、滚动、重绘
//! （`cx.notify()`）等 UI 职责由各 feature 的视图层（`RenameEditor`、
//! `CommitEditor`、设置输入框）自行承担，本模块只负责状态与编辑运算。
//!
//! `TextEditingState` 统一了各编辑器共享的字段集合（value/cursor/anchor/IME
//! 标记），配合本模块的四个字符边界函数，消除各 feature 之间重复的边界实现。

use std::ops::Range;

/// Count UTF-16 code units, which is the indexing scheme used by AppKit IME APIs.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Convert a UTF-16 offset to the nearest valid UTF-8 byte boundary.
pub fn byte_index_for_utf16(text: &str, offset: usize) -> usize {
    if offset == 0 {
        return 0;
    }
    let mut utf16_offset = 0;
    for (byte_index, ch) in text.char_indices() {
        if utf16_offset >= offset {
            return byte_index;
        }
        utf16_offset += ch.len_utf16();
        if utf16_offset >= offset {
            return byte_index + ch.len_utf8();
        }
    }
    text.len()
}

pub fn utf16_offset_for_byte(text: &str, byte_index: usize) -> usize {
    text[..clip_offset_left(text, byte_index)]
        .encode_utf16()
        .count()
}

pub fn utf16_slice(text: &str, range: Range<usize>) -> String {
    let start = byte_index_for_utf16(text, range.start.min(range.end));
    let end = byte_index_for_utf16(text, range.end.max(range.start));
    text[start..end].to_string()
}

/// 跨二进制共享：`crossh-git` 的 IME 回调在用；主二进制当前无直接调用方，保留以避免分叉。
#[allow(dead_code)]
pub fn replace_utf16_range(text: &mut String, range: Range<usize>, replacement: &str) -> usize {
    let start = byte_index_for_utf16(text, range.start.min(range.end));
    let end = byte_index_for_utf16(text, range.end.max(range.start));
    text.replace_range(start..end, replacement);
    start + replacement.len()
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEditingKeyResult {
    pub handled: bool,
    pub copy_text: Option<String>,
}

impl TextEditingKeyResult {
    /// 已处理的按键，无复制内容。
    fn handled() -> Self {
        Self {
            handled: true,
            copy_text: None,
        }
    }

    /// 未匹配的按键。
    fn unhandled() -> Self {
        Self {
            handled: false,
            copy_text: None,
        }
    }

    /// 已处理的复制/剪切按键，带待写入剪贴板的文本。
    fn copied(text: String) -> Self {
        Self {
            handled: true,
            copy_text: Some(text),
        }
    }
}

/// 与编辑分发相关的按键快照；由视图层从 GPUI 的 `Keystroke` 转换而来。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditingKeystroke {
    pub key: String,
    pub key_char: Option<String>,
    pub control: bool,
    pub platform: bool,
    pub shift: bool,
}

/// 将 `TextEditingState` 的通用编辑键（`backspace/delete/left/right/up/down/home/end`、
/// `ctrl/cmd+a/c/x/v` 与可打印字符）收敛到单一分发器。
///
/// 调用方负责剪贴板 I/O：`clipboard_text` 传入粘贴内容（`ctrl/cmd+v` 时从 `cx` 读取），
/// 返回的 `copy_text` 若为 `Some` 则由调用方写入剪贴板。
/// 所有会改变文本/光标的分支内部已调用 `clear_composition()`，调用方无需重复。
/// 未匹配的按键返回 `handled: false`。
pub fn handle_text_editing_key(
    state: &mut TextEditingState,
    ks: &EditingKeystroke,
    clipboard_text: Option<&str>,
) -> TextEditingKeyResult {
    let primary = ks.control || ks.platform;
    let extend = ks.shift;
    // 统一小写，兼容 GPUI 可能的 "ArrowUp"/"Up" 与选择组件的 lowercasing 处理
    let key_lower = ks.key.to_lowercase();
    let key = key_lower.as_str();
    if primary && let Some(result) = handle_primary_shortcut(state, key, clipboard_text) {
        return result;
    }
    if let Some(result) = handle_editing_navigation_key(state, key, extend) {
        return result;
    }
    if let Some(ch) = printable_key_char(ks) {
        state.clear_composition();
        state.replace_selection(&ch.to_string());
        return TextEditingKeyResult::handled();
    }
    TextEditingKeyResult::unhandled()
}

/// 主修饰键（ctrl/cmd）分支：`a` 全选、`c/x` 复制/剪切、`v` 粘贴。
/// 返回 `None` 表示不是主修饰键快捷键，交由后续分支处理。
fn handle_primary_shortcut(
    state: &mut TextEditingState,
    key: &str,
    clipboard_text: Option<&str>,
) -> Option<TextEditingKeyResult> {
    match key {
        "a" => {
            state.clear_composition();
            state.select_all();
            Some(TextEditingKeyResult::handled())
        }
        "c" | "x" => {
            let copy = state.selected_text();
            if copy.is_some() && key == "x" {
                state.clear_composition();
                state.replace_selection("");
            }
            Some(match copy {
                Some(text) => TextEditingKeyResult::copied(text),
                None => TextEditingKeyResult::handled(),
            })
        }
        "v" => {
            if let Some(pasted) = clipboard_text {
                state.clear_composition();
                state.replace_selection(pasted);
            }
            Some(TextEditingKeyResult::handled())
        }
        _ => None,
    }
}

/// 导航/编辑键分支：`backspace/delete/left/right/up/down/home/end`。
/// 返回 `None` 表示不是这些键，交由可打印字符分支处理。
fn handle_editing_navigation_key(
    state: &mut TextEditingState,
    key: &str,
    extend: bool,
) -> Option<TextEditingKeyResult> {
    match key {
        "backspace" => {
            state.clear_composition();
            state.backspace();
        }
        "delete" => {
            state.clear_composition();
            state.delete();
        }
        "left" | "arrowleft" => {
            state.clear_composition();
            state.move_horizontal(-1, extend);
        }
        "right" | "arrowright" => {
            state.clear_composition();
            state.move_horizontal(1, extend);
        }
        "up" | "arrowup" => {
            state.clear_composition();
            state.move_vertical(-1, extend);
        }
        "down" | "arrowdown" => {
            state.clear_composition();
            state.move_vertical(1, extend);
        }
        "home" => {
            state.clear_composition();
            state.move_to_boundary(false, extend);
        }
        "end" => {
            state.clear_composition();
            state.move_to_boundary(true, extend);
        }
        _ => return None,
    }
    Some(TextEditingKeyResult::handled())
}

/// 键盘事件的可打印字符；带控制/平台修饰键时返回 None。
fn printable_key_char(ks: &EditingKeystroke) -> Option<char> {
    if ks.control || ks.platform {
        return None;
    }
    ks.key_char.as_ref().and_then(|s| s.chars().next())
}

/// 文本编辑的纯状态：文本内容、光标、选区锚点与 IME 组合状态。
///
/// `value` 为 UTF-8 文本，`cursor`/`anchor`/`ime_replacement` 均为字节索引，
/// 编辑方法保证光标始终落在合法字符边界上。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEditingState {
    pub value: String,
    pub cursor: usize,
    pub anchor: Option<usize>,
    pub ime_marked_text: String,
    pub ime_replacement: Option<(usize, usize)>,
    /// 指针按住拖拽中：由 `pointer_down` 打开、`pointer_up` 关闭，
    /// `pointer_drag` 只在此态下响应。
    pub selecting: bool,
}

impl TextEditingState {
    /// 以完整文本（光标位于末尾）创建新状态。
    pub fn new(value: impl Into<String>) -> Self {
        let value = value.into();
        let cursor = value.len();
        Self {
            value,
            cursor,
            anchor: None,
            ime_marked_text: String::new(),
            ime_replacement: None,
            selecting: false,
        }
    }

    /// 清空文本与全部编辑状态（含 IME 组合），光标回到 0。
    ///
    /// 供 CommitEditor / 设置输入框作为“提交后重置”入口。
    pub fn clear(&mut self) {
        self.value.clear();
        self.cursor = 0;
        self.anchor = None;
        self.ime_marked_text.clear();
        self.ime_replacement = None;
        self.selecting = false;
    }

    /// 清除 IME 组合状态（标记文本与替换区间），保留文本与光标。
    pub fn clear_composition(&mut self) {
        self.ime_marked_text.clear();
        self.ime_replacement = None;
    }

    /// 当前有效选区；无选区或锚点与光标重合时返回 `None`。
    pub fn selection(&self) -> Option<(usize, usize)> {
        selection_bounds(self.anchor, self.cursor)
    }

    /// 用 `text` 替换当前选区（无选区则插入到光标处），光标移到插入文本末尾；
    /// 返回文本是否实际发生变化（选区非空或 `text` 非空）。
    pub fn replace_selection(&mut self, text: &str) -> bool {
        debug_assert!(self.value.is_char_boundary(self.cursor));
        let (start, end) = self.selection().unwrap_or((self.cursor, self.cursor));
        self.value.replace_range(start..end, text);
        self.cursor = start + text.len();
        self.anchor = None;
        !text.is_empty() || start != end
    }

    /// 退格：有选区则删除选区；否则删除光标前一字符。实际删除后清除锚点，
    /// 避免光标与锚点重合时的陈旧锚点演变成幽灵选区。返回是否实际发生了删除。
    pub fn backspace(&mut self) -> bool {
        debug_assert!(self.value.is_char_boundary(self.cursor));
        if let Some((start, end)) = self.selection() {
            self.value.replace_range(start..end, "");
            self.cursor = start;
            self.anchor = None;
            return true;
        }
        let start = previous_char_boundary(&self.value, self.cursor);
        if start != self.cursor {
            self.value.replace_range(start..self.cursor, "");
            self.cursor = start;
            self.anchor = None;
            true
        } else {
            false
        }
    }

    /// 删除：有选区则删除选区；否则删除光标处字符。实际删除后同样清除锚点。
    /// 返回是否实际发生了删除。
    pub fn delete(&mut self) -> bool {
        debug_assert!(self.value.is_char_boundary(self.cursor));
        if let Some((start, end)) = self.selection() {
            self.value.replace_range(start..end, "");
            self.cursor = start;
            self.anchor = None;
            return true;
        }
        let end = next_char_boundary(&self.value, self.cursor);
        if end != self.cursor {
            self.value.replace_range(self.cursor..end, "");
            self.anchor = None;
            true
        } else {
            false
        }
    }

    /// 左右移动光标；`extend` 时扩展选区，否则从选区两端跳出并清除选区。
    /// 返回光标是否实际移动（选区端跳跃无条件返回 `true`）。
    pub fn move_horizontal(&mut self, direction: i8, extend: bool) -> bool {
        debug_assert!(self.value.is_char_boundary(self.cursor));
        if !extend && let Some((start, end)) = self.selection() {
            self.cursor = if direction < 0 { start } else { end };
            self.anchor = None;
            return true;
        }

        if extend && self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        let next = if direction < 0 {
            previous_char_boundary(&self.value, self.cursor)
        } else {
            next_char_boundary(&self.value, self.cursor)
        };
        if next == self.cursor {
            return false;
        }
        self.cursor = next;
        if !extend {
            self.anchor = None;
        }
        true
    }

    /// 跳到文本首（`end = false`）或文本尾（`end = true`）；`extend` 时保留锚点。
    pub fn move_to_boundary(&mut self, end: bool, extend: bool) {
        if extend && self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        self.cursor = if end { self.value.len() } else { 0 };
        if !extend {
            self.anchor = None;
        }
    }

    /// 上下移动光标（按列对齐）；`extend` 时扩展选区，否则清除选区。
    /// 到达首行/末行时不移动，目标行更短时收缩到行尾。返回是否实际移动（选区坍缩视为已移动）。
    /// 有选区时先坍缩到选区起点（up）或终点（down），再尝试垂直移动；坍缩本身视为已处理。
    pub fn move_vertical(&mut self, direction: i8, extend: bool) -> bool {
        debug_assert!(self.value.is_char_boundary(self.cursor));
        let had_selection = !extend && self.selection().is_some();
        if !extend && let Some((start, end)) = self.selection() {
            self.cursor = if direction < 0 { start } else { end };
            self.anchor = None;
        }
        if extend && self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        if let Some(new_cursor) = vertical_target(&self.value, self.cursor, direction)
            && new_cursor != self.cursor
        {
            self.cursor = new_cursor;
            if !extend {
                self.anchor = None;
            }
            return true;
        }
        // 垂直未移动，但若刚刚坍缩过选区则视为已处理（与 move_horizontal 一致）
        had_selection
    }

    /// 全选。
    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.cursor = self.value.len();
    }

    /// 当前选区文本。
    pub fn selected_text(&self) -> Option<String> {
        self.selection()
            .map(|(start, end)| self.value[start..end].to_string())
    }

    /// 鼠标按下：清 IME 组合、进入拖拽选中态，再按点击次数与 Shift 语义落点。
    ///
    /// `click_count >= 3` 全选；`== 2` 选中落点所在词（点在文本末尾时取最后一个字符
    /// 所在的词，无词可落 caret）；`extend`（Shift）保留原锚点只移光标，
    /// 否则光标与锚点一起落到 `offset`，保证后续拖拽有起点。
    /// 返回渲染是否需要刷新（光标/选区或 IME 标记变化）。
    pub fn pointer_down(&mut self, offset: usize, extend: bool, click_count: usize) -> bool {
        let had_composition = !self.ime_marked_text.is_empty() || self.ime_replacement.is_some();
        let before = (self.anchor, self.cursor);
        self.clear_composition();
        self.selecting = true;
        let offset = self.clamp_offset(offset);
        if click_count >= 3 {
            self.select_all();
        } else if click_count == 2 {
            // 文本末尾没有字符可选：双击尾部时回退到最后一个字符，选中末尾整词。
            let target = if offset >= self.value.len() && !self.value.is_empty() {
                previous_char_boundary(&self.value, self.value.len())
            } else {
                offset
            };
            match word_range_at(&self.value, target) {
                Some(range) => {
                    self.anchor = Some(range.start);
                    self.cursor = range.end;
                }
                None => self.place_caret(offset),
            }
        } else if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
            self.cursor = offset;
        } else {
            self.place_caret(offset);
        }
        had_composition || before != (self.anchor, self.cursor)
    }

    /// 指针拖拽：仅在 `selecting` 为真时生效；锚点缺失时以拖拽前的光标为锚点。
    /// 返回光标是否实际移动。
    pub fn pointer_drag(&mut self, offset: usize) -> bool {
        if !self.selecting {
            return false;
        }
        let offset = self.clamp_offset(offset);
        if self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        if self.cursor == offset {
            return false;
        }
        self.cursor = offset;
        true
    }

    /// 指针松开：结束选中态，锚点与光标重合时清掉锚点避免留下幽灵选区。
    /// 返回是否真的结束了一次拖拽选中（未处于选中态时为 `false`）。
    pub fn pointer_up(&mut self) -> bool {
        if !self.selecting {
            return false;
        }
        self.selecting = false;
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
        true
    }

    /// 落 caret：光标与锚点同处 `offset`，拖拽从该点展开。
    fn place_caret(&mut self, offset: usize) {
        self.cursor = offset;
        self.anchor = Some(offset);
    }

    /// 把字节索引钳到 `value` 内的字符边界上（越界收到末尾，字符内部左移）。
    fn clamp_offset(&self, offset: usize) -> usize {
        clip_offset_left(&self.value, offset)
    }
}

/// 字符类别：词字符 / 空白 / 换行 / 其它符号。
#[derive(Clone, Copy)]
enum CharacterKind {
    Word,
    Whitespace,
    Newline,
    Other,
}

impl From<char> for CharacterKind {
    fn from(character: char) -> Self {
        if character == '_'
            || character.is_ascii_alphanumeric()
            || matches!(
                character,
                '\u{00C0}'..='\u{024F}'
                    | '\u{0400}'..='\u{04FF}'
                    | '\u{1E00}'..='\u{1EFF}'
                    | '\u{0300}'..='\u{036F}'
            )
        {
            Self::Word
        } else if matches!(character, '\n' | '\r') {
            Self::Newline
        } else if character.is_whitespace() {
            Self::Whitespace
        } else {
            Self::Other
        }
    }
}

/// `offset` 所在词的字节区间；相邻的同类词字符 / 空白互相连接，长度不设上限
/// （双击长 URL / token 时整段选中）。`offset` 落在文本末尾或空串时返回 `None`。
///
/// 单行真相：`String` 文本的词边界唯一实现见本函数；`crossh-editor` 的
/// `Rope` 侧（`TextSelector::word_range`）与 `TextView` 选区经
/// `text_boundary::word_range_from_chars` 薄适配，不另起口径、不合并引擎。
pub fn word_range_at(text: &str, offset: usize) -> Option<Range<usize>> {
    let offset = clip_offset_left(text, offset);
    let character = text[offset..].chars().next()?;
    let end = offset + character.len_utf8();
    let kind = CharacterKind::from(character);
    let connects = |next: char| {
        matches!(
            (kind, CharacterKind::from(next)),
            (CharacterKind::Word, CharacterKind::Word)
                | (CharacterKind::Whitespace, CharacterKind::Whitespace)
        )
    };
    let start = text[..offset]
        .chars()
        .rev()
        .take_while(|character| connects(*character))
        .fold(offset, |offset, character| offset - character.len_utf8());
    let end = text[end..]
        .chars()
        .take_while(|character| connects(*character))
        .fold(end, |offset, character| offset + character.len_utf8());
    Some(start..end)
}

/// 把字节索引钳到 `text` 内的字符边界上：越界收到末尾，字符内部左移。
fn clip_offset_left(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// `cursor` 前一个 UTF-8 字符边界的字节索引；光标已在开头则返回 0。
pub fn previous_char_boundary(text: &str, cursor: usize) -> usize {
    let cursor = clip_offset_left(text, cursor);
    text[..cursor]
        .char_indices()
        .next_back()
        .map(|(index, _)| index)
        .unwrap_or(0)
}

/// `cursor` 处字符的下一个 UTF-8 字符边界的字节索引；光标已在结尾则返回钳位后的 `cursor`。
pub fn next_char_boundary(text: &str, cursor: usize) -> usize {
    let cursor = clip_offset_left(text, cursor);
    text[cursor..]
        .chars()
        .next()
        .map(|character| cursor + character.len_utf8())
        .unwrap_or(cursor)
}

/// 由锚点与光标计算选区边界（左闭右开）；锚点为空或与光标重合时返回 `None`。
pub fn selection_bounds(anchor: Option<usize>, cursor: usize) -> Option<(usize, usize)> {
    let anchor = anchor?;
    (anchor != cursor).then_some(if anchor < cursor {
        (anchor, cursor)
    } else {
        (cursor, anchor)
    })
}

/// 当前光标所在行的字节边界 `[start, end)`（不含换行符）。
///
/// 行真相与词真相同源：单行 `String` 侧唯一实现见本函数；`Rope` 侧行选区
/// 走 `RopeExt::line_start/end_offset` 薄适配，不合并引擎。
pub fn line_bounds(text: &str, cursor: usize) -> (usize, usize) {
    let cursor = clip_offset_left(text, cursor);
    let start = text[..cursor].rfind('\n').map(|idx| idx + 1).unwrap_or(0);
    let end = text[cursor..]
        .find('\n')
        .map(|idx| cursor + idx)
        .unwrap_or(text.len());
    (start, end)
}

/// 计算垂直移动的目标光标；到达首/末行或列相同则返回 `None`，供 `State` 与自由函数复用。
fn vertical_target(text: &str, cursor: usize, direction: i8) -> Option<usize> {
    let cursor = clip_offset_left(text, cursor);
    let (line_start, line_end) = line_bounds(text, cursor);
    let column = text[line_start..cursor].chars().count();
    let target_start = if direction < 0 {
        if line_start == 0 {
            return None;
        }
        text[..line_start - 1]
            .rfind('\n')
            .map(|idx| idx + 1)
            .unwrap_or(0)
    } else {
        if line_end == text.len() {
            return None;
        }
        line_end + 1
    };
    let target_end = text[target_start..]
        .find('\n')
        .map(|idx| target_start + idx)
        .unwrap_or(text.len());
    let new_cursor = text[target_start..target_end]
        .char_indices()
        .nth(column)
        .map(|(idx, _)| target_start + idx)
        .unwrap_or(target_end);
    if new_cursor == cursor {
        return None;
    }
    Some(new_cursor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_edits_always_leave_cursor_on_a_character_boundary() {
        let mut editor = TextEditingState::new("a中😀b");
        for expected in ["a中😀", "a中", "a", ""] {
            editor.backspace();
            assert_eq!(editor.value, expected);
            assert!(editor.value.is_char_boundary(editor.cursor));
        }

        editor.replace_selection("中😀");
        editor.move_to_boundary(false, false);
        editor.delete();
        assert_eq!(editor.value, "😀");
        assert!(editor.value.is_char_boundary(editor.cursor));
    }

    #[test]
    fn select_all_replace_composition_and_clear_round_trip() {
        let mut editor = TextEditingState::new("你好");
        editor.select_all();
        assert_eq!(editor.selection(), Some((0, "你好".len())));
        editor.replace_selection("x");
        assert_eq!(editor.value, "x");
        assert_eq!(editor.cursor, 1);
        assert_eq!(editor.anchor, None);

        editor.ime_replacement = Some((1, 1));
        editor.ime_marked_text.push('中');
        editor.clear_composition();
        assert!(editor.ime_marked_text.is_empty());
        assert_eq!(editor.ime_replacement, None);

        editor.clear();
        assert_eq!(editor.value, "");
        assert_eq!(editor.cursor, 0);
        assert_eq!(editor.anchor, None);
        assert_eq!(editor.selection(), None);
    }

    fn keystroke(
        key: &str,
        control: bool,
        platform: bool,
        shift: bool,
        key_char: Option<&str>,
    ) -> EditingKeystroke {
        EditingKeystroke {
            key: key.to_string(),
            key_char: key_char.map(|s| s.to_string()),
            control,
            platform,
            shift,
        }
    }

    #[test]
    fn handle_text_editing_key_covers_select_all_copy_cut_paste_and_navigation() {
        let mut state = TextEditingState::new("hello");
        state.cursor = 2;
        let result =
            handle_text_editing_key(&mut state, &keystroke("a", true, false, false, None), None);
        assert!(result.handled);
        assert_eq!(state.selection(), Some((0, 5)));
        assert_eq!(result.copy_text, None);

        let result =
            handle_text_editing_key(&mut state, &keystroke("c", true, false, false, None), None);
        assert!(result.handled);
        assert_eq!(result.copy_text.as_deref(), Some("hello"));
        assert_eq!(state.value, "hello");

        let result =
            handle_text_editing_key(&mut state, &keystroke("x", true, false, false, None), None);
        assert!(result.handled);
        assert_eq!(result.copy_text.as_deref(), Some("hello"));
        assert_eq!(state.value, "");
        assert_eq!(state.cursor, 0);

        state.value = "abc".to_string();
        state.cursor = 3;
        let result = handle_text_editing_key(
            &mut state,
            &keystroke("v", true, false, false, None),
            Some("XYZ"),
        );
        assert!(result.handled);
        assert_eq!(state.value, "abcXYZ");

        state.cursor = state.value.len();
        let result = handle_text_editing_key(
            &mut state,
            &keystroke("backspace", false, false, false, None),
            None,
        );
        assert!(result.handled);
        assert_eq!(state.value, "abcXY");

        let result = handle_text_editing_key(
            &mut state,
            &keystroke("left", false, false, false, None),
            None,
        );
        assert!(result.handled);
        assert_eq!(state.cursor, "abcX".len());

        let result = handle_text_editing_key(
            &mut state,
            &keystroke("home", false, false, false, None),
            None,
        );
        assert!(result.handled);
        assert_eq!(state.cursor, 0);

        let result = handle_text_editing_key(
            &mut state,
            &keystroke("a", false, false, false, Some("a")),
            None,
        );
        assert!(result.handled);
        assert_eq!(state.value, "aabcXY");
        assert_eq!(state.cursor, 1);

        state.ime_marked_text = "__".to_string();
        state.ime_replacement = Some((0, 1));
        let result = handle_text_editing_key(
            &mut state,
            &keystroke("end", false, false, false, None),
            None,
        );
        assert!(result.handled);
        assert!(state.ime_marked_text.is_empty());
        assert_eq!(state.ime_replacement, None);
        assert_eq!(state.cursor, state.value.len());
    }

    #[test]
    fn vertical_movement_via_state_aligns_column_and_shrinks() {
        let mut editor = TextEditingState::new("abc\nde");
        editor.cursor = editor.value.len();
        assert!(editor.move_vertical(-1, false));
        assert_eq!(editor.cursor, 2);
        assert!(!editor.move_vertical(-1, false));
        assert_eq!(editor.cursor, 2);
        let mut editor2 = TextEditingState::new("abc\nd");
        editor2.cursor = 2;
        assert!(editor2.move_vertical(1, false));
        assert_eq!(editor2.cursor, 5);
    }

    #[test]
    fn handle_text_editing_key_handles_arrow_variants_case_insensitive() {
        let mut state = TextEditingState::new("a\nb\nc");
        state.cursor = 2;
        let result = handle_text_editing_key(
            &mut state,
            &keystroke("ArrowUp", false, false, false, None),
            None,
        );
        assert!(result.handled);
        assert_eq!(state.cursor, 0);
        let result = handle_text_editing_key(
            &mut state,
            &keystroke("arrowdown", false, false, false, None),
            None,
        );
        assert!(result.handled);
        assert_eq!(state.cursor, 2);
        let mut single = TextEditingState::new("hi");
        single.cursor = 1;
        let result = handle_text_editing_key(
            &mut single,
            &keystroke("Up", false, false, false, None),
            None,
        );
        assert!(result.handled);
        assert_eq!(single.cursor, 1);
    }

    #[test]
    fn utf16_helpers_handle_cjk_and_surrogate_pairs() {
        let text = "a中😀b";
        assert_eq!(utf16_len(text), 5);
        assert_eq!(byte_index_for_utf16(text, 0), 0);
        assert_eq!(byte_index_for_utf16(text, 1), 1);
        assert_eq!(byte_index_for_utf16(text, 2), 4);
        assert_eq!(byte_index_for_utf16(text, 3), 8);
        assert_eq!(byte_index_for_utf16(text, 4), 8);
        assert_eq!(byte_index_for_utf16(text, 5), 9);
        assert_eq!(utf16_slice(text, 1..3), "中😀");
        let mut replaced = text.to_string();
        replace_utf16_range(&mut replaced, 1..3, "中文");
        assert_eq!(replaced, "a中文b");
    }

    #[test]
    fn pointer_down_places_caret_and_pointer_up_drops_empty_anchor() {
        let mut state = TextEditingState::new("hello");
        assert!(state.pointer_down(2, false, 1));
        assert_eq!(state.cursor, 2);
        assert!(state.selecting);
        assert_eq!(state.selection(), None);

        assert!(state.pointer_up());
        assert!(!state.selecting);
        assert_eq!(state.anchor, None);
        assert_eq!(state.cursor, 2);
        // 未按下的松开事件不触发重绘，也不会误清锚点。
        assert!(!state.pointer_up());
    }

    #[test]
    fn pointer_drag_orders_selection_in_both_directions() {
        let mut state = TextEditingState::new("abcdef");
        state.pointer_down(1, false, 1);
        assert!(state.pointer_drag(4));
        assert_eq!(state.selection(), Some((1, 4)));

        state.pointer_down(4, false, 1);
        assert!(state.pointer_drag(1));
        assert_eq!(state.selection(), Some((1, 4)));
        assert_eq!(state.selected_text().as_deref(), Some("bcd"));
        // 松开时锚点与光标分离，选区保留。
        assert!(state.pointer_up());
        assert_eq!(state.selection(), Some((1, 4)));

        // 拖回起点：锚点与光标重合，松开后不留选区。
        let mut collapsed = TextEditingState::new("abcdef");
        collapsed.pointer_down(2, false, 1);
        assert!(!collapsed.pointer_drag(2));
        collapsed.pointer_up();
        assert_eq!(collapsed.selection(), None);
        assert_eq!(collapsed.anchor, None);
    }

    #[test]
    fn pointer_drag_ignored_when_not_selecting() {
        let mut state = TextEditingState::new("abcdef");
        state.cursor = 2;
        assert!(!state.pointer_drag(5));
        assert_eq!(state.cursor, 2);
        assert_eq!(state.anchor, None);
    }

    #[test]
    fn double_click_selects_word_and_triple_click_selects_all() {
        let mut state = TextEditingState::new("foo bar_baz 中文");
        state.pointer_down("foo ".len() + 2, false, 2);
        assert_eq!(state.selected_text().as_deref(), Some("bar_baz"));
        state.pointer_up();

        state.pointer_down(0, false, 2);
        assert_eq!(state.selected_text().as_deref(), Some("foo"));
        state.pointer_up();

        state.pointer_down(3, false, 3);
        assert_eq!(state.selection(), Some((0, state.value.len())));
        state.pointer_up();
    }

    #[test]
    fn double_click_on_empty_places_caret_and_on_tail_selects_last_word() {
        let mut state = TextEditingState::new("");
        state.pointer_down(0, false, 2);
        assert_eq!((state.cursor, state.anchor), (0, Some(0)));
        assert_eq!(state.selection(), None);
        state.pointer_up();

        // 点在文本末尾：回退到最后一个字符，选中末尾整词而不是什么都不选。
        let mut tail = TextEditingState::new("abc");
        tail.pointer_down(3, false, 2);
        assert_eq!(tail.selected_text().as_deref(), Some("abc"));
        assert_eq!(tail.selection(), Some((0, 3)));
        tail.pointer_up();

        let mut sentence = TextEditingState::new("foo bar");
        sentence.pointer_down(7, false, 2);
        assert_eq!(sentence.selected_text().as_deref(), Some("bar"));
        assert_eq!(sentence.selection(), Some((4, 7)));
    }

    #[test]
    fn shift_click_extends_from_existing_anchor() {
        let mut state = TextEditingState::new("abcdef");
        state.pointer_down(1, false, 1);
        state.pointer_up();
        assert!(state.pointer_down(4, true, 1));
        assert_eq!(state.selection(), Some((1, 4)));

        // 无锚点时 Shift+点击以按下前的光标为锚点。
        let mut fresh = TextEditingState::new("abcdef");
        fresh.cursor = 5;
        fresh.pointer_down(2, true, 1);
        assert_eq!(fresh.selection(), Some((2, 5)));
    }

    #[test]
    fn pointer_offsets_snap_to_multibyte_boundaries() {
        let mut state = TextEditingState::new("a中😀b");
        // 中 占 1..4，😀 占 4..8：落在字符内部的偏移左移到字符起点。
        assert!(state.pointer_down(2, false, 1));
        assert_eq!(state.cursor, 1);
        assert!(state.pointer_drag(6));
        assert_eq!(state.cursor, 4);
        assert!(state.value.is_char_boundary(state.cursor));
        // 越界偏移收到末尾。
        assert!(state.pointer_drag(99));
        assert_eq!(state.cursor, state.value.len());
    }

    #[test]
    fn pointer_down_clears_ime_composition() {
        let mut state = TextEditingState::new("abc");
        state.ime_marked_text = "中".to_string();
        state.ime_replacement = Some((0, 0));
        assert!(state.pointer_down(3, false, 1));
        assert!(state.ime_marked_text.is_empty());
        assert_eq!(state.ime_replacement, None);
    }

    #[test]
    fn word_range_at_covers_words_whitespace_and_edges() {
        let text = "foo bar_baz 中文";
        assert_eq!(word_range_at(text, 0), Some(0..3));
        assert_eq!(word_range_at(text, 3), Some(3..4));
        assert_eq!(word_range_at(text, 6), Some(4..11));
        // CJK 归入 Other，双击只选中单个汉字；落在字符内部先左移到字符起点。
        assert_eq!(word_range_at(text, 13), Some(12..15));
        assert_eq!(word_range_at("", 0), None);
        assert_eq!(word_range_at("abc", 3), None);
        // 长 token 不截断：双击整段选中。
        let long = "a".repeat(300);
        assert_eq!(word_range_at(&long, 150), Some(0..300));
    }

    #[test]
    fn keyboard_editing_is_unchanged_by_pointer_support() {
        let mut state = TextEditingState::new("hello");
        assert!(!state.selecting);
        let result = handle_text_editing_key(
            &mut state,
            &keystroke("left", false, false, true, None),
            None,
        );
        assert!(result.handled);
        assert_eq!(state.selection(), Some((4, 5)));
        assert!(!state.selecting);
    }
}
