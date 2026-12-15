# GPUI 0.3.0 的 `open_window` 变成异步任务

## 症状

- 从 Zed git rev 换成 crates.io `gpui 0.3.0` 后，`cx.open_window(...)` 的调用点报
  `mismatched types: expected Task<Result<WindowHandle<_>, Error>>, found Result<_, _>`
  或 `no method named ok found for struct Task<T>`。
- 同处闭包报 `E0373: closure may outlive the current function, but it borrows ...`
  （`open_window` 的 `build_root_view` 新要求 `'static`）。
- 更隐蔽的一种：编译全绿，但启动/重开窗口时一次开了两个窗，或日志刷
  `main window has no AppShell after reopen`——凡是“调完 `open_window` 立刻用
  `cx.windows()` 找回来”的旧代码都会找不到窗口。

## 根因

`gpui 0.3.0`（源码 tag `v0.3.0` = `531fd5df…`）把 `App::open_window` 改成：

```rust
pub fn open_window<V: 'static + Render>(
    &mut self,
    options: WindowOptions,
    build_root_view: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) -> Task<anyhow::Result<WindowHandle<V>>>
```

内部是 `self.spawn(async move |cx| cx.update(|cx| cx.open_window_sync(...)))`，
同步实现 `open_window_sync` 是 `pub(crate)`。任务被 drop 会取消尚未执行的建窗；
建成后 drop 不影响窗口。也就是说窗口出现在**下一个前台 tick**，不再在调用返回时
就已存在。`AsyncApp::open_window` 也是同签名的 `Task`。

`TestAppContext::open_window(window_size, build_window) -> WindowHandle<V>` 仍是
同步辅助（内部走 `open_window_sync`），测试里可直接用它，不必 await；测试窗口的
旧 `WindowOptions::default()` 在 TestDisplay 上等价于 `size(px(1920.), px(1080.))`。

## 稳定规则

1. 生产代码拿 `WindowHandle`：`let opening = cx.open_window(...);` 然后
   `cx.spawn(async move |cx| { let window = opening.await?; ... }).detach()`
   （或 `cx.spawn` 里 `if let Err(error) = opening.await { log::error!(...) }`）。
   只需要“开了就行”时用 `opening.detach_and_log_err(cx)`（`gpui::TaskExt`）。
2. `build_root_view` 闭包捕获外部变量必须 `move`；捕获的值要 `'static`。
3. **不要**在 `open_window` 返回后立刻用 `cx.windows()` / `find_main_shell` 找新窗口：
   此刻窗口还没建出来。需要“没窗口就建、建完再干别的”的流程，把后续动作作为
   回调交给开窗任务（`open_main_window_with`），或直接在 `async` 里 `.await` 后再做。
4. 两个“确保主窗口”的入口不能连续调用（旧代码 `open_main_window(cx)` 紧接
   `show_main_window(cx)`）：第一次还没落地，第二次又看到空窗口列表，就会开两个窗。
5. 测试里同步建窗用 `TestAppContext::open_window(size(..), |window, cx| View)`；
   确实要 await 任务时把测试标成 `#[gpui::test] async fn ...(cx: &mut TestAppContext)`。

## 验证方法

- `cargo check --no-default-features --features wayland,x11` 与 `cargo check --workspace --all-targets` 通过。
- 启动只有一个主窗口（`show_main_window` 内 `find_main_window` 命中即激活，未命中才重建）。
- 关掉主窗口后再触发设置页/单实例投递：先重建窗口，建成后再打开设置页。

## 当前实现

- 主窗口打开与回调：`src/features/workspace/shell/mod.rs` 的 `open_main_window` / `open_main_window_with`
- 主窗口确保/重建与单实例投递：`src/infrastructure/app_menu.rs`（`show_main_window`、`defer_open_settings`、`serve_project_requests`）
- Note / Git 窗口：`crates/crossh-note-view/src/window.rs`、`crates/crossh-git-view/src/window.rs`
- 设置窗口：`src/features/settings/window.rs`（`.detach_and_log_err(cx)`）

## 搜索关键词

`gpui 0.3.0`、`open_window`、`Task<Result<WindowHandle`、`open_window_sync`、`detach_and_log_err`、`TaskExt`、`E0373`、`'static` closure、`async open_window`、`两个窗口`、`main window has no AppShell`、`TestAppContext::open_window`、`crates.io 迁移`
