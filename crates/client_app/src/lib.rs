//! MPTP IM Demo 的 nsh 客户端界面。
//!
//! 这是一个完全用 Rust 编写的 nsh 应用，**同一个应用工程与同一份 `nsh.json`**
//! 同时构建 Android 与 Linux 桌面目标；平台差异集中在 Shell，领域状态与
//! 业务行为由两端共享：
//!
//! - [`state`]：认证、连接、房间/频道选择、消息、草稿与所有动作；
//! - [`ui`]：主题 token 读取、统一风格的按钮与输入框；
//! - [`features`]：登录、频道栏、聊天区、聊天室面板等共享视图；
//! - [`shell`]:[`mobile`](shell::mobile)` 与 [`desktop`](shell::desktop) 两套 Shell，
//!   桌面端额外提供自绘标题栏、应用菜单与更宽的工作区。
//!
//! 所有网络与认证逻辑都在 `im_client` 的后台线程里完成；UI 只把操作提交为
//! 状态动作，并消费 `ClientEvent` 更新共享信号。

mod features;
mod shell;
mod state;
mod ui;

use nsh_core::element::desktop::window as app_window;
use nsh_core::prelude::*;
use state::AppState;

/// 应用的 UI 集合（`nsh.json` 的 `"rust": "."`）：`nsh` 生成的 runner 会在 crate 根调用
/// `#[native_module]` 生成的入口 `__nsh_native_module`，并挂载 [`App`] 作为根组件。
#[native_module("mptp-im-demo/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

/// 应用根组件：桌面标题栏、登录/注册页与按平台选择的主界面。
#[component]
pub fn App() -> impl IntoElement {
    let state_ = AppState::new_();
    let auth_view_ = move || features::auth::auth_view_(state_);
    let main_view_ = move || shell::main_(state_);

    let content_ =
        move || {
            view()
                .size_full()
                .p_safe_area()
                .bg(move || ui::main_bg_())
                .text_color(move || ui::text_color_())
                .flex_col()
                .child(when(is_desktop(), move || shell::desktop::chrome_(state_)))
                .child(view().flex_1().w_full().child(
                    when(move || state_.user.get().is_none(), auth_view_).otherwise(main_view_),
                ))
        };

    // 桌面端必须显式声明第一个窗口；`nsh.json` 的 `window` 提供该窗口的
    // 启动默认值。移动端没有窗口，`window()` 会把内容放进唯一界面。
    app_window()
        .id("main")
        .title("MPTP IM Demo")
        .content(content_)
}
