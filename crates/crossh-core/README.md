# crossh-core

职责：提供与 UI 无关的领域模型和本地系统协议，包括终端 shell、Git、命令历史和连接状态。

边界：

- 不依赖 GPUI，也不负责视图状态。
- 公共数据和纯逻辑可被应用层复用。
- Git 命令错误统一经 `git::redact_credentials` 脱敏（覆盖 `command_error` / `git_result` / remote URL 等出口），`git_worktree` 复用同一实现，不在各模块维护副本。
- 远端目标身份与单实例端口派生在本 crate 落地：本地保持 `git.port` / `note.port`，远端按 `DataTarget` 的 `name:fingerprint` FNV 哈希派生独立端口文件；远端路径只做空/控制字符校验，存在性由 daemon 判定。
- `git_launcher` / `note_launcher` 的独立查看器参数只接受绑定名（及 Git 远端路径），从保存的绑定读取凭证，argv 不含令牌；`crossh git` / `crossh note` CLI 保持本地语义并拒绝 `--remote-binding`；远端子进程 cwd 固定为系统临时目录，不把远端路径交给本机 `current_dir` / `canonicalize` / `is_dir`。

公开入口：`terminal`、`commands`、`git`、`ConnectionState`、`format`、`system_stats`、`text_editing`、`input_handler`、`i18n`、`process`、`single_instance`，以及 `git_launcher`、`note_launcher`、`editor_launcher`。

信任边界：`editor_launcher::editor_command` 可指向任意二进制，属于本地用户自身信任（仅来自本机设置文件），不经过 shell 解析故无 shell 注入；每次启动都会把完整命令记到 `log::info!`（见 `/tmp/crossh/run.log`），首次使用新命令请先核对日志/设置页展示的完整命令。

快速验证：`cargo test -p crossh-core`
