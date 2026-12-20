//! 固定 Azalea の型と保存本文の双方向照合。受信は ECS の境界で検査する。
//! ID と本文を分け、本文の大きいチャンクも終了時の同一ファイルに収める。
use super::*;
use azalea::buf::{AzBuf, AzBufVar};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use std::{collections::HashMap, io::Cursor};

const LIMIT: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(in crate::inventory_loss) struct Packet {
    pub id: u32,
    compressed: bool,
    #[serde(with = "hex")]
    pub body: Vec<u8>,
}

mod hex {
    use super::*;
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    pub fn serialize<S: serde::Serializer>(body: &[u8], s: S) -> Result<S::Ok, S::Error> {
        let mut text = String::with_capacity(body.len() * 2);
        for &x in body {
            text.push(char::from(DIGITS[usize::from(x >> 4)]));
            text.push(char::from(DIGITS[usize::from(x & 15)]));
        }
        s.serialize_str(&text)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        use serde::de::Error;
        fn number(b: u8) -> Option<u8> {
            match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                _ => None,
            }
        }
        let text = String::deserialize(d)?;
        if text.len() > 2 * LIMIT || !text.len().is_multiple_of(2) {
            return Err(D::Error::custom("game packet text length"));
        }
        text.as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| {
                let [Some(a), Some(b)] = [number(p[0]), number(p[1])] else {
                    return Err(D::Error::custom("game packet text"));
                };
                Ok(a * 16 + b)
            })
            .collect()
    }
}

pub(in crate::inventory_loss) trait BodyBytes:
    ProtocolPacket + PartialEq
{
    fn bytes(&self, out: &mut Vec<u8>) -> Result<()> {
        Ok(self.write(registry(), out)?)
    }
}
impl BodyBytes for Outgoing {}

fn length(out: &mut Vec<u8>, n: usize) -> Result<()> {
    Ok(u32::try_from(n)?.azalea_write_var(registry(), out)?)
}

// 上流で HashMap に復号される部分だけ、キーの符号順を固定する。
fn ordered<K: AzBuf, V>(
    out: &mut Vec<u8>,
    entries: &HashMap<K, V>,
    write: impl Fn(&V, &mut Vec<u8>) -> std::io::Result<()>,
) -> Result<()> {
    length(out, entries.len())?;
    let mut rows = BTreeMap::new();
    for (k, v) in entries {
        let mut key = vec![];
        k.azalea_write(registry(), &mut key)?;
        ensure!(rows.insert(key, v).is_none(), "duplicate packet key");
    }
    for (k, v) in rows {
        out.extend(k);
        write(v, out)?;
    }
    Ok(())
}

fn players(out: &mut Vec<u8>, p: &ClientboundPlayerInfoUpdate) -> Result<()> {
    // d9735f7 の読み手は全 8 bit を扱う。書き手は FixedBitSet<7> を使い、
    // 各人の list_order と update_hat の本文も落とすため、ここだけ明示する。
    let ctx = registry();
    let a = &p.actions;
    let flags = [
        a.add_player,
        a.initialize_chat,
        a.update_game_mode,
        a.update_listed,
        a.update_latency,
        a.update_display_name,
        a.update_list_order,
        a.update_hat,
    ];
    out.push(
        flags
            .into_iter()
            .enumerate()
            .fold(0u8, |bits, (i, b)| bits | (u8::from(b) << i)),
    );
    length(out, p.entries.len())?;
    for e in &p.entries {
        e.profile.uuid.azalea_write(ctx, out)?;
        if a.add_player {
            e.profile.name.azalea_write(ctx, out)?;
            e.profile.properties.azalea_write(ctx, out)?;
        }
        if a.initialize_chat {
            e.chat_session.azalea_write(ctx, out)?;
        }
        if a.update_game_mode {
            e.game_mode.azalea_write(ctx, out)?;
        }
        if a.update_listed {
            e.listed.azalea_write(ctx, out)?;
        }
        if a.update_latency {
            e.latency.azalea_write_var(ctx, out)?;
        }
        if a.update_display_name {
            e.display_name.azalea_write(ctx, out)?;
        }
        if a.update_list_order {
            e.list_order.azalea_write_var(ctx, out)?;
        }
        if a.update_hat {
            e.update_hat.azalea_write(ctx, out)?;
        }
    }
    Ok(())
}

impl BodyBytes for Incoming {
    fn bytes(&self, out: &mut Vec<u8>) -> Result<()> {
        let ctx = registry();
        match self {
            Self::PlayerInfoUpdate(p) => players(out, p)?,
            Self::Commands(p) => {
                length(out, p.entries.len())?;
                for node in &p.entries {
                    let start = out.len();
                    node.azalea_write(ctx, out)?;
                    // d9735f7 は読んだ is_restricted を false で書く。
                    if node.is_restricted {
                        out[start] |= 1 << 5;
                    }
                }
                p.root_index.azalea_write_var(ctx, out)?;
            }
            Self::UpdateRecipes(p) => {
                ordered(out, &p.item_sets, |v, b| v.azalea_write(ctx, b))?;
                p.stonecutter_recipes.azalea_write(ctx, out)?;
            }
            Self::UpdateAdvancements(p) => {
                p.should_reset.azalea_write(ctx, out)?;
                p.added.azalea_write(ctx, out)?;
                p.removed.azalea_write(ctx, out)?;
                length(out, p.progress.len())?;
                for (k, v) in &p.progress {
                    k.azalea_write(ctx, out)?;
                    ordered(out, v, |v, b| v.azalea_write(ctx, b))?;
                }
                p.show_advancements.azalea_write(ctx, out)?;
            }
            Self::AwardStats(p) => ordered(out, &p.stats, |v, b| v.azalea_write_var(ctx, b))?,
            Self::CustomReportDetails(p) => {
                ordered(out, &p.details, |v, b| v.azalea_write(ctx, b))?
            }
            _ => self.write(ctx, out)?,
        }
        Ok(())
    }
}

fn parse<T: BodyBytes>(id: u32, bytes: &[u8]) -> Result<T> {
    let mut buf = Cursor::new(bytes);
    let p = T::read(id, registry(), &mut buf).map_err(|e| eyre!("game packet {e:?}"))?;
    ensure!(buf.position() == bytes.len() as u64, "packet exact length");
    Ok(p)
}

impl Packet {
    fn pack(id: u32, raw: Vec<u8>) -> Result<Self> {
        ensure!(raw.len() <= LIMIT, "game packet size");
        if raw.len() > 1024 {
            let mut enc = ZlibEncoder::new(vec![], Compression::fast());
            enc.write_all(&raw)?;
            let body = enc.finish()?;
            if body.len() < raw.len() {
                return Ok(Self {
                    id,
                    compressed: true,
                    body,
                });
            }
        }
        Ok(Self {
            id,
            compressed: false,
            body: raw,
        })
    }
    fn raw(&self) -> Result<Vec<u8>> {
        ensure!(self.body.len() <= LIMIT, "oversize game packet");
        if !self.compressed {
            return Ok(self.body.clone());
        }
        let mut bytes = vec![];
        let mut z = ZlibDecoder::new(self.body.as_slice());
        z.by_ref().take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
        ensure!(
            z.total_in() == self.body.len() as u64 && bytes.len() <= LIMIT,
            "compressed packet bounds"
        );
        Ok(bytes)
    }
    pub fn from<T: BodyBytes>(p: &T) -> Result<Self> {
        let mut raw = vec![];
        p.bytes(&mut raw)?;
        ensure!(
            raw.len() <= LIMIT && parse::<T>(p.id(), &raw)? == *p,
            "lossy {} record",
            p.name()
        );
        Self::pack(p.id(), raw)
    }
    pub fn incoming(&self) -> Result<Incoming> {
        let p = parse::<Incoming>(self.id, &self.raw()?)?;
        ensure!(Self::from(&p)? == *self, "packet exact bytes");
        Ok(p)
    }
    pub fn outgoing(&self) -> Result<Outgoing> {
        let p = parse::<Outgoing>(self.id, &self.raw()?)?;
        ensure!(Self::from(&p)? == *self, "outgoing packet exact bytes");
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use azalea::protocol::packets::game::{
        c_commands::BrigadierNodeStub, c_level_chunk_with_light::ClientboundLevelChunkPacketData,
        c_light_update::ClientboundLightUpdatePacketData, c_player_info_update::ActionEnumSet,
    };
    use std::sync::Arc;

    #[test]
    fn private_loss_list_order_hat_and_restricted_nodes() -> Result<()> {
        let id = Incoming::PlayerInfoUpdate(ClientboundPlayerInfoUpdate {
            actions: ActionEnumSet {
                add_player: true,
                initialize_chat: false,
                update_game_mode: true,
                update_listed: true,
                update_latency: true,
                update_display_name: false,
                update_list_order: true,
                update_hat: true,
            },
            entries: vec![],
        })
        .id();
        // 固定 Pumpkin の TAB_LIST_ADD_FLAGS と、個別の変更・複数人の原文。
        for mask in [0xdd, 0xdf, 0x40, 0x80, 0xc0] {
            let mut bytes = vec![mask, 2];
            for (name, hat, order) in [(ACTOR, 1, 0u32), (OTHER, 0, 193u32)] {
                bytes.extend(Account::offline(name).uuid().as_bytes());
                if mask & 1 != 0 {
                    bytes.push(name.len() as u8);
                    bytes.extend(name.as_bytes());
                    bytes.push(0);
                }
                if mask & 2 != 0 {
                    bytes.push(0);
                }
                if mask & 4 != 0 {
                    bytes.push(0);
                }
                if mask & 8 != 0 {
                    bytes.push(1);
                }
                if mask & 16 != 0 {
                    bytes.push(33);
                }
                if mask & 64 != 0 {
                    if order == 0 {
                        bytes.push(0)
                    } else {
                        bytes.extend([0xc1, 0x01]);
                    }
                }
                if mask & 128 != 0 {
                    bytes.push(hat);
                }
            }
            let row = Packet::pack(id, bytes.clone())?;
            let packet = row.incoming()?;
            let Incoming::PlayerInfoUpdate(p) = &packet else {
                bail!("expected player list")
            };
            assert_eq!(p.entries[0].update_hat, mask & 128 != 0);
            assert_eq!(
                p.entries[1].list_order,
                if mask & 64 == 0 { 0 } else { 193 }
            );
            assert_eq!(Packet::from(&packet)?.raw()?, bytes);
            let mut bad = row.clone();
            bad.body.pop();
            assert!(bad.incoming().is_err());
            let mut bad = row.clone();
            bad.body.push(0);
            assert!(bad.incoming().is_err());
            if mask & 128 != 0 {
                let mut bad = row;
                *bad.body.last_mut().unwrap() = 2;
                assert!(bad.incoming().is_err());
            }
        }
        let p = Incoming::Commands(ClientboundCommands {
            entries: vec![BrigadierNodeStub {
                is_restricted: true,
                ..Default::default()
            }],
            root_index: 0,
        });
        let row = Packet::from(&p)?;
        assert_eq!(row.raw()?, [1, 32, 0, 0]);
        assert_eq!(row.incoming()?, p);
        let p = Incoming::CustomReportDetails(ClientboundCustomReportDetails {
            details: (0..21)
                .map(|i| (i.to_string(), format!("name{i}")))
                .collect(),
        });
        let row = Packet::from(&p)?;
        for _ in 0..4 {
            assert_eq!(row.incoming()?, p);
        }
        Ok(())
    }

    #[test]
    fn private_loss_view_three_record_budget_and_strict_stream() -> Result<()> {
        // Pumpkin の Cylindrical::is_within_distance で view_distance=3 の 81 列。
        // 32 KiB の非圧縮相当と二組の 26 x 2048 B 更新を与える容量対照。
        let mut seed = 4096u32;
        let data = (0..32768)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            })
            .collect::<Box<[u8]>>();
        let chunk_data = ClientboundLevelChunkPacketData {
            heightmaps: vec![],
            buffer: Arc::new(data),
            block_entities: vec![],
        };
        let light_data = ClientboundLightUpdatePacketData {
            sky_updates: Arc::new(vec![vec![255; 2048].into_boxed_slice(); 26].into_boxed_slice()),
            block_updates: Arc::new(vec![vec![0; 2048].into_boxed_slice(); 26].into_boxed_slice()),
            ..Default::default()
        };
        let started = Instant::now();
        let mut rows = vec![];
        for x in -4..=4 {
            for z in -4..=4 {
                let packet = Packet::from(&Incoming::LevelChunkWithLight(
                    ClientboundLevelChunkWithLight {
                        x,
                        z,
                        chunk_data: chunk_data.clone(),
                        light_data: light_data.clone(),
                    },
                ))?;
                assert!(packet.compressed && packet.raw()?.len() > 128 * 1024);
                rows.push(Rx {
                    seq: rows.len() as u64 + 1,
                    ecs: 1,
                    at: now()?,
                    packet,
                });
            }
        }
        assert_eq!(rows.len(), 81);
        let captured = started.elapsed();
        let raw = encode(&rows)?;
        ensure!(
            (raw.len() as u64) < MAX && captured < Duration::from_secs(18),
            "synthetic chunk record limits"
        );
        let parsed = decode::<Vec<Rx>>(raw.as_bytes())?;
        assert_eq!(parsed, rows);
        for row in parsed {
            row.packet.incoming()?;
        }
        let mut bad = rows[0].packet.clone();
        bad.body.push(0);
        assert!(bad.incoming().is_err());
        let mut bad = rows[0].packet.clone();
        bad.body.pop();
        assert!(bad.incoming().is_err());
        eprintln!(
            "P6 timing 81 synthetic chunk records {} bytes capture {captured:?} total {:?}",
            raw.len(),
            started.elapsed()
        );
        Ok(())
    }
}
