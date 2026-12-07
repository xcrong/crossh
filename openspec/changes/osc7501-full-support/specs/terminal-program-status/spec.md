# Spec Delta

## Purpose

定义终端程序状态协议的完整解析、存储与生命周期语义，让任何程序都能通过 PTY 可靠上报状态，并让 daemon 与 GUI 看到一致的聚合结果。

## ADDED Requirements

### Requirement: 线缆解析与容错

系统 SHALL 解析 `ESC ] 7501 ; k=v(:k=v)* (BEL|ESC\)`，支持跨 chunk 拼接、`ESC ESC \` 终止、4096 字节序列上限与 2048 字节 msg 解码上限，畸形 pair 跳过、未知 key 忽略、非法值按规范整条丢弃或降级为缺失。

#### Scenario: 正常上报被解析

- **WHEN** PTY 输出 `ESC ] 7501;state=working:app=cargo:progress=40 ESC\`
- **THEN** 系统产生一条根记录 `working/app=cargo/progress=40`，原始字节原样透传给仿真器。

#### Scenario: 畸形输入不污染状态

- **WHEN** 收到 `state=building` 未知状态、`msg` 非 base64、`msg` 含控制字符、超 4096 字节序列
- **THEN** 整条被丢弃，既有记录保持不变。

#### Scenario: 跨 chunk 与中断恢复

- **WHEN** 序列被切成 `ESC ] 7501;state=wor` + `king ESC\`，或中途被 `ESC [2J` 中断后紧跟新的 7501
- **THEN** 前者合并为一条 `working`，后者前一条丢弃、后一条正常识别。

### Requirement: 记录树与 clear 语义

系统 SHALL 维护根记录 + `id` 子记录树（段字符集 `A-Za-z0-9_.+-`、每段 1-32 字符、最多 8 层、总长 ≤128），`state=clear` 无 `id` 时清空全部、有 `id` 时删除该记录及其子树，`id` 非法时整条丢弃。

#### Scenario: 多记录共存与子树清除

- **WHEN** 依次上报 `state=working:app=deploy`、`state=working:id=us-east:progress=40`、`state=blocked:id=eu-west:kind=permission`
- **THEN** 三条记录共存；再收到 `state=clear:id=eu-west` 时仅删除 `eu-west` 及其子节点，其余保留。

#### Scenario: 无 id 清空全部

- **WHEN** 存在多条 `id` 记录时收到无 `id` 的 `state=clear`
- **THEN** 整棵树清空，聚合回到无状态。

#### Scenario: 非法 id 整条丢弃

- **WHEN** 收到 `id` 含非法字符、空段、超 8 层或总长超 128 的上报
- **THEN** 整条丢弃，既有树不变。

### Requirement: 字段语义

系统 SHALL 按规范解释各字段：`state` 必需（`idle/working/blocked/done/error/clear/?`）；`app` ≤32 字符且字符集为 `A-Za-z0-9_.+-`，不合法视为缺失；`msg` 为 base64 单行 UTF-8；`progress` 0-100 且仅对 `working/blocked` 有效；`kind` 仅对 `blocked` 有效（`permission/question/auth`），未知 `kind` 视为缺失且不影响 `state` 生效；`title` 为 base64 短标签，解码后 ≤192 字节，超限整条丢弃。

#### Scenario: 字段越界降级

- **WHEN** 收到 `state=done:progress=40` 或 `state=working:kind=permission` 或超长 `app`
- **THEN** `progress/kind` 被忽略、`app` 视为缺失，`state` 正常生效。

#### Scenario: 未知 kind 不阻断状态

- **WHEN** 收到 `state=blocked:kind=future2` 或 `state=working:kind=permission`
- **THEN** 记录仍按 `blocked`/`working` 生效，`kind` 视为缺失。

#### Scenario: title 超限丢弃

- **WHEN** `title` 解码后超 192 字节或含控制字符
- **THEN** 整条丢弃，既有记录不变。

### Requirement: 聚合优先级

单 pane 的对外聚合状态 SHALL 为 `blocked` > `working` > `done`/`error` > `idle`/无状态；`blocked/working` 有多条时取最近更新的一条；子记录继承离它最近的祖先 `app`（自身无 `app` 时）。

#### Scenario: 高优先级抢占展示

- **WHEN** 根 `working` 存在时新增 `id=eu-west blocked`
- **THEN** 聚合状态变为该 `blocked` 记录，`app` 为其自身或继承的根 `app`。

### Requirement: 记录生命周期

`working/blocked` SHALL 在所属进程退出时丢弃；`done/error` SHALL 存活到被替换、被 `clear` 或被用户确认；`idle` SHALL 覆盖同记录的活跃状态。

#### Scenario: 进程退出清理

- **WHEN** 上报 `working` 的进程退出
- **THEN** 该进程的 `working/blocked` 记录消失，`done/error` 不受影响。

### Requirement: Shell 提示符联动

PTY 字节流中出现裸 `OSC 133;A` 或 `OSC 133;B` 且该 pane 此前不在提示符时，SHALL 结束同 pane 的 `working/blocked`，且 MUST NOT 清除 `done/error`；经标题通道的 `crossh-command-status=` 标记 MUST NOT 触发清除；从未出现过 `133` 序列的 pane MUST NOT 做任何自动清除；`133;C/D` 本身 MUST NOT 触发清除。

#### Scenario: 提示符结束运行态

- **WHEN** pane 处于 `working` 时字节流出现 `ESC ] 133;B BEL`
- **THEN** `working/blocked` 被清除，聚合回到无状态；若是 `done` 则保留待确认。

#### Scenario: 无集成 pane 不误清

- **WHEN** 从未发送 `133` 序列的 pane 处于 `working`，随后出现普通输出与标题通道标记
- **THEN** `working` 保持不变，不被清除。

### Requirement: 特性探测应答

系统 SHALL 在收到 `OSC 7501;?` 时向 PTY 回写 `ESC ] 7501;? ESC\`（等价于声明 5 状态 + 3 `kind` 全集），且 MUST NOT 将探测序列计为状态更新。

#### Scenario: 探测往返

- **WHEN** 程序发送 `ESC ] 7501;? ESC\`
- **THEN** 终端回写 `ESC ] 7501;? ESC\`，聚合状态不变。

### Requirement: 快照传播一致性

同一 pane 的 cwd 与程序状态 SHALL 在同一快照中同时可见；多个 GUI SHALL 看到同一聚合值；daemon/GUI 重启后 SHALL 无状态残留；同一 pane 的多次更新 SHALL 按字节序串行应用；程序状态 SHALL 不落盘。

#### Scenario: 快照带上聚合状态

- **WHEN** daemon 收到一段含 OSC 7 与 7501 的固定字节
- **THEN** 快照中该 pane 的 cwd 与程序状态同时更新，多个 GUI 看到同一聚合值。

### Requirement: OSC 9;4 识别

系统 SHALL 识别 `ESC ] 9 ; 4 ; <m> ; <p> (BEL|ESC\)`（`m` 为 0-3 进度形态、`p` 为百分比），并产生无 `app/msg` 的程序事件；非该形态的 `OSC 9` 序列 SHALL 被忽略且 MUST NOT 污染 7501 记录树。

#### Scenario: 9;4 被识别为无 app 事件

- **WHEN** 字节流出现 `ESC ] 9;4;1;40 BEL` 且无 7501
- **THEN** 产生一条无 `app/msg` 的 `working` 事件，其余记录树不变。
