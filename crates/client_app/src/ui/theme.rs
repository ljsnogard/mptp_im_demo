//! 主题 token 的语义读取。
//!
//! 原始颜色只定义在 [`theme.json`](../../theme.json) 中；这里的函数把语义角色
//! 暴露给 UI 代码，避免在页面或组件里出现裸色值。

use nsh_base::theme;
use nsh_core::prelude::*;

/// 最左侧服务器栏背景。
pub(crate) fn rail_bg_() -> AdaptiveColor {
    let tokens_ = theme();
    tokens_.color("rail").unwrap_or(tokens_.border)
}

/// 服务器栏中未选中项的背景。
pub(crate) fn rail_item_bg_() -> AdaptiveColor {
    theme().background
}

/// 频道栏背景。
pub(crate) fn sidebar_bg_() -> AdaptiveColor {
    theme().sidebar
}

/// 主聊天区背景。
pub(crate) fn main_bg_() -> AdaptiveColor {
    theme().background
}

/// 输入框背景。
pub(crate) fn input_bg_() -> AdaptiveColor {
    theme().secondary
}

/// 当前选中项背景。
pub(crate) fn selected_bg_() -> AdaptiveColor {
    theme().accent
}

/// 分隔线与边框。
pub(crate) fn border_color_() -> AdaptiveColor {
    theme().border
}

/// 主文本颜色。
pub(crate) fn text_color_() -> AdaptiveColor {
    theme().foreground
}

/// 次要文本颜色。
pub(crate) fn muted_color_() -> AdaptiveColor {
    theme().muted_foreground
}

/// Discord 蓝紫色强调色。
pub(crate) fn accent_color_() -> AdaptiveColor {
    theme().primary
}

/// 主按钮上的文字颜色。
pub(crate) fn primary_foreground_color_() -> AdaptiveColor {
    theme().primary_foreground
}

/// 错误提示颜色。
pub(crate) fn error_color_() -> AdaptiveColor {
    theme().destructive
}

/// 控件圆角，统一从应用主题读取。
pub(crate) fn radius_() -> Points {
    theme().radius
}

/// 服务器栏图标项的圆角。
pub(crate) fn rail_radius_() -> Points {
    theme()
        .number("radius-rail")
        .map(|value_| px(value_))
        .unwrap_or_else(|| px(12.0))
}
