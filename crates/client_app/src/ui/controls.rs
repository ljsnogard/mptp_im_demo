//! 应用风格的按钮与输入框。
//!
//! 这些函数只包装 nsh-base 的无外观控件，统一处理主题颜色、圆角与交互态；
//! 页面与 feature 模块不直接拼装 base 控件的视觉属性。

use nsh_base::{button, input};
use nsh_core::prelude::*;

use super::theme::{
    accent_color_, border_color_, input_bg_, muted_color_, primary_foreground_color_, radius_,
    selected_bg_, text_color_,
};

/// 统一样式的文本按钮：主按钮使用 Discord 强调色，次按钮使用输入框色。
pub(crate) fn action_button_(
    label_: &'static str,
    primary_: bool,
    on_press_: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .px(px(12.0))
        .py(px(7.0))
        .rounded(move || radius_())
        .bg(move || {
            if primary_ {
                accent_color_()
            } else {
                input_bg_()
            }
        })
        .hover(move |style_| {
            style_.bg(move || {
                if primary_ {
                    accent_color_().opacity(0.86)
                } else {
                    selected_bg_()
                }
            })
        })
        .active(move |style_| {
            style_.bg(move || {
                if primary_ {
                    accent_color_().opacity(0.72)
                } else {
                    selected_bg_()
                }
            })
        })
        .focus_visible(move |style_| style_.bg(move || selected_bg_()))
        .on_press(move || on_press_())
        .child(text(label_).text_size(px(13.0)).text_color(move || {
            if primary_ {
                primary_foreground_color_()
            } else {
                text_color_()
            }
        }))
}

/// 统一样式的文本输入框。
pub(crate) fn styled_input_(
    value_: Signal<String>,
    placeholder_: &'static str,
    masked_: bool,
) -> Input {
    input()
        .value(value_)
        .placeholder(placeholder_)
        .masked(masked_)
        .px(px(10.0))
        .py(px(8.0))
        .rounded(move || radius_())
        .border_1()
        .border_color(move || border_color_())
        .bg(move || input_bg_())
        .text_color(move || text_color_())
        .placeholder_color(move || color(muted_color_()))
        .on_change(move |text_: &str| value_.set(text_.to_string()))
}
