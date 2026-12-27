# 更新后出现双 daemon：误判死亡 + 端口文件当唯一仲裁

## 症状

- 应用内更新重启后：GUI 已有会话还能用，但托盘不再显示会话、GUI 里新建会话没反应。
- 机器上同时跑着两个 `crossh-daemon`：
  - 旧实例仍持有会话 shell，但**没有任何客户端连接**（成了孤儿）；
  - 新实例持有端口文件，GUI 与托盘的新连接全部指向它；
  - 旧实例写在端口文件里的 port+token 已随文件被覆盖而丢失 → GUI 再也接管不回它的会话。
- `/tmp/crossh/run.log` 里只有一行新的 `crossh-daemon owner on ...`，没有任何报错。

## 根因

1. 客户端探活把 **connect 超时（500ms）** 归为"端口已死"（`ProbeError::Connect` →
   `DaemonState::Absent { stale: true }`）。内存压力/进程卡顿就能触发（本例 swap 90%）。
2. `ensure_daemon` 据此 `remove_port_file_if_matches` 删掉端口文件，再 `spawn_detached()`
   拉起第二个 daemon。
3. daemon 认领身份**只靠端口文件**（`create_new`）：文件没了，第二个实例就顺利成为属主，
   没有任何 OS 级排他保证。
4. 旧实例永不察觉被取代；两个实例还会**同时写同一份 `workspace.json`**。
5. 托盘只连不建，失败一律 `log::debug!`（默认过滤 `info`），所以"连不上"与"没会话"
   在 UI 上完全同形、日志里也查不到。

## 稳定规则

1. **daemon 身份用 OS 排他锁**（`daemon.lock` + `File::try_lock`，进程退出即释放）；
   端口文件只负责"发现"，不负责"仲裁"。
2. **只有 `ConnectionRefused` 才算端口已死**（`port_is_dead`）；超时/其他 IO 一律按
   "未知"处理：不删端口文件、不拉新 daemon。
3. daemon 自检（2s）：端口文件不是自己的 → 已被取代，立即退出且不 flush 工作区；
   端口文件被误删 → 用自己的 port+token 重新登记。
4. 客户端侧失败必须可见：托盘区分"无 daemon / 不可达 / N 个会话"，失败落 `warn`；
   daemon 认领失败要写 `daemon.error` + `log::error!`（`spawn_detached` 把 stderr 接了 null）。
5. 更新前后 GUI 要与 daemon 沟通协议兼容性，但**不得用当前客户端的协议版本断言
   "新版会保留会话"**：协议只增不减，本次更新可能 +1。只能区分"没有 daemon"与
   "已不兼容"，其余一律按保守文案（`impact_of` + 单测守住这条）。

## Windows loopback 的补充约束

Windows 上连接**被关闭的 loopback 端口**不会立刻拒绝：TCP 栈会重传 SYN 约 2 秒后才返回
`WSAECONNREFUSED`。因此 500ms 的 `connect_timeout` 在 Windows 总是先得到 `TimedOut`，
`probe_port` / `probe_version` 会把陈旧端口误判为 `Unknown`（不删端口文件、不拉起新
daemon），`probe_port_classifies_real_sockets` 与 `daemon_status` 的陈旧端口用例也会失败。

稳定规则：`instance::PROBE_CONNECT_TIMEOUT` 在 Windows 取 5 秒、其他平台保持 500ms；
超时仍不得判死（只认 `ConnectionRefused`）。Windows 上探测已关闭端口会慢约 2 秒，属预期。

## 验证方法

- `instance::tests::second_daemon_is_refused_after_port_file_is_deleted`：属主存活时删掉
  端口文件，第二次 `claim_instance` 必须失败且错误来自身份锁（`AddrInUse`）。
- `instance::tests::probe_port_classifies_real_sockets`：真实 socket 上只有监听者退出
  （拒绝连接）才判 `Dead`。
- `instance::tests::only_connection_refused_counts_as_dead`：超时等一律不算死。
- Windows 上的 `probe_port_classifies_real_sockets` 与 `daemon_status` 陈旧端口用例
  覆盖 loopback 拒绝连接的 2 秒预算（由 Windows CI 执行）。
- `features::updates::tests::ready_daemon_never_promises_surviving_sessions`：
  `Ready` 不得映射成"会话保留"。
- `instance::tests::concurrent_claim_exactly_one_owner`：并发 N 次认领恰好一个属主
  （注意：属主必须活到全部 join 结束，否则测试自身会造出多个属主）。
- 现场判定：`ps -Ao pid,ppid,etime,command | grep crossh` 看是否两个 daemon；
  `lsof -nP -a -p <gui-pid> -iTCP` 看 GUI 连的是哪个端口；
  `cat ~/Library/Caches/crossh/daemon/daemon.port`（macOS）看端口文件指向谁。

## 已知天花板

- 混合版本过渡期：**旧版本 daemon 不持锁**。若它的端口文件被删，仍可能出现双 daemon；
  旧实例升级到持锁版本后该窗口关闭（`ponytail:` 升级路径就是"所有 daemon 都持锁"）。
- 被取代的 daemon 退出时会话随之结束——这是刻意的取舍：宁可丢会话，也不让两个实例
  互踩同一份工作区布局。

## 关键词

`双 daemon`, `两个 crossh-daemon`, `端口文件被删`, `误判死亡`, `connect timeout`,
`ConnectionRefused`, `daemon.lock`, `flock`, `try_lock`, `托盘不显示会话`,
`新建会话没反应`, `更新后`, `workspace.json 互踩`, `ensure_daemon`, `claim_instance`,
`Windows loopback`, `WSAECONNREFUSED`, `TimedOut`, `PROBE_CONNECT_TIMEOUT`
