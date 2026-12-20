# workspace-state Delta

## ADDED Requirements

### Requirement: 分屏动作语义明确且入口一致

拆分与关闭 MUST 是不同命令：拆分命令 MUST 在当前活跃 pane 上沿指定方向增加一个 pane，并把新 pane 设为活跃 pane；已有分屏 MUST NOT 被折叠或清空。关闭当前窗格命令 MUST 只关闭当前活跃 pane。

底部状态栏的分栏控件 MUST 是动作按钮而不是模式开关：左右按钮分别触发向右拆分与向下拆分，不再显示随任意分屏变化的 selected 选中态。多 pane 时 MUST 显示关闭当前窗格入口。状态栏按钮、快捷键、命令面板与右键菜单 MUST 对同一命令表现一致：tooltip 展示的快捷键 MUST 是该按钮实际执行的同一命令的快捷键。

每个标签页最多有 4 个 pane。达到上限后拆分入口 MUST 禁用并给出原因，daemon MUST 拒绝第 5 个 pane 并返回 `PaneLimit` 错误码，且 MUST NOT 改变 revision 或布局。

#### Scenario: 已有左右分屏时点击向下拆分

- **WHEN** 当前标签页已有一个左右分屏，活跃 pane 为右侧 pane，用户触发向下拆分
- **THEN** 右侧 pane 被拆成上下两个 pane，左侧 pane 保持不变
- **AND** 新 pane 成为活跃 pane
- **AND** 两个状态栏拆分按钮都不进入永久高亮选中态

#### Scenario: 关闭当前窗格只关闭一个 pane

- **WHEN** 当前标签页有多个 pane，用户触发关闭当前窗格
- **THEN** 仅当前活跃 pane 被移除，其余 pane 保持原分屏结构与内容
- **AND** 若该 pane 有命令运行，先走既有确认流程
- **AND** 不向 daemon 批量发送多个关闭操作

#### Scenario: 达到四格上限

- **WHEN** 当前标签页已有 4 个 pane，用户尝试继续拆分
- **THEN** 状态栏拆分按钮禁用并显示达到上限的原因
- **AND** 即使直接向 daemon 发送 `SplitPane`，回执也 MUST 为 `Rejected` 且错误码为 `pane_limit`
- **AND** 布局与 revision 保持不变

#### Scenario: 活跃 pane 空间不足

- **WHEN** 活跃 pane 的当前可用宽或高不足以再拆出两个满足最小尺寸的 pane
- **THEN** 对应方向的拆分按钮禁用并显示空间不足原因
- **AND** 判断依据是活跃 pane 的实际矩形，而不是整个主区窗口尺寸

#### Scenario: 临时终端打开时

- **WHEN** scratch 临时终端可见
- **THEN** 工作区分屏与关闭当前窗格入口处于禁用态并说明原因
- **AND** 快捷键触发分屏或关闭命令不修改背后工作区布局

### Requirement: 关闭 pane 后焦点确定且布局几何一致

关闭非根 pane 后，焦点 MUST 落到被关闭 pane 的兄弟子树中靠近分隔线的叶子：关闭 `second` 时落到 `first` 子树的最后一个叶子，关闭 `first` 时落到 `second` 子树的第一个叶子。关闭根叶子时 MUST 沿用关闭标签语义。

分屏树的几何 MUST 由同一份纯算法计算：每个 split 扣除分隔手柄宽度后按比例分配两侧区域，两侧区域与分隔手柄 MUST 精确铺满父区域。渲染子尺寸、拖拽比例、方向导航、活跃 pane 矩形与拆分能力判断 MUST 使用同一结果。

#### Scenario: 关闭二分屏的右侧 pane

- **WHEN** 左右分屏中活跃 pane 是右侧 pane，用户关闭当前窗格
- **THEN** 右侧 pane 被移除，左侧 pane 占满 tab
- **AND** 焦点落到左侧 pane

#### Scenario: 关闭嵌套布局中的 first 子树叶子

- **WHEN** 分屏树中存在嵌套 split，用户关闭某个 split 的 `first` 子树中的叶子
- **THEN** 焦点落到该 split 的 `second` 子树第一个叶子
- **AND** 其它子树结构与比例保持不变

#### Scenario: 带分隔手柄的矩形铺满

- **WHEN** 对任意合法分屏树以给定分隔手柄宽度计算叶子矩形
- **THEN** 同一父 split 的 `first`、分隔手柄与 `second` 宽度（或高度）之和等于父区域
- **AND** 叶子的宽高不为负
