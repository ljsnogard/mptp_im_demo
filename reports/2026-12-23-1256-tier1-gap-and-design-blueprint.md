# mptp_rpc Tier 1 落差报告与 mptp_im_demo 设计蓝图

> 状态：**Tier 1 评审草稿（2026-12-23）**，不是定稿设计。
>
> 基线：`mptp_im_demo` 当前根提交 `5fc090d`；`mptp_rpc` 当前 `feat/aspnetcore-demo`
> `35a0d22`（阶段实施提交 `7e8308f`、`07c56ad`）。
>
> 输入：`mptp_rpc/DESIGN_BLUEPRINT.md`、步骤 3 子计划
> `dev-notes/2026-12-19-0936-rpc-framework-gap-plan.md`、基线校准
> `dev-notes/2026-12-22-1308-rpc-framework-baseline-calibration.md`、步骤 3 草稿
> `dev-notes/2026-12-23-0132-rpc-framework-gap.md`、参考应用
> `mptp_rpc/external/aspnetcore-chat/`。
>
> 本文件只做**落差报告 + Tier 1 设计蓝图**，不在本文件定义 Rust 公共 API 的最终签名，
> 也不包含可直接落地的实现代码。示例中的 `MptpApp`、`MptpAppBuilder` 等名字是职责示意，
> 不是已经存在或已经批准的 API。

---

## 0. 结论与 Tier 1 应做而未做的清单

上一轮已经完成了 `rpc_svc_macro` 的主体重写、`ClientPolicy` 删除、typed Pull/Push
helper 接入插件客户端，以及 `im_demo` 的 Call、Pull、手写 Push 主线。但按
`G-T1-01`–`G-T1-04` 的原始目标和验收条件，Tier 1 仍然没有收口。应先处理或明确
以下项目，再进入 Tier 2。

### 0.1 G-T1-01：`rpc_svc_macro` 重写

1. **生成代码的 `no_std`/allocator 约束未完成。**
   - 借用参数 `&str` 的客户端转换仍生成 `::std::string::ToString`；
   - `&[u8]`、`&Vec<u8>` 的载荷类型/转换仍生成 `::std::vec::Vec`；
   - 协议端 crate 是 `no_std` 时，带借用参数的 trait 会编译失败。当前 demo 没有借用参数，
     因而掩盖了这个问题。
   - **本轮状态**：借用载荷统一改为 `::alloc::string::String` / `::alloc::vec::Vec`，
     客户端借用转换改为 `::alloc::string::ToString`；新增 `no_std_borrow` 集成测试
     在关闭 `std` 预导入的测试 crate 中编译 `&str` / `&[u8]` service trait。
2. **`Push` 宏入口语义不正确。**
   - 宏解析器接受 `#[rpc(push = "...")]`，并映射到 `MethodSet::PUSH`；
   - 但生成路径走 unary 的 0/1 body 处理：读请求 body，而不是读取请求 suffix 流；
   - controller 客户端代理还会把它当成 unary 方法生成。
   - Tier 1 不要求宏生成 Push 流，但必须明确“宏不支持 Push 流”，不能让用户得到错误语义；
     当前 demo 因此只能手写 Push。
   - **本轮状态**：宏改为在分析阶段对 `#[rpc(push = "...")]` 直接报编译错误；demo 的
     手写 Push 逃生口保留不变。
3. **controller unary 的路由参数与上下文入口不足。**
   - controller 非 Pull 端点的所有业务参数都被宏当作 0/1 个 body 参数用
     `decode_body_async` 解码；path pattern 捕获的 `{id}` 不会绑定到参数；
   - controller 业务方法拿不到 `MptpContext`，也无法自行读取 `ctx.route()`；
   - Tier 1 原计划把强类型路径绑定留到 G-T2-02，但当前基线连“手写读取 `ctx.route()`”
     的入口也没有；Tier 1 蓝图必须明确这一点，或用显式的手写 `TrEndpointHandler` 逃生口。
   - **本轮状态**：已实现 path/header/body/parts 参数绑定（`#[rpc(from = "...")]`）与
     `mptp_serving::ControllerBase` 基础视图；业务方法通过强类型参数拿到请求事实，
     手写 handler 可通过 `ControllerBase` 读取 route/header/auth/cancel。业务方法仍不直接
     接收 `MptpContext`（不提供 `from = "context"`），这是明确的当前边界。
4. **宏 Pull 的 typed 响应头是超出原计划的变更，需要定稿。**
   - 当前宏从 `Item = T` 生成 `RpcDataTypeInfo`，写响应 `Body_Type` / `Data_Type_Id`，
     并挂到 `Pull` 端点的 metadata 上；
   - 这使所有宏生成的 Pull 默认变成严格 typed Pull，改变客户端兼容性；
   - 方向符合 typed Pull 的长期目标，但必须作为设计决定明确，而不是作为 G-T1-01 的
     隐含产物。若接受，应更新蓝图/计划/测试；若不接受，Tier 1 的 typed Pull 必须手写，
     并保留协议端类型信息。
   - **本轮状态**：未改变现有宏行为（仍生成 typed Pull 响应头并挂 metadata）；定稿仍待
     用户确认。
5. **宏生成物与 controller 契约的收口不足。**
   - `Call` trait 会生成方法级 `RpcDataTypeInfo`，但 controller Pull/Push 没有对应的
     服务契约关联常量/类型信息生成；demo 只能手写 `chat_pull_info`、`chat_push_info`
     和自由路径常量。路径应由服务契约生成并持有，不能在协议端反复写成全局 `pub const`；
   - controller unary 端点没有类型头 metadata/响应类型头，客户端也走 untyped helper；
   - controller 客户端代理只覆盖非 Pull/0 或 1 body 的情况，且位于服务端隐藏模块；
   - 这些边界可以保留到 Tier 2，但必须在 Tier 1 文档中明确列出，不能靠手写复制掩盖。
   - **本轮状态**：已生成 `{Self}Contract`（controller 基础路径 / patterns / 每端点 pattern 与
     `RpcDataTypeInfo`）并为 controller unary 挂类型头与 `RpcEndpointInfo`；controller
     客户端代理现支持 path/header/body 参数，但仍只生成在服务端隐藏模块；协议端与宏端
     路径/类型信息的跨 crate 共享仍待设计。
6. **宏测试仍主要是编译形状测试，缺少运行时覆盖。**
   - 缺少 `no_std` + 借用参数的编译测试；
   - 缺少 path 参数、Push、controller 类型头/错误状态、取消和真实连接验收；
   - `phase1_macro.rs` 不能替代 G-T1-04 的真实连接测试。
   - **本轮状态**：新增 controller 参数来源分析/宏形状测试与真实连接 E2E（View/Post/
     Drop/Head、path/header/body、错误映射、无体回复、中间件安装）；Push 拒绝由分析单测
     覆盖；新增 `no_std_borrow.rs` 验证 `no_std` + `&str`/`&[u8]` 生成物不再泄漏
     `::std` 路径。取消矩阵与完整流生命周期验收仍未补齐。

### 0.2 G-T1-02：typed 客户端接入插件生命周期

1. `ClientPolicy` / `mptp_client::policy_` 已删除，`ClientProxy` 已持有
   `PluggableMptpClient`，这是正确方向。
2. **可幂等 `Call` 的可重放声明没有交付。** 当前 typed Call 构造普通
   `RequestPrefix`，默认 `Call` 为 `NonReplayable`；RPC 层没有提供按方法声明可重放的
   包装/入口。Tier 1 应完成这一设计点并补测试。
3. **最终挑战/策略结果（`PolicyCallOutcome` 或替代）没有接入 RPC 返回。** 这项来自
   `#12` 的评审待办，当前文档把它列为“若 `#12` 未覆盖”的后续项；若按 G-T1-02
   原文，它仍是未完成项。
4. 插件生命周期目前只在 `rpc_core_v1` 测试中覆盖；demo 使用 `MptpPlugins::empty()`，
   没有验证 typed Call 在 Cookie/凭据/401 有限重试路径上的行为。Tier 1 不要求认证，
   但至少应保留“typed 入口与插件入口是同一路径”的测试。

### 0.3 G-T1-03：最小装配与运行入口

1. `mptp_serving` 目前仍只有 `RadixRouter`、`MptpServlet`、`AppServices`/
   `ConnectionServices` 等零件，没有可复用的最小装配/运行入口。
2. `mptp_im_demo/crates/server` 自己实现了 `build_router_`、`serve_connection_`、
   `accept_loop_`、`run_main` 以及 tokio/LocalSet 循环。
3. 这不满足 G-T1-03 的验收条件“应用不复制 policy_e2e 的 `build_router_`/
   `with_connection_` 即可起服务”。正式 Host 可以留到 G-T2-11，但**最小可复用装配
   入口不能一起推迟**；两者是不同层次。

### 0.4 G-T1-04：真实连接的最小 RPC 验收

当前真实连接 E2E 只有 `Call -> Pull -> 广播`，没有覆盖 Tier 1 验收要求的完整形状：

1. controller `View` / `Post` / `Drop` / `Head`（含 `Head`/`Drop` 无体）未在真实连接上
   验收；
2. controller 的错误映射/状态码未在真实连接上验收；
3. 取消（服务端取消传播、客户端 `.may_cancel_with`）未在 demo 的真实连接里验收；
4. 借用参数、`no_std` 协议端和 `()`/无体回复没有组合验收；
5. typed Push helper 只在 `rpc_core_v1` 的测试里，demo 未使用；
6. 手写端点与宏端点混挂只验证了 Push 这一个点，未形成完整验收矩阵；
7. 旧 `mptp_im_demo` 的 14 个端到端验证场景（Call/`impl_of`、controller
   `View/Post/Drop`、手写 `Head/Pull/Push`、可取消慢调用、借用参数、错误映射、类型头
   中间件、混挂装配）没有被新 demo 等价覆盖，验证基线被替换掉了。

### 0.5 场景与文档问题

1. **Call 最小场景与 `Q-05` 不一致。** `Q-05` 确认的是“当前用户资料查询”，选择理由
   是“无写副作用”；当前 demo 用 `ChatService::send_message` 发送聊天消息作为 Call，
   是带副作用的写操作。Tier 1 暂无认证，可以用公开的、无副作用的查询型 Call 作为
   替代（例如房间信息查询），并在 Tier 2 认证落地后切回当前用户资料查询；不能把
   “发消息”当作最小 Call 的既定语义。
2. **文档状态未同步。** gap 文档同时存在“G-T1-01–04 已实现”和旧的“Tier 1 目前不能
   端到端跑通”两种表述；`#12`、`#14`、`#15`、`#16` 的状态仍未按实施结果更新。
3. **验证基线和计划验收标准没有回填。** 若要接受“demo 以新 IM 应用替代旧 14 场景”，
   必须明确写出替代后的等效覆盖；否则应把旧场景迁入新 demo/测试。

### 0.6 本轮补充实施状态（2026-12-23）

按用户对 controller 定义、宏组装与参数形状的反馈，本轮已落地以下内容；它们不改变
“Tier 1 是 RPC 基本功能、Tier 2 是 RPC + 中间件策略”的两层划分，只把 controller
形状与宏能提供的基础能力补齐：

1. **框架 controller 公共基础**：`mptp_serving` 新增 `TrController<C, B>` 装配契约
   （`CONTROLLER` / `PATTERNS` / `install_into` / `install_with_middleware`）、每请求
   `ControllerBase` 基础视图（method / location / route / header / auth identity /
   cancel / 待写响应头）与 `TrFromHeaderParam` 请求头解析契约。controller 采用“实现
   trait + 组合基础视图”，不是继承基类。
2. **宏生成 controller 契约与参数绑定**：`#[rpc(controller = "...")]` 实现
   `TrController`、生成 `{Self}Contract`（`CONTROLLER` / `PATTERNS` / `*_PATTERN` /
   `*_INFO`，无占位时还有 `*_LOCATION`）；端点参数支持
   `#[rpc(from = "path|header|body|parts", param = "...")]`，path 同名自动推断、header
   显式声明并按 ASCII 大小写不敏感查找、body 唯一、parts 走 `TrFromRequestParts`；提取/
   解析失败在业务方法前短路。`controller` 字符串是基础路径，方法 pattern 相对它；
   `"."` 表示基础路径本身。`Push` 宏入口明确拒绝。
3. **controller 中间件集成/组装**：`#[rpc(controller = "...", middleware = Type)]` 声明的
   中间件类型（需 `TrMiddleware<C, B>`）在生成的 installer 中按声明顺序追加到 router
   共享管线；demo 的 `RoomsController` 已用该方式安装 `TypeCheckMiddleware_`，不再手写
   `router.use_middleware(...)`。
4. **demo 与验收**：demo 新增 `RoomsController` 的 `View/Post/Drop/Head` 端点、房间 DTO、
   真实连接 E2E（path/header 绑定、404/400/409/501 错误映射、无体 Head/Drop、显式
   Head 的 header 参数、controller 安装中间件），并保留原 Call→Pull 广播 E2E。协议端
   不再定义 `CreateRoom` 等只为服务端请求抽象服务的包装 DTO：`create_room` 用
   `#[rpc(post = ".")]` 挂在 controller 根上，name 直接作为 body 方法参数。body 类型直接使用 denco 的 `TrEncode` / `TrDecode`，已移除
   `TrBodyCodec` 与 `impl_body_codec!`。验证命令见 §0.7。
5. **仍待/明确边界**：跨 crate 的 controller 契约放置（`{Self}Contract` 目前仍在
   controller 所在 crate；客户端代理也生成在服务端 crate 的隐藏模块，跨 crate 客户端
   仍依赖协议端路径/类型信息）；controller 级隔离中间件管线；`from = "context"` 的
   业务方法参数（当前手写 handler 可用 `ControllerBase`，业务方法用强类型提取器）；
   Cookie / query / 分页 / 上传、可选缺省值、统一结果类型与自定义响应头表达；G-T1-03
   的框架级最小 Host/装配入口仍未新增（demo 的 `build_router_` 仍负责根 handler、
   AppServices/ConnectionServices 与连接循环）；G-T1-02 的可重放声明/最终挑战结果未变。

### 0.7 本轮验证

- `mptp_rpc`：`cargo test -p mptp_serving -p rpc_core_v1 -p rpc_svc_macro -- --test-threads=1`
  通过（含新增的 header/controller base 单测、宏参数分析/形状测试、Pull/Push/类型头回归）；
- `mptp_im_demo`：`cargo test --workspace -- --test-threads=1` 通过，新增
  `e2e_controller_unary_binding_and_middleware_` 在真实 TCP + smux 上覆盖房间 controller；
  `cargo test --workspace` 原有 Call→Pull 广播 E2E 保持通过。
- 本轮 API 收敛：`TrBodyCodec` / `impl_body_codec!` 已删除，body helper 直接以 denco
  `TrEncode` / `TrDecode<Alloc = Global>` 为约束；`im_protocol` 不再包含 `CreateRoom`
  请求包装 DTO。
- clippy：`mptp_rpc` 的 `mptp_serving` / `rpc_core_v1` / `rpc_svc_macro` 与 demo workspace
  的 `cargo clippy --all-targets` 均无代码告警；
- 尚未执行：Android APK 构建、模拟器运行与完整取消/流生命周期矩阵。

---

## 1. 参考应用回顾：external/aspnetcore-chat 给 Tier 1 的启示

`mptp_rpc/external/aspnetcore-chat/` 是步骤 2 的 ASP.NET Core 参考应用。它不是
MPTP 实现，也不是 Tier 1 要复刻的组件清单；它的价值是展示**框架/应用/端点各自的
职责边界**。Tier 1 只取其中与 RPC 形状、端点组合、真实运行宿主有关的部分。

| 参考应用部分 | Tier 1 对应物 | 可借鉴内容 | Tier 1 不做 |
| --- | --- | --- | --- |
| `Program.cs` + `ChatApp.Build` 的 `Build`/`RunAsync` | `mptp_serving` 的最小装配/运行入口（G-T1-03） | 应用只做配置和注册，宿主统一负责启动、监听、停止和错误呈现 | 完整 DI/Options/HostedService/Host 公共 API（G-T2-11） |
| `RpcController.Call` | `#[rpc(service)]` + `#[rpc(impl_of)]` | 方法名在请求信封内；服务端 dispatcher 解码、校验、调用、映射 typed 回复/错误 | 认证身份注入（O-10/G-T2-08）；当前用户资料查询的认证语义 |
| `RoomsController` 的 `View/Post/Drop` 与 SSE `Pull` | controller 宏的 `View/Post/Drop/Head/Pull` | 同一资源可以有多种访问方法；错误映射有明确状态；同一资源的历史 View 与实时 Pull 可共存 | 请求头分页模型、Cookie/上传绑定、资源级授权（G-T2-02/01） |
| `ChatHub.PullRoom` / `PushRoom` | Pull 端点 + 手写 Push 端点 | 每个订阅独立、有界、可取消；Pull 和 Push 的方向/生命周期不同；慢消费者有明确策略 | 宏生成 Push 流（Tier 1 不要求）；SignalR/SSE/WebSocket 复刻 |
| `RoomsController` + `HistoryPaging` 的模型绑定 | 请求体/路由/头/Cookie 提取器（G-T2-02） | 绑定失败在 handler 前返回 400，不执行业务 | Tier 1 已做 path/header/body/parts 基础绑定；分页/Cookie/上传仍属 Tier 2 |
| `DefaultHeadIntrospectionMiddleware` + `EndpointCatalog` | 调用者感知的默认 `Head`/自省（G-T2-04） | 枚举端点、按调用者/策略过滤方法集合、无副作用、专用结构化响应头 | Tier 1 不做默认 Head 和自省；只做显式 `#[rpc(head = "...")]` 端点 |
| `SessionCleanupService`/会话撤销/连接清理 | 流/会话/连接生命周期（G-T2-05） | 流必须与连接/会话生命周期绑定，断开时清理订阅 | Tier 1 只做每请求取消和基本连接收尾，不做撤销级联 |
| `ChatMetrics`/`RequestLogMiddleware` | 观测扩展点（G-T2-06） | 关键生命周期可观察且不泄漏凭据 | Tier 1 不实现结构化观测 |
| `TestHost` 使用真实 Kestrel 端口 | 真实 TCP + smux 的 E2E 测试 | 验收必须跑真实连接，不是仅内存或纯编译 | Tier 1 不需要多进程/浏览器端验收 |

关键结论：

1. **参考应用的“宿主装配”是框架能力，不是业务代码。** Tier 1 应提供一个最小但可复用的
   装配/运行入口，demo 只配置服务和路由。
2. **参考应用把资源、方法、错误和流都放在统一的端点体系里。** Tier 1 controller 宏
   应至少完整覆盖 `View/Post/Drop/Head/Pull` 的基本形状，而不是让 demo 用大量手写
   handler 填补。
3. **参考应用的 Call 是带请求信封的单一端点。** 这正是 `#[rpc(service)]`/`impl_of`
   的对照；Tier 1 应验证的 Call 应是无副作用的查询型调用，不能把发消息这种写操作
   当成 Call 最小场景。
4. **默认 Head、认证/授权、Cookie/query/分页/上传绑定、撤销和观测属于 Tier 2。**
   Tier 1 已覆盖 path/header/body/parts 的基础声明式提取；其余不应提前搬入；
   但 Tier 1 蓝图必须给它们留下清楚的扩展点和边界。

---

## 2. 当前 mptp_im_demo 与 Tier 1 蓝图的实际落差

| 领域 | 当前 demo | Tier 1 蓝图要求 | 落差 |
| --- | --- | --- | --- |
| 协议端 | `ChatService` + `ChatPost`/`ChatMessage`/`RoomEvent` + 手写自由路径常量/类型信息 | 协议端只放 DTO、服务契约/marker、类型头与错误映射；路径和类型信息应作为宏生成服务契约的关联常量，路径只在端点声明处出现一次 | Call 的 `RoomSvc::PREFIX` 已对齐；Pull/Push 路径与类型信息仍是手写全局自由常量，方向错误，需要改为契约关联常量 |
| Call | `ChatService::send_message` 带副作用 | Tier 1 使用无副作用查询型 Call（例如房间信息）；Tier 2 再切到当前用户资料查询 | 场景语义偏离 `Q-05`；O-10 身份注入未暴露 |
| controller | 只有宏生成的 Pull controller；其余端点未实现 | 宏生成 `View/Post/Drop/Head/Pull` 完整基本形状；真实连接验收 | 缺少 `View/Post/Drop/Head` 端点和真实调用；unary 缺少 path 参数绑定/上下文入口 |
| Push | 手写低层 Push 端点，客户端未使用 typed Push | 宏不生成 Push 流；手写 Push 作为逃生口；typed Push helper 有真实连接验收 | 手写本身允许，但 typed Push 验收缺失；宏的 `push` 属性语义未完成 |
| 装配 | demo 自己写每连接 router/servlet/accept 循环 | 框架提供最小可复用的装配/运行入口；应用只配置服务、中间件、端点 | G-T1-03 未完成；demo 仍在复制框架胶水 |
| 客户端 | `ClientProxy` Call + `open_pull_async`；`MptpPlugins::empty()` | typed unary/controller helper、typed Pull/Push、取消、错误映射；plugins 生命周期可用 | controller unary 调用、typed Push、取消、错误映射未在 demo 真实连接覆盖；可重放声明/最终挑战未交付 |
| 类型头 | Pull 宏新增 typed 响应；Push 手写挂 metadata；Call 由 dispatcher 校验 | Tier 1 至少覆盖 Call 类型头、Pull/Push 类型头，controller unary 的类型边界明确 | Pull 宏行为需要定稿；controller unary 类型头边界未写明；协议端与宏端类型信息存在重复 |
| 取消 | demo 客户端主要用 `NonCancellableToken` 和 `timeout` | 服务端取消传播、客户端显式取消、真实连接测试 | 没有真实的合作式取消验收 |
| 验证 | 一条 `Call -> Pull` 真实 E2E；其余靠宏编译测试 | 覆盖 Call、View/Post/Drop/Head/Pull、手写 Push、错误、取消、混挂的真实连接验收 | 旧 14 场景基线被替换，Tier 1 验收门未建立 |
| 文档 | §0 声称 G-T1-01–04 已实现，但分析章节/issue 状态未同步 | 明确区分“已实现/部分实现/未实现/延后” | 状态结论互相冲突，用户无法据此判断 Tier 1 是否真的可进入下一阶段 |

---

## 3. Tier 1 设计蓝图

### 3.1 分层职责

Tier 1 只要求把以下形状跑通，不要求把 Tier 2 的横切策略提前搬进来：

| 层 | Tier 1 负责 | 明确不负责 |
| --- | --- | --- |
| 协议端 crate | DTO、service 契约、marker、由宏生成的服务契约关联常量（路径/类型信息） | 传输、服务端状态、认证策略、UI；用户手写重复的全局路径常量 |
| `rpc_svc_macro` | Call service trait/`impl_of`、controller handler/`install_into`/参数来源、controller 中间件装配与客户端代理、生成约束 | 认证/授权/重试策略；默认 Head；Cookie/query/分页/上传等 Tier 2 绑定；宏 Push 流；签名层策略执行 |
| `mptp_serving` / `mptp_smux` | 路由、端点、metadata、中间件管线、AppServices/ConnectionServices、每连接 servlet、最小装配/运行入口 | 业务状态、认证策略、默认 Head 自省（Tier 2 目标） |
| `rpc_core_v1` / `mptp_client` | 类型头、类型信息校验、typed 回复 helper、typed unary/Pull/Push helper、插件客户端生命周期、可重放声明/结果形状（G-T1-02 需补齐） | Cookie/凭据/401 的业务策略实现（Tier 2 使用和验证）、认证端点 |
| 应用（`im_server`/`im_client`） | 房间/消息业务、共享状态、业务错误、客户端连接与 UI 事件管线 | 框架胶水（由 G-T1-03 收敛）、框架不应内置的聊天业务 |
| 数据平面（PEBB） | 应用层广播候选/房间 actor | 不是 Tier 1 核心依赖；不是 `mptp_serving` 的默认依赖 |

所有示例都按以下注释标记职责：

- `// [宏生成]`：应由 `rpc_svc_macro` 生成或保证；
- `// [框架]`：应由 `mptp_serving` / `mptp_smux` / `rpc_core_v1` 提供；
- `// [应用]`：业务代码或应用装配；
- `// [Tier 1 边界]`：Tier 1 暂不实现、必须在文档中保留的边界；
- `// [Tier 2]`：后续工作包。

### 3.2 协议端契约示例

```rust
//! [应用/协议端] im_protocol：只放两端共享的契约。
//! [Tier 1 边界] 不依赖 mptp_serving / mptp_smux，保持 no_std + allocator 能力。

/// [应用] DTO：客户端与服务端共享的线上类型。
#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct RoomId(pub u64);

#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct ChatPost {
    pub sender: String,
    pub text: String,
}

#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct RoomInfo {
    pub id: RoomId,
    pub name: String,
    pub message_count: u64,
}

#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct RoomList {
    pub rooms: Vec<RoomInfo>,
}

#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub enum RoomEvent {
    Message { seq: u64, text: String },
    Ping,
}

/// [宏生成] Call service 契约：
/// - 生成 marker `RoomSvc`、`TrRpcInterface::PREFIX = "im/v1/room"`；
/// - 生成 `__Req_describe_room` / `__Req_list_rooms` / `__Call`、请求枚举
///   `RoomServiceCall`、每方法 `RpcDataTypeInfo`、`ROOM_SVC_INFO`；
/// - 生成 `ClientProxy<'a, C, P, RoomSvc>` 的 trait impl。
/// [Tier 1] Call 应是无副作用的查询型调用；Tier 2 认证落地后才替换为
/// 当前用户资料查询（Q-05）。
#[rpc(service = "im/v1/room", api = RoomSvc)]
pub trait RoomService {
    /// 查询单个房间；无写副作用。
    fn describe_room(
        &self,
        room_id: RoomId,
    ) -> impl TrMayCancel<'_, MayCancelOutput = RpcResult<RoomInfo>>;

    /// 列举房间；0 参请求，验证请求枚举的 unit 变体。
    fn list_rooms(&self) -> impl TrMayCancel<'_, MayCancelOutput = RpcResult<RoomList>>;
}

/// [宏生成] 服务契约的关联常量（形状示意）。
///
/// 路径只在端点声明处写一次：
/// - `#[rpc(controller = "im/v1/rooms")]` + `#[rpc(view = ".")]` 生成完整路径；
/// - `#[rpc(pull = "{room_id}/events")]` 生成 Pull 路径与类型信息；
/// - 手写 Push 的 pattern/type-info 也属于同一份服务契约。
///
/// 客户端和服务端都引用这里的关联常量（如 `RoomControllerSvc::K_ROOM_EVENTS`），
/// 而不是在协议端再手写 `pub const K_...` 或 `pub fn ..._info()`。
/// [Tier 1 设计点] controller 契约究竟以 marker 关联常量还是服务契约 trait
/// 暴露、是否放在协议端共享模块，仍需评审；但路径不能作为全局自由常量由使用者
/// 重复声明，这一点与 Call 的 `RoomSvc::PREFIX` 一致。
pub struct RoomControllerSvc;

impl RoomControllerSvc {
    /// [宏生成] 来自 controller 的 `controller` 基础路径声明。
    pub const PREFIX: &'static str = "im/v1/rooms";

    /// [宏生成] 各端点完整 pattern；`{room_id}` 等占位与宏生成的 handler 一致。
    pub const K_ROOMS: &'static str = "im/v1/rooms";
    pub const K_ROOM_EVENTS: &'static str = "im/v1/rooms/{room_id}/events";
    pub const K_ROOM_PUSH: &'static str = "im/v1/rooms/{room_id}/messages";

    /// [宏生成] 客户端实际提交的 location（带前导 `/`）。Tier 1 demo 先固定使用默认
    /// 房间 `general`；动态 `room_id` 的 location 生成/路径参数绑定是后续能力，不能
    /// 由客户端手写字符串。
    pub const K_ROOMS_LOCATION: &'static str = "/im/v1/rooms";
    pub const K_ROOM_EVENTS_LOCATION: &'static str = "/im/v1/rooms/general/events";
    pub const K_ROOM_PUSH_LOCATION: &'static str = "/im/v1/rooms/general/messages";

    /// [宏生成] Pull/Push 的类型头元信息是服务契约的一部分，与路径一样由宏
    /// 从端点声明/返回类型生成，并由协议端、服务端装配、客户端 helper 共享。
    /// [Tier 1 建议] 宏生成的 Pull 端点应使用这份类型信息写 typed 响应；
    /// 若团队不接受宏自动写 Pull 响应类型头，则必须用等价的手写 Pull handler
    /// 并显式挂上同一份契约。
    pub const ROOM_EVENTS_INFO: RpcDataTypeInfo = /* 宏生成 */;
    pub const ROOM_PUSH_INFO: RpcDataTypeInfo = /* 宏生成 */;
}
```

说明：

- `Call` 的请求体/响应体类型信息由协议 trait 生成，属于 Tier 1 的宏职责。
- `Call` 的路径已经通过 `RoomSvc::PREFIX` 生成；非 Call 端点的路径和类型信息也必须
  以同样方式落在服务契约上，不能由使用者在协议端重复写 `pub const`。当前 demo 的
  `K_ROOM_EVENTS_LOCATION`、`K_ROOM_MESSAGES_LOCATION`、`chat_pull_info()`、
  `chat_push_info()` 是错误形状的示例，应在宏/契约层收口。
- `RoomEvent` 在真实消息中可以是 `ChatMessage` 等更具体的 DTO；这里只示意类型边界。

### 3.3 Call service 服务端实现示例

```rust
/// [应用] Call service 的业务实现。业务实现不处理路由、不手写枚举分派。
pub struct RoomServiceImpl {
    /// [应用] 每连接 service 实例持有的共享业务句柄。
    hub_: Shared<ChatHub, CoreAlloc>,
}

/// [宏生成] `#[rpc(impl_of(RoomSvc))]` 生成隐藏模块：
/// - 方法表/服务信息；
/// - `ServiceDispatcher`：解码 `RoomServiceCall` → 按变体选择方法级
///   `RpcDataTypeInfo` → `validate_request_types` → 调业务方法 → 写 typed 回复或错误；
/// - `install_into(router, Shared<RoomServiceImpl, A>)`：绑定 `CALL /im/v1/room`
///   并挂 `RpcServiceInfo`。
///
/// [Tier 1 边界] 业务 trait 方法不能取得 `MptpContext`/`AuthIdentity`；
/// 这由 O-10 / G-T2-08 后续评审，不在 Tier 1 用线上参数绕过。
#[rpc(impl_of(RoomSvc))]
impl RoomService for RoomServiceImpl {
    fn describe_room(
        &self,
        room_id: RoomId,
    ) -> impl TrMayCancel<'_, MayCancelOutput = RpcResult<RoomInfo>> {
        // [应用] 只写业务逻辑；错误通过 RpcError::Service 保留状态和消息。
        // 未知房间用 404 语义，参数/DTO 错误由 dispatcher 的类型头/解码路径处理。
        self.hub_.describe_room_(room_id)
    }

    fn list_rooms(&self) -> impl TrMayCancel<'_, MayCancelOutput = RpcResult<RoomList>> {
        self.hub_.list_rooms_()
    }
}
```

要点：

1. **宏负责**请求枚举、方法级类型头、解码顺序、类型头校验、typed 回复、错误状态和
   `install_into`；应用不复制这些逻辑。
2. **框架负责** `RpcDataTypeInfo` 校验、body 编解码、`RpcResult` 到状态/回复的映射。
3. **Tier 1 不负责** Call 业务方法拿身份/请求上下文；因此当前示例的 Call 是无认证的
   查询。Tier 2 的 `get_profile` 场景再引入身份注入（G-T2-08）。

### 3.4 controller 端点的 Tier 1 示例

参考应用 `RoomsController` 使用路径参数 `{roomId}` 和请求头分页。Tier 1 的
controller 宏现已把**参数来源**作为端点声明的一部分：handler 参数可以来自 path
（`{room_id}` 占位）、header、body 或 `TrFromRequestParts` 提取器（`parts`）；
controller 安装时可以声明共享中间件，并通过框架公开的 `TrController` 契约与
`{Self}Contract` 常量访问路径/类型头。下面先给出参考框架的写法，再给出 MPTP 的
Rust 语法和响应形状。

#### 3.4.1 参考框架如何声明请求来源

| 框架 | 路径参数 | 请求头 | 请求体 | 参数绑定规则 |
| --- | --- | --- | --- | --- |
| ASP.NET Core MVC | `[FromRoute(Name = "...")]`；路由模板如 `rooms/{roomId}`，简单类型常可推断 | `[FromHeader(Name = "Accept-Language")]` | `[FromBody]`；每个 action 最多一个 body 参数 | `[FromRoute]` / `[FromHeader]` / `[FromBody]` / `[FromQuery]` / `[FromServices]` 等绑定源属性；`[ApiController]` 下模型状态非法自动 400。见 [Model Binding](https://learn.microsoft.com/en-us/aspnet/core/mvc/models/model-binding) |
| FastAPI (Python) | 路由 `@app.get("/items/{item_id}")`，函数参数 `item_id: int` 同名自动绑定 | `Annotated[str, Header()]` 或 `user_agent: str = Header(default=None)`；默认把参数名下划线转连字符，头名大小写不敏感 | 函数参数声明为 Pydantic 模型，默认从 JSON body 读取 | path/query 参数按名字与类型推断；Header/Path/Cookie/Body 用显式标记覆盖来源；缺失/非法在 handler 前 400/422。见 [Path Parameters](https://fastapi.tiangolo.com/tutorial/path-params/)、[Header Parameters](https://fastapi.tiangolo.com/tutorial/header-params/) |
| Rocket (Rust) | 路由 `#[get("/hello/<name>")]`，处理函数参数 `name: &str` 按名字匹配，类型实现 `FromParam` | 通过 `&Header<...>` 等请求守卫，或其他 `FromRequest` 实现 | `#[post("/", data = "<task>")] fn new(task: Json<Task>)` | 路由参数按名字匹配函数参数；不在路径里的参数按类型走请求守卫；守卫从左到右执行，失败短路。见 [Requests](https://rocket.rs/guide/v0.6/requests/) |
| Axum (Rust) | `Path<T>` 提取器，路由 `"/users/{id}"` | `HeaderMap` 提取器 | `Json<T>` / `String` 等消耗 body 的提取器 | 任意参数是提取器；不消费 body 的 `FromRequestParts` 可放前面且可多个，消费 body 的 `FromRequest` 必须是最后一个且只能一个。见 [Extractors](https://docs.rs/axum/0.8.9/axum/extract/index.html) |
| Spring MVC (Java) | `@GetMapping("rooms/{roomId}")` + `@PathVariable("roomId")` | `@RequestHeader("X-Trace-Id")`，值转换到声明类型 | `@RequestBody`，由消息转换器读取 | 参数注解显式标注来源；未注解的简单类型按约定处理；转换失败在进入方法前报错。见 [Method Arguments](https://docs.spring.io/spring-framework/reference/web/webmvc/mvc-controller/ann-methods/arguments.html) |

对 MPTP 的启示：

1. **按名字推断 path 参数**（FastAPI / Rocket）能避免重复写占位名；
2. **header / body 必须能显式覆盖来源**（ASP.NET Core / Spring），否则仅凭类型很难判断；
3. **single body 且消耗 body 的参数放最后**（ASP.NET Core / Axum）应保持为硬约束；
4. **parts 提取器**对应 `[FromServices]` / Rocket request guards / Axum `Extension` 一类
   不消费 body 的请求组件；
5. 解析/转换失败在业务方法前短路；状态码与消息由框架统一映射。

#### 3.4.2 MPTP controller 参数语法与语义

MPTP 在方法参数上使用 `#[rpc(...)]` 属性，语法与参考框架的“显式覆盖 + 常用推断”一致：

```rust
/// [宏生成] `#[rpc(controller = "...")]` 控制器。
///
/// `controller` 是基础路径：发往该路径及其子路径的请求都归这个 controller 管；
/// 方法上的 `"."` 表示基础路径本身，不再重复书写基础路径段。
///
/// 参数来源示例：
/// - `room_id` 未标注且同名占位存在于 pattern → 自动推断为 path；
/// - `#[rpc(from = "path", param = "room_id")]` 显式绑定路径占位；
/// - `#[rpc(param = "X-Trace-Id", from = "header")]` 显式绑定请求头；
/// - `#[rpc(from = "body")]` 显式声明唯一请求体；
/// - `#[rpc(from = "parts")]` 调用 `TrFromRequestParts`（AuthIdentity / App<T> / Conn<T>）。
#[rpc(controller = "im/v1/rooms")]
impl RoomsController {
    /// `View /im/v1/rooms/{room_id}`
    #[rpc(view = "{room_id}")]
    async fn get_room(
        &self,
        room_id: RoomId,
        #[rpc(param = "X-Trace-Id", from = "header")] trace_id: String,
        #[rpc(from = "parts")] caller: AuthIdentity,
    ) -> Result<RoomInfo, RoomError> {
        let _ = (trace_id, caller);
        self.hub_.describe_room_(room_id).await
    }

    /// `Post /im/v1/rooms`：`"."` 表示 controller 基础路径本身。
    /// 这里不在协议端造 `CreateRoom` 请求 DTO，name 直接作为方法参数从 body 解码。
    #[rpc(post = ".")]
    async fn create_room(
        &self,
        #[rpc(from = "body")] name: String,
    ) -> Result<RoomInfo, RoomError> {
        self.hub_.create_room_(name).await
    }

    /// `Drop /im/v1/rooms/{room_id}`：path 参数；回复无体。
    #[rpc(drop = "{room_id}")]
    async fn delete_room(&self, room_id: RoomId) -> Result<(), RoomError> {
        self.hub_.delete_room_(room_id).await
    }

    /// `Head /im/v1/rooms/{room_id}`：显式 Head；只写状态与头，不写体。
    #[rpc(head = "{room_id}")]
    async fn room_metadata(
        &self,
        room_id: RoomId,
        #[rpc(param = "X-Room-Probe", from = "header")] probe: String,
    ) -> Result<(), RoomError> {
        let _ = probe;
        self.hub_.ensure_room_(room_id).await
    }

    /// `Pull /im/v1/rooms/{room_id}/events`：path + header/parts 在流开始前提取。
    #[rpc(pull = "{room_id}/events")]
    fn room_events(
        &self,
        room_id: RoomId,
        #[rpc(param = "X-Trace-Id", from = "header")] trace_id: String,
    ) -> impl TrAsyncIterator<Item = RoomEvent, Err = RoomError> {
        let _ = trace_id;
        self.hub_.subscribe_(room_id)
    }
}
```

规则与边界：

0. **controller 语义**：`#[rpc(controller = "...")]` 的字符串是 controller 的基础路径，
   发往该路径及其子路径的请求都归这个 controller 管；端点声明里的 pattern 是相对
   基础路径的路径，`"."` 明确表示基础路径本身。方法 pattern 不应重复 controller 的
   路径前缀（例如不会出现 `controller = "im/v1"` + `view = "rooms"` 这种语义错位）。
1. **path**：未标注参数名与 pattern 的 `{name}` 占位一致时自动按 path 绑定；也可用
   `#[rpc(from = "path", param = "name")]` 显式指定。占位名不存在时编译期报错。类型通过
   `TrFromRouteParam` 解析，失败在 handler 前回 400。
2. **header**：必须显式写 `from = "header"`；`param` 是请求头名，缺省时把参数名的
   snake_case 转成 kebab-case（与 FastAPI 的默认行为一致）。头名按 ASCII 大小写不敏感
   查找，取第一个文本值；类型通过 `TrFromHeaderParam` 解析，缺失/非法在 handler 前回 400。
3. **body**：unary 端点最多一个 body 参数；显式 `from = "body"` 与“唯一未标注的非 path
   参数”二选一，不能同时推导出第二个 body。`Head` 与 `Pull` 不接受请求体。body 解码失败
   统一回 400；body 类型直接实现 denco 的 `TrEncode` / `TrDecode`（当前按
   `TrDecode<Alloc = Global>` 收发 owned body），生成类型头时还需 `TrDataTypeId`；
   RPC 层不再定义自己的 `TrBodyCodec` 概念。
4. **parts**：`from = "parts"` 使用 `TrFromRequestParts<C, B>`（如 `AuthIdentity`、
   `App<T>`、`Conn<T>` 或应用自定义提取器），在 body 解码前执行；拒绝状态由
   `TrExtractionRejection` 映射。
5. **未标注参数**：若名字不匹配 path 占位且只有一个，按兼容规则推断为 body；多个未标注
   参数直接编译错误，要求显式写出来源（避免 ASP.NET Core 那样依赖复杂隐式规则）。
6. **Push**：宏明确拒绝 `#[rpc(push = "...")]`，因为 Push 需要消耗请求 suffix 流，不能
   生成 unary body 端点；Push 仍由手写 `TrEndpointHandler` 逃生口实现。

协议端 crate 只放**客户端与服务端共同使用的线上 DTO / 响应类型 / 类型头**。path、
header、parts 这类从请求中解析出来的参数由 controller 方法签名直接声明，不应为了
服务端框架的“请求对象”抽象把所有参数再包一层放到协议端；只有客户端确实需要编码成
body 的领域值（例如聊天消息 `ChatPost`）才属于协议端契约。

#### 3.4.3 controller 的公共基础能力

Rust 不能像 ASP.NET Core 的 `ControllerBase` 那样靠继承共享成员，因此框架提供两层类型：

```rust
// [框架] mptp_serving::TrController<C, B>：每个 controller 的装配期契约。
// 宏为每个 controller 生成实现：
// - const CONTROLLER: &'static str;
// - const PATTERNS: &'static [&'static str];
// - fn install_into<A>(router, Shared<Self, A>)；
// - 默认 fn install_with_middleware(router, svc, middleware)。
pub trait TrController<C, B = DefaultBump>: Send + Sync + 'static
where
    C: TrConfig<B> + 'static,
    B: TrBumpListAlloc + AllocatorClone + Send + Sync + 'static,
{
    const CONTROLLER: &'static str;
    const PATTERNS: &'static [&'static str];

    fn install_into<A>(
        router: RadixRouter<C, B>,
        svc: Shared<Self, A>,
    ) -> Result<RadixRouter<C, B>, InsertError>
    where
        A: AllocatorClone + Send + Sync + 'static,
        Self: Sized;
}

// [框架] mptp_serving::ControllerBase<'a>：每请求的基础视图。
// 它包装 MptpContext 的对象安全视图，提供：
// method() / location() / route_param() / route_param_typed()
// header_text() / header::<T>() / auth_identity() / cancel()
// reply_written() / set_pending_header() / add_pending_header()
//
// 业务方法优先使用 path/header/body/parts 强类型参数；需要原始请求事实或写待写响应头
// 时，手写 handler 或应用辅助函数可构造 ControllerBase。
```

宏还为每个 controller 生成公共契约常量 `{Self}Contract`：

```rust
pub struct RoomsControllerContract;
impl RoomsControllerContract {
    pub const CONTROLLER: &'static str = "im/v1/rooms";
    pub const PATTERNS: &'static [&'static str] = &[...];
    pub const GET_ROOM_PATTERN: &'static str = "im/v1/rooms/{room_id}";
    pub const GET_ROOM_INFO: RpcDataTypeInfo = /* 宏生成 */;
    // 无 path 占位时还会生成 GET_ROOM_LOCATION: &'static str
}
```

`{Self}Contract` 让路径和类型头在协议侧/装配侧只声明一次；跨 crate 的协议端契约放置
仍属于后续设计点，不要求 Tier 1 demo 手写第二条来源。

#### 3.4.4 controller 与中间件的集成/组装

controller 可以在 `controller` 属性里声明安装时要接入 router 的共享中间件：

```rust
/// [宏生成] 安装时先执行 router.use_middleware(TypeCheckMiddleware_)，
/// 再绑定该 controller 的全部端点。
#[rpc(controller = "im/v1/rooms", middleware = TypeCheckMiddleware_)]
impl RoomsController { /* ... */ }

// [应用/框架] 装配点只依赖公开契约：
use mptp_serving::TrController;
let router = RoomsController::install_into(router, controller)?;
// 或需要额外中间件时：
let router = RoomsController::install_with_middleware(router, controller, AuditMiddleware_)?;
```

语义与边界：

1. `middleware = Type` 的值必须是中间件类型路径（通常为单元结构体/常量构造），并且该类型
   实现 `TrMiddleware<C, B>`；宏生成的 installer 把它声明的中间件按声明顺序追加到 router
   管线，不决定具体策略的执行顺序和短路逻辑。
2. router 只有一条共享管线；controller 声明的中间件在安装时生效，所有已绑定和之后绑定的
   端点都会经过它。若未来需要 controller 级隔离管线，属于 G-T2-03 之后的扩展，不在 Tier 1
   假装实现。
3. `install_with_middleware` 只是“先 `use_middleware` 再 `install_into`”的公开装配入口，
   中间件顺序仍由应用安装顺序显式决定；宏不实现认证、类型校验、重试、限流等策略。
4. 生成 installer 的 where 子句包含 `Type: TrMiddleware<C, B>`，因此配置特定中间件只会
   在匹配的服务端配置类型上实例化，不会偷偷放宽为泛化行为。
5. controller 的 unary 端点现在会挂 `RpcDataTypeInfo`（controller unary 使用
   `TypePolicy::Optional` 兼容旧客户端；Pull 保持 strict）与 `RpcEndpointInfo`；类型校验
   中间件因此可以在 View/Post/Call/Head/Drop 进入 handler 前检查请求头，并在 handler 后
   由宏写 typed 响应头。响应形状见下。

#### 3.4.5 响应形状

1. **View / Post / Call（unary）**：`async fn` 返回 `Result<T, E>`，`E: TrReplyError`。
   成功写 `200` + `T` 的 MessagePack body，并写 `Body_Type` / `Data_Type_Id` 响应类型头
   （controller unary 的 `RpcDataTypeInfo` 为 `Optional` 策略，避免破坏不发数据头的旧
   客户端；Pull 为 strict）。失败时用 `E::status()` / `E::message()` 写状态与错误体。
2. **Head / Drop**：成功只写状态、不写体；失败也只写状态（错误体写不出去，这是 MPTP
   无体语义）。Drop 仍可有请求体（例如删除请求的载荷）；Head 不接受请求体。
3. **Pull**：在流开始前完成 path/header/parts 提取；成功写 typed 响应前缀（`Body_Type` +
   `Data_Type_Id`）并逐项写 suffix；提取失败写 400 且不启动流。流中途错误的最终语义
   仍归 Q-08 / G-T2-07，不在本轮伪装成已定稿。
4. **自定义响应头/标题**：业务方法返回 `Result<T, E>` 时由宏/错误映射决定状态；需要设置
   任意响应头时，当前通过手写 `TrEndpointHandler`/中间件使用 `pending_headers` 或
   `ControllerBase::set_pending_header`；把这套能力搬进 controller 方法返回值属于后续
   结果类型设计，不在 Tier 1 假装已支持。
5. **客户端代理**：controller 代理参数包含 path/header/body 来源（`parts` 是服务端提取器，
   不线上传输）；path 占位按参数值替换并拼 location，header 包装成额外请求头，body 仍
   唯一；`Head`/`Drop` 走无体客户端入口。客户端代理目前生成在服务端同一 crate 的隐藏模块，
   跨 crate 仍使用协议端的路径/类型信息与框架 helper。

要点：

1. **View/Post/Drop/Head/Pull 都由宏生成 handler/install/代理**；Tier 1 不允许 demo
   再手写这些常规路径来绕开宏；Push 是明确的宏拒绝项与手写逃生口。
2. **Tier 1 已覆盖 path/header/body/parts 的声明式提取**；Cookie、查询/分页模型、
   上传“元数据+二进制”、可选缺省值和统一结果类型仍是 G-T2-02 / 后续工作。
3. controller 的 `RoomError` 通过 `TrReplyError` 映射状态和错误消息；不要手写状态回复。

### 3.5 手写 `Push` 逃生口示例

Tier 1 不要求宏生成 Push 流；Push 端点手写，但必须是**公开、受测的逃生口**，并验证
typed Push helper。

```rust
/// [应用/逃生口] Tier 1 的 Push 端点手写，因为宏不生成“读取请求 suffix + 回复”的
/// 流式端点。宏的 `#[rpc(push = "...")]` 当前不能给出这个语义，Tier 1 应明确禁止或
/// 标记为未支持，而不是生成 unary body 路径。
///
/// [框架] 手写 handler 实现 `TrEndpointHandler`；装配者给它挂
/// `RpcDataTypeInfo` metadata（`RoomControllerSvc::ROOM_PUSH_INFO`），并绑定
/// `MethodSet::PUSH`。
/// [应用] handler 自己读取 `ctx.req_suffix_async()`、按 `TypedJustFlux<ChatPost>`
/// 逐项消费、校验大小、写入房间 actor；读尽后回无体 200，超限回 413。
/// [Tier 2] 若宏将来支持 Push，可替换此手写端点，但必须保留流取消/错误语义。
pub struct PushMessagesHandler_;

/// [框架/应用装配] 手写端点与宏生成的 Call/controller 端点挂在同一个 router 上。
/// 这是 Tier 1 的“混挂”验收点，不是临时退路。
fn install_push_(
    router: RadixRouter<ServerCfg>,
    bump: DefaultBump,
) -> Result<RadixRouter<ServerCfg>, InsertError> {
    router.bind_endpoint(
        Endpoint::new(
            RoomControllerSvc::K_ROOM_PUSH,
            MethodSet::PUSH,
            Arc::new_in(PushMessagesHandler_, bump),
        )
        .with_metadata(RoomControllerSvc::ROOM_PUSH_INFO),
    )
}
```

客户端侧：

```rust
// [框架] typed Push helper：写请求 suffix 的类型头，按 ChatPost 编解码，流开始后
// 不自动重放；取消传播到流写入。
let mut push = open_push_async::<_, _, ChatPost>(
    &client,
    RoomControllerSvc::K_ROOM_PUSH_LOCATION,
    RoomControllerSvc::ROOM_PUSH_INFO,
)
.may_cancel_with(cancel.child_token())
.await?;

// [应用] 逐项写入；结束/取消由应用按业务语义决定。
// （具体 Slot/Flux API 以当前框架为准；Tier 1 验收要求真实连接可读写并能取消。）
```

### 3.6 客户端使用示例

```rust
// [应用/客户端] 客户端使用 PluggableMptpClient；Tier 1 不需要认证插件，但不得绕过
// 插件客户端另建一套策略。
let client: PluggableMptpClient<ImClientConfig, MptpPlugins> =
    connect_and_wrap_(/* ... */);

// 1) [宏生成] Call：marker 代理；调用点只出现业务参数。
let info: RoomInfo = client
    .call::<RoomSvc>()
    .describe_room(RoomId(1))
    .may_cancel_with(cancel.child_token())
    .await?;

// 2) [宏生成] controller unary：服务端模块内可用 `{Self}Rpc` 代理；
//    跨 crate 客户端通过服务契约上的关联常量和框架 helper，不手写路径字符串。
//    [Tier 1 边界] controller 代理目前只覆盖 0/1 body unary；Pull/Push 无生成代理。
let rooms: RoomList = call_endpoint_async(
    &client,
    AccessMethod::View,
    RoomControllerSvc::K_ROOMS_LOCATION,
    ListRoomsRequest::default(),
)
.may_cancel_with(cancel.child_token())
.await?;

// 3) [框架] typed Pull：请求写 Body_Type + Accept，校验响应 Body_Type/Data_Type_Id，
//    成功后交出 typed flux；流不自动重放。
let events = open_pull_async::<_, _, RoomEvent>(
    &client,
    RoomControllerSvc::K_ROOM_EVENTS_LOCATION,
    RoomControllerSvc::ROOM_EVENTS_INFO,
)
.may_cancel_with(cancel.child_token())
.await?;

// 4) [框架/应用] typed Push：见 §3.5。
```

客户端层要求：

1. Tier 1 至少验证 Call `ClientProxy`、controller unary helper、typed Pull/Push helper
   的真实连接路径；
2. 每个入口都可取消；取消应传播到等待/写流点，不能只在外层 `select!` 丢弃 future；
3. `Call` 的可重放声明由 RPC 层提供（例如查询型 Call 可声明可重放，写型默认不可重放）；
   流式调用不自动重试；
4. 认证、Cookie、凭据、401 有限重试属于 Tier 2 插件能力；Tier 1 只用空插件验证
   `PluggableMptpClient` 的标准路径，但 RPC typed 入口不应绕过它；
5. 最终挑战/策略结果暴露方式（`PolicyCallOutcome` 或替代）是 G-T1-02 的收口项，需在
   Tier 1 明确接口，或由用户正式决定后移到 Tier 2 并更新任务状态。

### 3.7 最小装配与运行入口示例

参考应用的 `ChatApp.Build` 负责应用装配，`Program` 只调用 `RunAsync`；
`TestHost` 复用同一装配在**真实端口**上测试。Tier 1 的 `mptp_serving` 需要提供对应的
最小入口，而不是让每个应用重复写 `build_router_`/`serve_connection_`。

```rust
// [框架 G-T1-03] 目标最小装配/运行入口（示意名，API 形状待用户确认）。
// 宿主负责：
// - 监听 TCP、smux 握手、每连接 MptpServlet；
// - 每连接的 router/service 工厂调用；
// - 调用者 spawner/运行时适配、连接取消、优雅关闭、错误报告；
// - 测试可以直接复用同一入口启动真实端口。
let app = MptpApp::new_in(app_bump)
    .insert_shared(ChatHub::new_room_()?)
    .connection_router(|scope, bump| {
        // [应用] 这里只配置路由内容，不写 accept 循环，也不写每连接 servlet 循环。
        let router = RadixRouter::new_in(
            Arc::new_in(FallbackHandler_, bump.clone()),
            scope.new_connection_in(bump.clone()),
            bump.clone(),
        );
        let router = router.use_middleware(TypeCheckMiddleware_);
        let router = __rpc_controller_RoomController::install_into(
            router,
            Shared::new(RoomController::new_(scope.get::<ChatHub>()?), CoreAlloc),
        )?;
        let router = __rpc_impl_of_RoomServiceImpl_via_RoomSvc::install_into(
            router,
            Shared::new(RoomServiceImpl::new_(scope.get::<ChatHub>()?), CoreAlloc),
        )?;
        let router = install_push_(router, bump)?;
        Result::Ok(router)
    })
    .on_error(|err| { /* [框架] 连接/子流错误报告点 */ });

// [框架] 统一 accept/连接任务/关闭流程。
serve_tcp(listener, app, shutdown).await?;
```

要点：

1. **框架负责**把 `AppServices` → `ConnectionServices` → 每连接 router → `MptpServlet`
   → accept 循环串起来；这是 G-T1-03 的最小装配入口，不是 G-T2-11 的正式 Host 配置系统。
2. **应用负责**业务共享状态、router 内容（根 handler、中间件、`install_into`、手写
   端点）和业务错误；应用不再复制 `build_router_`/`serve_connection_`/accept 循环。
3. 测试应复用该入口在真实端口启动服务，而不是另写一套测试专用装配。
4. 正式 Host/配置/日志/健康检查/后台清理属于 G-T2-11，不在本蓝图要求在 Tier 1
   完成。

### 3.8 中间件、类型头与 metadata 的 Tier 1 用法

```rust
// [框架] TrMiddleware + EndpointMetadata + Pipeline 是框架能力；
// [应用/示例] TypeCheckMiddleware 读取 endpoint.metadata().get::<RpcDataTypeInfo>()，
// 在 handler 前调用 validate_request_types，失败时短路为 400/406。
//
// Tier 1 的类型头边界：
// - Call endpoint：元数据是 RpcServiceInfo；dispatcher 在解码请求枚举后按方法选
//   RpcDataTypeInfo 校验并写 typed 响应；
// - Pull endpoint：宏生成/挂载 RpcDataTypeInfo，响应写 Body_Type/Data_Type_Id；
// - Push endpoint：手写端点由装配者挂 RpcDataTypeInfo；
// - controller unary（View/Post/Drop/Head）：宏挂 RpcDataTypeInfo（TypePolicy::Optional，
//   兼容不发数据头的旧客户端）与 RpcEndpointInfo；中间件在 handler 前校验头，宏写 typed
//   响应头；Head/Drop 仍无响应体。
```

### 3.9 PEBB/广播的放置

- PEBB 是应用可选的广播数据平面候选，不是 Tier 1 阻塞项，也不是 `mptp_serving`
  的核心依赖。
- Tier 1 demo 可以把 `ChatHub`/`RoomActor` 放在应用层的 `AppServices` 中，使用 PEBB
  或简单有界队列都可以；宏和框架不感知 PEBB 类型。
- Tier 1 不要求运行 S-PEBB-1/2/3 spike；如果 demo 使用 PEBB，应在应用文档中标明它是
  应用数据平面选择，不作为框架默认依赖的结论。

---

## 4. Tier 1 验收场景建议

所有场景都应在真实 TCP + smux 上运行，并由 `im_server`/`im_client` 的真实客户端
驱动；纯编译测试只作为形状测试，不能替代验收。

### 4.1 宏与协议端

1. `#[rpc(service = "...", api = ...)]` 生成 marker、请求枚举、方法级类型头、
   `ClientProxy` impl；
2. `#[rpc(impl_of(...))]` 生成 dispatcher 与 `install_into`，覆盖成功、未知方法/解码
   错误、业务错误和类型头不匹配；
3. controller `View/Post/Drop/Head/Pull` 均生成 handler、`install_into`，并可与手写
   Push 混挂；
4. `no_std` 协议端带 `&str`/`&[u8]` 借用参数的生成代码可编译；
5. 生成代码不再要求 `S`/`R` 泛型；service 实例使用 `Shared`/显式 allocator；不使用
   `std` 假设；
6. 宏 Pull 的 typed 行为按本文件 §3.2 的决策执行，并有对应测试。

### 4.2 真实连接业务场景

| 场景 | 客户端动作 | 服务端验证 | Tier 1 点 |
| --- | --- | --- | --- |
| Call 查询 | `client.call::<RoomSvc>().describe_room(id)` | 成功返回 DTO；未知房间返回业务错误；类型头校验生效 | Call/`impl_of`/ClientProxy/错误映射 |
| controller View | `View /im/v1/rooms` 与 `View /im/v1/rooms/{room_id}` | 列表返回；path 参数解析；未知房间返回业务错误 | View 生成、path 绑定与 client helper |
| controller Post | `Post /im/v1/rooms`（`post = "."`）+ body `name: String` | 创建成功/参数错误；无认证；无需协议端请求 DTO | Post 生成与 body 参数绑定 |
| controller Drop | `Drop /im/v1/rooms/{room_id}` | path 参数解析；回复无体；业务错误无副作用 | Drop 无体与 path 绑定 |
| controller Head | `Head /im/v1/rooms/{room_id}` + `X-Room-Probe` header | 回复无体；header 缺失/非法在 handler 前 400；不执行写路径 | Head 无体、header 绑定（不是默认 Head） |
| Pull | `open_pull_async` 打开房间事件流 | 两个客户端各自独立订阅、join tail、收到广播；取消/断开清理 | 宏 Pull、typed 响应、流生命周期基础 |
| Push | `open_push_async` 逐项发送 `ChatPost` | 手写 Push 读请求 suffix、写房间广播；结束/取消；超限错误 | 逃生口混挂、typed Push helper |
| 取消 | Call/controller/stream 使用真实取消令牌 | 服务端协作式取消，无悬挂任务 | Tier 1 取消验收 |
| 错误 | 非法 DTO、未知资源、类型头不匹配 | 400/404/406 与业务错误映射；无副作用 | R-API-07 请求阶段基础 |

### 4.3 旧 14 场景验证基线

原 `DESIGN_BLUEPRINT` 验证基线包含：

- Call service trait / `impl_of`；
- controller `View/Post/Drop`；
- 手写 `Head/Pull/Push`；
- 可取消慢调用；
- 借用参数；
- 错误映射；
- 类型头中间件；
- 混挂装配。

新 demo 应逐项给出对应测试；若某场景被替换（例如旧 `Head/Pull` 从手写改用宏生成），
必须验证**替代后行为等价**，不能只留下更窄的 Call→Pull E2E。

---

## 5. 需要用户确认的 Tier 1 设计点

1. **宏 Pull 的 typed 响应头是否纳入 Tier 1 宏职责？**
   - 建议纳入：typed Pull 是 Tier 1 验收项，且 typed Pull 客户端已经要求响应类型头；
     由宏生成可以避免 demo 重复手写 handler 和协议端类型信息。
   - 若不纳入，则 Tier 1 必须把“手写 typed Pull”写成正式标准路径，并保留协议端
     类型信息到装配的显式挂载。
   - **本轮状态**：宏已生成 typed Pull 响应头并挂 `RpcDataTypeInfo`；若团队最终决定
     不纳入，需要改回手写路径并同步测试与兼容性说明。
2. **宏 `Push` 入口如何处理？**
   - 建议 Tier 1 明确拒绝/禁用 `#[rpc(push = "...")]`，或清楚地标注为“未实现的
     流式端点”；不能让用户只得到一个 unary body 路径。Push 由手写 `TrEndpointHandler`
     实现，待后续宏再支持。
   - **本轮状态**：已采用“编译期拒绝”方案，错误信息明确指向手写 `TrEndpointHandler`；
     宏不再生成错误的 unary body 路径。
3. **G-T1-03 的最小装配入口采用什么形式？**
   - 方案 A：`mptp_serving` 提供装配 helper + 示例/测试辅助（较小 API 面）；
   - 方案 B：引入最小 `App`/`Host` 类型（更接近参考应用 `ChatApp.Build`）；
   - 无论哪种，验收都是 demo 不再复制 `build_router_`/`serve_connection_`/accept 循环。
   - **本轮状态**：未新增框架级 Host/装配类型；controller 的中间件/契约组装已内聚到
     `TrController`，但 demo 的每连接 router、AppServices/ConnectionServices 与 accept
     循环仍由应用代码持有，此项继续待用户选择 A/B。
4. **controller unary 的路径参数在 Tier 1 如何取舍？**
   - 原建议：Tier 1 用 body 携带资源 id，Pull 继续按参数名读取路径参数；Tier 2
     G-T2-02 再统一强类型路径/头/Cookie/body 绑定；或提前实现最小路径参数绑定。
   - **本轮状态**：已提前实现 path/header/body/parts 的参数绑定与失败短路；Tier 2 的
     G-T2-02 范围收敛为 Cookie / query / 分页 / 上传 / 可选缺省值 / 统一结果类型等
     扩展，不再要求重做 path/header/body 基础提取。
5. **`#12` 的可重放声明和最终挑战/结果暴露是否在 Tier 1 收口？**
   - 计划原文要求完成；若用户决定把“最终挑战/结果暴露”推迟到 Tier 2，应把
     G-T1-02 的验收改为部分完成，并登记后续 issue/任务，而不是标记 `#12` 完成。
   - **本轮状态**：未改；仍需用户确认是否收口或明确延期。
6. **Tier 1 Call 场景是否改为无副作用查询？**
   - 建议：Tier 1 用房间信息查询；Tier 2 认证落地后按 Q-05 替换为当前用户资料
     查询。若保留 `send_message` 作为 Call，需要明确其写副作用、幂等/重试和
     replayability 语义。
   - **本轮状态**：未改；demo 的 Call 仍是 `send_message`，此设计点继续有效。

---

## 6. 与旧蓝图的差异建议

1. **把“宏 Pull 不写响应类型头”从目标蓝图的“边界”改为待定/待评审项。** 该条更像
   实现阶段记录，不应阻止 Tier 1 把 typed Pull 做成可验收能力；但一旦接受宏 typed
   Pull，必须更新蓝图、计划、测试和兼容性说明。
2. **把“controller 端点不挂 RpcDataTypeInfo”同样视为阶段边界，而不是架构原则。**
   Tier 1 可以只让 Pull 挂；Tier 2 如要让 controller 参与统一类型头中间件，需要
   G-T2-03 的设计。
3. **把“最小装配入口”和“正式 Host”明确拆开。** 前者是 G-T1-03 的 Tier 1 验收，
   后者是 G-T2-11 的后续工作；不能用“正式 Host 待评审”解释最小装配入口缺失。
4. **把“新 demo 替代旧 14 场景”写成显式决定。** 如果保留旧基线，应补回缺失场景；
   如果决定替代，应列出每一项的等效测试和剩余边界，不能让验收基线静默消失。

---

## 7. 落地顺序建议（仅 Tier 1，不含 Tier 2 实现）

1. 先定稿 §5 中的宏 Pull、Push、最小装配入口和 controller 参数边界；
2. 补齐 G-T1-01 的生成约束与宏测试（`no_std`、借用参数、Push 拒绝/未支持、路径参数
   边界）；
3. 完成 G-T1-02 的可重放声明/最终结果设计，并标记为完成或按用户决定明确延期；
4. 实现 G-T1-03 的最小装配/运行入口，把 demo 的每连接装配和 accept 循环迁走；
5. 按 §4 重建 demo：Call 查询、controller `View/Post/Drop/Head/Pull`、手写 Push、
   真实连接 E2E、取消/错误/类型头/混挂；
6. 最后更新 `DESIGN_BLUEPRINT`、gap 文档、`#12/#14/#15/#16` 状态与验证基线，再进入
   Tier 2 的 RPC + 中间件计划。
