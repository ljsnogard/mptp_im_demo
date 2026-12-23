//! MPTP IM Demo 的 nsh 客户端界面。
//!
//! 这是完全用 Rust 编写的 nsh app：`nsh.json` 的 `"root": "App"` 直接挂载 [`App`]，
//! 不依赖 QuickJS。界面按 Discord 的核心布局组织：
//!
//! - 登录/注册页：服务器地址、用户名、密码（密码输入框遮罩）；
//! - 主界面：左侧服务器栏（已加入聊天室、`+` 打开聊天室面板）、频道栏（文字/语音频道
//!   分组）、右侧消息区与输入区；
//! - 聊天室面板：创建新聊天室、加入未加入的聊天室、离开已加入的聊天室；
//! - 文字频道可被监听并收发消息；语音频道仅作为元数据与硬实时对标目标展示，不可进入。
//!
//! 所有网络与认证逻辑都在 `im_client` 的后台线程里完成；本文件只负责把 UI 操作提交为
//! 命令并消费 `ClientEvent` 更新界面状态。
//!
//! # 状态与生命周期
//!
//! - [`im_client::start`] 返回的 [`ChatConnection`] 存在非响应式的 `Stored` 槽里：
//!   连接句柄不参与渲染，只由 UI 与后台线程使用；重新认证时先丢弃旧连接。
//! - `events.into_receiver()` 交给 nsh 的 `spawn` 任务消费：`mpmc_chan::Receiver` 与具体
//!   执行器无关，nsh engine 线程可以直接 `.recv_async().await`。
//! - `generation` 信号记录当前连接代次：旧连接的事件任务在代次变化后忽略事件并退出。

use std::rc::Rc;

use im_client::{ChatConnection, ClientEvent, SendError, start};
use im_protocol::{ChannelInfo, ChannelKind, ChatMessage, RoomInfo, UserInfo};
use nsh_base::{button, input};
use nsh_core::prelude::*;

/// 服务器栏背景。
const C_RAIL: AdaptiveColor = AdaptiveColor::rgb(0x1e1f22, 0x1e1f22);
/// 服务器栏按钮背景。
const C_RAIL_ITEM: AdaptiveColor = AdaptiveColor::rgb(0x313338, 0x313338);
/// 频道栏背景。
const C_SIDEBAR: AdaptiveColor = AdaptiveColor::rgb(0x2b2d31, 0x2b2d31);
/// 主聊天区背景。
const C_MAIN: AdaptiveColor = AdaptiveColor::rgb(0x313338, 0x313338);
/// 输入框背景。
const C_INPUT: AdaptiveColor = AdaptiveColor::rgb(0x383a40, 0x383a40);
/// 当前选中项背景。
const C_SELECTED: AdaptiveColor = AdaptiveColor::rgb(0x404249, 0x404249);
/// 分隔线 / 边框。
const C_BORDER: AdaptiveColor = AdaptiveColor::rgb(0x1e1f22, 0x1e1f22);
/// 主文本颜色。
const C_TEXT: AdaptiveColor = AdaptiveColor::rgb(0xf2f3f5, 0xf2f3f5);
/// 次要文本颜色。
const C_MUTED: AdaptiveColor = AdaptiveColor::rgb(0x949ba4, 0x949ba4);
/// Discord 蓝紫色强调色。
const C_ACCENT: AdaptiveColor = AdaptiveColor::rgb(0x5865f2, 0x5865f2);

/// 应用的 UI 集合（`nsh.json` 的 `"rust": "."`）：`nsh` 生成的 runner 会在 crate 根调用
/// `#[native_module]` 生成的入口 `__nsh_native_module`，并挂载 [`App`] 作为根组件。
#[native_module("mptp-im-demo/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

/// 应用根组件：登录/注册页与 Discord 式主界面。
#[component]
pub fn App() -> impl IntoElement {
    // 让后台事件任务挂在组件自己的 owner 上：组件卸载时任务随之结束。
    let owner = Owner::current();

    // 登录/注册表单。
    let server = signal(String::from("10.0.2.2:7777"));
    let username = signal(String::from(""));
    let password = signal(String::from(""));

    // 连接与认证状态。
    let status = signal(SharedString::from("未连接"));
    let user = signal(Option::<UserInfo>::None);
    let connecting = signal(false);
    let generation = signal(0u64);

    // 房间 / 频道 / 消息状态。
    let rooms = signal(Vec::<RoomInfo>::new());
    let selected_room = signal(Option::<u64>::None);
    let selected_channel = signal(Option::<u64>::None);
    let messages = signal(Vec::<ChatMessage>::new());
    let draft = signal(String::new());

    // 聊天室面板与创建频道表单。
    let room_panel = signal(false);
    let new_room_name = signal(String::new());
    let channel_form = signal(false);
    let new_channel_name = signal(String::new());

    // 非渲染句柄。
    let connection = stored(Option::<ChatConnection>::None);
    let message_list = element_ref();

    // 派生列表。
    let joined_rooms = computed(move || {
        rooms
            .get()
            .into_iter()
            .filter(|room_| room_.joined)
            .collect::<Vec<RoomInfo>>()
    });
    let other_rooms = computed(move || {
        rooms
            .get()
            .into_iter()
            .filter(|room_| !room_.joined)
            .collect::<Vec<RoomInfo>>()
    });
    let selected_room_info = computed(move || {
        let room_id_ = selected_room.get()?;
        rooms.get().into_iter().find(|room_| room_.id == room_id_)
    });
    let selected_channel_info = computed(move || {
        let room_ = selected_room_info.get()?;
        let channel_id_ = selected_channel.get()?;
        room_
            .channels
            .into_iter()
            .find(|channel_| channel_.id == channel_id_)
    });
    let text_channels = computed(move || {
        selected_room_info
            .get()
            .map(|room_| {
                room_
                    .channels
                    .into_iter()
                    .filter(|channel_| channel_.kind == ChannelKind::Text)
                    .collect::<Vec<ChannelInfo>>()
            })
            .unwrap_or_default()
    });
    let voice_channels = computed(move || {
        selected_room_info
            .get()
            .map(|room_| {
                room_
                    .channels
                    .into_iter()
                    .filter(|channel_| channel_.kind == ChannelKind::Voice)
                    .collect::<Vec<ChannelInfo>>()
            })
            .unwrap_or_default()
    });

    // ---- 回调：认证 ----
    let auth_submit: Rc<dyn Fn(bool)> = Rc::new(move |register_: bool| {
        if connecting.get() {
            return;
        }
        let server_text_ = server.get().trim().to_string();
        let username_text_ = username.get().trim().to_string();
        let password_text_ = password.get().to_string();
        if username_text_.is_empty() || password_text_.is_empty() {
            status.set(SharedString::from("请输入用户名与密码"));
            return;
        }
        generation.update(|value_| *value_ = value_.wrapping_add(1u64));
        let my_generation_ = generation.get();
        // 重新认证前先丢弃旧连接。
        let _ = connection.replace(None);
        user.set(None);
        rooms.set(Vec::new());
        selected_room.set(None);
        selected_channel.set(None);
        messages.set(Vec::new());
        room_panel.set(false);
        channel_form.set(false);
        connecting.set(true);
        status.set(SharedString::from(format!("正在连接 {server_text_}…")));

        let (chat_connection_, events_) = match start(server_text_.clone()) {
            Ok(pair_) => pair_,
            Err(error_) => {
                connecting.set(false);
                status.set(SharedString::from(format!("连接失败：{error_}")));
                return;
            }
        };
        let submit_result_ = if register_ {
            chat_connection_.register(username_text_, password_text_)
        } else {
            chat_connection_.login(username_text_, password_text_)
        };
        if let Err(error_) = submit_result_ {
            connecting.set(false);
            status.set(SharedString::from(format!("提交认证失败：{error_}")));
            return;
        }
        let _ = connection.replace(Some(chat_connection_));
        let receiver_ = events_.into_receiver();
        owner.run(|| {
            spawn(async move {
                while let Ok(event_) = receiver_.recv_async().await {
                    if generation.get() != my_generation_ {
                        break;
                    }
                    match event_ {
                        ClientEvent::Connected => {
                            status.set(SharedString::from("已连接，正在认证…"));
                        }
                        ClientEvent::Authenticated(user_) => {
                            connecting.set(false);
                            password.set(String::new());
                            status.set(SharedString::from(format!("已登录：{}", user_.username)));
                            user.set(Some(user_));
                        }
                        ClientEvent::RoomsUpdated(list_) => {
                            rooms.set(list_);
                            let list_now_ = rooms.get();
                            let selected_room_now_ = selected_room.get();
                            let room_valid_ = selected_room_now_.is_some_and(|room_id_| {
                                list_now_
                                    .iter()
                                    .any(|room_| room_.id == room_id_ && room_.joined)
                            });
                            if !room_valid_ {
                                if selected_room_now_.is_some() {
                                    let _ = connection.with(|slot_| {
                                        slot_.as_ref().map(|c_| c_.unwatch_channel())
                                    });
                                }
                                let first_joined_ =
                                    list_now_.iter().find(|room_| room_.joined).map(|room_| room_.id);
                                selected_room.set(first_joined_);
                                selected_channel.set(None);
                                messages.set(Vec::new());
                            }
                            let room_now_ = selected_room
                                .get()
                                .and_then(|room_id_| list_now_.iter().find(|room_| room_.id == room_id_))
                                .cloned();
                            let channel_now_ = selected_channel.get();
                            let channel_valid_ = channel_now_.is_some_and(|channel_id_| {
                                room_now_.as_ref().is_some_and(|room_| {
                                    room_.channels.iter().any(|c_| c_.id == channel_id_)
                                })
                            });
                            if !channel_valid_ {
                                if channel_now_.is_some() {
                                    let _ = connection.with(|slot_| {
                                        slot_.as_ref().map(|c_| c_.unwatch_channel())
                                    });
                                }
                                selected_channel.set(None);
                                messages.set(Vec::new());
                            }
                        }
                        ClientEvent::ChannelSubscribed { room_id, channel_id } => {
                            let channel_name_ = rooms
                                .get()
                                .into_iter()
                                .find(|room_| room_.id == room_id)
                                .and_then(|room_| {
                                    room_.channels
                                        .into_iter()
                                        .find(|c_| c_.id == channel_id)
                                        .map(|c_| c_.name)
                                })
                                .unwrap_or_else(|| channel_id.to_string());
                            status.set(SharedString::from(format!("已进入 #{channel_name_}")));
                        }
                        ClientEvent::Message(message_) => {
                            if selected_room.get() == Some(message_.room_id)
                                && selected_channel.get() == Some(message_.channel_id)
                            {
                                messages.update(|list_| list_.push(message_));
                                message_list.scroll_to_end(false);
                            }
                        }
                        ClientEvent::LoggedOut => {
                            connecting.set(false);
                            user.set(None);
                            rooms.set(Vec::new());
                            selected_room.set(None);
                            selected_channel.set(None);
                            messages.set(Vec::new());
                            room_panel.set(false);
                            channel_form.set(false);
                            status.set(SharedString::from("已注销"));
                        }
                        ClientEvent::Error(detail_) => {
                            connecting.set(false);
                            status.set(SharedString::from(format!("错误：{detail_}")));
                        }
                        ClientEvent::Disconnected => {
                            connecting.set(false);
                            user.set(None);
                            rooms.set(Vec::new());
                            selected_room.set(None);
                            selected_channel.set(None);
                            messages.set(Vec::new());
                            let _ = connection.replace(None);
                            status.set(SharedString::from("连接已断开"));
                        }
                    }
                }
                if generation.get() == my_generation_ {
                    connecting.set(false);
                }
            });
        });
    });

    // ---- 回调：房间与频道 ----
    let select_room: Rc<dyn Fn(u64)> = Rc::new(move |room_id_: u64| {
        if selected_room.get() == Some(room_id_) {
            return;
        }
        let _ = connection.with(|slot_| slot_.as_ref().map(|c_| c_.unwatch_channel()));
        selected_room.set(Some(room_id_));
        selected_channel.set(None);
        messages.set(Vec::new());
        channel_form.set(false);
        room_panel.set(false);
    });

    let select_channel: Rc<dyn Fn(u64, u64, ChannelKind)> =
        Rc::new(move |room_id_: u64, channel_id_: u64, kind_: ChannelKind| {
            if kind_ == ChannelKind::Voice {
                status.set(SharedString::from(
                    "语音频道暂未实现，仅作为硬实时对标目标",
                ));
                return;
            }
            if selected_room.get() != Some(room_id_) || selected_channel.get() != Some(channel_id_) {
                selected_room.set(Some(room_id_));
                selected_channel.set(Some(channel_id_));
                messages.set(Vec::new());
            }
            let result_ = connection.with(|slot_| {
                slot_
                    .as_ref()
                    .map(|c_| c_.watch_channel(room_id_, channel_id_))
            });
            match result_ {
                Some(Ok(())) => status.set(SharedString::from("正在进入频道…")),
                Some(Err(error_)) => {
                    status.set(SharedString::from(format!("进入频道失败：{error_}")))
                }
                None => status.set(SharedString::from("尚未连接")),
            }
        });

    let send_now: Rc<dyn Fn()> = Rc::new(move || {
        let text_ = draft.get().trim().to_string();
        if text_.is_empty() {
            return;
        }
        if selected_channel.get().is_none() {
            status.set(SharedString::from("请先选择一个文字频道"));
            return;
        }
        let result_ = connection.with(|slot_| slot_.as_ref().map(|c_| c_.send_message(text_.clone())));
        match result_ {
            Some(Ok(())) => draft.set(String::new()),
            Some(Err(SendError::Closed)) => status.set(SharedString::from("发送失败：连接已关闭")),
            Some(Err(SendError::Busy)) => status.set(SharedString::from("发送失败：队列已满，请稍后重试")),
            None => status.set(SharedString::from("尚未连接")),
        }
    });

    let logout: Rc<dyn Fn()> = Rc::new(move || {
        let result_ = connection.with(|slot_| slot_.as_ref().map(|c_| c_.logout()));
        match result_ {
            Some(Ok(())) => status.set(SharedString::from("正在注销…")),
            Some(Err(error_)) => status.set(SharedString::from(format!("注销失败：{error_}"))),
            None => status.set(SharedString::from("尚未连接")),
        }
    });

    let toggle_room_panel: Rc<dyn Fn()> = Rc::new(move || {
        room_panel.update(|open_| *open_ = !*open_);
    });

    let close_room_panel: Rc<dyn Fn()> = Rc::new(move || {
        room_panel.set(false);
    });

    let create_room: Rc<dyn Fn()> = Rc::new(move || {
        let name_ = new_room_name.get().trim().to_string();
        if name_.is_empty() {
            status.set(SharedString::from("请输入聊天室名称"));
            return;
        }
        let result_ = connection.with(|slot_| slot_.as_ref().map(|c_| c_.create_room(name_.clone())));
        match result_ {
            Some(Ok(())) => {
                new_room_name.set(String::new());
                status.set(SharedString::from("正在创建聊天室…"));
            }
            Some(Err(error_)) => status.set(SharedString::from(format!("创建失败：{error_}"))),
            None => status.set(SharedString::from("尚未连接")),
        }
    });

    let join_room: Rc<dyn Fn(u64)> = Rc::new(move |room_id_: u64| {
        let result_ = connection.with(|slot_| slot_.as_ref().map(|c_| c_.join_room(room_id_)));
        match result_ {
            Some(Ok(())) => status.set(SharedString::from("正在加入聊天室…")),
            Some(Err(error_)) => status.set(SharedString::from(format!("加入失败：{error_}"))),
            None => status.set(SharedString::from("尚未连接")),
        }
    });

    let leave_room: Rc<dyn Fn(u64)> = Rc::new(move |room_id_: u64| {
        if selected_room.get() == Some(room_id_) {
            let _ = connection.with(|slot_| slot_.as_ref().map(|c_| c_.unwatch_channel()));
        }
        let result_ = connection.with(|slot_| slot_.as_ref().map(|c_| c_.leave_room(room_id_)));
        match result_ {
            Some(Ok(())) => status.set(SharedString::from("正在离开聊天室…")),
            Some(Err(error_)) => status.set(SharedString::from(format!("离开失败：{error_}"))),
            None => status.set(SharedString::from("尚未连接")),
        }
    });

    let create_channel: Rc<dyn Fn(ChannelKind)> = Rc::new(move |kind_: ChannelKind| {
        let Some(room_id_) = selected_room.get() else {
            status.set(SharedString::from("请先选择聊天室"));
            return;
        };
        let name_ = new_channel_name.get().trim().to_string();
        if name_.is_empty() {
            status.set(SharedString::from("请输入频道名称"));
            return;
        }
        let result_ = connection.with(|slot_| {
            slot_
                .as_ref()
                .map(|c_| c_.create_channel(room_id_, name_.clone(), kind_))
        });
        match result_ {
            Some(Ok(())) => {
                new_channel_name.set(String::new());
                channel_form.set(false);
                status.set(SharedString::from("正在创建频道…"));
            }
            Some(Err(error_)) => status.set(SharedString::from(format!("创建频道失败：{error_}"))),
            None => status.set(SharedString::from("尚未连接")),
        }
    });

    let toggle_channel_form: Rc<dyn Fn()> = Rc::new(move || {
        channel_form.update(|open_| *open_ = !*open_);
    });

    // ---- 登录/注册页 ----
    let auth_login_1 = Rc::clone(&auth_submit);
    let auth_register_1 = Rc::clone(&auth_submit);
    let server_input_ = server;
    let username_input_ = username;
    let password_input_ = password;
    let login_view = move || {
        let do_login_ = Rc::clone(&auth_login_1);
        let do_register_ = Rc::clone(&auth_register_1);
        view()
            .size_full()
            .flex_col()
            .items_center()
            .justify_center()
            .bg(C_MAIN)
            .p_6()
            .gap_3()
            .child(
                text("MPTP IM")
                    .text_size(px(28.0))
                    .text_color(C_TEXT),
            )
            .child(
                text("Discord 式多频道聊天 · compio + abs_art + mpmc-chan")
                    .text_size(px(12.0))
                    .text_color(C_MUTED),
            )
            .child(
                view()
                    .w(px(320.0))
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .rounded(px(8.0))
                    .bg(C_SIDEBAR)
                    .child(
                        text("服务器地址")
                            .text_size(px(12.0))
                            .text_color(C_MUTED),
                    )
                    .child(
                        input()
                            .value(server_input_)
                            .placeholder("10.0.2.2:7777")
                            .px_3()
                            .py_2()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(C_BORDER)
                            .bg(C_INPUT)
                            .text_color(C_TEXT)
                            .placeholder_color(color(C_MUTED))
                            .on_change(move |text_: &str| server_input_.set(text_.to_string())),
                    )
                    .child(
                        text("用户名")
                            .text_size(px(12.0))
                            .text_color(C_MUTED),
                    )
                    .child(
                        input()
                            .value(username_input_)
                            .placeholder("alice")
                            .px_3()
                            .py_2()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(C_BORDER)
                            .bg(C_INPUT)
                            .text_color(C_TEXT)
                            .placeholder_color(color(C_MUTED))
                            .on_change(move |text_: &str| username_input_.set(text_.to_string())),
                    )
                    .child(
                        text("密码")
                            .text_size(px(12.0))
                            .text_color(C_MUTED),
                    )
                    .child(
                        input()
                            .value(password_input_)
                            .placeholder("至少 8 个字符")
                            .masked(true)
                            .px_3()
                            .py_2()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(C_BORDER)
                            .bg(C_INPUT)
                            .text_color(C_TEXT)
                            .placeholder_color(color(C_MUTED))
                            .on_change(move |text_: &str| password_input_.set(text_.to_string())),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(action_button_("登录", true, move || do_login_(false)))
                            .child(action_button_("注册", false, move || do_register_(true))),
                    )
                    .child(
                        text(move || status.get())
                            .text_size(px(12.0))
                            .text_color(C_MUTED)
                            .whitespace_normal(),
                    ),
            );
    };

    // ---- 主界面 ----
    let select_room_rail = Rc::clone(&select_room);
    let select_channel_sidebar = Rc::clone(&select_channel);
    let send_now_input = Rc::clone(&send_now);
    let send_now_button = Rc::clone(&send_now);
    let logout_button = Rc::clone(&logout);
    let toggle_panel_rail = Rc::clone(&toggle_room_panel);
    let toggle_panel_header = Rc::clone(&toggle_room_panel);
    let close_panel_ = Rc::clone(&close_room_panel);
    let create_room_panel = Rc::clone(&create_room);
    let join_room_panel = Rc::clone(&join_room);
    let leave_room_panel = Rc::clone(&leave_room);
    let create_channel_sidebar = Rc::clone(&create_channel);
    let toggle_channel_sidebar = Rc::clone(&toggle_channel_form);
    let new_room_name_input = new_room_name;
    let new_channel_name_input = new_channel_name;
    let main_view = move || {
        let select_room_row = Rc::clone(&select_room_rail);
        let select_channel_text_row = Rc::clone(&select_channel_sidebar);
        let select_channel_voice_row = Rc::clone(&select_channel_sidebar);
        let send_input_ = Rc::clone(&send_now_input);
        let send_button_ = Rc::clone(&send_now_button);
        let logout_ = Rc::clone(&logout_button);
        let toggle_panel_rail_ = Rc::clone(&toggle_panel_rail);
        let toggle_panel_header_ = Rc::clone(&toggle_panel_header);
        let close_panel_2 = Rc::clone(&close_panel_);
        let create_room_2 = Rc::clone(&create_room_panel);
        let join_room_2 = Rc::clone(&join_room_panel);
        let leave_room_2 = Rc::clone(&leave_room_panel);
        let create_text_2 = Rc::clone(&create_channel_sidebar);
        let create_voice_2 = Rc::clone(&create_channel_sidebar);
        let toggle_channel_2 = Rc::clone(&toggle_channel_sidebar);

        // 左侧服务器栏：已加入的聊天室首字母 + 打开聊天室面板的 `+`。
        let server_rail = view()
            .w(px(56.0))
            .h_full()
            .bg(C_RAIL)
            .flex_col()
            .items_center()
            .gap_2()
            .py_2()
            .child(each(
                joined_rooms,
                |room_| room_.id,
                move |room_, _index| {
                    let select_row_ = Rc::clone(&select_room_row);
                    view()
                        .w(px(40.0))
                        .h(px(40.0))
                        .rounded(px(12.0))
                        .items_center()
                        .justify_center()
                        .bg(move || {
                            if selected_room.get() == Some(room_.get().id) {
                                C_ACCENT
                            } else {
                                C_RAIL_ITEM
                            }
                        })
                        .on_press(move || select_row_(room_.get().id))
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
                            .text_color(C_TEXT),
                        )
                },
            ))
            .child(
                view()
                    .w(px(40.0))
                    .h(px(40.0))
                    .rounded(px(12.0))
                    .items_center()
                    .justify_center()
                    .bg(C_RAIL_ITEM)
                    .on_press(move || toggle_panel_rail_())
                    .child(text("+").text_size(px(18.0)).text_color(C_TEXT)),
            );

        // 中间频道栏：房间名、频道分组、创建频道、当前用户与注销。
        let channel_sidebar = view()
            .w(px(160.0))
            .h_full()
            .bg(C_SIDEBAR)
            .flex_col()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(10.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(C_BORDER)
                    .child(
                        text(move || {
                            selected_room_info
                                .get()
                                .map(|room_| room_.name)
                                .unwrap_or_else(|| "未选择聊天室".to_string())
                        })
                        .text_size(px(14.0))
                        .text_color(C_TEXT),
                    )
                    .child(
                        view()
                            .px(px(4.0))
                            .rounded(px(4.0))
                            .bg(C_INPUT)
                            .on_press(move || toggle_channel_2())
                            .child(text("+").text_size(px(15.0)).text_color(C_TEXT)),
                    ),
            )
            .child(when(
                move || channel_form.get(),
                move || {
                    let create_text_ = Rc::clone(&create_text_2);
                    let create_voice_ = Rc::clone(&create_voice_2);
                    view()
                        .flex_col()
                        .gap_1()
                        .p_2()
                        .bg(C_SIDEBAR)
                        .child(
                            input()
                                .value(new_channel_name_input)
                                .placeholder("频道名称")
                                .px_2()
                                .py_1()
                                .rounded(px(4.0))
                                .border_1()
                                .border_color(C_BORDER)
                                .bg(C_INPUT)
                                .text_color(C_TEXT)
                                .placeholder_color(color(C_MUTED))
                                .on_change(move |text_: &str| {
                                    new_channel_name_input.set(text_.to_string())
                                }),
                        )
                        .child(
                            view()
                                .flex_row()
                                .gap_1()
                                .child(action_button_("文字", true, move || {
                                    create_text_(ChannelKind::Text)
                                }))
                                .child(action_button_("语音", false, move || {
                                    create_voice_(ChannelKind::Voice)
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
                            .text_color(C_MUTED),
                    )
                    .child(each(
                        text_channels,
                        |channel_| channel_.id,
                        move |channel_, _index| {
                            let select_row_ = Rc::clone(&select_channel_text_row);
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .px(px(6.0))
                                .py(px(5.0))
                                .rounded(px(4.0))
                                .bg(move || {
                                    if selected_channel.get() == Some(channel_.get().id) {
                                        C_SELECTED
                                    } else {
                                        C_SIDEBAR
                                    }
                                })
                                .on_press(move || {
                                    if let Some(room_id_) = selected_room.get() {
                                        let channel_now_ = channel_.get();
                                        select_row_(
                                            room_id_,
                                            channel_now_.id,
                                            channel_now_.kind,
                                        );
                                    }
                                })
                                .child(text("#").text_size(px(12.0)).text_color(C_MUTED))
                                .child(
                                    text(move || channel_.get().name)
                                        .text_size(px(13.0))
                                        .text_color(C_TEXT),
                                )
                        },
                    ))
                    .child(
                        text("语音频道")
                            .text_size(px(11.0))
                            .text_color(C_MUTED)
                            .pt(px(6.0)),
                    )
                    .child(each(
                        voice_channels,
                        |channel_| channel_.id,
                        move |channel_, _index| {
                            let select_row_ = Rc::clone(&select_channel_voice_row);
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .px(px(6.0))
                                .py(px(5.0))
                                .rounded(px(4.0))
                                .on_press(move || {
                                    if let Some(room_id_) = selected_room.get() {
                                        let channel_now_ = channel_.get();
                                        select_row_(
                                            room_id_,
                                            channel_now_.id,
                                            channel_now_.kind,
                                        );
                                    }
                                })
                                .child(text("🔊").text_size(px(12.0)).text_color(C_MUTED))
                                .child(
                                    text(move || channel_.get().name)
                                        .text_size(px(13.0))
                                        .text_color(C_MUTED),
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
                    .border_color(C_BORDER)
                    .child(
                        text(move || {
                            user.get()
                                .map(|user_| user_.username)
                                .unwrap_or_else(|| String::from("未登录"))
                        })
                        .text_size(px(12.0))
                        .text_color(C_TEXT),
                    )
                    .child(action_button_("注销", false, move || logout_())),
            );

        // 右侧：聊天室面板或聊天区。
        let panel_then = {
            let close_panel_ = Rc::clone(&close_panel_2);
            let create_room_ = Rc::clone(&create_room_2);
            let join_room_ = Rc::clone(&join_room_2);
            let leave_room_ = Rc::clone(&leave_room_2);
            move || {
                let close_panel_3 = Rc::clone(&close_panel_);
                let create_room_3 = Rc::clone(&create_room_);
                let join_room_3 = Rc::clone(&join_room_);
                let leave_room_3 = Rc::clone(&leave_room_);
                view()
                    .flex_1()
                    .w_full()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .bg(C_MAIN)
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                text("加入或创建聊天室")
                                    .text_size(px(18.0))
                                    .text_color(C_TEXT),
                            )
                            .child(action_button_("关闭", false, move || close_panel_3())),
                    )
                    .child(
                        view()
                            .flex_col()
                            .gap_2()
                            .child(
                                text("创建新聊天室")
                                    .text_size(px(12.0))
                                    .text_color(C_MUTED),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        input()
                                            .flex_1()
                                            .value(new_room_name_input)
                                            .placeholder("聊天室名称")
                                            .px_3()
                                            .py_2()
                                            .rounded(px(4.0))
                                            .border_1()
                                            .border_color(C_BORDER)
                                            .bg(C_INPUT)
                                            .text_color(C_TEXT)
                                            .placeholder_color(color(C_MUTED))
                                            .on_change(move |text_: &str| {
                                                new_room_name_input.set(text_.to_string())
                                            }),
                                    )
                                    .child(action_button_("创建", true, move || {
                                        create_room_3()
                                    })),
                            ),
                    )
                    .child(
                        text("可加入的聊天室")
                            .text_size(px(12.0))
                            .text_color(C_MUTED),
                    )
                    .child(each(
                        other_rooms,
                        |room_| room_.id,
                        move |room_, _index| {
                            let join_ = Rc::clone(&join_room_3);
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .px(px(8.0))
                                .py(px(6.0))
                                .rounded(px(4.0))
                                .bg(C_SIDEBAR)
                                .child(
                                    text(move || room_.get().name)
                                        .text_size(px(13.0))
                                        .text_color(C_TEXT),
                                )
                                .child(action_button_("加入", true, move || {
                                    join_(room_.get().id)
                                }))
                        },
                    ))
                    .child(
                        text("已加入的聊天室")
                            .text_size(px(12.0))
                            .text_color(C_MUTED),
                    )
                    .child(each(
                        joined_rooms,
                        |room_| room_.id,
                        move |room_, _index| {
                            let leave_ = Rc::clone(&leave_room_3);
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .px(px(8.0))
                                .py(px(6.0))
                                .rounded(px(4.0))
                                .bg(C_SIDEBAR)
                                .child(
                                    text(move || room_.get().name)
                                        .text_size(px(13.0))
                                        .text_color(C_TEXT),
                                )
                                .child(action_button_("离开", false, move || {
                                    leave_(room_.get().id)
                                }))
                        },
                    ))
            }
        };

        let chat_then = {
            let send_input_ = Rc::clone(&send_input_);
            let send_button_ = Rc::clone(&send_button_);
            let toggle_panel_header_ = Rc::clone(&toggle_panel_header_);
            move || {
                let send_input_2 = Rc::clone(&send_input_);
                let send_button_2 = Rc::clone(&send_button_);
                let toggle_panel_header_2 = Rc::clone(&toggle_panel_header_);
                view()
                    .flex_1()
                    .flex_col()
                    .w_full()
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .px(px(12.0))
                            .py(px(10.0))
                            .border_b_1()
                            .border_color(C_BORDER)
                            .child(
                                text(move || {
                                    selected_channel_info
                                        .get()
                                        .map(|channel_| format!("# {}", channel_.name))
                                        .unwrap_or_else(|| String::from("选择一个文字频道"))
                                })
                                .text_size(px(16.0))
                                .text_color(C_TEXT),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        text(move || status.get())
                                            .text_size(px(11.0))
                                            .text_color(C_MUTED),
                                    )
                                    .child(action_button_("聊天室", false, move || {
                                        toggle_panel_header_2()
                                    })),
                            ),
                    )
                    .child(
                        view()
                            .flex_1()
                            .w_full()
                            .overflow_hidden()
                            .child(
                                scroll()
                                    .flex_1()
                                    .w_full()
                                    .element_ref(&message_list)
                                    .p_3()
                                    .child(
                                        view()
                                            .flex_col()
                                            .gap_2()
                                            .w_full()
                                            .child(each(
                                                messages,
                                                |message_| {
                                                    (
                                                        message_.room_id,
                                                        message_.channel_id,
                                                        message_.seq,
                                                    )
                                                },
                                                move |message_, _index| {
                                                    view()
                                                        .flex_row()
                                                        .items_start()
                                                        .gap_2()
                                                        .w_full()
                                                        .child(
                                                            text(move || {
                                                                message_.get().sender
                                                            })
                                                            .text_size(px(14.0))
                                                            .text_color(C_ACCENT),
                                                        )
                                                        .child(
                                                            text(move || message_.get().text)
                                                                .flex_1()
                                                                .text_size(px(14.0))
                                                                .text_color(C_TEXT)
                                                                .whitespace_normal(),
                                                        )
                                                },
                                            ))
                                            .child(when(
                                                move || messages.get().is_empty(),
                                                || {
                                                    text("还没有消息，选择一个文字频道并打个招呼吧")
                                                        .text_size(px(13.0))
                                                        .text_color(C_MUTED)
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
                                input()
                                    .flex_1()
                                    .value(draft)
                                    .placeholder("输入消息")
                                    .px_3()
                                    .py_2()
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(C_BORDER)
                                    .bg(C_INPUT)
                                    .text_color(C_TEXT)
                                    .placeholder_color(color(C_MUTED))
                                    .on_change(move |text_: &str| draft.set(text_.to_string()))
                                    .on_submit(move |_: &str| send_input_2()),
                            )
                            .child(action_button_("发送", true, move || send_button_2())),
                    )
            }
        };

        let chat_area = view()
            .flex_1()
            .h_full()
            .bg(C_MAIN)
            .flex_col()
            .child(
                when(move || room_panel.get(), panel_then).otherwise(chat_then),
            );

        view()
            .size_full()
            .flex_row()
            .bg(C_RAIL)
            .child(server_rail)
            .child(channel_sidebar)
            .child(chat_area)
    };

    view()
        .size_full()
        .bg(C_MAIN)
        .text_color(C_TEXT)
        .flex_col()
        .child(
            when(move || user.get().is_none(), login_view).otherwise(main_view),
        )
}

/// 一个统一样式的文本按钮：主按钮用 Discord 蓝紫色，次按钮用输入框色。
fn action_button_(
    label_: &'static str,
    primary_: bool,
    on_press_: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .px(px(12.0))
        .py(px(7.0))
        .rounded(px(4.0))
        .bg(if primary_ { C_ACCENT } else { C_INPUT })
        .on_press(move || on_press_())
        .child(
            text(label_)
                .text_size(px(13.0))
                .text_color(C_TEXT),
        )
}
