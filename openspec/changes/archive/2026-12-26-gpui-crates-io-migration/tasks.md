# Tasks

## 1. 依赖源切换

- [x] 1.1 把 9 个 `Cargo.toml` 的 23 条 Zed git 依赖换成 crates.io `0.3.0`（`gpui`、`gpui_platform`、`crossh-editor` 的 `gpui-macros`）。验证：`rg -n "zed-industries/zed" -g Cargo.toml` 无输出，且 `cargo metadata --format-version 1 --no-deps >/dev/null` 成功。
- [x] 1.2 改根 `Cargo.toml` 的 `[patch.crates-io]`：删 `async-process` / `async-task`，加 `khronos-egl`（gpui 0.3.0 README 推荐 rev；`calloop` 因 fork 停在 0.14.3、落后 registry 0.14.5 而未加，见 design D4）。验证：`rg -n -A10 "patch.crates-io" Cargo.toml` 只剩 khronos-egl 一条并带中文理由注释；`cargo check` 不再出现 `patch.unused` 告警。
- [x] 1.3 刷新 `Cargo.lock`。验证：`rg -c "git\+https://github.com/zed-industries/zed" Cargo.lock` 无输出；`rg -n -A3 'name = "gpui' Cargo.lock` 显示 `registry+https://github.com/rust-lang/crates.io-index` 的 0.3.0；`cargo tree -i async-task` 无 git source。

## 2. 编译与 API 漂移修复

- [x] 2.1 修复 `cargo check --no-default-features --features wayland,x11`（dev loop 命令，`.cargo/config.toml` 的 `check-dev`）报出的全部错误，含 `src/main.rs` 与两个 bin 的启动路径。验证：该命令通过。
- [x] 2.2 修复全部目标（测试 / 示例 / bench）的编译漂移。验证：`cargo check --workspace --all-targets` 通过；把实际遇到的漂移点回写 design.md 的风险节。

## 3. 文档与第三方声明

- [x] 3.1 更新 `AGENTS.md` 的「Zed / GPUI Dependency Source」与「GPUI Skill」两处：依赖源改为 crates.io `0.3.0`，源码位置改为 `~/.cargo/registry/src/index.crates.io-*/gpui-<version>/`（`gpui_platform-<version>/` 同理），并说明 `[patch.crates-io]` 的用途。验证：`rg -n "cargo/git|zed checkout|rev key" AGENTS.md` 无残留旧说法。
- [x] 3.2 更新 `THIRD_PARTY_NOTICES.md` 的 `gpui / gpui_platform` 条目：来源改 crates.io `0.3.0`（源码仓 `zed-industries/gpui`，Apache-2.0）；`terminal` 与 `terminal_view` 的 Zed rev 血缘说明保持不变。验证：`rg -n -A4 "gpui / gpui_platform" THIRD_PARTY_NOTICES.md`。
- [x] 3.3 排查其它把 gpui 说成 git/rev 依赖的表述：`rg -n "pinned revision|2664a0aa|direct git" -g '!Cargo.lock' -g '!target'`，只改失实处；历史工程笔记（`docs/engineering-notes/packaging-script-cargo-toml-coupling.md` 等）保留。验证：命令输出逐条核对过。

## 4. 验证

- [x] 4.1 `cargo fmt --all -- --check` 通过。
- [x] 4.2 `scripts/check-architecture.sh` 通过。
- [x] 4.3 对全部 gpui 使用方跑 CI 同款 clippy：`cargo clippy -p crossh -p crossh-ui -p crossh-ui-base -p crossh-ui-component -p crossh-editor -p crossh-git-view -p crossh-note-view -p crossh-terminal-view -p terminal --all-targets -- -D warnings --force-warn clippy::too_many_lines`。
- [x] 4.4 对受影响的 gpui 使用方跑定向测试：`cargo test -p terminal -p crossh-editor -p crossh-ui-base -p crossh-ui-component -p crossh-git-view -p crossh-note-view` 与 `cargo test --bin crossh`（非 `--workspace` 全量，遵守本地省资源纪律）。
- [x] 4.5 macOS 手测：启动 `cargo run`，终端 / note / git 视图渲染与输入正常，链接预览卡片能弹，命令面板与右键菜单不被 webview 盖住。Linux/Windows 由 CI `linux-check` / `windows-check` 覆盖，不在本机验证。

## Workflow follow-up

- 全部任务勾选且 `review.md` 条件关闭后归档本变更。
