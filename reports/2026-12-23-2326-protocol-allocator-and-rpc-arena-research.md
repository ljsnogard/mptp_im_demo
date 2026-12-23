# protocol Allocator 泛型与 mptp_rpc 上层调用者调研

> 日期：2026-12-23
>
> 范围：`mptp_im_demo` 的 `im_protocol`、`im_client`、`im_server`，以及其依赖的
> `denco`、`mptp_rpc`（`rpc_core_v1` / `mptp_client` / `mptp_smux` / `mptp_serving` / `rpc_svc_macro`）。
>
> 关联 issue：`ljsnogard/mptp_im_demo#2`（协议 allocator 泛化与 mptp_rpc 上层调用者）。
>
> 结论先行：
>
> 1. **denco 支持**带一个 allocator 泛型参数 `A` 的 DTO，能把 `abs_str::String<A>` /
>    `Vec<T, A>` 解码到调用者传入的 arena；本仓库新增的 spike 测试已用生产同款
>    `BumpListAlloc<BigPage<SegregatedFit>>` 验证。
> 2. **客户端**的 arena 属于 `PluggableMptpClient` / 底层 `MptpClient`，`MptpSession`
>    只持有它的私有 clone；适合作为 DTO decode 的“上层调用者”的是 **Client**。
>    **服务端**的 root arena 属于 `MptpServlet`，但 handler/decode 现场持有的是
>    `MptpContext`（`bump()` / `bump_clone()`）；适合作为 decode 调用者的是
>    **MptpContext**。当前二者共享同一个连接级 arena，并非真正每次请求新建 arena。
> 3. 当前 `rpc_core_v1` 的 typed decode 仍硬编码 `T: TrDecode<Alloc = Global>`，
>    协议 DTO 也仍使用 `alloc::string::String` / 默认 `Vec`；要真正把 DTO 放进
>    `BumpListAlloc`，除本调研外还需要 `rpc_core_v1`、`rpc_svc_macro` 和 protocol
>    的 API 迁移（需单独确认）。

## 1. denco 对泛型 allocator 的支持

### 1.1 机制

`abs_denco::message::TrDecode` 的类型定义（`abs_denco/src/message/codec_.rs`）包含：

- `type Alloc: Allocator;`
- `type Provider: AllocProvider<Self::Alloc> + Clone;`
- `fn decoder_with_ctx<C>(ctx: C) -> impl TrMessageDecoder<Output = Self>`，其中
  `C: TrDecodeCtx<Alloc = Self::Alloc>`。

因此 **allocator 是每个 DTO 类型的一部分**（通过 `TrDecode::Alloc` 体现），不是运行时
隐式参数。调用者用 `DecodeCtx::value(config, alloc)`（要求 `A: Allocator + Clone`）
或 `DecodeCtx::default_alloc(config)`（要求 `A: Allocator + Default`）把 arena 传给
`decoder_with_ctx`；derive 生成的 `denco_decoder_in(alloc, config)` 也接收显式 arena。

`denco_macro` 的规则（见 `denco_macro/src/lib.rs` 与 `denco_macro/tests/alloc_in_.rs`）：

- **0 个 allocator 泛型参数**：`TrDecode::Alloc = Global`；旧入口 `denco_decoder` 可用，
  不能换 arena。
- **恰好 1 个 allocator 泛型参数**：derive 按字段里的 `String<A>` / `Vec<T, A>` /
  `Box<[T], A>` 等形状生成 arena-aware 解码；`TrDecode::Alloc = A`，可用
  `denco_decoder_in` / `DecodeCtx` 指定 arena。
- **≥2 个 allocator 泛型参数**：当前 `TrDecode` / `denco_decoder_in` 不生成；`Encode`
  仍可生成（denco 的 `TwoAlloc` 测试覆盖了这一边界）。
- 嵌套 allocator 泛型子机（例如 `ArenaRoom<A>` 里放 `Vec<ArenaChannel<A>, A>`）可以
  工作：父机把同一个 provider 传给子机。
- **类型指纹与 allocator 无关**：`TrHasTypeId` 的 derive 会忽略 allocator / 生命周期
  参数（denco 的 `allocator_and_lifetime_do_not_participate_` 测试）；本仓库 spike 也
  断言了 `ArenaRoom<Global>::TYPE_ID_128 == ArenaRoom<SpikeBump>::TYPE_ID_128`。

### 1.2 本仓库 spike

新增测试：`crates/protocol/tests/allocator_spike_.rs`（需要新增的 dev-dependencies 在
`crates/protocol/Cargo.toml`：`abs_str`、`bumplist_alloc`、`mp_denco`）。

测试 DTO 使用 `abs_str::String<A>` 与 `Vec<ArenaChannel<A>, A>`，并按生产策略构造
`BumpListAlloc<BigPage<SegregatedFit>>`。结果：

- `denco_generic_allocator_decodes_into_bumplist_`：同一份 MessagePack 字节，用
  `DecodeCtx::value(config.message, bump.clone())` 解码为 `ArenaRoom<SpikeBump>`；字段
  正确，且 `bump.stats()` 的 `allocations` / `live_bytes` 增长，证明分配落在传入 arena。
- `caller_selects_arena_and_drop_reclaims_blocks_`：两个独立 arena 之间，只有调用者
  传入的那个 arena 的统计增长；drop 解码值后 `live_bytes` 回到基线且 `deallocations`
  增长，说明 `BumpListAlloc` 的 free-list 能回收这些块（长运行应用的关键）。
- `client_and_server_bump_strategies_both_decode_`：同一个 `ArenaRoom<A>` 在客户端
  默认 `BigPage<MostFullFirst>` 与服务端 `BigPage<SegregatedFit>` 两个不同 arena
  类型下都能解码，且两个 allocator 的类型指纹一致。
- `legacy_alloc_string_is_global_only_`：编译期断言
  `alloc::string::String: TrDecode<Alloc = Global>` 与
  `alloc::vec::Vec<u8>: TrDecode<Alloc = Global>`，这正是当前 protocol DTO 不能换
  arena 的原因。

运行：

```text
cargo test -p im_protocol --test allocator_spike_ --offline
```

### 1.3 迁移 protocol DTO 时的实际约束

1. 字段必须使用 allocator-aware 类型：字符串改为 `abs_str::String<A>`，容器改为
   `Vec<T, A>` / `Box<[T], A>` 等；`alloc::string::String` 没有 allocator 参数，不能
   通过 `A` 替换。
2. **字段里的类型路径要直接写成 `abs_str::String<A>`**。本仓库实验发现：如果写
   `type ArenaString<A> = abs_str::String<A>;` 再在字段里用 `ArenaString<A>`，或者
   `use abs_str::String as AbsString;` 后写 `AbsString<A>`，derive 不能识别它是
   allocator-aware String，会生成缺失的 `denco_encoder` / `__denco_decoder_in_` 调用
   而编译失败。直接写 `abs_str::String<A>` 才通过。
3. 所有嵌套 DTO 必须共享同一个 allocator 参数；不能一个字段用 `Global`、另一个
   用 `A` 还指望类型只有一个 allocator 参数。当前协议类型（如 `RoomInfo` 内含
   `Vec<ChannelInfo>`、`SessionInfo` 内含 `UserInfo`）会全部变成 `<A>`，并逐层传播。
4. 兼容性上可以给 `A` 默认值 `Global`（`RoomInfo<A = Global>`），但这意味着现有
   裸类型名仍选中 Global；要实际使用 arena，服务/控制器 trait 和调用点必须能够
   指定 `A`（见第 3 节）。

## 2. mptp_rpc 中谁应当传入 arena

### 2.1 客户端：Client 拥有 arena，Session 是单次调用的共享句柄

调用链（`mptp_rpc` 当前代码）：

- `mptp_smux::client::MptpClient<C, B>` 持有 `bump_: B`，并公开 `bump(&self) -> &B`。
- `mptp_client::PluggableMptpClient<C, P, B>` 包装它，实现
  `Borrow<B>` 与 `TrMptpClientBumpExt<Bump = B>`；`request_roundtrip_async` 从
  `self.client_.bump().clone()` 取 arena 快照，构造 `RequestTemplate_<B>`。
- `PluggableRoundtrip<'a, C, P, B>` 借用 client；内部 `MptpSession<C, P, B>` 持有
  `bump_: B`（`mptp_smux/src/client/session.rs` 的私有字段），该字段是 client arena
  的 clone，不是独立 arena。`MptpSession` 没有公开的 allocator / bump 访问器。
- `rpc_core_v1::client::proxy_` 的 typed 入口接收 `&PluggableMptpClient<C, P>`
  （默认 `B = DefaultBump`），并通过
  `<PluggableMptpClient<C, P> as Borrow<DefaultBump>>::borrow(client)` 取 arena 去做
  请求前缀/头表；响应解码目前调用 `decode_from_async_`，约束为
  `Rep: TrDecode<Alloc = Global>`（`mptp_rpc/crates/rpc_core_v1/src/client/proxy_.rs` 多处）。

结论：**客户端应由 Client（实际是 `PluggableMptpClient` / 底层 `MptpClient`）作为
arena 的所有者和给 denco 传入 arena 的上层调用者。**
`MptpSession` 是单次请求过程的视图，它只克隆 client 的 arena，既没有独立 arena，也
没有公开 arena 访问器；把 Session 当 allocator 来源需要先改 session 的所有权设计。
另外 typed unary 调用返回的 DTO 可能活过 session（session 在调用结束即释放），
Client arena 的寿命覆盖返回值，这也是 Client 更合适的原因。

如果确实希望“每次调用独立 arena”，需要让 `MptpClient::request*` 在建立 session 时
**新建** arena 并传给 `MptpSession`（而不是 clone），并让返回的 DTO 通过
`A = B`（owned handle）或生命周期参数持有它；这是另一个设计决定，会改变内存回收
时机和返回类型的生命周期，不能默认为当前行为。

### 2.2 服务端：servlet 是 root owner，MptpContext 是 decode 现场

调用链（当前代码）：

- `MptpServlet<C, H, B>` 持有 `bump_: B`（`mptp_smux/src/serving/servlet_.rs`）；
  `MptpServlet::new` 为每条连接创建
  `BumpListAlloc<BigPage<SegregatedFit>>`。
- `accept` 时 `servlet.new_request_alloc()` 只是 `self.bump_.clone()`（`servlet_.rs:125-131`），
  `ServingSession::new_` 把它存为 `alloc_`。因此当前同一连接上的多个子流**共享
  同一个 arena**，不是每条子流独立 arena（注释与“per-session”字面描述有出入，实际
  是 clone 句柄）。
- `ServingSession::allocator() -> B`（`session_.rs:145`）可以被使用。
- `router_handle_async_` 在 `mptp_serving/src/serve_handler_.rs` 中：
  `let bump = session.allocator();`，然后 `MptpContext::new_(bump, ...)`；所以
  `MptpContext.bump()` / `bump_clone()` 返回的就是同一个服务的 arena 句柄的 clone。
- `MptpContext` 是每个请求创建并传给 handler / middleware 的对象；handler 现场
  只有 `&mut MptpContext`，没有直接拿到 `MptpServlet` 的途径（servlet 也不在请求
  handler 的参数表里）。
- 当前 `rpc_core_v1::serving::body_::decode_body_async` 的签名是
  `decode_body_async<C, B, T>(session: &mut ServingSession<C, B>)`，约束
  `T: TrDecode<Alloc = Global>`；`rpc_svc_macro` 生成的 handler 在
  `expand_.rs:983 / 1901` 调用它。也就是说当前请求体解码根本没有使用 session/context
  的 bump。

结论：**服务端由 MptpContext 作为“上层调用者”最合适**——请求/响应 DTO 的生命周期
在请求内，`MptpContext` 就是请求对象并公开 `bump()` / `bump_clone()`，宏生成的
handler 可以直接用 `ctx.bump_clone()` 构造 `DecodeCtx`。`MptpServlet` 是该 arena
的 root owner（当前也是实际共享句柄的持有者），但在 handler 的 decode 现场拿不到
servlet，也不应为此把 servlet 塞进 DTO API。

需要区分两件事：

- **root owner**：当前是 `MptpServlet`（连接级 arena）；`MptpContext` 持有 clone。
- **decode 调用者**：应是 `MptpContext`（请求现场）。

如果产品要求“请求结束即整体清空、不与其他请求共享”，那要改变的是
`new_request_alloc` 的语义（每次为 session 新建 arena，或给 `MptpContext` 独立
arena），而不是把 servlet 当 decode 调用者。当前实现依赖 `BumpListAlloc` 的空闲块
回收与空页归还来让连接级 arena 在长时间运行中复用内存；这与“避免长期碎片”的目标
一致，但和“每请求严格隔离”不是一回事。

### 2.3 现状缺口：typed decode 仍固定为 Global

当前相关代码的证据：

- `rpc_core_v1/src/serving/body_.rs:62-74`：`decode_body_async` 要求
  `T: TrDecode<Alloc = Global>`。
- `rpc_core_v1/src/client/proxy_.rs`：所有 typed unary / stream 入口的 `Rep` 约束
  都是 `TrDecode<Alloc = Global>`。
- `rpc_core_v1/src/client/typed_.rs:64,82`：typed stream 的 `T` 也是
  `TrDecode<Alloc = Global>`。
- `rpc_core_v1/src/messaging/body_.rs`、`stream/just_.rs`、`codec_.rs` 中多处同样
  硬编码。
- `rpc_core_v1/src/client/proxy_.rs` 的 `ClientProxy` 只参数化 `PluggableMptpClient<C, P>`
  的默认 `B = DefaultBump`，还没有让调用者选择 client arena 类型。
- `rpc_svc_macro/src/expand_.rs` 生成的 body 解码调用 `decode_body_async(ctx.session_mut())`，
  生成的 `CallTy_` / controller trait 方法签名同样没有 allocator 泛型参数。

因此，协议的 DTO 即使改成 `<A>`，在 rpc 层仍会因 `Alloc = Global` 约束而只能
用 `Global`，或者需要为 arena 版本引入新的解码函数/新的泛型入口。若要让客户端和
服务端各自使用不同 arena（这几乎必然发生：客户端默认 `BigPage<MostFullFirst>`，
服务端使用 `BigPage<SegregatedFit>`），协议 trait / 宏生成物**必须**对 allocator
参数泛化，而不能在 trait 里固定一个具体 arena 类型；否则两边只能共同使用 Global。

## 3. 建议（供后续决策，不在本次调研中实施）

1. **协议 DTO**：将 `String` / `Vec` / `Box` 换成 allocator-aware 类型并增加一个
   `A: Allocator` 参数（可考虑默认 `Global` 保持现有调用点源码兼容）；所有嵌套 DTO
   共享同一个 `A`。字段直接写 `abs_str::String<A>`。
2. **客户端**：由 `PluggableMptpClient<C, P, B>` 提供 arena（已有 `Borrow<B>`）；
   把 typed client helper 从 `PluggableMptpClient<C, P>` 泛化为 `<C, P, B>`，
   解码时用 `DecodeCtx::value(config, client_arena)`。`MptpSession` 不需要成为
   arena 提供者；除非未来决定 per-session arena，届时再改 session 所有权。
3. **服务端**：在 `rpc_svc_macro` 生成的 handler 中通过
   `ctx.bump_clone()` 构造 `DecodeCtx`；`rpc_core_v1::serving` 增加一个接收
   allocator（或 `TrDecodeCtx`）的 `decode_body_*` 入口；`MptpServlet` 继续保持
   root owner，当前连接级共享 arena 的语义要么在文档里明确，要么改为每请求独立。
4. **宏**：`rpc_svc_macro` 的服务/控制器 `CallTy_`、方法签名与 dispatcher 需要能够
   把 `A` 从客户端/服务端各自传入；这是本次调研中最大的未决 API 改动，建议先在
   `mptp_rpc` 开 issue 定稿，再迁移 `im_protocol`。
5. 本轮只新增了 `crates/protocol/tests/allocator_spike_.rs` 与对应 dev-dependencies；
   不改任何 protocol/RPC 的公开 API，不改变现有 `Global` 行为。

## 4. 验收标准（后续实施时）

- [ ] `im_protocol` 的 DTO 在 `A = Global` 与 `A = BumpListAlloc` 下都能 roundtrip；
- [ ] 客户端 unary 响应在传入 client arena 下分配，且 `BumpListAlloc` 统计可观测；
- [ ] 服务端请求体在 `MptpContext.bump_clone()` 下分配，handler 返回后块回收；
- [ ] `TrHasTypeId` 在 `Global` / 自定义 arena 下返回相同指纹；
- [ ] 客户端与服务端可以选择不同 arena 类型（验证协议 trait/macro 确实泛化）；
- [ ] 现有 `cargo test --workspace`、`nsh check` 与 Android `nsh package` 保持通过。
