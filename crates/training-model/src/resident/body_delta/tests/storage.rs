use super::*;
use cycle_encoder::sha;

const ROW_BYTES: usize = 2 + 4 + 8 + 2064 * 4 * 3;

#[test]
fn exact_bytes_require_the_expected_hash_and_correct_parent() {
    let mut head = initial();
    let zero = head.save().unwrap();
    assert!(zero.bytes.len() <= 1 << 20);
    assert_eq!(zero.sha256, sha(&zero.bytes));
    let restore = |bytes: &[u8], hash: &str| Head::decode(&"1".repeat(64), bytes, hash);
    let other = restore(&zero.bytes, &zero.sha256).unwrap();
    assert_eq!(other.save().unwrap(), zero);
    assert!(Head::decode(&"a".repeat(64), &zero.bytes, &zero.sha256).is_err());

    let row = &mut head.rows[0];
    row.k = 11;
    row.w[10] = -0.;
    row.m[15] = 0.25;
    row.v[2063] = f32::from_bits(1);
    let SavedHead { mut bytes, sha256 } = head.save().unwrap();
    let start = bytes.len() - 4 * ROW_BYTES;
    assert_eq!(&bytes[start..start + 2], b"EN");
    assert_eq!(&bytes[start + 2..start + 6], &2064_u32.to_le_bytes());
    assert_eq!(&bytes[start + 6..start + 14], &11_u64.to_le_bytes());
    let other = restore(&bytes, &sha256).unwrap();
    assert_eq!(other.save().unwrap().bytes, bytes);
    bytes[start + 14] ^= 1;
    assert!(restore(&bytes, &sha256).is_err());
    // 変更して再ハッシュした有限の履歴そのものの正当性までは証明できない。
    assert!(restore(&bytes, &sha(&bytes)).is_ok());
}

fn invalid(bytes: &[u8]) {
    assert!(Head::decode(&"1".repeat(64), bytes, &sha(bytes)).is_err());
}

#[test]
fn rehashed_wrong_contract_or_duplicate_reordered_truncated_and_extra_rows_fail() {
    let valid = initial().save().unwrap().bytes;
    let start = valid.len() - 4 * ROW_BYTES;
    for token in [
        "delta/v1",
        "NOT_QUALIFIED",
        "c030-mask",
        "permille",
        "adamw",
        &sha(cycle_encoder::PROFILE),
        &"1".repeat(64),
    ] {
        let index = valid
            .windows(token.len())
            .position(|w| w == token.as_bytes())
            .unwrap();
        let mut bytes = valid.clone();
        bytes[index + token.len() - 1] ^= 1;
        invalid(&bytes);
    }
    let mut repeated = valid.clone();
    repeated.copy_within(start..start + ROW_BYTES, start + ROW_BYTES);
    invalid(&repeated);
    let mut swap = valid.clone();
    swap[start..start + 2 * ROW_BYTES].rotate_left(ROW_BYTES);
    invalid(&swap);
    let mut wrong_width = valid.clone();
    wrong_width[start + 2] ^= 1;
    invalid(&wrong_width);
    invalid(&valid[..valid.len() - ROW_BYTES]);
    invalid(&valid[..valid.len() - 1]);
    let mut extra = valid;
    extra.push(0);
    invalid(&extra);
    invalid(&vec![0; (1 << 20) + 1]);
}

#[test]
fn rehashed_nonfinite_negative_variance_and_inconsistent_zero_clock_fail() {
    let valid = initial().save().unwrap().bytes;
    let row = valid.len() - ROW_BYTES;
    for array in 0..3 {
        let end = row + 14 + (array + 1) * 2064 * 4;
        for (clock, value) in [
            (1, f32::INFINITY),
            (1, f32::NEG_INFINITY),
            (1, f32::NAN),
            (0, 1.),
            (0, -0.),
        ] {
            let mut bytes = valid.clone();
            bytes[row + 6] = clock;
            bytes[end - 4..end].copy_from_slice(&value.to_le_bytes());
            invalid(&bytes);
        }
    }
    let mut bytes = valid;
    bytes[row + 6] = 1;
    bytes[row + ROW_BYTES - 4..].copy_from_slice(&(-0.1_f32).to_le_bytes());
    invalid(&bytes);
}
