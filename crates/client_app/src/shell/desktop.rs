//! Linux 桌面 Shell：自绘标题栏、应用菜单与更宽的 Discord 工作区。

use nsh_base::menu_bar;
use nsh_core::{
    desktop::{MenuRole, TitleBarOptions, TitleBarStyle, WindowAttributes, WindowFrame},
    element::desktop::{MenuItem, current_window, set_application_menu, title_bar},
    prelude::*,
};

use crate::{
    features::{channels, chat, rooms},
    state::AppState,
    ui::{main_bg_, muted_color_, rail_bg_, text_color_},
};

/// 自绘标题栏高度（与 `nsh.json` 的 `window.titleBar.height` 一致）。
const TITLE_BAR_HEIGHT: f32 = 40.0;

/// 桌面端窗口顶部：自绘标题栏、应用菜单与窗口拖拽区。
///
/// 在登录页和主界面都显示，由根组件挂载一次；不要放进桌面主界面里，
/// 否则登录页会失去标题栏与拖动区域。
pub(crate) fn chrome_(state: AppState) -> impl IntoElement {
    setup_desktop_(state);
    view()
        .h(px(TITLE_BAR_HEIGHT))
        .w_full()
        .flex_none()
        .flex_row()
        .items_center()
        .gap_2()
        .bg(move || rail_bg_())
        .window_drag(true)
        .pl(move || title_bar().left + px(12.0))
        .pr(move || title_bar().right + px(12.0))
        .child(
            text("MPTP IM")
                .text_size(px(13.0))
                .text_color(move || text_color_()),
        )
        .child(
            view().window_drag(false).child(
                menu_bar()
                    .title_class("px-2 py-1 rounded text-foreground hover:bg-accent")
                    .popup_class(
                        "min-w-52 rounded-lg border border-border bg-popover p-1 shadow-lg",
                    )
                    .item_class(
                        "h-7 gap-2 rounded px-2 text-popover-foreground hover:bg-accent focus:bg-accent",
                    )
                    .shortcut_class("text-xs text-muted-foreground")
                    .check_class("w-4")
                    .separator_class("my-1 h-px bg-border"),
            ),
        )
        .child(view().flex_1())
        .child(
            text(move || {
                state
                    .user
                    .get()
                    .map(|user_| user_.username.as_str().to_string())
                    .unwrap_or_default()
            })
            .text_size(px(11.0))
            .text_color(move || muted_color_()),
        )
}

/// 桌面端主界面：服务器栏、频道栏与聊天区。
pub(crate) fn main_(state: AppState) -> impl IntoElement {
    view()
        .size_full()
        .flex_row()
        .child(channels::server_rail_(state, 72.0))
        .child(channels::channel_sidebar_(state, 240.0))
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

/// 设置桌面窗口属性、默认尺寸与应用菜单。
fn setup_desktop_(state: AppState) {
    let mut title_bar_options_ = TitleBarOptions::default();
    title_bar_options_.style = TitleBarStyle::Hidden;
    title_bar_options_.height = Some(px(TITLE_BAR_HEIGHT));

    let mut attributes_ = WindowAttributes::default();
    attributes_.title = Some(String::from("MPTP IM Demo"));
    attributes_.title_bar = Some(title_bar_options_);
    attributes_.min_size = Some(Some(size(px(900.0), px(560.0))));
    current_window().set(attributes_);
    current_window().set_bounds(WindowFrame {
        width: Some(px(1180.0)),
        height: Some(px(760.0)),
        ..Default::default()
    });

    effect(move || {
        let panel_open_ = state.room_panel.get();
        let logged_in_ = state.user.get().is_some();
        set_application_menu(vec![
            MenuItem::submenu(
                "文件",
                [
                    MenuItem::new("注销")
                        .disabled(!logged_in_)
                        .on_select(move || state.logout()),
                    MenuItem::separator(),
                    MenuItem::role(MenuRole::Quit).label("退出"),
                ],
            ),
            MenuItem::submenu(
                "编辑",
                [
                    MenuItem::role(MenuRole::Undo).label("撤销"),
                    MenuItem::role(MenuRole::Redo).label("重做"),
                    MenuItem::separator(),
                    MenuItem::role(MenuRole::Cut).label("剪切"),
                    MenuItem::role(MenuRole::Copy).label("复制"),
                    MenuItem::role(MenuRole::Paste).label("粘贴"),
                    MenuItem::role(MenuRole::SelectAll).label("全选"),
                ],
            ),
            MenuItem::submenu(
                "视图",
                [MenuItem::new("聊天室面板")
                    .shortcut("mod+shift+r")
                    .checked(panel_open_)
                    .disabled(!logged_in_)
                    .on_select(move || state.toggle_room_panel())],
            ),
        ]);
    });
}
