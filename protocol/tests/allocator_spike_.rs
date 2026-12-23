//! denco 泛型 allocator 与 `BumpListAlloc` 解码 spike。
//!
//! 本文件只用于回答两个问题：
//! 1. denco derive 是否支持带一个 allocator 泛型参数 `A` 的 DTO，并能把
//!    `String<A>` / `Vec<T, A>` 反序列化到调用者传入的 arena；
//! 2. 调用者传不同 arena 时，分配是否确实进入那个 arena、且 DTO drop 后
//!    `BumpListAlloc` 能回收这些块。
//!
//! 这些 DTO 是刻意独立于 `im_protocol` 当前 DTO 的对照实验：当前 DTO 使用
//! `alloc::string::String` / 默认 `Vec`（`Alloc = Global`），不能通过类型参数换
//! arena；换成 `abs_str::String<A>` / `Vec<T, A>` 后才能由调用者选择 arena。
//!
//! # allocator spike
//!
//! Spike showing that denco's derive supports one allocator generic parameter and
//! decodes into the caller-provided arena. The probe DTOs are intentionally separate
//! from the existing protocol DTOs, which still use `Global`-allocated strings/vectors.

extern crate alloc;

use core::alloc::Allocator;
use std::alloc::Global;

use abs_denco::{
    de::{DecodeMachineStatus, TrDecodeMachine, TrDecoder},
    en::{EncodeMachineStatus, TrEncodeMachine, TrEncoder},
    message::{DecodeCtx, TrDecode, TrDecodeCtx},
    type_id::TrHasTypeId as _,
};
use abs_str::String as AbsString;
use bumplist_alloc::{BigPage, BumpListAlloc, MostFullFirst, PageSize, SegregatedFit};
use denco_macro::{Decode, Encode, TrHasTypeId};
use mp_denco::message::{MpDecoder, MpEncoder, MpFormatConfig};

/// 父 DTO：自身字符串和子列表都使用同一个 allocator 参数 `A`。
#[derive(Encode, Decode, TrHasTypeId)]
struct ArenaRoom<A: Allocator> {
    /// 房间名。
    name: abs_str::String<A>,
    /// 频道列表；列表本身及其元素字符串都从 `A` 分配。
    channels: Vec<ArenaChannel<A>, A>,
}

/// 子 DTO：与父 DTO 共享同一个 allocator 参数 `A`。
#[derive(Encode, Decode, TrHasTypeId)]
struct ArenaChannel<A: Allocator> {
    /// 频道名。
    name: abs_str::String<A>,
    /// 频道序号。
    seq: u64,
}

/// 服务端策略的 `BumpListAlloc`：`BigPage<SegregatedFit>` 可跨页并带空闲块复用。
type SpikeBump = BumpListAlloc<BigPage<SegregatedFit>>;

/// 客户端默认策略的 `BumpListAlloc`：`BigPage<MostFullFirst>`。
type ClientSpikeBump = BumpListAlloc<BigPage<MostFullFirst>>;

/// 构造一个生产策略的 `BumpListAlloc`。
fn new_spike_bump_() -> SpikeBump {
    BumpListAlloc::with_policy::<BigPage<SegregatedFit>>(Global, PageSize::P2K)
        .expect("PageSize::P2K 应在当前平台受支持")
}

/// 把 `Global` 上的对照 DTO 编码成 MessagePack MapTag 字节。
fn encode_global_room_() -> Vec<u8> {
    let mut channels = Vec::new_in(Global);
    channels.push(ArenaChannel {
        name: AbsString::from_str_in("general", Global),
        seq: 1u64,
    });
    let room = ArenaRoom {
        name: AbsString::from_str_in("room-one", Global),
        channels,
    };
    let config = MpFormatConfig::map_tag_default();
    let generator = room.denco_encoder(&config.message);
    let mut encoder = MpEncoder::new(generator, config);
    encode_1byte_::<_, ArenaRoom<Global>>(&mut encoder)
}

/// 1 字节输出窗口编码；与 denco 自身测试的驱动方式一致。
fn encode_1byte_<E, T>(encoder: &mut E) -> Vec<u8>
where
    E: TrEncoder<T>,
    T: ?Sized,
{
    let mut machine = encoder.machine();
    let mut out = Vec::new();
    loop {
        let mut tx = [0u8; 1usize];
        match machine.feed(&mut tx).expect("编码不应失败") {
            EncodeMachineStatus::Progress { written, .. } => {
                assert!(written > 0usize, "1 字节窗口下编码必须前进");
                out.extend_from_slice(&tx[..written]);
            }
            EncodeMachineStatus::Success { written, .. } => {
                out.extend_from_slice(&tx[..written]);
                return out;
            }
        }
    }
}

/// 经 `TrDecode::decoder_with_ctx` 做 1 字节窗口解码。
fn decode_mp_trait_<T, C>(bytes: &[u8], config: MpFormatConfig, ctx: C) -> T
where
    T: TrDecode,
    C: TrDecodeCtx<Alloc = T::Alloc>,
{
    let parser = T::decoder_with_ctx(ctx);
    let decoder = MpDecoder::new(parser, config);
    decode_1byte_::<_, T>(decoder, bytes).expect("trait 入口解码不应失败")
}

/// 1 字节输入窗口解码；与 denco 自身测试的驱动方式一致。
fn decode_1byte_<D, T>(mut decoder: D, bytes: &[u8]) -> Result<D::Output, D::Error>
where
    D: TrDecoder<T>,
    T: ?Sized,
{
    {
        let mut machine = decoder.machine();
        let mut pos = 0usize;
        loop {
            let end = (pos + 1usize).min(bytes.len());
            match machine.feed(&bytes[pos..end])? {
                DecodeMachineStatus::Progress { read, .. } => {
                    if read == 0usize && end < bytes.len() {
                        panic!("输入未耗尽时解码必须前进");
                    }
                    pos += read;
                }
                DecodeMachineStatus::Success { .. } => break,
            }
        }
    }
    decoder
        .try_into_output()
        .map_err(|_| panic!("解码器在 Success 后必须能交出输出"))
}

/// denco derive 支持单 allocator 泛型参数，并能把嵌套字符串/列表解码进调用者传入的
/// `BumpListAlloc`。
///
/// - 目标 / Goal：`ArenaRoom<SpikeBump>` 的 `TrDecode` 把 `name`、`channels` 及子
///   字符串都分配在传入的 `SpikeBump` 中，而不是 `Global`。
///   / `ArenaRoom<SpikeBump>` decodes its strings and nested list into the supplied
///   `SpikeBump`, not `Global`.
/// - 手段 / Method：用 `Global` 值编码同一 wire；记录 arena 的 `live_bytes` /
///   `allocations` 后，经 `TrDecode::decoder_with_ctx(DecodeCtx::value(..., bump.clone()))`
///   解码；逐字段与对照值比较。
///   / Encode a `Global` value once; record the arena stats; decode through
///   `TrDecode::decoder_with_ctx(DecodeCtx::value(..., bump.clone()))`; compare fields.
/// - 判定 / Criteria：字段值相等，且 arena 的 `allocations` 与 `live_bytes` 均增长。
///   / Fields match and the arena's allocation count and live bytes both grow.
#[test]
fn denco_generic_allocator_decodes_into_bumplist_() {
    let bytes = encode_global_room_();
    let config = MpFormatConfig::map_tag_default();
    let bump = new_spike_bump_();
    let before = bump.stats();
    assert_eq!(before.live_bytes, 0usize, "新 arena 不应已有存活块");

    let ctx = DecodeCtx::value(config.message, bump.clone());
    let decoded: ArenaRoom<SpikeBump> = decode_mp_trait_(&bytes, config, ctx);
    let after = bump.stats();

    assert_eq!(decoded.name.as_str(), "room-one");
    assert_eq!(decoded.channels.len(), 1usize);
    assert_eq!(decoded.channels[0].name.as_str(), "general");
    assert_eq!(decoded.channels[0].seq, 1u64);
    assert!(
        after.allocations > before.allocations,
        "解码必须通过传入的 BumpListAlloc 分配"
    );
    assert!(
        after.live_bytes > before.live_bytes,
        "解码结果必须占用传入 arena 的存活字节"
    );
    assert_eq!(
        ArenaRoom::<Global>::TYPE_ID_128,
        ArenaRoom::<SpikeBump>::TYPE_ID_128,
        "allocator 类型参数不应改变协议类型指纹"
    );
    assert_eq!(
        ArenaChannel::<Global>::TYPE_ID_128,
        ArenaChannel::<SpikeBump>::TYPE_ID_128,
    );
}

/// 同一个 allocator 泛型 DTO 可以用客户端与服务端各自不同的 `BumpListAlloc`
/// 策略解码；wire 字节相同，分配各自进入传入的 arena。
///
/// - 目标 / Goal：`ArenaRoom<A>` 不绑定某一个具体 arena；客户端默认
///   `BigPage<MostFullFirst>` 与服务端 `BigPage<SegregatedFit>` 都能作为 `A`。
///   / `ArenaRoom<A>` is not tied to one arena; both the client default
///   `BigPage<MostFullFirst>` and server `BigPage<SegregatedFit>` work as `A`.
/// - 手段 / Method：同一份 MessagePack 字节分别解码为 `ArenaRoom<ClientSpikeBump>`
///   与 `ArenaRoom<SpikeBump>`，检查字段、两 arena 的统计增长及类型指纹一致。
///   / Decode the same bytes into `ArenaRoom<ClientSpikeBump>` and
///   `ArenaRoom<SpikeBump>`; check fields, stats, and equal type IDs.
/// - 判定 / Criteria：两次字段都正确、两 arena 都发生分配，且两个 allocator 的
///   `TYPE_ID_128` 相同。
///   / Both decodes match, both arenas allocate, and both allocator type IDs agree.
#[test]
fn client_and_server_bump_strategies_both_decode_() {
    let bytes = encode_global_room_();
    let config = MpFormatConfig::map_tag_default();

    let client_bump = BumpListAlloc::with_policy::<BigPage<MostFullFirst>>(Global, PageSize::P2K)
        .expect("PageSize::P2K 应在当前平台受支持");
    let before_client = client_bump.stats();
    let client_ctx = DecodeCtx::value(config.message, client_bump.clone());
    let from_client: ArenaRoom<ClientSpikeBump> = decode_mp_trait_(&bytes, config, client_ctx);
    let after_client = client_bump.stats();

    let server_bump = new_spike_bump_();
    let before_server = server_bump.stats();
    let server_ctx = DecodeCtx::value(config.message, server_bump.clone());
    let from_server: ArenaRoom<SpikeBump> = decode_mp_trait_(&bytes, config, server_ctx);
    let after_server = server_bump.stats();

    assert_eq!(from_client.name.as_str(), from_server.name.as_str());
    assert_eq!(from_client.channels.len(), from_server.channels.len());
    assert!(after_client.allocations > before_client.allocations);
    assert!(after_server.allocations > before_server.allocations);
    assert_eq!(
        ArenaRoom::<ClientSpikeBump>::TYPE_ID_128,
        ArenaRoom::<SpikeBump>::TYPE_ID_128,
    );
}

/// 两个 arena 之间由调用者选择；只有被传入的那个 arena 承担解码分配，并且 DTO
/// drop 后存活字节回到基线。
///
/// - 目标 / Goal：调用者传入哪个 arena，分配就落在哪个 arena；释放由 arena 回收，
///   而不是留在 `Global`。
///   / The caller-chosen arena receives the allocations, and dropping the DTO
///   releases them back to that arena.
/// - 手段 / Method：创建两个独立 `SpikeBump`；`bump_a` 解码一次并记录两个 arena 的
///   统计，drop 解码值后再读统计。
///   / Create two independent `SpikeBump`s; decode with `bump_a`, inspect both arenas,
///   drop the value, and inspect again.
/// - 判定 / Criteria：`bump_a` 的分配与存活字节增长、`bump_b` 不变；drop 后
///   `bump_a` 的 `live_bytes` 回到基线，`deallocations` 增长。
///   / `bump_a` grows while `bump_b` is unchanged; after drop `bump_a.live_bytes`
///   returns to baseline and its deallocations grow.
#[test]
fn caller_selects_arena_and_drop_reclaims_blocks_() {
    let bytes = encode_global_room_();
    let config = MpFormatConfig::map_tag_default();
    let bump_a = new_spike_bump_();
    let bump_b = new_spike_bump_();
    let before_a = bump_a.stats();
    let before_b = bump_b.stats();

    let ctx = DecodeCtx::value(config.message, bump_a.clone());
    let decoded: ArenaRoom<SpikeBump> = decode_mp_trait_(&bytes, config, ctx);
    let after_a = bump_a.stats();
    let after_b = bump_b.stats();

    assert!(after_a.allocations > before_a.allocations);
    assert!(after_a.live_bytes > before_a.live_bytes);
    assert_eq!(after_b.allocations, before_b.allocations);
    assert_eq!(after_b.live_bytes, before_b.live_bytes);

    drop(decoded);
    let dropped_a = bump_a.stats();
    assert_eq!(
        dropped_a.live_bytes, before_a.live_bytes,
        "DTO drop 后块必须归还传入 arena"
    );
    assert!(dropped_a.deallocations > after_a.deallocations);
}

/// 现有 `alloc::string::String` 仍然固定为 `Global`，这解释了当前协议 DTO 为什么
/// 不能用调用者 arena 替换。
///
/// - 目标 / Goal：确认 `alloc::string::String` 的 `TrDecode::Alloc` 是 `Global`。
///   / Confirm `alloc::string::String`'s `TrDecode::Alloc` is `Global`.
/// - 手段 / Method：用编译期泛型约束 `TrDecode<Alloc = Global>` 实例化。
///   / Instantiate a compile-time generic bound `TrDecode<Alloc = Global>`.
/// - 判定 / Criteria：本测试能编译，即说明 `String` 不接受另一 allocator；换用
///   `abs_str::String<A>` 才能把 `A` 带入 DTO 类型。
///   / The test compiles, showing `String` rejects another allocator; switching to
///   `abs_str::String<A>` is what carries `A` into a DTO type.
#[test]
fn legacy_alloc_string_is_global_only_() {
    fn assert_global_allocator<T: TrDecode<Alloc = Global>>() {}
    assert_global_allocator::<alloc::string::String>();
    assert_global_allocator::<alloc::vec::Vec<u8>>();
}
