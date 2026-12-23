//! 共享的文字频道视图：标题栏、状态、消息列表与输入区。

use nsh_core::prelude::*;

use crate::state::AppState;
use crate::ui::{
    accent_color_, action_button_, border_color_, error_color_, main_bg_, muted_color_,
    sidebar_bg_, styled_input_, text_color_,
};

/// 当前文字频道的聊天区。
pub(crate) fn chat_view_(state: AppState) -> impl IntoElement {
    let selected_channel_info_ = state.selected_channel_info;
    let messages_ = state.messages;
    let message_list_ = state.message_list;

    view()
        .flex_1()
        .h_full()
        .w_full()
        .flex_col()
        .bg(move || main_bg_())
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .px(px(12.0))
                .py(px(10.0))
                .border_b_1()
                .border_color(move || border_color_())
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            text("#")
                                .text_size(px(18.0))
                                .text_color(move || muted_color_()),
                        )
                        .child(
                            text(move || {
                                selected_channel_info_
                                    .get()
                                    .map(|channel_| channel_.name.as_str().to_string())
                                    .unwrap_or_else(|| String::from("未选频道"))
                            })
                            .text_size(px(16.0))
                            .text_color(move || text_color_()),
                        ),
                )
                .child(action_button_("聊天室", false, move || {
                    state.toggle_room_panel()
                })),
        )
        .child(
            view()
                .w_full()
                .px(px(12.0))
                .py(px(4.0))
                .bg(move || sidebar_bg_())
                .child(
                    text(move || state.status.get())
                        .text_size(px(11.0))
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
        .child(
            view().flex_1().w_full().overflow_hidden().child(
                scroll()
                    .flex_1()
                    .w_full()
                    .element_ref(&message_list_)
                    .p_3()
                    .child(
                        view()
                            .flex_col()
                            .gap_2()
                            .w_full()
                            .child(each(
                                messages_,
                                |message_| (message_.room_id, message_.channel_id, message_.seq),
                                move |message_, _index| {
                                    view()
                                        .flex_row()
                                        .items_start()
                                        .gap_2()
                                        .w_full()
                                        .child(
                                            text(move || {
                                                message_.get().sender.as_str().to_string()
                                            })
                                            .text_size(px(14.0))
                                            .text_color(move || accent_color_()),
                                        )
                                        .child(
                                            text(move || message_.get().text.as_str().to_string())
                                                .flex_1()
                                                .text_size(px(14.0))
                                                .text_color(move || text_color_())
                                                .whitespace_normal(),
                                        )
                                },
                            ))
                            .child(when(
                                move || messages_.get().is_empty(),
                                || {
                                    text("还没有消息，选个频道打个招呼吧")
                                        .text_size(px(13.0))
                                        .text_color(move || muted_color_())
                                        .whitespace_normal()
                                },
                            )),
                    ),
            ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .p_2()
                .child(
                    styled_input_(state.draft, "输入消息", false)
                        .flex_1()
                        .on_submit(move |_: &str| state.send_now()),
                )
                .child(action_button_("发送", true, move || state.send_now())),
        )
}
