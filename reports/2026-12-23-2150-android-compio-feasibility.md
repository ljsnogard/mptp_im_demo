# Android compio / abs_art / mpmc-chan 可行性报告

> 日期：2026-12-23
>
> 关联：`ljsnogard/mptp_im_demo#1`（产品化改造）与
> `reports/2026-12-23-2130-product-overhaul-report.md`。
>
> 结论：**可行**。compio 0.19 + `abs_art`（默认 compio）+ `mpmc-chan` + `buffex_compio_adapt` +
> smux 客户端在 `x86_64-linux-android` 上可编译、可运行；真实 `client_app` 已在 Android
> 模拟器上完成注册、加入聊天室、进入文字频道并收发消息。

## 1. 测试对象与环境

- 目标：Android x86_64，API 36 google_apis 镜像，AVD `im_demo_b`（无 `/dev/kvm`，TCG 软件模拟）。
- 工具链：Rust nightly 1.102（已装 `x86_64-linux-android`）、`nsh` 0.10.1、Android SDK 36。
- 探针工程：nsh Rust app，验证 compio 运行时、`abs_art` 运行时代理、`mpmc-chan` 跨线程通信、
  compio TCP 与 smux 握手。
- 产品工程：`client_app`（真实 Discord 式 GUI + `im_client` 全栈）。

## 2. 编译期结论

- `compio = "0.19"` 使用 features `net,time,macros,runtime,polling`，**保留默认 features**（含
  `io-uring`）也能为 Android 编译：`compio-driver` 的 `build.rs` 只在 `target_os = "linux"` 启用
  io-uring，Android 上固定走 polling 驱动；宿主 Linux 仍使用 io-uring，不需要为 Android 改宿主配置。
- 运行时实测（Android）：`Runtime::new()` 在 `std::thread` 中成功，driver 报告为 **Poll**。
- `abs_art_facade::default_rt_()`、`local_scope()`、`run_until` 在 compio 独立线程内正常。
- `mpmc_chan`（owned `MpmcBuf`）的 Sender/Receiver 可跨 UI 线程与 compio 线程移动，UI→compio 与
  compio→UI 双向传递均验证通过。
- 探针 APK：`nsh package --target android --abi x86_64` 成功（约 7.7 MB）。
- 真实 `client_app` APK：同上构建成功（约 8.4 MB）。

## 3. Android 运行验证结果

### 3.1 探针 app（自动执行 6 步）

| 步骤 | 结果 | 证据 |
| --- | --- | --- |
| 1. compio Runtime::new + `std::thread` | PASS | logcat `driver=Poll` |
| 2. `abs_art_facade::default_rt_()` + local_scope | PASS | logcat |
| 3. `mpmc-chan` UI→compio | PASS | logcat |
| 4. `mpmc-chan` compio→UI 并回 ACK | PASS | logcat |
| 5. compio TCP 连 `10.0.2.2:7777` | 环境失败 | 模拟器 guest 无 IPv4 路由：`Network is unreachable (os error 101)` |
| 6. smux invite 握手 | 环境失败 | 同上（TCP 连接阶段失败） |

第 5/6 步不是 compio 的问题：本次无 KVM 模拟器启动后 `ip -4 addr` 只有 `lo`，`ip route` 为空，
Wi-Fi 未拿到 IPv4 地址/DHCP。宿主侧同一代码路径（compio TCP + `buffex_compio_adapt` +
`smux_core` invite）对真实 `im_server` 握手成功（`max_packet_size=4096`）。

![Android compio 探针运行截图](images/2026-12-23-android-compio-probe.png)

### 3.2 真实 `client_app`（产品流程）

在模拟器上安装最终 APK 并实际操作：

1. 启动后显示登录/注册页（服务器地址、用户名、密码遮罩输入、登录/注册按钮、状态）；
2. 注册用户并登录，服务端通过真实 Turso 保存；
3. 主界面显示 Discord 式服务器栏、频道栏（文字/语音分组）与消息区；
4. 打开聊天室面板、加入预置聊天室 `general`；
5. 选择文字频道 `# general`，状态变为“已进入 #general”；
6. 输入并发送 `hello from android`，消息经 `Push` 到服务端 PEBB 后由 `Pull` 回显在消息区，显示
   发送者 `alice` 与正文。

此链路同时验证了 Android 上的 compio TCP、smux 握手、`Authorization` 认证、Turso 房间/频道
调用、每频道 Pull/Push，以及 nsh GUI 的登录/主界面交互。

| 登录/注册页 | 聊天室面板 | 文字频道消息 |
| --- | --- | --- |
| ![登录](images/2026-12-23-android-login.png) | ![聊天室面板](images/2026-12-23-android-rooms.png) | ![消息](images/2026-12-23-android-chat.png) |

由于该模拟器网络没有 IPv4 路由，
测试用 `adb reverse tcp:7778 tcp:7778` 把 guest 的 `127.0.0.1:7778` 转发到宿主服务端；
默认的 `10.0.2.2:7777` 在具备正常模拟器网络时无需该转发。

### 3.3 模拟器稳定性（无 KVM / TCG）

- 现象：Android 16 + Google APIs 镜像在纯 TCG 下会因 CPU 争抢导致 `system_server` 被 Watchdog
  杀死（`Watchdog: *** GOODBYE!` → `DeadSystemException`，随后 `package`/`activity` 服务消失，
  `adb install` 报错）。
- 有效缓解：给模拟器传入自定义 ramdisk，在 `/system/etc/ramdisk/build.prop` 中写入
  `ro.hw_timeout_multiplier=50`，并使用 `-memory 4096 -cores 4`；启动后
  `getprop ro.hw_timeout_multiplier` 为 `50`，构建/运行期间系统服务保持存活。
- 其他注意：启动模拟器期间避免同时做长时间 Android 构建（或降低构建并发/优先级）；无 KVM
  环境冷启动约需 5 分钟。

## 4. 对后续开发的约束与建议

1. **不要为 Android 关闭 compio 的 io-uring feature**：Android 会自动选择 polling；保持默认
   features + 显式 `polling` 即可。
2. **nsh 生成的 workspace 不读取 app `Cargo.toml` 的 `[patch]`**：若在 nsh 工程中混用 git 与
   本地 path 依赖，需在 app 目录的 `.cargo/config.toml` 中提供 `[patch]`（当前 cargo 支持
   patch-in-config），并同时覆盖 github/gitee 镜像 URL。本产品使用同一份 git 依赖源，未遇到该问题。
3. `RecvAsync` / `HandshakeInviteAsync` 等类型是 `IntoFuture` 而不是 `Future`：需要传给
   `timeout`/`select` 时用 `async { expr.await }` 包一层。
4. `BuffRead` / `BuffWrite` 必须在 compio 运行时内构造；`compio::net::TcpStream::into_split()`
   返回共享同一 socket 的两个句柄，双工读写可行，但半关闭语义与 tokio 不同，产品逻辑不要依赖
   “只关闭其中一半 socket”。
5. 无 KVM 的 Android 验证基础设施建议记录上述 ramdisk/内存参数，或准备有 KVM 的测试机；否则
   `adb install/am start` 失败可能只是模拟器系统服务被 Watchdog 杀死。
