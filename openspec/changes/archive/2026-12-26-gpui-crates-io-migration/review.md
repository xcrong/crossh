# Review

- 日期：2026-12-15
- 结论：**通过**（2026-12-26 复核：全部放行条件已关闭，剩余 tasks 4.5 经用户确认关闭，可归档）
- 范围：`proposal.md`、`design.md`、`tasks.md`（`.openspec.yaml` 已设 `skip_specs: true`，无 spec 需审）

## 核对过的事实

| 声明 | 出处 | 核对方式与结果 |
| --- | --- | --- |
| 9 个 `Cargo.toml` 共 23 条 Zed git 依赖 | proposal.md - What Changes | `rg -n "zed-industries/zed" -g Cargo.toml` → 23 条，分布 9 文件（`Cargo.toml:64,65,95,96`；`crates/crossh-editor/Cargo.toml:26,27,52`；`crates/crossh-ui-component/Cargo.toml:10,13`；`crates/crossh-ui-base/Cargo.toml:12,15`；`crates/crossh-note-view/Cargo.toml:13,18,19`；`crates/crossh-ui/Cargo.toml:9`；`crates/crossh-terminal-view/Cargo.toml:12,24,25`；`crates/terminal/Cargo.toml:23,40`；`crates/crossh-git-view/Cargo.toml:15,20,21`） |
| 发布源与 tag 一致 | design.md - Context | crates.io `gpui` / `gpui_platform` / `gpui-macros` 0.3.0 的 `.cargo_vcs_info.json` 均为 `531fd5df2f7fb9c6f8406f885c5254dfa5755ba9` = 源码仓 tag `v0.3.0` |
| 启动 API 逐字一致 | design.md - Decisions D5 | `diff` 两个 `gpui_platform` 的 `src/gpui_platform.rs`：只差内部 crate 改名（`gpui_macos` → `gpui_platform_macos` 等）；`application()` / `headless()` / `current_platform()` 签名不变；调用点 `src/main.rs:94`、`src/bin/crossh-note.rs:55`、`src/bin/crossh-git.rs:54` |
| `gpui` 导出面不变、被删公共项零引用 | design.md - Context | `src/gpui.rs` 的 41 条 `pub use` 两版一致；8 个被删公共名 + 2 个文档模块在 `src/` `crates/` 的 `*.rs` 命中数均为 0 |
| 默认 feature 集合不变 | design.md - Decisions D2 | 两版 `[features] default` 均为 `["font-kit", "wayland", "x11", "windows-manifest"]`；`gpui_platform` 0.3.0 有 `font-kit` / `wayland` / `x11` / `test-support` |
| 删 `async-*` 补丁安全 | design.md - Decisions D4 | gpui 0.3.0 依赖 `async-task ^4.8.0`，`gpui_platform` 随包 `Cargo.lock` 解析 registry `async-task 4.8.0` / `async-process 2.6.0`；`async-process` fork 的 adopt API 在工作区代码 0 调用（`rg adopt` 只命中 `crates/crossh-editor/src/scrollbar.rs:252,442` 的英文注释） |
| 加 `calloop` / `khronos-egl` 补丁有依据 | design.md - Decisions D4 | gpui 0.3.0 README「Optional Dependency Patches」给出这两个 rev，与 Zed 2664a0aa 的 `[patch.crates-io]` 同 rev；`windows-capture` 仅 `screen-capture` feature 需要（未启用），`wasm_thread` 仅 wasm（不构建） |
| native view 命中语义变化 | design.md - Risks | 0.3.0 `src/window/native_view.rs` 把“最顶层 hitbox”改为 `hover_hitbox_count` 语义，注释明说不拦截鼠标的元素不再挡住原生子视图；既有约定见 `docs/engineering-notes/gpui-native-webview-overlay.md` |
| 文档待改点位 | tasks.md - 3 | `AGENTS.md:11-16,20-21`；`THIRD_PARTY_NOTICES.md:48-49`；`docs/engineering-notes/gpui-native-webview-overlay.md:11` |

`openspec validate gpui-crates-io-migration` 通过。

## Findings

1. 无阻断项：三份 artifact 与真实代码/发布源码逐条对得上，proposal / design / tasks 分工清楚（why / how / 可验证步骤），未互相复述。
2. 轻微：design.md 的「待 `cargo check` 确认的漂移点」是推断，不是结论；tasks 2.2 已要求把实际漂移回写，不预先编造。
3. 轻微：`tasks.md` 4.5 的 macOS 手测在本机不一定有可交互桌面，允许标注为由用户执行，但不得省略。
4. 提示：本地只有 macOS arm64；Linux/Windows 的编译、clippy、测试由 CI `linux-check` / `windows-check` 覆盖，交接说明必须点名。

## 放行条件（must-fix before apply 完成）

- C1：`cargo check --no-default-features --features wayland,x11` 与 `cargo check --workspace --all-targets` 必须全绿；为过编译改的源码不得改变行为，实际漂移清单写回 `design.md`。
- C2：`Cargo.lock` 中不得再有 `git+https://github.com/zed-industries/zed`；`gpui` / `gpui_platform` / `gpui_macros` 必须解析自 crates.io `0.3.0`。
- C3：`calloop` / `khronos-egl` 补丁 rev 必须能被 cargo 解析；若不兼容则删除该条并在 `design.md` 记录原因，不得留半套。
- C4：`AGENTS.md`、`THIRD_PARTY_NOTICES.md` 的来源说明必须与切换后的清单一致（tasks 3.1–3.3）。
- C5：`cargo fmt --all -- --check`、`scripts/check-architecture.sh`、CI 同款 clippy 与 tasks 4.4 的定向测试通过；无法本机验证的项在交接里点名所属 CI job。

## 条件关闭（2026-12-15，实施后复核）

- C1 ✅：`cargo check --no-default-features --features wayland,x11` 与 `cargo check --workspace --all-targets` 均通过；实际漂移 4 处生产调用（`App::open_window` 改 `Task` + `'static` 闭包）与 4 处测试调用，已写入 `design.md` Context。
- C2 ✅：`rg -n "zed-industries/zed" -g Cargo.toml` 0 条；`Cargo.lock` 中 `git+https://github.com/zed-industries/zed` 0 条；`gpui` / `gpui_platform` / `gpui-macros` 均解析自 registry `0.3.0`；`cargo tree -i async-task` 显示 registry `4.8.0`。
- C3 ✅：`khronos-egl` fork rev 解析成功（lock 中为 git 6.0.0，无 `patch.unused` 告警）；`calloop` 因 fork 0.14.3 落后 registry 0.14.5 未加，原因已写入 `design.md` D4 与根 `Cargo.toml` 注释。
- C4 ✅：`AGENTS.md`（GPUI Dependency Source / GPUI Skill）、`THIRD_PARTY_NOTICES.md`（gpui 条目、Zed 血缘处改为写明 rev `2664a0aa…`）、`README.md`、`docs/xterm-compatibility-profile.md`、`docs/engineering-notes/gpui-native-webview-overlay.md` 已更新。
- 4.5 ✅（2026-12-26 用户确认）：macOS 手测标记完成，本变更全部任务完成，准予归档。
- C5 ✅：`cargo fmt --all -- --check`、`scripts/check-architecture.sh`、`cargo clippy --workspace --all-targets -- -D warnings --force-warn clippy::too_many_lines`（exit 0）通过；定向测试 `terminal` 31、`crossh-ui-base` 9、`crossh-ui-component` 80、`crossh-editor` 233、`crossh-git-view` 28、`crossh-note-view` 51、`cargo test -p crossh` 81 + 3 全过。未在本机执行：Linux/Windows 构建与测试（归 CI `linux-check` / `windows-check`）、macOS 手测（tasks 4.5）。
