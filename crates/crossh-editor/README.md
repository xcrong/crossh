# crossh-editor

Self-maintained input engine for `crossh-note`.

## Origin

- Forked from `longbridge/gpui-component` `crates/base` (Apache-2.0) at
  `b2b7e41d5624114f7a5d0ba89ede2cc952aff315` (2026-02-05 main).
- License: Apache-2.0 Copyright 2024-2026 Longbridge (see `LICENSE-APACHE` in this crate and `THIRD_PARTY_NOTICES.md`).
- 不再跟上游对齐：只按 `crossh-note` 的需要演进，不保留上游可比性。

## What it provides

- `src/input/base/*` — `InputBaseState`, `RopeExt`, `Selection`, `UndoManager`, `DisplayMap`, `Movement`, `TextElement`
- `src/input/textarea` / `src/input/input` / `src/input/editor/display_map` — `TextareaState` / `InputState`
- Supporting modules (`dock`, `motion`, `theme`, etc.) required by the crate's `lib.rs`.

`crossh-note` only uses:

```rust
use crossh_editor::input::{TextareaState, Textarea};
use crossh_editor::input::InputEvent;
```

Input is `Rope`+`UndoManager`+`DisplayMap`, giving `soft_wrap`, `history`, `IME/UTF16`, grapheme-correct movement.

## Why fork vs depend

Direct `gpui-component` would force `gpui` rev alignment. Forking lets
`crossh-editor` build against our pinned `gpui` rev and evolve the theme
together with the rest of the workspace.

## Maintenance

- 自维护：按需删减未用代码，不留仅为对齐上游的兼容层。
- The size whitelist in `scripts/check-architecture.sh` covers only the large
  files in this crate.
