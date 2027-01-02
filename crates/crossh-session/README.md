# crossh-session

职责：常驻进程 `crossh-daemon` 的属主实现，拥有 PTY 与输出环形缓冲，持有项目/标签页/递归分屏工作区并持久化到 `daemon/workspace.json`，对外提供协议 v3 会话与工作区服务；同时提供已认证连接的 Git / 笔记结构化 RPC。

边界：

- 零 `gpui` / `gpui_platform` / `crossh-terminal` 依赖，不负责任何视图状态。
- GUI 只消费快照，布局与会话生命周期归本 crate；纯逻辑可被 CLI/GUI 共用。
- `data`：`DataTarget { Local | Remote { name, fingerprint } }`、阻塞式 `DataClient`（TLS + 令牌握手、长连接复用、`request_id` 多路分片重组、断线/超时后懒重建）与 `GitBackend` / `NoteBackend`。本地目标复用 `crossh-core` / `crossh-note`，远端目标只经 `DataClient`。
- `data_protocol`：线缆载荷 `GitRequest` / `GitReply` / `NoteRequest` / `NoteReply`（带 `request_id`、分片 `seq` / `done`、笔记 `op_id`），通用重组上限 64 MiB，笔记列表/检索 256 MiB，单帧分片 2 MiB。
- `serve_data`：daemon 端处理模块，由 `serve` 只做帧路由。只处理握手协商出 `git-v1` / `note-v1` 的连接；Git 读查询并发、写操作由 daemon 级 `tokio::sync::Mutex` 串行（等锁上限 30s 返回 `busy`），每连接最多 8 个在途数据请求。笔记以配置根 `note.db` 为权威源，单飞懒打开（失败不缓存）、写锁串行、回传洗库备份 `recovered_from`，`op_id` 仅在同一 daemon 进程内去重。
- `serve`：握手拒绝固定错误；未认证或未协商能力的请求不进入仓库/笔记操作；畸形请求回固定错误并保持连接；错误与日志不含 token、配对串、笔记正文或完整请求载荷；客户端断线不取消已开始的写操作清理。
- 远端临时终端：`CreateRequest` 追加向后兼容的 `scratch` 标志，能力 `remote-scratch-v1` 由双方声明；仅远端（LAN TLS）且已协商该能力的连接接受 `scratch: true`，否则回固定 `capability_required` 且不创建会话、不断连。daemon 忽略客户端 `cwd`/`env`、拒绝非空 `command`，以 daemon 用户主目录作为初始 cwd 并用 daemon 自身环境创建交互 shell；会话不绑定工作区、不进入快照与持久化布局。本地创建保持 `scratch: false` 与客户端 cwd/env 语义不变。
- 远端目标身份严格按 `name + fingerprint` 隔离；`DataClient` 的读查询超时 30s、Git 写含 fetch 5min、笔记 15s，失败给出稳定错误码/可展示文案且不自动重试已发送的写请求。
- 端口转发：能力 `port-forward-v1` 由双方声明；追加帧 `ForwardOpen=30` / `ForwardOpened=31` / `ForwardData=32` / `ForwardClose=33`，协议版本保持 3，未知帧跳过语义不变。`serve_forward` 只接受远端（LAN TLS）且协商具备能力、未绑定会话/工作区/转发的专用连接发起的 `ForwardOpen`，目标固定为 daemon 回环 `127.0.0.1:<port>`（不接受客户端主机），端口 0/畸形回 `bad_request`，目标连接 5s 超时失败回 `forward_connect_failed`；激活后锁定连接，其他 kind 回 `bad_request`，`ForwardClose` 为方向性半关闭，断开时清理目标读任务与写半端。`port_forward` 为客户端监听/隧道/监督器：本机固定绑定 `127.0.0.1`，每条本地连接独立 TLS 握手并校验协商能力后才发 `ForwardOpen`，双向独立读写半端并发转发支持半关闭，16 KiB 分块；监督器停止旧任务并等待监听释放后再启动新任务，`BindFailed` 后下一次计划可重试。规则存放于 `RemoteConfig.port_forwards`（`remote.toml`，validate/宽松加载校验不拖垮其他绑定/规则，诊断在 `port_forward_errors`）；日志/错误不含 token、指纹原文或转发载荷。

公开入口：`client`、`session`、`workspace`、`workspace_store`、`workspace_actor`、`protocol`、`handshake`、`feed`、`instance`、`spawn`、`remote`、`port_forward`、`data`、`data_protocol`、`serve_data`，以及二进制 `crossh-daemon`。

快速验证：`cargo test -p crossh-session --lib`、`cargo test -p crossh-session --test remote_data`、`cargo test -p crossh-session --test remote_forward`
