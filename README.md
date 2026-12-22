# mptp_im_demo

基于 `mptp_rpc` 的 IM 演示：`im_server` 用 PEBB 做房间广播，`im_client` + `client_app` 提供 nsh 客户端。
项目没有认证，默认房间为 `general`，UDP/TCP 之外只走 MPTP over smux。

## 结构

| 目录 | 职责 |
| --- | --- |
| [`protocol`](protocol/src/lib.rs) | DTO、路径常量、`ChatService`（`#[rpc(service)]`）与 Pull/Push 类型头元信息 |
| [`server`](server/src/lib.rs) | `CALL /im/v1/chat`（宏生成 Call service）、`Pull /im/v1/rooms/general/events`（宏生成 Pull controller）、手写低层 `Push`、PEBB 房间 actor、tokio + smux 装配 |
| [`client`](client/src/lib.rs) | 后台连接线程：真实 TCP + smux、`PluggableMptpClient`、宏生成的 `ClientProxy` 发送、typed Pull 接收 |
| [`client_app`](client_app/src/lib.rs) | nsh Rust GUI：连接表单、消息列表、发送区；默认连接 Android 模拟器宿主 `10.0.2.2:7777` |

## 数据流

1. 客户端打开 `Pull /im/v1/rooms/general/events`，服务端为每次订阅从 PEBB base reader
   克隆独立 reader，从当前 tail 开始读。
2. 客户端 `send_text` 通过宏生成的 `ChatService::send_message` 发起一次 `CALL /im/v1/chat`；
   服务端 dispatcher 校验类型头、解码请求、调用业务实现，把 `ChatPost` 交给房间 actor。
3. actor 是 PEBB 唯一写者，为消息分配 `seq` 与 Unix 毫秒时间，写入 PEBB；所有 Pull 订阅者
   各自读到该 `RoomEvent`。
4. ping 由 actor 约每 3 秒写入 PEBB；`im_client` 过滤 `Ping`，不展示到 UI。

服务端同时保留手写低层 `Push /im/v1/rooms/{room}/messages` 端点作为备用发布路径；主客户端
使用 `ChatService` Call。当前只支持 `general` 房间。

## 运行与测试

```bash
# 服务端（默认 0.0.0.0:7777，可用 --bind 或 IM_BIND 覆盖）
cargo run -p im_server

# 全 workspace 测试；默认包含真实 TCP + smux 的 Call→Pull 双客户端 E2E
cargo test --workspace -- --test-threads=1

# 客户端静态检查（独立 nsh workspace，不加入根 workspace）
cd client_app
nsh check

# 构建 x86_64 Android APK（需配置 Android SDK/NDK；输出在 client_app/.nsh/out-*）
nsh package --target android --abi x86_64 -o .nsh/out-x86_64
```

`im_server` 的 `e2e_two_clients_call_to_pull_broadcast_` 覆盖：alice 通过 Call 发送并收到
Pull 回显（`seq=1`）、bob 加入后只收 join 之后的消息（`seq=2`）、两端收到完全一致的广播、
优雅关闭。`client_app` 使用 `nsh-base` 最小特性集以减小 Android 打包体积。
