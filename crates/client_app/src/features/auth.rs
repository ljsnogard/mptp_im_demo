//! 登录 / 注册视图：两端共享。

use nsh_core::prelude::*;

use crate::state::AppState;
use crate::ui::{
    action_button_, border_color_, error_color_, main_bg_, muted_color_, radius_, sidebar_bg_,
    styled_input_, text_color_,
};

/// 登录与注册表单；桌面端稍宽，移动端收窄以适应手机宽度。
pub(crate) fn auth_view_(state: AppState) -> impl IntoElement {
    let server_input_ = state.server;
    let proxy_input_ = state.proxy;
    let username_input_ = state.username;
    let password_input_ = state.password;
    let default_server_placeholder_ = if is_desktop() {
        "127.0.0.1:7777"
    } else {
        "10.0.2.2:7777"
    };
    let card_width_ = if is_desktop() { 380.0 } else { 320.0 };

    view()
        .size_full()
        .flex_col()
        .items_center()
        .justify_center()
        .bg(move || main_bg_())
        .p_6()
        .pb_keyboard()
        .gap_3()
        .child(
            text("MPTP IM")
                .text_size(px(28.0))
                .text_color(move || text_color_()),
        )
        .child(
            text("Discord 式多频道聊天 · compio + abs_art + mpmc-chan")
                .text_size(px(12.0))
                .text_color(move || muted_color_()),
        )
        .child(
            view()
                .w(px(card_width_))
                .flex_col()
                .gap_2()
                .p_4()
                .rounded(move || radius_())
                .border_1()
                .border_color(move || border_color_())
                .bg(move || sidebar_bg_())
                .child(
                    text("服务器地址")
                        .text_size(px(12.0))
                        .text_color(move || muted_color_()),
                )
                .child(styled_input_(
                    server_input_,
                    default_server_placeholder_,
                    false,
                ))
                .child(
                    text("SOCKS5 代理（可选）")
                        .text_size(px(12.0))
                        .text_color(move || muted_color_()),
                )
                .child(styled_input_(
                    proxy_input_,
                    "127.0.0.1:1080（留空直连）",
                    false,
                ))
                .child(
                    text("用户名")
                        .text_size(px(12.0))
                        .text_color(move || muted_color_()),
                )
                .child(styled_input_(username_input_, "请输入用户名", false))
                .child(
                    text("密码")
                        .text_size(px(12.0))
                        .text_color(move || muted_color_()),
                )
                .child(
                    styled_input_(password_input_, "请输入密码", true)
                        .on_submit(move |_: &str| state.auth_submit(false)),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(action_button_("登录", true, move || {
                            state.auth_submit(false)
                        }))
                        .child(action_button_("注册", false, move || {
                            state.auth_submit(true)
                        })),
                )
                .child(
                    text(move || state.status.get())
                        .text_size(px(12.0))
                        .text_color(move || {
                            if state.status_error.get() {
                                error_color_()
                            } else {
                                muted_color_()
                            }
                        })
                        .whitespace_normal(),
                ),
        )
}
