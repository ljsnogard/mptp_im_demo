# mptp_im_demo 产品化大改报告（Discord 式多房间/多频道 + 认证 + Turso + compio）

> 日期：2026-12-23
>
> 关联 issue：
> - `ljsnogard/mptp_im_demo#1`（本次改造的总设计/验收）
> - `ljsnogard/mptp_rpc#18`（`rpc_core_v1` 客户端运行期路径 / owned Push / owned-location unary）
>
> 本文是实施结果与验证记录；设计决策以 issue 为准。

## 1. 完成内容概览

1. **协议端重写**：移除单房间无认证的 `Call im/v1/chat`、`general` Pull 与客户端声明
   `sender` 的 `ChatPost`；新增：
   - `Call im/v1/auth`（`AuthService`）：`register` / `login`；
   - 房间/频道 DTO 与路径构造：`RoomInfo`（含 `ChannelInfo` 列表与 `joined` 视角）、
     `ChannelKind::{Text, Voice}`、`CreateRoom`/`JoinRoom`/`CreateChannel`、`Ack`；
   - 频道事件/发送 DTO：`ChatMessage`（含 `seq`、`room_id`、`channel_id`、`sender_id`）、
     `ChannelEvent::{Message, Ping}`、`ChannelPost`、`channel_events_info` /
     `channel_messages_info`；
   - 用户名/密码/名称/消息文本的统一校验。
2. **服务端**：
   - 公开认证 Call 服务 + 受保护的账号 controller + 房间/频道 controller；
   - 手写 `Pull .../events` 与 `Push .../messages`：按房间/频道/成员关系在写 200 之前返回
     401/403/404；Push 为长连接，逐条读取 `ChannelPost` 并重新校验成员关系；
   - 每个文字频道一个独立 `pebb_mq`：`ChannelHub` 按需创建频道 actor，actor 独占写端与
     base reader，Pull 订阅者从 base `try_clone` 得到独立 reader；
   - Turso 0.8.4 本地嵌入式异步数据库 + 单个 DB actor（`mpmc-chan` 命令队列、oneshot 回包），
     表：`users`、`sessions`、`rooms`、`channels`、`memberships`；不保存消息；
   - Argon2id 密码哈希（`abs_art` 阻塞线程池执行）、SHA-256 会话 token 哈希、内存会话缓存、
     `mptp_serving::auth::AuthMiddleware` + `SyncVerifier`；
   - 账户/房间/频道读写经 DB actor 串行；读操作只读内存目录缓存。
3. **客户端**：重写 `im_client`：
   - 后台线程构建 compio 运行时，经 `abs_art` 取本地作用域；
   - `ChatConnection` 提交命令（非阻塞），`ChatEvents` 交出 `mpmc_chan::Receiver<ClientEvent>`；
   - 自定义 `TrMptpCredentialsPlugin` 把会话 token 注入 `Authorization`；
   - 通过 `call_endpoint_with_owned_location_async` 调用 controller；
   - 监听文字频道时打开一条 Pull 与一条 Push：Pull 任务过滤 Ping 并转 UI 事件，Push 任务用
     有界文本队列逐条写入 suffix，切换/退出时半关闭并等待回复；
   - 注销后清除 token 与 UI 状态。
4. **nsh GUI**：Discord 核心布局：登录/注册页、服务器栏、频道栏（文字/语音分组）、消息区、
   输入区、聊天室面板（创建/加入/离开）、创建频道表单；语音频道只提示“作为硬实时对标目标”，
   不建立音频流。
5. **`mptp_rpc` 同步改动**（issue #18）：
   - `open_pull_async` / `open_push_async` 接受运行期路径（`&str`，不再要求 `&'static str`）；
   - `open_push_async` 返回拥有所有权的 `TypedSlotFlux<'static, ...>`，可放进独立本地任务；
   - 新增 `call_endpoint_with_owned_location_async`，支持运行期 location 的 untyped unary 调用。

## 2. 认证与授权细节

- 注册：校验用户名（1–32 字节、字母数字下划线连字符点）与密码（8–128 字节）→ Argon2id
  哈希（阻塞线程池）→ DB 检查重名并插入用户/会话 → 返回 `SessionInfo { token, user }`；
- 登录：按用户名查密码哈希 → Argon2id 校验；用户不存在或密码错误统一返回 401“用户名或
  密码错误”；成功后签发不透明 token（32 字节随机数的十六进制）；
- 会话：数据库保存 SHA-256(token) 与 30 天过期时间；服务端启动时加载有效会话到内存；
- 鉴权：`Authorization: <token>`（无 `Bearer` 前缀）；`AuthMiddleware` 验证后把
  `AuthIdentity { subject=十进制用户id, scopes=["user"] }` 写入请求作用域；
- 授权：Pull/Push 校验是否为房间成员且目标是该房间的文字频道；创建频道要求是房间成员；
- 注销：撤销当前用户的全部会话（并从缓存移除）。公开认证端点绑定在 router
  `with_group_metadata(RequireAuth::new(&["user"]))` 之前，其余端点继承 `RequireAuth`。

## 3. 验证结果（本机）

| 检查 | 结果 |
| --- | --- |
| `cargo test --workspace -- --test-threads=1`（im_demo） | 通过：protocol 3 + 27 doc；server 15；client 5 + 7 doc；server 5 doc |
| `cargo check -p im_server`（含测试） | 无警告（在最终清理后） |
| `cd crates/client_app && nsh check` | 通过（`✓ Checked mptp_im_demo_app`） |
| `mptp_rpc` `cargo check --workspace` | 通过 |
| `mptp_rpc` `cargo test -p rpc_core_v1 --lib` | 32 passed |

E2E（真实 TCP + smux，`im_server` 测试内）覆盖：
- `e2e_product_flow_`：alice 注册、加入预置 `general` 房间、监听其文字频道并发送；bob 后
  加入同一频道发送；alice 收到 bob 的消息；alice 注销后创建房间收到认证错误；
- `e2e_auth_errors_and_channel_switch_`：错误密码登录失败、创建房间（默认文字/语音频道）、
  创建额外文字频道、先后监听两个文字频道并确认消息 channel_id、离开房间后 `joined=false`。

## 4. 已知限制与后续

- **语音频道**：仅有元数据与 UI 占位，未实现信令/媒体；作为硬实时对标目标保留。
- **消息历史**：按需求不落盘；频道 PEBB 只在内存广播，离线/重连后的历史不保留。
- **成员列表/权限/回复线程/表情/附件/设置**：本轮 GUI 范围外。
- **Push 建流错误可见性**：客户端 `open_push_async` 只等待请求前缀写出；若服务端在 Push
  建流阶段直接返回 403/404，客户端要到写入或半关闭后才可能发现。后续可在 `rpc_core_v1`
  增加“Push 建流响应检查”或让服务端在 Push 前缀前同步拒绝（当前 Pull 建流已经会返回错误）。
- **DB 事务性**：注册会话、创建房间+默认频道等由单个 DB actor 串行执行多条语句，但尚未
  使用显式事务；极端故障下可能留下部分写入。后续可改用 `transactional_batch` 或显式
  `BEGIN/COMMIT`。
- **token 吊销与已建流**：注销只撤销会话并清理缓存；已建立的 Pull/Push 长连接不会立即被
  踢掉（Push 仍按成员关系校验每条消息）。
- `branches = "=0.4.5"` 是 Turso 0.8.4 传递依赖在 nightly 上的编译规避，待上游修复后移除。

## 5. Android 可行性测试

见 `reports/2026-12-23-2150-android-compio-feasibility.md`。要点：

- 探针 APK 与真实 `client_app` APK 均成功为 `x86_64-linux-android` 构建；
- Android 实测（无 KVM / TCG）：compio `Runtime::new()` 在 `std::thread` 中 driver=Poll，
  `abs_art` 的 `default_rt_()`/`local_scope()` 与 `mpmc-chan` 双向通信均通过；
- 探针的 TCP/smux 两步因模拟器 guest 没有 IPv4 路由（`Network is unreachable`）失败，属于
  环境问题；宿主侧同一代码路径对真实 `im_server` 握手成功；
- 真实 `client_app` 在模拟器上验证了登录/注册、加入聊天室、进入 `#general` 文字频道、发送
  `hello from android` 并由 Pull 回显——用 `adb reverse` 把 guest `127.0.0.1:7778` 转发到宿主
  服务端（该模拟器网络无 IPv4 路由，正常模拟器应可直接访问 `10.0.2.2:7777`）；截图见
  `reports/images/2026-12-23-android-{login,rooms,chat}.png`；
- 无 KVM 的 TCG 模拟器通过自定义 ramdisk 设置 `ro.hw_timeout_multiplier=50`、`-memory 4096`
  稳定运行，避免了 `system_server` 被 Watchdog 杀死；
- 已确认 nsh 生成的 runner workspace 不读取 app `Cargo.toml` 的 `[patch]`；本产品使用一致的
  git 依赖源，未触发同名不同源问题（若引入本地 path 依赖需改用 `.cargo/config.toml` 的 patch）。
