# Proposal

## Why

crossh 的 `gpui` / `gpui_platform` / `gpui_macros` 钉在 Zed 整仓 git rev 上：构建要拉整仓、升级靠人工、供应链不透明。官方已于 2026-12-09 在 crates.io 发布独立版本 `gpui 0.3.0`（`gpui_platform 0.3.0`、`gpui-macros 0.3.0` 同日发布，源码仓 `zed-industries/gpui` tag `v0.3.0`），占位期门禁日 2026-12-15 也已到，切换条件已满足。

## What Changes

- 工作区 9 个 `Cargo.toml` 的 23 条 Zed git 依赖改成 crates.io `0.3.0`：`gpui`、`gpui_platform`，以及 `crossh-editor` 的 `gpui_macros`（crates.io 包名 `gpui-macros`）。
- 根 `Cargo.toml` 的 `[patch.crates-io]`：删掉 `async-process`、`async-task` 两条 Zed 专用 fork；按 gpui 0.3.0 README 为 Linux 目标加 `calloop`、`khronos-egl` 两条上游推荐补丁。
- 若遇 0.3.0 API 漂移，按新版源码修复到编译与测试通过，不改变用户可见行为。
- 更新 `AGENTS.md` 与 `THIRD_PARTY_NOTICES.md` 里的依赖来源说明。

## Capabilities

### New Capabilities

无。

### Modified Capabilities

无。纯依赖源迁移，不改变用户可观测行为；已在 `.openspec.yaml` 设置 `skip_specs: true`。

## Impact

- 依赖清单：根 `Cargo.toml` 与 8 个子 crate 的 `Cargo.toml`；`Cargo.lock`。
- 代码：仅当 0.3.0 有 API 漂移时触及 `gpui::*` 使用者与 `src/main.rs`、`src/bin/crossh-note.rs`、`src/bin/crossh-git.rs`。
- 文档：`AGENTS.md`、`THIRD_PARTY_NOTICES.md`。
- 不改：`terminal` 与 `crossh-terminal-view` 的 Zed 源码血缘说明；`alacritty_terminal` 的 git 依赖保留。
