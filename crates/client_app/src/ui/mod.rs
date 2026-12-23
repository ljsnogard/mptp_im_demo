//! 应用自己的样式层。
//!
//! nsh-base 只提供无外观的控件与行为；颜色、圆角与控件外观集中在这里，
//! Android 与 Linux 桌面两套 Shell 以及共享 feature 都通过这里取样式。

mod controls;
mod theme;

pub(crate) use controls::{action_button_, styled_input_};
pub(crate) use theme::{
    accent_color_, border_color_, error_color_, input_bg_, main_bg_, muted_color_, radius_,
    rail_bg_, rail_item_bg_, rail_radius_, selected_bg_, sidebar_bg_, text_color_,
};
