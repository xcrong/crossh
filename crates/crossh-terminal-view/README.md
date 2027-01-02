# crossh-terminal-view

职责：终端的 GPUI 视图宿主，拥有 `TerminalView`、按键绑定、daemon 链接与链接打开器，把 `crossh-session` 的会话输出投影为 `PaneId` 终端视图。

边界：

- 模型层事件与设置在 `crossh-terminal`，PTY 与工作区快照在 `crossh-session`；本 crate 不持有布局，只做渲染、交互与宿主生命周期。
- 远端临时终端：`TerminalView::from_daemon_create_remote` 以 `LinkTarget::Address` 与 `LinkMode::CreateScratch` 接入远端 daemon，只发送尺寸与 `scratch: true`（不发送客户端 cwd/env）；发送前校验 `Client` 协商结果包含 `remote-scratch-v1`，缺失时不发请求并以 `UiMsg::Dead` 显示可见错误。本地 `from_daemon_create` 保持本机主目录与调用方环境语义不变；链路 Dead/Closed 释放接入句柄并由调用方在下次打开时重建。
- 本地裁剪的 Zed `terminal_view` 基础（渲染与交互）只在本 crate内使用，不向应用层透出。

公开入口：`TerminalView`、`TerminalItem`、`init`、`daemon_link`、`LinkOpener`（`open_link`、`set_link_opener`）、`set_text_resolver`，以及复出的 `ConnectionState`、`TerminalEvent`。

快速验证：`cargo test -p crossh-terminal-view`
