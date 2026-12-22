//! MPTP IM Demo 的 nsh 客户端界面。
//!
//! 这是完全用 Rust 编写的 nsh app：`nsh.json` 的 `"root": "App"` 直接挂载 [`App`]，
//! 不依赖 QuickJS。界面只负责输入昵称 / 服务器地址、连接与展示消息；真正的 TCP + smux +
//! MPTP Pull 接收与 `ChatService` Call 发送全部在 `im_client` 的后台线程里完成。
//!
//! # 状态与生命周期
//!
//! - [`im_client::start`] 返回的 [`ChatConnection`] 存在非响应式的 `Stored` 槽里：连接
//!   句柄不参与渲染，只由 UI 与后台线程使用；重连时先 `replace(None)` 丢弃旧连接，让
//!   `Drop` 关闭旧连接与旧后台线程。
//! - `events.into_receiver()` 交给 nsh 的 `spawn` 任务消费：`tokio::sync::mpsc` 的接收端
//!   与执行器无关，nsh engine 线程可以直接 `.recv().await`。
//! - `generation` 信号记录当前连接代次：旧连接的事件任务在 `Disconnected` 之后不会清掉
//!   新连接的句柄或状态。
//! - 消息列表由 `each` 按服务端 `seq` 作为 key 渲染；`RoomEvent::Ping` 已在 `im_client`
//!   内过滤，不会出现在列表里。

use im_client::{ChatConnection, ClientEvent, SendError, start};
use im_protocol::ChatMessage;
use nsh_base::{button, input, theme};
use nsh_core::prelude::*;

/// 应用的 UI 集合（`nsh.json` 的 `"rust": "."`）：`nsh` 生成的 runner 会在 crate 根调用
/// `#[native_module]` 生成的入口 `__nsh_native_module`，并挂载 [`App`] 作为根组件。
#[native_module("mptp-im-demo/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

/// 应用根组件：连接表单、状态、消息列表与发送区。
///
/// 默认昵称为 `android`，默认服务器地址为 `10.0.2.2:7777`（Android 模拟器访问宿主
/// 回环地址的约定写法）。
#[component]
pub fn App() -> impl IntoElement {
    // 让后台事件任务挂在组件自己的 owner 上：组件卸载时任务随之结束。
    let owner = Owner::current();

    // 表单输入（受控：input 的 value 由信号驱动，on_change 写回）。
    let nickname = signal(String::from("android"));
    let server = signal(String::from("10.0.2.2:7777"));
    let draft = signal(String::new());

    // 展示状态。
    let status = signal(SharedString::from("未连接"));
    let messages = signal(Vec::<ChatMessage>::new());
    let connected = signal(false);
    let connecting = signal(false);

    // 连接生命周期控制。
    let generation = signal(0u64);
    let last_error = signal(Option::<String>::None);
    // 连接句柄不需要参与渲染，放进 `Stored` 便于在事件回调里替换与丢弃。
    let connection = stored(Option::<ChatConnection>::None);
    // 消息滚动视图的引用，用于新消息到达时滚到底部。
    let message_list = element_ref();

    // 连接 / 重连：先丢弃旧 ChatConnection，再启动新连接与事件消费任务。
    let on_connect = move || {
        if connecting.get() {
            return;
        }
        // 递增连接代次：旧连接的任务据此忽略迟到事件。
        generation.update(|value| *value = value.wrapping_add(1u64));
        let my_generation = generation.get();
        // 重连时先丢弃旧连接（Drop 发送关闭命令并释放旧后台线程与 smux 连接）。
        let _ = connection.replace(None);

        last_error.set(None);
        messages.set(Vec::new());
        connected.set(false);
        connecting.set(true);

        let server_text = server.get().trim().to_string();
        let nickname_text = nickname.get().trim().to_string();
        if nickname_text.is_empty() {
            connecting.set(false);
            status.set(SharedString::from("昵称不能为空"));
            return;
        }
        status.set(SharedString::from(format!("正在连接 {server_text}…")));

        match start(server_text.clone(), nickname_text) {
            Ok((chat_connection, events)) => {
                let _ = connection.replace(Some(chat_connection));
                let mut receiver = events.into_receiver();
                owner.run(|| {
                    spawn(async move {
                        while let Some(event) = receiver.recv().await {
                            // 旧代次连接的事件直接忽略，避免覆盖新连接的状态。
                            if generation.get() != my_generation {
                                break;
                            }
                            match event {
                                ClientEvent::Connected => {
                                    connected.set(true);
                                    connecting.set(false);
                                    last_error.set(None);
                                    status.set(SharedString::from(format!("已连接 {server_text}")));
                                }
                                ClientEvent::Message(message) => {
                                    messages.update(|list| list.push(message));
                                    // 新消息到达后滚到底部，跟随最新聊天内容。
                                    message_list.scroll_to_end(false);
                                }
                                ClientEvent::Error(detail) => {
                                    last_error.set(Some(detail.clone()));
                                    connected.set(false);
                                    connecting.set(false);
                                    status.set(SharedString::from(format!("连接出错：{detail}")));
                                }
                                ClientEvent::Disconnected => {
                                    connected.set(false);
                                    connecting.set(false);
                                    let _ = connection.replace(None);
                                    let detail = last_error.get();
                                    last_error.set(None);
                                    status.set(match detail {
                                        Some(detail) => {
                                            SharedString::from(format!("已断开：{detail}"))
                                        }
                                        None => SharedString::from("已断开"),
                                    });
                                }
                            }
                        }
                        // 事件通道关闭（后台线程已退出）：仍是当前代次时清理 UI 状态。
                        if generation.get() == my_generation {
                            let was_active = connected.get() || connecting.get();
                            connected.set(false);
                            connecting.set(false);
                            let _ = connection.replace(None);
                            if was_active {
                                status.set(SharedString::from("连接已结束"));
                            }
                        }
                    });
                });
            }
            Err(error) => {
                connecting.set(false);
                status.set(SharedString::from(format!("连接失败：{error}")));
            }
        }
    };

    // 发送当前草稿；连接未建立或发送失败时在状态栏给出原因。
    let send_now = move || {
        if !connected.get() {
            status.set(SharedString::from("尚未连接，请先点击连接"));
            return;
        }
        let text = draft.get().trim().to_string();
        if text.is_empty() {
            return;
        }
        let outcome = connection.with(|slot| match slot.as_ref() {
            Some(connection) => connection.send_text(text),
            None => Err(SendError::Closed),
        });
        match outcome {
            Ok(()) => draft.set(String::new()),
            Err(error) => {
                status.set(SharedString::from(format!("发送失败：{error}")));
                let _ = connection.replace(None);
                connected.set(false);
            }
        }
    };

    view()
        .flex_1()
        .size_full()
        .bg(move || theme().background)
        .text_color(move || theme().foreground)
        .child(
            view()
                .flex_1()
                .p_safe_area()
                .p_4()
                .gap_3()
                .flex_col()
                // ---- 连接表单 ----
                .child(
                    view()
                        .flex_col()
                        .gap_2()
                        .child(
                            text("昵称")
                                .text_size(px(13.0))
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            input()
                                .value(nickname)
                                .placeholder("android")
                                .px_3()
                                .py_2()
                                .rounded(move || theme().radius)
                                .border_1()
                                .border_color(move || theme().input)
                                .bg(move || theme().background)
                                .text_color(move || theme().foreground)
                                .placeholder_color(move || color(theme().muted_foreground))
                                .on_change(move |text: &str| nickname.set(text.to_string())),
                        )
                        .child(
                            text("服务器地址")
                                .text_size(px(13.0))
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            input()
                                .value(server)
                                .placeholder("10.0.2.2:7777")
                                .px_3()
                                .py_2()
                                .rounded(move || theme().radius)
                                .border_1()
                                .border_color(move || theme().input)
                                .bg(move || theme().background)
                                .text_color(move || theme().foreground)
                                .placeholder_color(move || color(theme().muted_foreground))
                                .on_change(move |text: &str| server.set(text.to_string())),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    button()
                                        .px(px(16.0))
                                        .py(px(9.0))
                                        .rounded(move || theme().radius)
                                        .bg(move || theme().primary)
                                        .active(|style| {
                                            style.bg(move || theme().primary.opacity(0.9))
                                        })
                                        .disabled(move || connecting.get())
                                        .opacity(
                                            move || {
                                                if connecting.get() { 0.6_f32 } else { 1.0_f32 }
                                            },
                                        )
                                        .on_press(on_connect)
                                        .child(
                                            text(move || {
                                                if connecting.get() {
                                                    "连接中…"
                                                } else {
                                                    "连接"
                                                }
                                            })
                                            .text_size(px(15.0))
                                            .text_color(move || theme().primary_foreground),
                                        ),
                                )
                                .child(
                                    text(status)
                                        .flex_1()
                                        .text_size(px(13.0))
                                        .text_color(move || theme().muted_foreground)
                                        .whitespace_normal(),
                                ),
                        ),
                )
                // ---- 消息列表（滚动）----
                .child(
                    view()
                        .flex_1()
                        .w_full()
                        .rounded(move || theme().radius)
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().card)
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
                                            |message| message.seq,
                                            move |message, _index| {
                                                view()
                                                    .flex_row()
                                                    .items_start()
                                                    .gap_2()
                                                    .w_full()
                                                    .child(
                                                        text(move || message.get().sender)
                                                            .text_size(px(14.0))
                                                            .text_color(move || theme().primary),
                                                    )
                                                    .child(
                                                        text(move || message.get().text)
                                                            .flex_1()
                                                            .text_size(px(14.0))
                                                            .text_color(move || theme().foreground)
                                                            .whitespace_normal(),
                                                    )
                                            },
                                        ))
                                        .child(when(
                                            move || messages.get().is_empty(),
                                            || {
                                                text("还没有消息，连接后和房间里的伙伴打个招呼吧")
                                                    .text_size(px(13.0))
                                                    .text_color(move || theme().muted_foreground)
                                                    .whitespace_normal()
                                            },
                                        )),
                                ),
                        ),
                )
                // ---- 发送区 ----
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            input()
                                .flex_1()
                                .value(draft)
                                .placeholder("输入消息")
                                .px_3()
                                .py_2()
                                .rounded(move || theme().radius)
                                .border_1()
                                .border_color(move || theme().input)
                                .bg(move || theme().background)
                                .text_color(move || theme().foreground)
                                .placeholder_color(move || color(theme().muted_foreground))
                                .on_change(move |text: &str| draft.set(text.to_string()))
                                .on_submit(move |_: &str| send_now()),
                        )
                        .child(
                            button()
                                .px(px(16.0))
                                .py(px(9.0))
                                .rounded(move || theme().radius)
                                .bg(move || theme().primary)
                                .active(|style| style.bg(move || theme().primary.opacity(0.9)))
                                .disabled(move || !connected.get())
                                .opacity(move || if connected.get() { 1.0_f32 } else { 0.5_f32 })
                                .on_press(send_now)
                                .child(
                                    text("发送")
                                        .text_size(px(15.0))
                                        .text_color(move || theme().primary_foreground),
                                ),
                        ),
                ),
        )
}
