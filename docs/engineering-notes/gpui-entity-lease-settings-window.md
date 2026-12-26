# 设置窗口复用与 GPUI 实体二次 lease

## 症状

点击侧栏工作区切换器的「管理远端工作区…」后进程立即崩溃（Linux AppImage 弹出
「服务崩溃」致命错误对话框）。仅在设置窗口已经打开时复现；首次打开设置不崩。

## 根因

该菜单动作在 `AppShell` 的点击回调里执行，此时 GPUI 已持有 `AppShell` 的实体
lease（实体 update 期间实体对象会从 `EntityMap` 临时移出，见
`gpui-0.3.0/src/app/entity_map.rs` 的 `lease_inner`）。旧的
`open_settings_section` 发现已有设置窗口时立即同步复用，在
`window.update` 里调用 `shell.read(cx)`，读取正被 lease 的 `AppShell` 触发
`cannot read ...AppShell while it is already being updated` 并 panic；release
配置为 `panic = "abort"`，表现为致命错误。

## 规则

- 任何可能从 `AppShell` 更新回调（`Event`/`cx.listener`/动作处理）里调用的
  窗口开关或跨实体读取，都必须先 `cx.defer` 到当前 effect cycle 结束再执行。
- 尤其中转给独立窗口（SettingsWindow）的入口 `open_settings_section` 应整体
  defer，不能只延迟「新开窗口」分支；「复用已有窗口」分支同步读回调用方
  实体会撞 lease。

## 验证

- `cargo check -p crossh`
- 手动：打开设置窗口后，再点工作区切换器 →「管理远端工作区…」，设置窗口应
  激活并切到「远端」页；重复点击不再崩溃。

## 关键词

`管理远端工作区`, `ManageRemoteWorkspaces`, `open_settings_section`,
`SettingsWindow`, `cannot read`, `while it is already being updated`,
`during another update`, `lease`, `defer`, `AppShell`, `GPUI 0.3.0`,
`服务崩溃`, `致命错误`
