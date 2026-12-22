# Spec Delta

## Purpose

让任意平台的 crossh GUI 通过局域网直连另一台设备的 crossh daemon，在显式配对与加密保护下复用既有的会话与工作区协议，同时保持本地单机行为不变。

## ADDED Requirements

### Requirement: 局域网监听默认关闭且可独立开关

daemon 的局域网监听 MUST 默认关闭。开启与关闭的操作 MUST 只影响局域网监听与其配对凭证（若本机 daemon 未运行，开启操作可按需启动它以接收凭证），MUST NOT 改变回环监听地址、本机 `daemon.port` 或已有本地会话与工作区布局。关闭时，系统 MUST 停止接受新的远程连接、使已发出的配对凭证失效并断开当前远程连接；本地回环客户端 MUST 继续工作。开启时若指定端口已被占用，MUST 返回可执行的失败原因，MUST NOT 静默改用其他端口或影响回环监听。

#### Scenario: 默认仅本机可达

- **WHEN** 用户未开启局域网监听并启动 daemon
- **THEN** 回环客户端照常接入，局域网内其他设备无法连接到 daemon 端口
- **AND** 本机 `daemon.port` 的发现与单实例语义保持不变

#### Scenario: 开启后本地会话不受影响

- **WHEN** 用户在已有本地会话运行期间开启局域网监听
- **THEN** 远程设备可经配对接入同一批会话与工作区快照
- **AND** 已有本地会话继续运行，本地客户端的连接不中断

#### Scenario: 关闭只撤销远程访问

- **WHEN** 用户关闭局域网监听
- **THEN** 已接入的远程客户端被断开且无法用原配对串重连
- **AND** 本地回环客户端及其会话、布局均不受影响

#### Scenario: 端口冲突明确失败

- **WHEN** 用户开启局域网监听时指定端口已被其他进程占用
- **THEN** 命令失败并指出端口冲突
- **AND** 不切换到其他端口，也不中断回环监听

### Requirement: 配对串是唯一的远程信任入口

远程接入 MUST 以用户显式导入配对串为前提，系统 MUST NOT 通过广播或多播自动发现并自动配对。配对串语法 MUST 为 `crossh-remote://<host>:<port>#<fingerprint>@<token>`：`<host>` 为 IPv4 地址或主机名，`<port>` 为 `1..=65535`，`<fingerprint>` 为服务端 TLS 证书 DER 的 64 位小写十六进制 SHA-256，`<token>` 为至少 256 bit 密码学随机数源的 64 位小写十六进制。配对串 MUST 由该设备上的 daemon 命令显式输出，MUST NOT 写入日志；客户端保存的绑定 MUST 仅当前用户可读（Unix 由文件权限保证，Windows 依赖每用户目录默认 ACL）。关闭局域网监听或轮换凭证后，旧配对串 MUST 失效。

#### Scenario: 导出并导入配对串

- **WHEN** 用户在 daemon 所在设备导出配对串，并在另一设备导入
- **THEN** 导入成功后远端列表出现该设备及其地址
- **AND** 随后可发起远程连接

#### Scenario: 凭证不泄露且不自动配对

- **WHEN** 局域网内出现未导入配对串的 crossh 客户端
- **THEN** 它无法与 daemon 建立连接
- **AND** daemon 日志与客户端日志中均不出现令牌或配对串原文

#### Scenario: 撤销后旧配对串失效

- **WHEN** 用户关闭局域网监听或轮换凭证后，持有旧配对串的客户端尝试重连
- **THEN** 连接被拒绝
- **AND** 用户重新开启并导出新配对串后可再次连接

### Requirement: 远程连接加密并固定服务器身份

远程客户端与 daemon 之间 MUST 在发送 `Hello` 之前建立 TLS；客户端 MUST 校验证书指纹与已导入配对串中的指纹完全一致。指纹不一致时 MUST 拒绝连接并给出稳定错误码 `remote_cert_mismatch`，MUST NOT 自动覆盖已保存的指纹；只有用户显式重新导入配对串才能更新指纹。本地回环连接 MUST 保持原有明文 TCP 行为。远程连接仍 MUST 对每次连接执行现有令牌握手：缺失或错误令牌 MUST 被拒绝，返回固定文案且不泄露会话信息，令牌比较 MUST 为常量时间。

#### Scenario: 证书指纹不匹配

- **WHEN** 远端设备的证书或监听地址发生变化，或连接被中间人替换
- **THEN** 客户端以 `remote_cert_mismatch` 拒绝连接并显示远端标识
- **AND** 已保存的配对绑定不被自动改写，不发送令牌与任何会话请求

#### Scenario: 显式重新配对恢复连接

- **WHEN** 用户确认远端变更并显式导入新的配对串
- **THEN** 新指纹与令牌生效，连接恢复

#### Scenario: 令牌错误不泄露信息

- **WHEN** TLS 建立后客户端出示错误或空令牌
- **THEN** 握手被拒绝，应答不含会话数量、标题、内容或工作目录
- **AND** 应答中不包含令牌子串

### Requirement: 远程连接不得控制本地或远端 daemon 生命周期

选定远端模式时，客户端 MUST NOT 拉起本机 daemon、MUST NOT 读写或删除本机 `daemon.port`、MUST NOT 对远端 daemon 发送 `Shutdown`。远端连接发送 `Shutdown` 时 daemon MUST 拒绝并返回稳定错误码 `shutdown_local_only`，远端进程 MUST 继续运行。本地模式的按需拉起、升级恢复与 `crossh daemon stop` MUST 保持原行为。

#### Scenario: 本机没有 daemon 时连接远端

- **WHEN** 当前设备未运行任何 daemon，用户选择已配对的远端并打开 GUI
- **THEN** GUI 直接连上远端工作区，本机不生成 `daemon.port`、不启动本地 daemon

#### Scenario: 远端禁止停机

- **WHEN** 远程客户端发送 `Shutdown`
- **THEN** daemon 以 `shutdown_local_only` 拒绝，远端会话与工作区保持运行
- **AND** 本机用户仍可通过本机命令停止本机 daemon

### Requirement: 远端模式隔离本地路径与本地附属能力

连接到远端 daemon 时，打开项目根 MUST NOT 要求该路径在当前设备存在；路径存在性与 pane 可用性 MUST 以远端 daemon 快照中的状态（如 `ProjectRootMissing`、`CwdMissing`）为准。远端模式下 GUI MUST 隐藏或禁用依赖本机文件与本机进程的附属能力：系统监控、编辑器打开、`crossh-git` / `crossh-note` 启动、链接预览。远程连接中断时，GUI MUST 保留最后布局并按既有重连循环恢复，连接失败原因 MUST 在状态栏可观察。

#### Scenario: 打开仅存在于远端的路径

- **WHEN** 用户在远端模式下打开远端项目根，该路径在当前设备不存在但在远端存在
- **THEN** 项目正常打开且其 pane 接入远端会话，可直接输入输出
- **AND** 不出现「本地路径不存在」的拒绝提示

#### Scenario: 远端路径缺失由远端判定

- **WHEN** 远端项目根在远端设备上不存在
- **THEN** 快照将该项目下的 pane 标记为不可用并给出远端根缺失原因
- **AND** 布局与会话绑定保持不变

#### Scenario: 断线与恢复

- **WHEN** 网络中断后恢复
- **THEN** GUI 在连接失败期间保留最后布局并显示重连中
- **AND** 恢复后按既有回放与续接语义接回远端会话

### Requirement: 版本协商保持严格一致

远程连接 MUST 沿用现有 `Hello` 版本校验：协议版本不一致时在交换任何会话或工作区数据之前拒绝，并给出可执行的恢复提示；系统 MUST NOT 进入部分可用的降级状态。

#### Scenario: 两端协议版本不同

- **WHEN** 客户端与远端 daemon 的协议版本不同
- **THEN** 握手在 TLS 建立后失败并说明版本不一致
- **AND** 不发送会话或工作区消息
