//! Android 移动端 Shell：紧凑的服务器栏 + 频道栏 + 聊天区。

use nsh_core::prelude::*;

use crate::features::{channels, chat, rooms};
use crate::state::AppState;
use crate::ui::main_bg_;

/// 移动端主界面。
pub(crate) fn main_(state: AppState) -> impl IntoElement {
    view()
        .size_full()
        .flex_row()
        .child(channels::server_rail_(state, 56.0))
        .child(channels::channel_sidebar_(state, 150.0))
        .child(
            view()
                .flex_1()
                .h_full()
                .bg(move || main_bg_())
                .flex_col()
                .child(
                    when(
                        move || state.room_panel.get(),
                        move || rooms::room_panel_(state),
                    )
                    .otherwise(move || chat::chat_view_(state)),
                ),
        )
}
