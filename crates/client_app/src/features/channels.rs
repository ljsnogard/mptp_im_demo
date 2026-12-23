//! 共享的服务器栏、频道栏与频道表单。
//!
//! 宽度与圆角由 Shell/主题传入，内容与行为两端一致。

use im_protocol::ChannelKind;
use nsh_base::button;
use nsh_core::prelude::*;

use crate::state::AppState;
use crate::ui::{
    accent_color_, action_button_, border_color_, input_bg_, muted_color_, radius_, rail_bg_,
    rail_item_bg_, rail_radius_, selected_bg_, sidebar_bg_, styled_input_, text_color_,
};

/// 最左侧服务器栏：已加入聊天室与打开聊天室面板的 `+`。
pub(crate) fn server_rail_(state: AppState, width_: f32) -> impl IntoElement {
    let joined_rooms_ = state.joined_rooms;
    let selected_room_ = state.selected_room;
    view()
        .w(px(width_))
        .h_full()
        .bg(move || rail_bg_())
        .flex_col()
        .items_center()
        .gap_2()
        .py_2()
        .child(each(
            joined_rooms_,
            |room_| room_.id,
            move |room_, _index| {
                button()
                    .w(px(40.0))
                    .h(px(40.0))
                    .rounded(move || rail_radius_())
                    .items_center()
                    .justify_center()
                    .bg(move || {
                        if selected_room_.get() == Some(room_.get().id) {
                            accent_color_()
                        } else {
                            rail_item_bg_()
                        }
                    })
                    .hover(move |style_| style_.bg(move || selected_bg_()))
                    .on_press(move || state.select_room(room_.get().id))
                    .child(
                        text(move || {
                            room_
                                .get()
                                .name
                                .chars()
                                .next()
                                .map(|ch_| ch_.to_string())
                                .unwrap_or_else(|| "?".to_string())
                        })
                        .text_size(px(16.0))
                        .text_color(move || text_color_()),
                    )
            },
        ))
        .child(
            button()
                .w(px(40.0))
                .h(px(40.0))
                .rounded(move || rail_radius_())
                .items_center()
                .justify_center()
                .bg(move || rail_item_bg_())
                .hover(move |style_| style_.bg(move || selected_bg_()))
                .accessibility_label("聊天室")
                .on_press(move || state.toggle_room_panel())
                .child(
                    text("+")
                        .text_size(px(18.0))
                        .text_color(move || text_color_()),
                ),
        )
}

/// 中间频道栏：当前房间名、创建频道表单、文字/语音频道分组与用户区。
pub(crate) fn channel_sidebar_(state: AppState, width_: f32) -> impl IntoElement {
    let text_channels_ = state.text_channels;
    let voice_channels_ = state.voice_channels;
    let selected_channel_ = state.selected_channel;
    let selected_room_ = state.selected_room;
    let selected_room_info_ = state.selected_room_info;
    let new_channel_name_ = state.new_channel_name;

    view()
        .w(px(width_))
        .h_full()
        .bg(move || sidebar_bg_())
        .flex_col()
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .px(px(10.0))
                .py(px(10.0))
                .border_b_1()
                .border_color(move || border_color_())
                .child(
                    text(move || {
                        selected_room_info_
                            .get()
                            .map(|room_| room_.name.as_str().to_string())
                            .unwrap_or_else(|| "未选择聊天室".to_string())
                    })
                    .text_size(px(14.0))
                    .text_color(move || text_color_()),
                )
                .child(
                    button()
                        .px(px(5.0))
                        .py(px(2.0))
                        .rounded(move || radius_())
                        .bg(move || input_bg_())
                        .hover(move |style_| style_.bg(move || selected_bg_()))
                        .accessibility_label("创建频道")
                        .on_press(move || state.toggle_channel_form())
                        .child(
                            text("+")
                                .text_size(px(15.0))
                                .text_color(move || text_color_()),
                        ),
                ),
        )
        .child(when(
            move || state.channel_form.get(),
            move || {
                view()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .bg(move || sidebar_bg_())
                    .child(styled_input_(new_channel_name_, "频道名称", false))
                    .child(
                        view()
                            .flex_row()
                            .gap_1()
                            .child(action_button_("文字", true, move || {
                                state.create_channel(ChannelKind::Text)
                            }))
                            .child(action_button_("语音", false, move || {
                                state.create_channel(ChannelKind::Voice)
                            })),
                    )
            },
        ))
        .child(
            view()
                .flex_1()
                .flex_col()
                .gap_1()
                .p_2()
                .child(
                    text("文字频道")
                        .text_size(px(11.0))
                        .text_color(move || muted_color_()),
                )
                .child(each(
                    text_channels_,
                    |channel_| channel_.id,
                    move |channel_, _index| {
                        button()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px(px(6.0))
                            .py(px(5.0))
                            .rounded(move || radius_())
                            .bg(move || {
                                if selected_channel_.get() == Some(channel_.get().id) {
                                    selected_bg_()
                                } else {
                                    sidebar_bg_()
                                }
                            })
                            .hover(move |style_| style_.bg(move || selected_bg_()))
                            .on_press(move || {
                                if let Some(room_id_) = selected_room_.get() {
                                    let channel_now_ = channel_.get();
                                    state.select_channel(
                                        room_id_,
                                        channel_now_.id,
                                        channel_now_.kind,
                                    );
                                }
                            })
                            .child(
                                text("#")
                                    .text_size(px(12.0))
                                    .text_color(move || muted_color_()),
                            )
                            .child(
                                text(move || channel_.get().name.as_str().to_string())
                                    .text_size(px(13.0))
                                    .text_color(move || text_color_()),
                            )
                    },
                ))
                .child(
                    text("语音频道")
                        .text_size(px(11.0))
                        .text_color(move || muted_color_())
                        .pt(px(6.0)),
                )
                .child(each(
                    voice_channels_,
                    |channel_| channel_.id,
                    move |channel_, _index| {
                        button()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px(px(6.0))
                            .py(px(5.0))
                            .rounded(move || radius_())
                            .bg(move || {
                                if selected_channel_.get() == Some(channel_.get().id) {
                                    selected_bg_()
                                } else {
                                    sidebar_bg_()
                                }
                            })
                            .hover(move |style_| style_.bg(move || selected_bg_()))
                            .on_press(move || {
                                if let Some(room_id_) = selected_room_.get() {
                                    let channel_now_ = channel_.get();
                                    state.select_channel(
                                        room_id_,
                                        channel_now_.id,
                                        channel_now_.kind,
                                    );
                                }
                            })
                            .child(
                                text("语音")
                                    .text_size(px(10.0))
                                    .text_color(move || muted_color_()),
                            )
                            .child(
                                text(move || channel_.get().name.as_str().to_string())
                                    .text_size(px(13.0))
                                    .text_color(move || muted_color_()),
                            )
                    },
                )),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .px(px(10.0))
                .py(px(8.0))
                .border_t_1()
                .border_color(move || border_color_())
                .child(
                    text(move || {
                        state
                            .user
                            .get()
                            .map(|user_| user_.username.as_str().to_string())
                            .unwrap_or_else(|| String::from("未登录"))
                    })
                    .flex_1()
                    .text_size(px(12.0))
                    .text_color(move || text_color_()),
                )
                .child(action_button_("注销", false, move || state.logout())),
        )
}
