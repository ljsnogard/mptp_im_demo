//! 应用的共享状态与动作。
//!
//! 这里的 [`AppState`] 是 Android 与 Linux 桌面两套 UI 共用的唯一状态源：
//! 认证、连接、房间/频道选择、消息、草稿与所有 UI 动作都集中在这里。
//! Shell 与 feature 模块只负责读取这些信号并调用动作方法，避免平台壳各自
//! 维护一份状态或复制网络逻辑。
//!
//! # 状态与生命周期
//!
//! - [`im_client::start`] 返回的 [`ChatConnection`] 存在非响应式的 `Stored` 槽里：
//!   连接句柄不参与渲染，只由 UI 与后台线程使用；重新认证时先丢弃旧连接。
//! - `events.into_receiver()` 交给 nsh 的 `spawn` 任务消费：`mpmc_chan::Receiver` 与具体
//!   执行器无关，nsh engine 线程可以直接 `.recv_async().await`。
//! - `generation` 信号记录当前连接代次：旧连接的事件任务在代次变化后忽略事件并退出。

use im_client::{
    ChatConnection, ClientBump, ClientEvent, SendError, Socks5Proxy, StartOptions,
    start_with_options,
};
use im_protocol::{ChannelInfo, ChannelKind, ChatMessage, RoomInfo, UserInfo};
use nsh_core::prelude::*;

/// 一个 nsh 应用实例共享的全部状态与动作。
///
/// 所有字段都是 `Copy` 的响应式句柄，因此 Shell、feature 视图和事件回调
/// 可以直接按值捕获；网络连接句柄放在 `Stored` 中，不参与渲染。
#[derive(Clone, Copy)]
pub(crate) struct AppState {
    /// 后台事件任务挂靠的 owner：根组件卸载时任务随之结束。
    owner: Owner,
    /// 登录/注册表单。
    pub(crate) server: Signal<String>,
    /// 可选的 SOCKS5 代理。
    pub(crate) proxy: Signal<String>,
    /// 用户名输入。
    pub(crate) username: Signal<String>,
    /// 密码输入。
    pub(crate) password: Signal<String>,
    /// 连接、认证与频道订阅的提示文本。
    pub(crate) status: Signal<SharedString>,
    /// 当前提示是否为错误（用于错误颜色）。
    pub(crate) status_error: Signal<bool>,
    /// 最近一次错误详情，连接断开时用于保留失败原因。
    last_error: Signal<Option<String>>,
    /// 当前认证动作是注册还是登录（`None` 表示没有进行中的认证）。
    pending_register: Signal<Option<bool>>,
    /// 当前登录用户。
    pub(crate) user: Signal<Option<UserInfo<ClientBump>>>,
    /// 是否正在连接/认证。
    pub(crate) connecting: Signal<bool>,
    /// 当前连接代次，用于丢弃旧连接的事件。
    generation: Signal<u64>,
    /// 所有房间（含已加入与未加入）。
    pub(crate) rooms: Signal<Vec<RoomInfo<ClientBump>>>,
    /// 当前选中的房间。
    pub(crate) selected_room: Signal<Option<u64>>,
    /// 当前选中的文字频道。
    pub(crate) selected_channel: Signal<Option<u64>>,
    /// 当前频道的消息列表。
    pub(crate) messages: Signal<Vec<ChatMessage<ClientBump>>>,
    /// 消息输入框草稿。
    pub(crate) draft: Signal<String>,
    /// 聊天室面板是否打开。
    pub(crate) room_panel: Signal<bool>,
    /// 新聊天室名称。
    pub(crate) new_room_name: Signal<String>,
    /// 创建频道表单是否打开。
    pub(crate) channel_form: Signal<bool>,
    /// 新频道名称。
    pub(crate) new_channel_name: Signal<String>,
    /// 连接句柄；不参与渲染。
    connection: Stored<Option<ChatConnection>>,
    /// 消息滚动区，用于收到新消息后滚到底部。
    pub(crate) message_list: ElementRef,
    /// 已加入的房间。
    pub(crate) joined_rooms: Memo<Vec<RoomInfo<ClientBump>>>,
    /// 未加入的房间。
    pub(crate) other_rooms: Memo<Vec<RoomInfo<ClientBump>>>,
    /// 当前选中房间的完整信息。
    pub(crate) selected_room_info: Memo<Option<RoomInfo<ClientBump>>>,
    /// 当前选中频道的完整信息。
    pub(crate) selected_channel_info: Memo<Option<ChannelInfo<ClientBump>>>,
    /// 当前房间的文字频道。
    pub(crate) text_channels: Memo<Vec<ChannelInfo<ClientBump>>>,
    /// 当前房间的语音频道。
    pub(crate) voice_channels: Memo<Vec<ChannelInfo<ClientBump>>>,
}

impl AppState {
    /// 在当前组件 owner 下创建全部信号、派生值与共享动作。
    pub(crate) fn new_() -> Self {
        let owner = Owner::current();
        // Android 模拟器通过 10.0.2.2 访问宿主机；桌面直接访问回环地址。
        let default_server_ = if is_desktop() {
            "127.0.0.1:7777"
        } else {
            "10.0.2.2:7777"
        };
        let server = signal(String::from(default_server_));
        let proxy = signal(String::new());
        let username = signal(String::new());
        let password = signal(String::new());
        let status = signal(SharedString::from("未连接"));
        let status_error = signal(false);
        let last_error = signal(Option::<String>::None);
        let pending_register = signal(Option::<bool>::None);
        let user = signal(Option::<UserInfo<ClientBump>>::None);
        let connecting = signal(false);
        let generation = signal(0u64);
        let rooms = signal(Vec::<RoomInfo<ClientBump>>::new());
        let selected_room = signal(Option::<u64>::None);
        let selected_channel = signal(Option::<u64>::None);
        let messages = signal(Vec::<ChatMessage<ClientBump>>::new());
        let draft = signal(String::new());
        let room_panel = signal(false);
        let new_room_name = signal(String::new());
        let channel_form = signal(false);
        let new_channel_name = signal(String::new());
        let connection = stored(Option::<ChatConnection>::None);
        let message_list = element_ref();

        let joined_rooms = computed(move || {
            rooms
                .get()
                .into_iter()
                .filter(|room_| room_.joined)
                .collect::<Vec<RoomInfo<ClientBump>>>()
        });
        let other_rooms = computed(move || {
            rooms
                .get()
                .into_iter()
                .filter(|room_| !room_.joined)
                .collect::<Vec<RoomInfo<ClientBump>>>()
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
                        .collect::<Vec<ChannelInfo<ClientBump>>>()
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
                        .collect::<Vec<ChannelInfo<ClientBump>>>()
                })
                .unwrap_or_default()
        });

        AppState {
            owner,
            server,
            proxy,
            username,
            password,
            status,
            status_error,
            last_error,
            pending_register,
            user,
            connecting,
            generation,
            rooms,
            selected_room,
            selected_channel,
            messages,
            draft,
            room_panel,
            new_room_name,
            channel_form,
            new_channel_name,
            connection,
            message_list,
            joined_rooms,
            other_rooms,
            selected_room_info,
            selected_channel_info,
            text_channels,
            voice_channels,
        }
    }

    /// 提交登录或注册。
    pub(crate) fn auth_submit(self, register_: bool) {
        if self.connecting.get() {
            self.status_error.set(false);
            self.status
                .set(SharedString::from("正在连接服务器，请稍候…"));
            return;
        }
        let server_text_ = self.server.get().trim().to_string();
        let username_text_ = self.username.get().trim().to_string();
        let password_text_ = self.password.get().to_string();
        let missing_username_ = username_text_.is_empty();
        let missing_password_ = password_text_.is_empty();
        if missing_username_ || missing_password_ {
            self.status_error.set(true);
            let message_ = match (missing_username_, missing_password_) {
                (true, true) => "请输入用户名和密码",
                (true, false) => "请输入用户名",
                (false, true) => "请输入密码",
                (false, false) => "请输入用户名和密码",
            };
            self.status.set(SharedString::from(message_));
            return;
        }
        let proxy_ = match Socks5Proxy::parse(self.proxy.get().trim()) {
            Ok(proxy_) => proxy_,
            Err(error_) => {
                self.status_error.set(true);
                self.status.set(SharedString::from(error_.to_string()));
                return;
            }
        };
        self.generation
            .update(|value_| *value_ = value_.wrapping_add(1u64));
        let my_generation_ = self.generation.get();
        // 重新认证前先丢弃旧连接。
        let _ = self.connection.replace(None);
        self.reset_session_();
        self.status_error.set(false);
        self.last_error.set(None);
        self.pending_register.set(Some(register_));
        self.connecting.set(true);
        let proxy_note_ = proxy_
            .as_ref()
            .map(|proxy_| format!("（经 SOCKS5 代理 {}:{}）", proxy_.host, proxy_.port))
            .unwrap_or_default();
        self.status.set(SharedString::from(format!(
            "正在连接 {server_text_}{proxy_note_}…"
        )));
        let options_ = match proxy_ {
            Some(proxy_) => StartOptions::new().socks5(proxy_),
            None => StartOptions::new(),
        };

        let (chat_connection_, events_) = match start_with_options(server_text_, options_) {
            Ok(pair_) => pair_,
            Err(error_) => {
                self.connecting.set(false);
                self.pending_register.set(None);
                self.status_error.set(true);
                let detail_ = format!("连接失败：{error_}");
                self.last_error.set(Some(detail_.clone()));
                self.status.set(SharedString::from(detail_));
                return;
            }
        };
        let submit_result_ = if register_ {
            chat_connection_.register(username_text_, password_text_)
        } else {
            chat_connection_.login(username_text_, password_text_)
        };
        if let Err(error_) = submit_result_ {
            self.connecting.set(false);
            self.pending_register.set(None);
            self.status_error.set(true);
            let detail_ = format!("提交认证失败：{error_}");
            self.status.set(SharedString::from(detail_));
            return;
        }
        let _ = self.connection.replace(Some(chat_connection_));
        let receiver_ = events_.into_receiver();
        self.owner.run(|| {
            spawn(async move {
                while let Ok(event_) = receiver_.recv_async().await {
                    if self.generation.get() != my_generation_ {
                        break;
                    }
                    self.handle_event_(event_);
                }
                if self.generation.get() == my_generation_ {
                    self.connecting.set(false);
                    self.pending_register.set(None);
                }
            });
        });
    }

    /// 清空当前会话相关的界面状态，但保留连接句柄本身。
    fn reset_session_(self) {
        self.user.set(None);
        self.rooms.set(Vec::new());
        self.selected_room.set(None);
        self.selected_channel.set(None);
        self.messages.set(Vec::new());
        self.room_panel.set(false);
        self.channel_form.set(false);
    }

    /// 处理后台 `im_client` 事件，更新共享状态。
    fn handle_event_(self, event_: ClientEvent) {
        match event_ {
            ClientEvent::Connected => {
                self.status_error.set(false);
                let action_ = match self.pending_register.get() {
                    Some(true) => "注册",
                    Some(false) => "登录",
                    None => "认证",
                };
                self.status
                    .set(SharedString::from(format!("已连接服务器，正在{action_}…")));
            }
            ClientEvent::Authenticated(user_) => {
                self.connecting.set(false);
                self.pending_register.set(None);
                self.status_error.set(false);
                self.last_error.set(None);
                self.password.set(String::new());
                self.status
                    .set(SharedString::from(format!("已登录：{}", user_.username)));
                self.user.set(Some(user_));
            }
            ClientEvent::RoomsUpdated(list_) => {
                self.status_error.set(false);
                self.last_error.set(None);
                self.rooms.set(list_);
                let list_now_ = self.rooms.get();
                let selected_room_now_ = self.selected_room.get();
                let room_valid_ = selected_room_now_.is_some_and(|room_id_| {
                    list_now_
                        .iter()
                        .any(|room_| room_.id == room_id_ && room_.joined)
                });
                if !room_valid_ {
                    if selected_room_now_.is_some() {
                        let _ = self
                            .connection
                            .with(|slot_| slot_.as_ref().map(|c_| c_.unwatch_channel()));
                    }
                    let first_joined_ = list_now_
                        .iter()
                        .find(|room_| room_.joined)
                        .map(|room_| room_.id);
                    self.selected_room.set(first_joined_);
                    self.selected_channel.set(None);
                    self.messages.set(Vec::new());
                }
                let room_now_ = self
                    .selected_room
                    .get()
                    .and_then(|room_id_| list_now_.iter().find(|room_| room_.id == room_id_))
                    .cloned();
                let channel_now_ = self.selected_channel.get();
                let channel_valid_ = channel_now_.is_some_and(|channel_id_| {
                    room_now_
                        .as_ref()
                        .is_some_and(|room_| room_.channels.iter().any(|c_| c_.id == channel_id_))
                });
                if !channel_valid_ {
                    if channel_now_.is_some() {
                        let _ = self
                            .connection
                            .with(|slot_| slot_.as_ref().map(|c_| c_.unwatch_channel()));
                    }
                    self.selected_channel.set(None);
                    self.messages.set(Vec::new());
                }
            }
            ClientEvent::ChannelSubscribed {
                room_id,
                channel_id,
            } => {
                self.status_error.set(false);
                self.last_error.set(None);
                let channel_name_ = self
                    .rooms
                    .get()
                    .into_iter()
                    .find(|room_| room_.id == room_id)
                    .and_then(|room_| {
                        room_
                            .channels
                            .into_iter()
                            .find(|c_| c_.id == channel_id)
                            .map(|c_| c_.name.as_str().to_string())
                    })
                    .unwrap_or_else(|| channel_id.to_string());
                self.status
                    .set(SharedString::from(format!("已进入 #{channel_name_}")));
            }
            ClientEvent::Message(message_) => {
                if self.selected_room.get() == Some(message_.room_id)
                    && self.selected_channel.get() == Some(message_.channel_id)
                {
                    self.messages.update(|list_| list_.push(message_));
                    self.message_list.scroll_to_end(false);
                }
            }
            ClientEvent::LoggedOut => {
                self.connecting.set(false);
                self.pending_register.set(None);
                self.status_error.set(false);
                self.last_error.set(None);
                self.reset_session_();
                self.status.set(SharedString::from("已注销"));
            }
            ClientEvent::Error(detail_) => {
                self.connecting.set(false);
                self.pending_register.set(None);
                self.status_error.set(true);
                self.last_error.set(Some(detail_.clone()));
                self.status
                    .set(SharedString::from(format!("错误：{detail_}")));
            }
            ClientEvent::Disconnected => {
                self.connecting.set(false);
                self.pending_register.set(None);
                self.reset_session_();
                let _ = self.connection.replace(None);
                self.status_error.set(true);
                let last_error_ = self.last_error.get();
                self.last_error.set(None);
                let text_ = match last_error_ {
                    Some(detail_) => format!("{detail_}；连接已断开"),
                    None => String::from("连接已断开"),
                };
                self.status.set(SharedString::from(text_));
            }
        }
    }

    /// 切换当前房间；离开旧频道监听并清空消息。
    pub(crate) fn select_room(self, room_id_: u64) {
        if self.selected_room.get() == Some(room_id_) {
            return;
        }
        let _ = self
            .connection
            .with(|slot_| slot_.as_ref().map(|c_| c_.unwatch_channel()));
        self.selected_room.set(Some(room_id_));
        self.selected_channel.set(None);
        self.messages.set(Vec::new());
        self.channel_form.set(false);
        self.room_panel.set(false);
    }

    /// 进入一个文字频道；语音频道暂时只给出说明。
    pub(crate) fn select_channel(self, room_id_: u64, channel_id_: u64, kind_: ChannelKind) {
        if kind_ == ChannelKind::Voice {
            self.status
                .set(SharedString::from("语音频道暂未实现，仅作为硬实时对标目标"));
            return;
        }
        if self.selected_room.get() != Some(room_id_)
            || self.selected_channel.get() != Some(channel_id_)
        {
            self.selected_room.set(Some(room_id_));
            self.selected_channel.set(Some(channel_id_));
            self.messages.set(Vec::new());
        }
        let result_ = self.connection.with(|slot_| {
            slot_
                .as_ref()
                .map(|c_| c_.watch_channel(room_id_, channel_id_))
        });
        match result_ {
            Some(Ok(())) => self.status.set(SharedString::from("正在进入频道…")),
            Some(Err(error_)) => self
                .status
                .set(SharedString::from(format!("进入频道失败：{error_}"))),
            None => self.status.set(SharedString::from("尚未连接")),
        }
    }

    /// 发送当前草稿。
    pub(crate) fn send_now(self) {
        let text_ = self.draft.get().trim().to_string();
        if text_.is_empty() {
            return;
        }
        if self.selected_channel.get().is_none() {
            self.status.set(SharedString::from("请先选择一个文字频道"));
            return;
        }
        let result_ = self
            .connection
            .with(|slot_| slot_.as_ref().map(|c_| c_.send_message(text_.clone())));
        match result_ {
            Some(Ok(())) => self.draft.set(String::new()),
            Some(Err(SendError::Closed)) => {
                self.status.set(SharedString::from("发送失败：连接已关闭"))
            }
            Some(Err(SendError::Busy)) => self
                .status
                .set(SharedString::from("发送失败：队列已满，请稍后重试")),
            None => self.status.set(SharedString::from("尚未连接")),
        }
    }

    /// 注销当前账号。
    pub(crate) fn logout(self) {
        let result_ = self
            .connection
            .with(|slot_| slot_.as_ref().map(|c_| c_.logout()));
        match result_ {
            Some(Ok(())) => self.status.set(SharedString::from("正在注销…")),
            Some(Err(error_)) => self
                .status
                .set(SharedString::from(format!("注销失败：{error_}"))),
            None => self.status.set(SharedString::from("尚未连接")),
        }
    }

    /// 切换聊天室面板。
    pub(crate) fn toggle_room_panel(self) {
        self.room_panel.update(|open_| *open_ = !*open_);
    }

    /// 关闭聊天室面板。
    pub(crate) fn close_room_panel(self) {
        self.room_panel.set(false);
    }

    /// 创建新聊天室。
    pub(crate) fn create_room(self) {
        let name_ = self.new_room_name.get().trim().to_string();
        if name_.is_empty() {
            self.status.set(SharedString::from("请输入聊天室名称"));
            return;
        }
        let result_ = self
            .connection
            .with(|slot_| slot_.as_ref().map(|c_| c_.create_room(name_.clone())));
        match result_ {
            Some(Ok(())) => {
                self.new_room_name.set(String::new());
                self.status.set(SharedString::from("正在创建聊天室…"));
            }
            Some(Err(error_)) => self
                .status
                .set(SharedString::from(format!("创建失败：{error_}"))),
            None => self.status.set(SharedString::from("尚未连接")),
        }
    }

    /// 加入未加入的聊天室。
    pub(crate) fn join_room(self, room_id_: u64) {
        let result_ = self
            .connection
            .with(|slot_| slot_.as_ref().map(|c_| c_.join_room(room_id_)));
        match result_ {
            Some(Ok(())) => self.status.set(SharedString::from("正在加入聊天室…")),
            Some(Err(error_)) => self
                .status
                .set(SharedString::from(format!("加入失败：{error_}"))),
            None => self.status.set(SharedString::from("尚未连接")),
        }
    }

    /// 离开已加入的聊天室。
    pub(crate) fn leave_room(self, room_id_: u64) {
        if self.selected_room.get() == Some(room_id_) {
            let _ = self
                .connection
                .with(|slot_| slot_.as_ref().map(|c_| c_.unwatch_channel()));
        }
        let result_ = self
            .connection
            .with(|slot_| slot_.as_ref().map(|c_| c_.leave_room(room_id_)));
        match result_ {
            Some(Ok(())) => self.status.set(SharedString::from("正在离开聊天室…")),
            Some(Err(error_)) => self
                .status
                .set(SharedString::from(format!("离开失败：{error_}"))),
            None => self.status.set(SharedString::from("尚未连接")),
        }
    }

    /// 在当前房间创建频道。
    pub(crate) fn create_channel(self, kind_: ChannelKind) {
        let Some(room_id_) = self.selected_room.get() else {
            self.status.set(SharedString::from("请先选择聊天室"));
            return;
        };
        let name_ = self.new_channel_name.get().trim().to_string();
        if name_.is_empty() {
            self.status.set(SharedString::from("请输入频道名称"));
            return;
        }
        let result_ = self.connection.with(|slot_| {
            slot_
                .as_ref()
                .map(|c_| c_.create_channel(room_id_, name_.clone(), kind_))
        });
        match result_ {
            Some(Ok(())) => {
                self.new_channel_name.set(String::new());
                self.channel_form.set(false);
                self.status.set(SharedString::from("正在创建频道…"));
            }
            Some(Err(error_)) => self
                .status
                .set(SharedString::from(format!("创建频道失败：{error_}"))),
            None => self.status.set(SharedString::from("尚未连接")),
        }
    }

    /// 打开或收起创建频道表单。
    pub(crate) fn toggle_channel_form(self) {
        self.channel_form.update(|open_| *open_ = !*open_);
    }
}
