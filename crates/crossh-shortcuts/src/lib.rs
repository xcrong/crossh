//! Shortcut catalog: the single source of truth for key chords and UI labels.
//!
//! Feature crates still own when and where a shortcut is active (they pass
//! [`Shortcut::chord`] to GPUI `KeyBinding::new` inside their own context), but
//! both the GPUI chord and the user-facing label come from the same descriptor.
//! That keeps macOS `cmd-*` / Windows-Linux `ctrl-*` pairing from drifting and
//! prevents menus/tooltips from advertising a key that is not actually bound.
//!
//! GPUI 0.3's static `KeyBinding::new` cannot parse `secondary-*` (see
//! `docs/engineering-notes/gpui-keystroke-parse-static.md`), so [`Shortcut`]
//! resolves the platform-specific chord at the call site instead.

/// One shortcut in two platform forms: GPUI chord plus display label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    mac_chord: &'static str,
    other_chord: &'static str,
    mac_label: &'static str,
    other_label: &'static str,
}

impl Shortcut {
    /// Explicit platform forms, used when the non-mac key is not a literal
    /// `cmd-*` → `ctrl-*` substitution (terminal conflicts, F11, …).
    pub const fn new(
        mac_chord: &'static str,
        other_chord: &'static str,
        mac_label: &'static str,
        other_label: &'static str,
    ) -> Self {
        Self {
            mac_chord,
            other_chord,
            mac_label,
            other_label,
        }
    }

    /// GPUI key chord for the platform currently being compiled.
    pub const fn chord(self) -> &'static str {
        if cfg!(target_os = "macos") {
            self.mac_chord
        } else {
            self.other_chord
        }
    }

    /// User-facing key label for the platform currently being compiled.
    pub const fn label(self) -> &'static str {
        if cfg!(target_os = "macos") {
            self.mac_label
        } else {
            self.other_label
        }
    }

    /// macOS chord, exposed for cross-platform syntax tests.
    pub const fn mac_chord(self) -> &'static str {
        self.mac_chord
    }

    /// Windows/Linux chord, exposed for cross-platform syntax tests.
    pub const fn other_chord(self) -> &'static str {
        self.other_chord
    }
}

/// Primary-modifier shortcut: `cmd-<key>` on macOS, `ctrl-<key>` elsewhere.
#[macro_export]
macro_rules! primary_shortcut {
    ($key:literal, $label:literal) => {
        $crate::Shortcut::new(
            concat!("cmd-", $key),
            concat!("ctrl-", $key),
            concat!("⌘", $label),
            concat!("Ctrl+", $label),
        )
    };
}

/// Declare a module's shortcuts together with an `ALL` slice for invariant tests.
macro_rules! declare_shortcuts {
    ($( $name:ident = $value:expr ),* $(,)?) => {
        $(
            pub const $name: $crate::Shortcut = $value;
        )*
        pub const ALL: &[$crate::Shortcut] = &[$($name),*];
    };
}

/// Application, menu, workspace shell, and tab shortcuts.
pub mod global {
    use super::Shortcut;

    declare_shortcuts! {
        OPEN_SETTINGS = crate::primary_shortcut!(",", ","),
        QUIT = crate::primary_shortcut!("q", "Q"),
        CLOSE_WINDOW = Shortcut::new("shift-cmd-w", "ctrl-shift-w", "⇧⌘W", "Ctrl+Shift+W"),
        // Ctrl+M/Ctrl+J 在终端里等价回车/LF，故走无终端冲突的 Ctrl+Alt 形态。
        MINIMIZE_WINDOW = Shortcut::new("cmd-m", "ctrl-alt-m", "⌘M", "Ctrl+Alt+M"),
        // Ctrl+Cmd+F 是 macOS 全屏惯例；Win/Linux 用标准 F11。
        TOGGLE_FULL_SCREEN = Shortcut::new("ctrl-cmd-f", "f11", "⌃⌘F", "F11"),
        OPEN_PROJECT = crate::primary_shortcut!("o", "O"),
        NEW_TERMINAL = crate::primary_shortcut!("t", "T"),
        CLOSE_TAB = crate::primary_shortcut!("w", "W"),
        COMMAND_PALETTE = crate::primary_shortcut!("k", "K"),
        TOGGLE_SIDEBAR = crate::primary_shortcut!("b", "B"),
        TOGGLE_SCRATCH = crate::primary_shortcut!("`", "`"),
        // Cmd+J 仅 mac 额外形态；非 mac 补 Ctrl+Alt+J，避免与终端 Ctrl+J(LF) 冲突。
        TOGGLE_SCRATCH_ALT = Shortcut::new("cmd-j", "ctrl-alt-j", "⌘J", "Ctrl+Alt+J"),
        // Ctrl+D 是终端 EOF，非 mac 的左右分屏改用 Ctrl+Alt+D。
        SPLIT_HORIZONTAL = Shortcut::new("cmd-d", "ctrl-alt-d", "⌘D", "Ctrl+Alt+D"),
        SPLIT_VERTICAL = Shortcut::new("cmd-shift-d", "ctrl-shift-d", "⇧⌘D", "Ctrl+Shift+D"),
        CLOSE_PANE = Shortcut::new("cmd-alt-w", "ctrl-alt-w", "⌥⌘W", "Ctrl+Alt+W"),
        FOCUS_SPLIT_LEFT = Shortcut::new("cmd-alt-left", "ctrl-alt-left", "⌥⌘←", "Ctrl+Alt+Left"),
        FOCUS_SPLIT_RIGHT =
            Shortcut::new("cmd-alt-right", "ctrl-alt-right", "⌥⌘→", "Ctrl+Alt+Right"),
        FOCUS_SPLIT_UP = Shortcut::new("cmd-alt-up", "ctrl-alt-up", "⌥⌘↑", "Ctrl+Alt+Up"),
        FOCUS_SPLIT_DOWN =
            Shortcut::new("cmd-alt-down", "ctrl-alt-down", "⌥⌘↓", "Ctrl+Alt+Down"),
        RESIZE_SPLIT_LEFT = Shortcut::new(
            "cmd-alt-shift-left",
            "ctrl-alt-shift-left",
            "⌥⇧⌘←",
            "Ctrl+Alt+Shift+Left",
        ),
        RESIZE_SPLIT_RIGHT = Shortcut::new(
            "cmd-alt-shift-right",
            "ctrl-alt-shift-right",
            "⌥⇧⌘→",
            "Ctrl+Alt+Shift+Right",
        ),
        RESIZE_SPLIT_UP = Shortcut::new(
            "cmd-alt-shift-up",
            "ctrl-alt-shift-up",
            "⌥⇧⌘↑",
            "Ctrl+Alt+Shift+Up",
        ),
        RESIZE_SPLIT_DOWN = Shortcut::new(
            "cmd-alt-shift-down",
            "ctrl-alt-shift-down",
            "⌥⇧⌘↓",
            "Ctrl+Alt+Shift+Down",
        ),
        CYCLE_NEXT_TAB = crate::primary_shortcut!("tab", "Tab"),
        CYCLE_PREV_TAB = Shortcut::new("cmd-shift-tab", "ctrl-shift-tab", "⇧⌘Tab", "Ctrl+Shift+Tab"),
        SWITCH_TAB_1 = crate::primary_shortcut!("1", "1"),
        SWITCH_TAB_2 = crate::primary_shortcut!("2", "2"),
        SWITCH_TAB_3 = crate::primary_shortcut!("3", "3"),
        SWITCH_TAB_4 = crate::primary_shortcut!("4", "4"),
        SWITCH_TAB_5 = crate::primary_shortcut!("5", "5"),
        SWITCH_TAB_6 = crate::primary_shortcut!("6", "6"),
        SWITCH_TAB_7 = crate::primary_shortcut!("7", "7"),
        SWITCH_TAB_8 = crate::primary_shortcut!("8", "8"),
        SWITCH_TAB_9 = crate::primary_shortcut!("9", "9"),
    }
}

/// Text editing shortcuts shared by editor inputs and note context menus.
pub mod editor {
    use super::Shortcut;

    declare_shortcuts! {
        SELECT_ALL = crate::primary_shortcut!("a", "A"),
        COPY = crate::primary_shortcut!("c", "C"),
        CUT = crate::primary_shortcut!("x", "X"),
        PASTE = crate::primary_shortcut!("v", "V"),
        UNDO = crate::primary_shortcut!("z", "Z"),
        REDO = Shortcut::new("cmd-shift-z", "ctrl-shift-z", "⇧⌘Z", "Ctrl+Shift+Z"),
        SUBMIT = Shortcut::new("cmd-enter", "ctrl-enter", "⌘↩", "Ctrl+Enter"),
        DELETE_TO_LINE_START = Shortcut::new(
            "cmd-backspace",
            "ctrl-shift-backspace",
            "⌘⌫",
            "Ctrl+Shift+Backspace",
        ),
        DELETE_TO_LINE_END =
            Shortcut::new("cmd-delete", "ctrl-shift-delete", "⌘⌦", "Ctrl+Shift+Delete"),
        MOVE_DOC_START = Shortcut::new("cmd-up", "ctrl-home", "⌘↑", "Ctrl+Home"),
        MOVE_DOC_END = Shortcut::new("cmd-down", "ctrl-end", "⌘↓", "Ctrl+End"),
        SELECT_DOC_START =
            Shortcut::new("cmd-shift-up", "ctrl-shift-home", "⇧⌘↑", "Ctrl+Shift+Home"),
        SELECT_DOC_END =
            Shortcut::new("cmd-shift-down", "ctrl-shift-end", "⇧⌘↓", "Ctrl+Shift+End"),
    }
}

/// Note viewer shortcuts.
pub mod note {
    use super::Shortcut;

    declare_shortcuts! {
        CLOSE = crate::global::CLOSE_TAB,
        TOGGLE_PREVIEW = Shortcut::new("cmd-shift-p", "ctrl-shift-p", "⇧⌘P", "Ctrl+Shift+P"),
        // Ctrl+N 已用于列表下一条，非 mac 新建走 Ctrl+Shift+N。
        NEW_NOTE = Shortcut::new("cmd-n", "ctrl-shift-n", "⌘N", "Ctrl+Shift+N"),
        SAVE = crate::primary_shortcut!("s", "S"),
        DELETE = crate::primary_shortcut!("d", "D"),
        FIND = crate::primary_shortcut!("f", "F"),
        FIND_NEXT = crate::primary_shortcut!("g", "G"),
        FIND_PREV = Shortcut::new("shift-cmd-g", "shift-ctrl-g", "⇧⌘G", "Ctrl+Shift+G"),
    }
}

/// Git viewer shortcuts.
pub mod git {
    declare_shortcuts! {
        COMMIT = crate::editor::SUBMIT,
        REFRESH = crate::primary_shortcut!("r", "R"),
        SELECT_ALL = crate::editor::SELECT_ALL,
        SHOW_CHANGES = crate::primary_shortcut!("1", "1"),
        SHOW_HISTORY = crate::primary_shortcut!("2", "2"),
        SHOW_BRANCHES = crate::primary_shortcut!("3", "3"),
        SHOW_STASHES = crate::primary_shortcut!("4", "4"),
        SHOW_REMOTES = crate::primary_shortcut!("5", "5"),
        SHOW_WORKTREES = crate::primary_shortcut!("6", "6"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_shortcuts() -> impl Iterator<Item = Shortcut> {
        [global::ALL, editor::ALL, note::ALL, git::ALL]
            .into_iter()
            .flatten()
            .copied()
    }

    #[test]
    fn primary_shortcut_uses_platform_chord_and_label() {
        let shortcut = crate::primary_shortcut!("t", "T");
        if cfg!(target_os = "macos") {
            assert_eq!(shortcut.chord(), "cmd-t");
            assert_eq!(shortcut.label(), "⌘T");
        } else {
            assert_eq!(shortcut.chord(), "ctrl-t");
            assert_eq!(shortcut.label(), "Ctrl+T");
        }
    }

    #[test]
    fn catalog_entries_keep_chords_and_labels_consistent() {
        let mut count = 0;
        for shortcut in all_shortcuts() {
            count += 1;
            assert!(!shortcut.mac_chord.is_empty());
            assert!(!shortcut.other_chord.is_empty());
            assert!(!shortcut.mac_label.is_empty());
            assert!(!shortcut.other_label.is_empty());
            assert!(!shortcut.other_label.contains("Win"));
            assert!(!shortcut.other_label.contains('⌘'));
            assert_eq!(
                shortcut.chord(),
                if cfg!(target_os = "macos") {
                    shortcut.mac_chord
                } else {
                    shortcut.other_chord
                }
            );
            assert_eq!(
                shortcut.label(),
                if cfg!(target_os = "macos") {
                    shortcut.mac_label
                } else {
                    shortcut.other_label
                }
            );

            let other_has_ctrl = shortcut.other_chord.split('-').any(|part| part == "ctrl");
            assert_eq!(
                other_has_ctrl,
                shortcut.other_label.starts_with("Ctrl+"),
                "non-mac label must match chord: {} -> {}",
                shortcut.other_chord,
                shortcut.other_label
            );
            if shortcut.mac_chord.split('-').any(|part| part == "cmd") {
                assert!(
                    shortcut.mac_label.contains('⌘'),
                    "mac label must show ⌘: {} -> {}",
                    shortcut.mac_chord,
                    shortcut.mac_label
                );
            }
            if shortcut.mac_chord.split('-').any(|part| part == "ctrl") {
                assert!(
                    shortcut.mac_label.contains('⌃'),
                    "mac label must show ⌃: {} -> {}",
                    shortcut.mac_chord,
                    shortcut.mac_label
                );
            }
        }
        assert!(count > 0);
    }
}
