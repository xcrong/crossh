//! 键盘选择动作：仅保留文本输入换挡选择所需的四向。
use gpui::actions;

actions!(ui, [SelectUp, SelectDown, SelectLeft, SelectRight]);
