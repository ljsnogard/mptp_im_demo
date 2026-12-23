//! 平台 Shell 选择。
//!
//! 一个 nsh 应用根据平台选择不同的界面壳：移动端使用紧凑的 Android 布局，
//! 桌面端使用更宽的工作区与自绘标题栏。两者共享同一个 [`AppState`](crate::state::AppState)
//! 与共享 feature。

pub(crate) mod desktop;
mod mobile;

use nsh_core::prelude::*;

use crate::state::AppState;

/// 登录后的主界面：按 `is_desktop()` 选择桌面或移动 Shell。
pub(crate) fn main_(state: AppState) -> impl IntoElement {
    when(is_desktop(), move || desktop::main_(state)).otherwise(move || mobile::main_(state))
}
