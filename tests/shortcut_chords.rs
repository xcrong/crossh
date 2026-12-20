use crossh_shortcuts::{Shortcut, editor, git, global, note};
use gpui::{Keystroke, OperatingSystem};

fn all_shortcuts() -> impl Iterator<Item = Shortcut> {
    [global::ALL, editor::ALL, note::ALL, git::ALL]
        .into_iter()
        .flatten()
        .copied()
}

#[test]
fn catalog_chords_parse_for_every_supported_platform() {
    for shortcut in all_shortcuts() {
        for (label, chord, os) in [
            ("macOS", shortcut.mac_chord(), OperatingSystem::Mac),
            ("Linux", shortcut.other_chord(), OperatingSystem::Linux),
            ("Windows", shortcut.other_chord(), OperatingSystem::Windows),
        ] {
            Keystroke::parse_with_os(chord, os).unwrap_or_else(|error| {
                panic!("catalog {label} chord {chord:?} failed to parse: {error:?}")
            });
        }
    }
}
