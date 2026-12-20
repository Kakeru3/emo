//! Java 26.3 の位置付きの鐘だけを扱う。型と wire の境界は合成ホスト専用。
use azalea::{
    buf::{AzBuf, Ctx},
    protocol::packets::{
        PROTOCOL_VERSION, ProtocolPacket, VERSION_NAME,
        game::{ClientboundGamePacket, ClientboundSound as Sound, c_sound::SoundSource},
    },
    registry::{Holder, Registry, builtin::SoundEventKind},
};
use eyre::{Result, ensure, eyre};
use std::io::Cursor;

const SOUND_ID: u32 = 119;
const BELL_ID: u32 = 167;
const BODY_LEN: usize = 31;
// Reference は registry ID + 1 の VarInt。続く Blocks も最短形だけを許可する。
const PREFIX: [u8; 3] = [0xa8, 0x01, 0x04];

fn in_world([x, y, z]: [f64; 3]) -> bool {
    let horizontal = -30_000_000.0..30_000_000.0;
    horizontal.contains(&x) && (-64.0..320.0).contains(&y) && horizontal.contains(&z)
}

/// Pumpkin の CSoundEffect::new と同じく 8 倍後にゼロ方向へ切り捨てる。
/// 先に有限な世界範囲を要求し、NaN や範囲外が有効な i32 に化けるのを防ぐ。
pub fn bell(position: [f64; 3], seed: u64) -> Result<Sound> {
    ensure!(in_world(position), "invalid bell position");
    let [x, y, z] = position.map(|v| (v * 8.0) as i32);
    Ok(Sound {
        sound: Holder::Reference(SoundEventKind::BlockBellUse),
        source: SoundSource::Blocks,
        x,
        y,
        z,
        volume: 2.0,
        pitch: 1.0,
        seed,
    })
}

fn validate(sound: &Sound) -> Result<()> {
    ensure!(
        matches!(sound.sound, Holder::Reference(SoundEventKind::BlockBellUse))
            && sound.source == SoundSource::Blocks
            && sound.volume.to_bits() == 2.0_f32.to_bits()
            && sound.pitch.to_bits() == 1.0_f32.to_bits(),
        "unsupported bell"
    );
    // 受信座標は 1/8 格子。全 i32 がこの換算で正確に表せる。
    let position = [sound.x, sound.y, sound.z].map(|r| f64::from(r) / 8.0);
    ensure!(in_world(position), "invalid bell position");

    let packet = ClientboundGamePacket::Sound(sound.clone());
    ensure!(
        PROTOCOL_VERSION == 777
            && VERSION_NAME == "26.3"
            && packet.id() == SOUND_ID
            && packet.name() == "sound",
        "unsupported sound protocol"
    );
    // 固定 builtin だけを参照する。動的 registry の resolver は受け取らない。
    let ctx = Ctx::default();
    let id = SoundEventKind::BlockBellUse
        .to_id(ctx)
        .map_err(|_| eyre!("invalid sound registry"))?;
    ensure!(
        id == BELL_ID
            && matches!(
                SoundEventKind::from_id(ctx, id),
                Ok(SoundEventKind::BlockBellUse)
            ),
        "invalid sound registry"
    );
    Ok(())
}

/// packet ID を除いた正規の本体を作る。
pub fn encode(sound: &Sound) -> Result<Vec<u8>> {
    validate(sound)?;
    let mut body = Vec::with_capacity(BODY_LEN);
    sound
        .azalea_write(Ctx::default(), &mut body)
        .map_err(|_| eyre!("bell encoding failed"))?;
    ensure!(
        body.len() == BODY_LEN && body.starts_with(&PREFIX),
        "invalid bell encoding"
    );
    Ok(body)
}

/// 先頭で Direct や他の packet を除外し、最後に全バイトの対応も確認する。
pub fn decode(id: u32, body: &[u8]) -> Result<Sound> {
    ensure!(
        id == SOUND_ID && body.len() == BODY_LEN && body.starts_with(&PREFIX),
        "invalid bell header"
    );
    let mut input = Cursor::new(body);
    let sound = Sound::azalea_read(Ctx::default(), &mut input)
        .map_err(|_| eyre!("bell decoding failed"))?;
    ensure!(
        input.position() == BODY_LEN as u64 && encode(&sound)? == body,
        "invalid bell encoding"
    );
    Ok(sound)
}

const EAR80: [i32; 3] = [440, 5248, 200];
const SCALE: i128 = 80;
const SIDE: i128 = 4 * SCALE;

/// 合成規則。耳は 1/80 ブロック、セルの下端はブロック単位。
/// 各軸で遠い端を選ぶと閉包の最遠隅が得られる。i32 の全入力で
/// 各差の絶対値は 2^38 未満なので、三軸の二乗和も i128 に収まる。
pub fn audible(cell_origin: [i32; 3], ear80: [i32; 3]) -> bool {
    let mut distance2 = 0;
    for (a, e) in cell_origin.into_iter().zip(ear80) {
        let delta = i128::from(e) - i128::from(a) * SCALE;
        distance2 += delta.abs().max((delta - SIDE).abs()).pow(2);
    }
    distance2 <= (12 * SCALE).pow(2)
}

fn contains(cell_origin: [i32; 3], ear80: [i32; 3]) -> bool {
    cell_origin.into_iter().zip(ear80).all(|(a, e)| {
        let start = i128::from(a) * SCALE;
        (start..start + SIDE).contains(&i128::from(e))
    })
}

#[derive(Debug, PartialEq)]
pub(super) enum Location {
    Unknown,
    Estimated([f64; 3]),
}

pub(super) fn project(sound: &Sound) -> Result<Option<Location>> {
    validate(sound)?;
    // ここからは負側も floor。受信位置のセル内の差は採否にも使わない。
    let a = [sound.x, sound.y, sound.z].map(|r| 4 * r.div_euclid(32));
    if !audible(a, EAR80) {
        return Ok(None);
    }
    if contains(a, EAR80) {
        return Ok(Some(Location::Unknown));
    }
    // 格子点を避けつつ、切捨て前の各軸誤差も 35/16 未満に収める。
    Ok(Some(Location::Estimated(
        a.map(|v| f64::from(v) + 33.0 / 16.0),
    )))
}

#[cfg(test)]
mod geometry_tests;
#[cfg(test)]
mod wire_tests;
