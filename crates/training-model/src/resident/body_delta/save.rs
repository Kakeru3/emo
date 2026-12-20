use super::{Head, Parent, Result, Row, WIDTH};
use cycle_encoder::{PROFILE, sha};

const MAX_BYTES: usize = 1 << 20;
const PAYLOAD_BYTES: usize = 4 * (2 + 4 + 8 + 3 * WIDTH * 4);
const FORMAT: &str = concat!(
    "resident-body-delta/v1\0NOT_QUALIFIED\0",
    "flex-f32/c030-mask-current-receipt/train713/single-pass-v1\0",
    "bias/body-permille-mask/age0-9-or-unknown/T-div-2048/v1\0",
    "one-request-plus-9/p0-p1-present-plus-delta/clip01/v1\0",
    "huber1-raw-global-N/adamw-row-lr1e-3-wd1e-2-b0.9-0.999-eps1e-8/v1\0",
    "f64-accumulate/f32-le-w-m-v/v1\0",
);
const ROWS: [&[u8; 2]; 4] = [b"EN", b"EF", b"RN", b"RF"];

/// head 専用の保存バイト。期待 SHA は呼出し元が原文と別に管理する。
#[derive(Debug, PartialEq, Eq)]
pub struct SavedHead {
    pub bytes: Vec<u8>,
    pub sha256: String,
}

fn header(parent: &str) -> Vec<u8> {
    format!("{FORMAT}{}\0{parent}\0", sha(PROFILE)).into_bytes()
}

fn take<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N]> {
    let (value, rest) = bytes.split_first_chunk::<N>().ok_or("保存データが短い")?;
    *bytes = rest;
    Ok(*value)
}

impl Row {
    fn validate(&self) -> Result<()> {
        if self.v.iter().any(|&value| value < 0.)
            || [&self.w, &self.m, &self.v].into_iter().any(|values| {
                values
                    .iter()
                    .any(|&value| !value.is_finite() || (self.k == 0 && value.to_bits() != 0))
            })
        {
            return Err("係数・モーメント・更新回数が不正".into());
        }
        Ok(())
    }
}

impl Head {
    /// 固定長の4行。行名と幅、時計、全係数と両モーメントのビットを保存する。
    pub fn save(&self) -> Result<SavedHead> {
        let mut bytes = header(&self.parent_sha256);
        bytes.reserve(PAYLOAD_BYTES);
        for (name, row) in ROWS.into_iter().zip(&self.rows) {
            row.validate()?;
            bytes.extend_from_slice(name);
            bytes.extend((WIDTH as u32).to_le_bytes());
            bytes.extend(row.k.to_le_bytes());
            for values in [&row.w, &row.m, &row.v] {
                for value in values.iter() {
                    bytes.extend(value.to_le_bytes());
                }
            }
        }
        if bytes.len() > MAX_BYTES {
            return Err("保存上限超過".into());
        }
        Ok(SavedHead {
            sha256: sha(&bytes),
            bytes,
        })
    }

    pub fn restore(parent: &Parent, bytes: &[u8], expected_sha256: &str) -> Result<Self> {
        Self::decode(parent.weights_sha256(), bytes, expected_sha256)
    }

    pub(super) fn decode(parent: &str, bytes: &[u8], expected_sha256: &str) -> Result<Self> {
        let expected_header = header(parent);
        if bytes.len() > MAX_BYTES
            || bytes.len() != expected_header.len() + PAYLOAD_BYTES
            || sha(bytes) != expected_sha256
        {
            return Err("保存上限超過または原文の SHA 不一致".into());
        }
        let mut bytes = bytes
            .strip_prefix(expected_header.as_slice())
            .ok_or("版・契約・親が不一致")?;
        let mut head = Self::zero(parent);
        for (name, row) in ROWS.into_iter().zip(&mut head.rows) {
            if take::<2>(&mut bytes)? != *name
                || u32::from_le_bytes(take(&mut bytes)?) != WIDTH as u32
            {
                return Err("行の識別子または長さが不一致".into());
            }
            row.k = u64::from_le_bytes(take(&mut bytes)?);
            for values in [&mut row.w, &mut row.m, &mut row.v] {
                for value in values.iter_mut() {
                    *value = f32::from_le_bytes(take(&mut bytes)?);
                }
            }
            row.validate()?;
        }
        if !bytes.is_empty() {
            return Err("保存データに余分なバイト".into());
        }
        Ok(head)
    }
}
