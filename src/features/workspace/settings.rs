//! Workspace-owned settings and their validation rules.
//!
//! 最近目录与固定标签已迁入 daemon 的工作区模型；本结构只保留展示与
//! 终端交互设置。

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct WorkspaceSettings {
    #[serde(default = "default_show_host_sidebar")]
    pub(crate) show_host_sidebar: bool,
    /// 显式编辑器命令，由设置中的下拉选择框写入（选项来自自动检测结果）；
    /// 设置后状态栏「在编辑器中打开」跳过自动检测。空白归一为 `None`（视为未配置）。
    /// 检测候选列表是代码常量 `editor_launcher::DEFAULT_EDITOR_PRIORITY`，不可配置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) editor_command: Option<String>,
    /// 焦点跟随鼠标：分屏时鼠标悬停到哪个窗格，焦点（含 accent 边框）就跟到哪。
    /// 仅在分屏布局内生效，不跨标签页切换（横扫标签条会导致视图乱跳）。
    #[serde(default = "default_focus_follows_mouse")]
    pub(crate) focus_follows_mouse: bool,
    /// 减少动态效果：开启时 GPUI 渲染最终态，overlay/滚动条等动画不播放。
    /// GPUI 默认不跟随系统偏好，故需显式写入 `App::set_reduce_motion`（boot 与切换时）。
    #[serde(default)]
    pub(crate) reduce_motion: bool,
}

impl Default for WorkspaceSettings {
    fn default() -> Self {
        Self {
            show_host_sidebar: default_show_host_sidebar(),
            editor_command: None,
            focus_follows_mouse: default_focus_follows_mouse(),
            reduce_motion: false,
        }
    }
}

impl WorkspaceSettings {
    pub(crate) fn normalized(mut self) -> Self {
        // 编辑器配置：空白命令归一为 None。
        self.editor_command = self
            .editor_command
            .take()
            .map(|command| command.trim().to_string())
            .filter(|command| !command.is_empty());
        self
    }
}

fn default_show_host_sidebar() -> bool {
    true
}

/// 焦点跟随鼠标默认开启：分屏越多，鼠标定位比键盘导航更省事。
fn default_focus_follows_mouse() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_follows_mouse_defaults_on_for_default_and_explicit_configs() {
        // 不含该键的配置文件反序列化必须回落到默认开启而非 false。
        assert!(
            WorkspaceSettings::default().focus_follows_mouse,
            "默认应开启"
        );

        let empty = toml::from_str::<WorkspaceSettings>("").unwrap();
        assert!(empty.focus_follows_mouse, "缺失键应回落到默认值 true");

        let off = toml::from_str::<WorkspaceSettings>("focus_follows_mouse = false").unwrap();
        assert!(!off.focus_follows_mouse, "显式关闭必须被尊重");

        let on = toml::from_str::<WorkspaceSettings>("focus_follows_mouse = true").unwrap();
        assert!(on.focus_follows_mouse, "显式开启必须被尊重");
    }

    #[test]
    fn spec_20260820_open_project_in_editor_normalization_trims_and_idempotent() {
        // 合并 2 个幂等单测为 1：空白归一 + 二次归一不变，只留信任边界。
        let blank = WorkspaceSettings {
            editor_command: Some("  ".into()),
            ..WorkspaceSettings::default()
        }
        .normalized();
        assert_eq!(blank.editor_command, None, "空白命令归一为未配置");
        let once = WorkspaceSettings {
            editor_command: Some(" zed ".into()),
            ..WorkspaceSettings::default()
        }
        .normalized();
        assert_eq!(once.editor_command.as_deref(), Some("zed"));
        assert_eq!(once.clone().normalized(), once);
    }

    #[test]
    fn reduce_motion_defaults_off_and_round_trips() {
        // 缺失键必须回落到 false（serde default 与 Default 须一致），显式 true 被尊重。
        assert!(!WorkspaceSettings::default().reduce_motion);
        let missing = toml::from_str::<WorkspaceSettings>("").unwrap();
        assert!(!missing.reduce_motion, "缺失键应回落到默认值 false");
        let on = toml::from_str::<WorkspaceSettings>("reduce_motion = true").unwrap();
        assert!(on.reduce_motion, "显式开启必须被尊重");
    }

    #[test]
    fn unknown_workspace_keys_are_ignored() {
        let settings: WorkspaceSettings = toml::from_str(
            "unknown_section_key = [\"/a\"]\nunknown_limit = 10\nunknown_tabs = []\n",
        )
        .expect("settings should deserialize");
        assert_eq!(settings, WorkspaceSettings::default());
    }
}
