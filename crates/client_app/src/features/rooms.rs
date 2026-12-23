//! 聊天室面板：创建、加入与离开聊天室。

use nsh_core::prelude::*;

use crate::state::AppState;
use crate::ui::{
    action_button_, main_bg_, muted_color_, radius_, sidebar_bg_, styled_input_, text_color_,
};

/// 聊天室面板视图。
pub(crate) fn room_panel_(state: AppState) -> impl IntoElement {
    let other_rooms_ = state.other_rooms;
    let joined_rooms_ = state.joined_rooms;
    let new_room_name_ = state.new_room_name;

    view()
        .flex_1()
        .w_full()
        .h_full()
        .flex_col()
        .gap_3()
        .p_4()
        .bg(move || main_bg_())
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text("聊天室")
                        .text_size(px(18.0))
                        .text_color(move || text_color_()),
                )
                .child(action_button_("关闭", false, move || {
                    state.close_room_panel()
                })),
        )
        .child(
            view()
                .flex_col()
                .gap_2()
                .child(
                    text("新聊天室")
                        .text_size(px(12.0))
                        .text_color(move || muted_color_()),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(styled_input_(new_room_name_, "聊天室名称", false).flex_1())
                        .child(action_button_("创建", true, move || state.create_room())),
                ),
        )
        .child(
            text("可加入")
                .text_size(px(12.0))
                .text_color(move || muted_color_()),
        )
        .child(each(
            other_rooms_,
            |room_| room_.id,
            move |room_, _index| {
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(move || radius_())
                    .bg(move || sidebar_bg_())
                    .child(
                        text(move || room_.get().name.as_str().to_string())
                            .text_size(px(13.0))
                            .text_color(move || text_color_()),
                    )
                    .child(action_button_("加入", true, move || {
                        state.join_room(room_.get().id)
                    }))
            },
        ))
        .child(
            text("已加入")
                .text_size(px(12.0))
                .text_color(move || muted_color_()),
        )
        .child(each(
            joined_rooms_,
            |room_| room_.id,
            move |room_, _index| {
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(move || radius_())
                    .bg(move || sidebar_bg_())
                    .child(
                        text(move || room_.get().name.as_str().to_string())
                            .text_size(px(13.0))
                            .text_color(move || text_color_()),
                    )
                    .child(action_button_("离开", false, move || {
                        state.leave_room(room_.get().id)
                    }))
            },
        ))
}
