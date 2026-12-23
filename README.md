# mptp_im_demo

基于 `mptp_rpc` 的 Discord 式 IM 演示：真实用户注册/登录、多聊天室、每个聊天室多个文字/语音
频道；每个文字频道有独立的 `pebb_mq` 广播、独立 `Pull` 事件流与 `Push` 发送流。

- 服务端：`im_server`，异步运行时经 `abs_art` 抽象（默认 **compio**），跨任务消息队列使用
  **mpmc-chan**，持久化使用 **Turso** 本地嵌入式异步 API；
- 客户端库：`im_client`，同样默认 compio + mpmc-chan，提供认证、房间/频道管理与按频道收发，
  并支持经 SOCKS5 代理连接服务器；
- nsh GUI：`client_app`，同一套 nsh 应用代码同时构建 Android 与 Linux 桌面；两端共享
  服务器栏、频道栏、文字/语音频道分组、消息区、聊天室面板与全部状态/网络逻辑，Android 使用
  紧凑移动壳，Linux 使用自绘标题栏、应用菜单与更宽的桌面壳；语音频道本轮只作为硬实时
  对标目标展示，没有真实语音；
- 语音 channel 的硬实时信令、离线消息与附件等细节尚未实现。

## 结构

| 目录 | 职责 |
| --- | --- |
| [`crates/protocol`](crates/protocol/src/lib.rs) | DTO、路径构造、输入校验、`AuthService`（`#[rpc(service)]`）与频道 Pull/Push 类型头元信息 |
| [`crates/server`](crates/server/src/lib.rs) | 注册/登录 Call 服务、受保护的账号与房间/频道 controller、每文字频道手写 `Pull`/`Push`、Turso DB actor、compio + smux 装配 |
| [`crates/client`](crates/client/src/lib.rs) | 后台连接线程：compio + smux、认证 token 插件、动态路径 controller 调用、每频道 Pull/Push 任务 |
| [`crates/client_app`](crates/client_app/src/lib.rs) | nsh Rust GUI：`state`/`ui`/`features` 共享层 + `shell::mobile`/`shell::desktop` 平台壳，一个应用工程构建 Android 与 Linux 桌面 |

## 协议与端点

| 端点 | 说明 |
| --- | --- |
| `Call /im/v1/auth` | 公开：`register(username, password)`、`login(username, password)` |
| `View /im/v1/account`、`Post /im/v1/account/logout` | 需认证：当前用户、注销（撤销该用户全部会话） |
| `View/Post/Drop /im/v1/rooms...` | 需认证：列房间、创建房间、加入/离开房间、列/创建频道（文字或语音） |
| `Pull /im/v1/rooms/{room_id}/channels/{channel_id}/events` | 需认证且为房间成员：文字频道 `ChannelEvent` 事件流 |
| `Push /im/v1/rooms/{room_id}/channels/{channel_id}/messages` | 需认证且为房间成员：文字频道长连接发送流 |

所有受保护端点通过 `mptp_serving::auth::AuthMiddleware` 校验 `Authorization` 头（值为原始
会话 token，无 `Bearer` 前缀）；公开认证端点绑定在 router 组默认 `RequireAuth` 之前。

### 数据与身份

- 用户身份、会话、房间、频道与成员关系保存在 Turso 本地数据库（默认 `im_demo.db`，可用
  `--db` / `IM_DB` 覆盖；`--db :memory:` 用于测试）；
- **不保存聊天记录**：每个文字频道在内存中持有自己的 `pebb_mq`，频道 actor 是唯一写者，
  每个 Pull 订阅者从 base reader 克隆独立 reader，因此慢读者互不影响；
- 密码使用 Argon2id 哈希；会话 token 是 32 字节随机数的十六进制表示，数据库只保存其
  SHA-256 哈希与过期时间（30 天）；会话验证读取内存缓存；
- 空数据库首次启动会预置房间 `general`（含文字频道 `general` 与语音频道 `General`）；
- 创建房间会自动加入创建者并生成默认文字/语音频道；只有房间成员可以创建频道。

### 运行时与队列

- 服务端与客户端都只经 `abs_art-facade` 取运行时能力，默认后端是 compio；不直接依赖
  tokio 的运行时/通道/网络/计时器；
- 服务端 TcpListener/TcpStream 与 `buffex_compio_adapt` 接上 smux；客户端同理；
- UI ↔ worker、数据库 actor 命令、频道 actor 命令与频道待发送文本都使用 `mpmc-chan`；
  actor 回包使用 runtime 无关的 oneshot；超时/延迟使用 `abs_art` 的计时能力；
- Android 目标上 compio 使用 polling 驱动（target 自动选择）；可行性测试见
  `reports/` 下的报告（探针源码与日志位于 `.tmp`，不纳入版本管理）。

## 数据流

1. 客户端连接并用 `register`/`login` 取得会话 token；后台凭据插件把 token 写入之后每个请求的
   `Authorization` 头。
2. 客户端保存房间列表；用户加入房间、创建频道。
3. 选择文字频道时，客户端为它打开一条 `Pull` 事件流与一条 `Push` 发送流；服务端为每个
   订阅者从频道 actor 申请独立 PEBB reader，Push 处理器持续读取请求 suffix。
4. 用户发送消息：客户端通过该频道的 `Push` 流写入 `ChannelPost { text }`；服务端校验成员
   关系与正文，由频道 actor 分配 `seq`/时间并写入 PEBB；所有订阅者从各自 reader 读到
   `ChannelEvent::Message`。
5. 切换频道会关闭旧 Push 写侧（半关闭并等待回复）并取消旧 Pull 读取；空闲时 actor 写入
   `ChannelEvent::Ping`，客户端过滤不显示。

## 运行与测试

```bash
# 服务端（默认 0.0.0.0:7777，默认数据库 im_demo.db；--db :memory: 可用内存库）
cargo run -p im_server
cargo run -p im_server -- --bind 127.0.0.1:7777 --db /tmp/im.db

# 全 workspace 测试（含真实 TCP + smux 的注册/房间/频道/双客户端 E2E）
timeout 300 cargo test --workspace -- --test-threads=1

# 客户端静态检查（独立 nsh workspace，不加入根 workspace）
cd crates/client_app
nsh check

# 构建 x86_64 Android APK（需配置 Android SDK/NDK；输出在 crates/client_app/.nsh/out-*）
nsh package --target android --abi x86_64 -o .nsh/out-x86_64

# 运行 Linux 桌面版（需要 GTK 4.14+；与 Android 同时运行时使用不同 --port）
nsh run --target linux --port 8791

# 构建 Linux 桌面版（输出在 crates/client_app/.nsh/out-linux）
nsh package --target linux -o .nsh/out-linux
```

### 环境变量与参数

| 参数 / 环境变量 | 作用 | 默认 |
| --- | --- | --- |
| `--bind <addr>` / `IM_BIND` | 服务端监听地址 | `0.0.0.0:7777` |
| `--db <path>` / `IM_DB` | Turso 数据库路径（`:memory:` 支持） | `im_demo.db` |

### 构建说明

- `turso = "=0.8.4"` 的传递依赖 `branches ^0.4.3` 会解析到 0.4.6，而 0.4.6 在 nightly 上调用
  已被移除的 `core::intrinsics::abort`；`crates/server/Cargo.toml` 临时锁定 `branches = "=0.4.5"`，
  待上游修复后移除。
- 本仓库运行期间需要使用可写的 `CARGO_HOME`（环境提供时通常由外部配置）；请勿把 `.tmp`
  或构建产物提交。

### just 快捷方式

```bash
just package          # test + check + package
just start            # 可见模拟器窗口 + im_server + nsh run
just android          # start 的别名
just android-headless # 同上，模拟器加 -no-window
just desktop          # Linux 桌面开发会话（端口 8791）
just package-linux    # 打包 Linux 桌面版
```

### Android 模拟器

```bash
# 首次使用 Android 目标前安装 runtime（下载失败时先设置 HTTP(S)_PROXY）
nsh component add android

# 终端 A：启动模拟器（无桌面时加 -no-window）
emulator -avd im_demo_b -no-audio -no-boot-anim -gpu swiftshader_indirect \
  -no-snapshot -no-snapshot-save &
adb wait-for-device
until [ "$(adb -s emulator-5554 shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" = "1" ]; do
  sleep 5
done

# 终端 B：启动服务端（默认监听 0.0.0.0:7777）
cargo run -p im_server

# 终端 C：将客户端运行到模拟器
cd crates/client_app
nsh run --target android --device emulator-5554 --port 8790
```

`nsh run` 是持续运行的开发会话，看到 `Launched ... on emulator-5554` 后不要等待它自行退出，
测试结束用 `Ctrl+C` 结束。`client_app` 使用 `nsh-base` 最小特性集以减小 Android 打包体积。

### Linux 桌面版与双端联调

`client_app` 只有一个 `nsh.json`、一个应用 id 与一套主题，平台差异集中在 `src/shell/`：

- `shell::mobile`：Android 紧凑三栏（56px 服务器栏 + 150px 频道栏 + 聊天区）；
- `shell::desktop`：Linux 桌面工作区（72px 服务器栏 + 240px 频道栏 + 聊天区），自绘 40px
  标题栏、应用菜单（文件/编辑/视图）与窗口最小尺寸；`Ctrl+Shift+R` 切换聊天室面板；
- 共享层：`src/state.rs`（认证/房间/频道/消息与全部动作）、`src/ui/`（主题 token、按钮、
  输入框）、`src/features/`（登录、频道栏、聊天区、聊天室面板）。

`nsh run` 的默认开发会话端口是 8790；**同时运行两个目标时必须给它们不同的 `--port`**，
否则后启动的会话会替换同一端口上的前一个：

```bash
# 终端 A：服务端
cargo run -p im_server

# 终端 B：Android（先启动模拟器，见上一节）
cd crates/client_app
nsh run --target android --device emulator-5554 --port 8790

# 终端 C：Linux 桌面
cd crates/client_app
nsh run --target linux --port 8791
```

两个应用使用同一个服务端与协议；Android 默认连接 `10.0.2.2:7777`（模拟器访问宿主机），
Linux 桌面默认连接 `127.0.0.1:7777`，登录页可修改服务器地址。双端注册不同用户、加入同一个
聊天室并进入同一个文字频道后，可以互相看到对方发送的消息。

### 登录反馈与 SOCKS5 代理

- 登录/注册页不再用示例用户名 `alice` 作为灰色占位符；现在只显示明确的
  “请输入用户名”/“请输入密码”提示，并分别提示缺少的是用户名、密码还是两者。
- 提交后状态区会显示“正在连接…”“已连接服务器，正在登录/注册…”，认证失败和连接失败用
  错误色显示；连接断开时会保留最后一次错误原因，不会被“连接已断开”覆盖。
- 登录/注册页提供可选的 SOCKS5 代理输入框，留空直连。支持 `host:port`、
  `socks5://host:port`、`socks5h://host:port`、`user:password@host:port` 以及
  `[IPv6]:port`；代理认证支持无认证与用户名密码认证（RFC 1928 / RFC 1929），目标域名交给
  代理解析。密码框回车可直接提交登录，页面底部使用键盘安全区避免按钮被软键盘遮挡。
- headless 客户端可使用 `StartOptions::new().socks5(Socks5Proxy::parse(...)?)` 与
  `start_with_options`；原有的 `start(server)` 保持兼容。

## 测试覆盖

- `im_protocol`：路径构造、输入校验、频道 Pull/Push 类型头方向；
- `im_server`：Argon2id 哈希、会话缓存过期/撤销、token 生成、DB actor 持久化（文件库重新打开
  恢复房间/频道）、目录视角、多 reader 广播、空闲 Ping、join 从 tail 开始、错误状态映射、
  启动/关闭、以及两条真实客户端 E2E（注册/登录/房间/频道/双客户端广播/注销；认证失败/
  创建房间与频道/切换频道/离开房间）；
- `im_client`：地址校验、token 插件 epoch、不可达服务器事件顺序与断开清理、doc tests。

## 与旧版的主要变化

- 移除单房间无认证的 `Call /im/v1/chat`、`general` Pull 与 `ChatPost.sender`；
- 新增用户注册/登录、会话 token、授权中间件、Turso 持久化与房间/频道模型；
- 服务端与客户端移除 tokio 直接依赖，改用 `abs_art` + compio + `buffex_compio_adapt`；
- 跨任务消息队列从 `tokio::sync::mpsc` 改为 `mpmc_chan`；
- `mptp_rpc` 同步放宽 `open_pull_async`/`open_push_async` 的运行期路径、让 Push flux 拥有
  所有权，并新增 `call_endpoint_with_owned_location_async`（见 mptp_rpc issue #18）。
