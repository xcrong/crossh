# Design

## Context

- 基线：Zed git rev `2664a0aa1eae5dabf8f8273c03f88d53061ca7dc`（2026-11-24，gpui 0.2.2）。
- 目标：crates.io `gpui 0.3.0` / `gpui_platform 0.3.0` / `gpui-macros 0.3.0`；三个随包 `.cargo_vcs_info.json` 同源 `531fd5df2f7fb9c6f8406f885c5254dfa5755ba9`（即 `zed-industries/gpui` tag `v0.3.0`）。
- 源码对照（crates.io tarball 对比本地 Zed checkout 的 `crates/gpui/src`）：
  - 59 个 `.rs` 文件有差异（约 1.06 万行 diff，多为新增测试与内部重构）；
  - 公共导出面 `src/gpui.rs` 的 41 条 `pub use` 不变；
  - 删除的公共项 18 条：`_accessibility` / `_ownership_and_data_flow` 文档模块、`App` 的 action 文档类方法、`App::rng` / `scheduler_executor`、`LineWrapper::should_truncate_line`、`HeadlessAtlas`、`RetainAllImageCache`——`rg` 在工作区 0 引用；
  - `gpui_platform` 的 `application()` / `headless()` / `current_platform()` 与 git 版逐字一致，启动 API 无需平移；
  - 0.3.0 把 `scheduler` / `util` / `sum_tree` / `refineable` / `http_client` / `gpui_renderer_wgpu` / `gpui_platform_*` 拆成独立 crate（crates.io 上同为 0.3.0），只是 `gpui` 的传递依赖，工作区不直接声明；
  - `cargo check` 实测的漂移点（其余全部零改动）：
    - `App::open_window` 改成返回 `Task<anyhow::Result<WindowHandle<V>>>`，且 `build_root_view` 闭包要求 `'static`（捕获变量要 `move`）。生产调用 4 处按新语义改：`src/features/workspace/shell/mod.rs`（`open_main_window`）、`crates/crossh-note-view/src/window.rs`、`crates/crossh-git-view/src/window.rs` 用 `cx.spawn(async … opening.await)` 等窗口建成后再 `activate`；`src/features/settings/window.rs` 用 `TaskExt::detach_and_log_err`。
    - 异步化连带改启动装配：`open_main_window` 拆出 `open_main_window_with(cx, then)`（建成后 `activate` + `activate_window` 再回调）；`app_menu` 的 `ensure_main_shell` 删掉（它依赖“同步建窗后立即能找到 AppShell”，异步下会重复建窗），`defer_open_settings` 改成“有主窗口直接开，否则重建后回调开”，`show_main_window` 改成“有主窗口就激活、否则重建”，`serve_project_requests` 直接挂 `App::spawn` 不再要求启动时已有 shell；`main.rs` 启动只调 `show_main_window`（原来 `open_main_window` + `show_main_window` 连调在异步下会开两个窗）。
    - 测试里 `cx.update(|cx| cx.open_window(...))` 3 处（`tests/terminal_replay.rs` 两处、`crates/crossh-editor/src/input/base/state.rs` 的 `build_with`）改用同步辅助 `TestAppContext::open_window(size(px(1920.), px(1080.)), …)`——与旧 `WindowOptions::default()` 在 TestDisplay（1920×1080）上的结果同尺寸同原点；`src/infrastructure/app_menu.rs` 该测试改 `#[gpui::test] async` + `opened.await`，保留“记错后 panic”的语义。
    - native view 命中语义（`native_view.rs`：不拦截鼠标的元素不再挡住原生子视图）是行为变化，本机不触发编译错误，留给手测。

## Goals / Non-Goals

**Goals:**

- 工作区所有 `gpui` / `gpui_platform` / `gpui_macros` 来自 crates.io `0.3.0`，`Cargo.lock` 中不再有 `git+https://github.com/zed-industries/zed`。
- Linux 目标带上 gpui 0.3.0 README 推荐的两条补丁（`calloop`、`khronos-egl`）。
- dev loop 命令 `cargo check --no-default-features --features wayland,x11` 通过；fmt、架构脚本、定向 clippy/测试通过。

**Non-Goals:**

- 不跟随 Zed 整仓其它 crate：`terminal` 仍 vendored，`alacritty_terminal` 的 git 依赖保留。
- 不启用 `screen-capture` / wasm / iOS 目标，不加 `windows-capture`、`wasm_thread` 补丁。
- 不改任何用户可见行为，不顺手做功能升级。

## Decisions

- **D1：版本写 `0.3.0`（caret），精确版本由 `Cargo.lock` 钉住。** 0.x 的 caret 只在 `0.3.x` 内浮动，`0.4.0` 视为新的破坏性发布另行处理。备选 `=0.3.0` 会让每次 patch 发布都要改 9 个清单，收益不足。
- **D2：feature 原样平移。** `gpui` 0.3.0 默认 feature（`font-kit, wayland, x11, windows-manifest`）与 2664a0aa 一致，工作区不显式写 feature；`gpui_platform` 保持 `["font-kit", "wayland", "x11"]`，dev-deps 保持加 `test-support`；根 `wayland` / `x11` feature 转发到 `gpui_platform/*` 不变。`gpui_platform` 0.3.0 新增的默认 feature `multithreaded` 只影响 wasm，保留默认。
- **D3：`crossh-editor` 的 `gpui_macros` 写成 `gpui-macros = "0.3.0"`。** crates.io 包名带连字符，lib 名仍是 `gpui_macros`，代码零改动。
- **D4：删 `async-process` / `async-task` 补丁；只加 `khronos-egl` 一条上游推荐补丁。**
  - 删：gpui 0.3.0 依赖 `async-task ^4.8.0`，`gpui_platform` 随包 `Cargo.lock` 直接解析 crates.io `async-task 4.8.0` 与 `async-process 2.6.0`；工作区没人用 `async-process` fork 的“按 PID 收养子进程”API（`rg adopt` 只命中注释性英文单词）。
  - 留 `khronos-egl`：gpui 0.3.0 README「Optional Dependency Patches」推荐（Linux EGL 失败却报 EGL_SUCCESS 时返回错误而不是 panic）；fork 版本 6.0.0 与 registry 6.0.0 一致，Cargo 解析时直接选中。
  - **放弃 `calloop` 补丁**：README 给的 fork rev 版本还是 0.14.3，而 gpui 0.3.0 把 calloop 解析到 registry 0.14.5；Cargo 将 fork 标成 `[[patch.unused]]` 并在每次本地构建打印告警，且要启用只能把 calloop 降级到 0.14.3（未在 Linux 本机验证过兼容性）。改为记录待上游重基。
  - `windows-capture` 只在 `screen-capture` feature 下需要（未启用），`wasm_thread` 只影响 wasm（不构建），不加。
- **D5：启动代码与其它源码先按零改动试。** `gpui_platform::application().with_assets(...)` 在 0.3.0 签名不变；只有 `cargo check` 报错才改，并记录在 tasks 2 组。

## Risks / Trade-offs

- [Risk] 0.3.0 改了 native view 命中语义（不拦截鼠标的元素不再挡住原生子视图）→ [Mitigation] link preview 的 wry 子视图本来靠 AppKit 叠在 GPUI 之上（见 `docs/engineering-notes/gpui-native-webview-overlay.md`），命令面板/右键菜单已 `set_visible(false)`；macOS 手测卡片与浮层遮挡，Linux/Windows 由 CI 编译覆盖。
- [Risk] 测试辅助 API 漂移（`open_window` → `open_window_sync` 等）让测试目标编译失败 → [Mitigation] 用 `cargo check --workspace --all-targets` 一次列出全部错误再统一改。
- [Risk] Linux calloop idle 回调饥饿修复未启用（fork 停在 0.14.3，registry 已 0.14.5）→ [Mitigation] 已删除该补丁避免 `patch.unused` 告警与降级；Linux 若出现 idle 回调饿死输入需等上游重基 fork 或单独评估 pin 0.14.3。
- [Risk] `khronos-egl` fork rev 与 gpui 要求版本不兼容 → [Mitigation] `cargo check` 解析阶段即暴露；实际已解析为 fork 6.0.0，无 `patch.unused` 告警。
- [Risk] 本机只验证 macOS arm64 → [Mitigation] Linux/Windows 编译与 clippy 由 GitHub Actions `linux-check` / `windows-check` 验证，交接说明里写明。

## Migration Plan

试切（工作区改清单）→ `cargo check --no-default-features --features wayland,x11` → 修 API 漂移 → `cargo check --workspace --all-targets` → fmt / clippy / 架构脚本 / 定向测试 → 文档。回滚：未提交前 `git checkout -- .`；合入后对单一提交 `git revert`。
