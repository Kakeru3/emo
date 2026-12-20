use super::*;
use azalea::registry::holder::sound::CustomSound;

const SEED: u64 = 0x8000_0000_0000_0001;
const EXAMPLE: [u8; 31] = [
    0xa8, 0x01, 0x04, // holder 168, Blocks
    0, 0, 0, 0x2c, 0, 0, 2, 0x0c, 0, 0, 0, 0x4c, // x=44, y=524, z=76
    0x40, 0, 0, 0, 0x3f, 0x80, 0, 0, // volume 2.0, pitch 1.0
    0x80, 0, 0, 0, 0, 0, 0, 1, // seed
];

#[test]
fn fixed_body_both_directions_including_seed_sign_bit() {
    let sound = decode(119, &EXAMPLE).unwrap();
    assert_eq!([sound.x, sound.y, sound.z], [44, 524, 76]);
    assert_eq!(sound.seed, SEED);
    assert_eq!(sound.volume.to_bits(), 0x4000_0000);
    assert_eq!(sound.pitch.to_bits(), 0x3f80_0000);
    assert_eq!(sound.source, SoundSource::Blocks);
    assert_eq!(sound.sound, Holder::Reference(SoundEventKind::BlockBellUse));
    let synthetic = bell([5.5, 65.5, 9.5], SEED).unwrap();
    assert_eq!(sound, synthetic);
    assert_eq!(encode(&synthetic).unwrap(), EXAMPLE);
}

#[test]
fn packet_id_length_and_shortest_varints_required() {
    for id in [0, 118, 120, 121, u32::MAX] {
        assert!(decode(id, &EXAMPLE).is_err());
    }
    for end in 0..EXAMPLE.len() {
        assert!(decode(119, &EXAMPLE[..end]).is_err());
    }
    let mut extra = EXAMPLE.to_vec();
    extra.push(0);
    assert!(decode(119, &extra).is_err());
    for (end, prefix) in [
        (2, &[0xa8, 0x81, 0x00][..]),
        (3, &[0xa8, 0x01, 0x84, 0x00][..]),
    ] {
        let overlong = [prefix, &EXAMPLE[end..]].concat();
        assert!(decode(119, &overlong).is_err());
        assert!(decode(119, &overlong[..31]).is_err());
    }
}

// 受信の実型と、検査を通さず AzBuf だけで書いた本体をそれぞれ拒否する。
fn reject(sound: Sound) {
    assert!(encode(&sound).is_err());
    let mut body = Vec::new();
    sound.azalea_write(Ctx::default(), &mut body).unwrap();
    assert!(decode(119, &body).is_err());
}

#[test]
fn reject_another_sound_direct_alias_category_or_float_bits() {
    let sound = decode(119, &EXAMPLE).unwrap();
    reject(Sound {
        sound: Holder::Reference(SoundEventKind::BlockBellResonate),
        ..sound.clone()
    });
    reject(Sound {
        sound: Holder::Direct(CustomSound {
            sound_id: "minecraft:block.bell.use".into(),
            range: None,
        }),
        ..sound.clone()
    });
    reject(Sound {
        source: SoundSource::Players,
        ..sound.clone()
    });
    reject(Sound {
        volume: 1.0,
        ..sound.clone()
    });
    reject(Sound {
        pitch: 2.0,
        ..sound.clone()
    });
    for value in [0.0, -0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        reject(Sound {
            volume: value,
            ..sound.clone()
        });
        reject(Sound {
            pitch: value,
            ..sound.clone()
        });
    }
}

#[test]
fn finite_half_open_world_is_checked_before_truncation_and_on_receipt() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MAX] {
        for axis in 0..3 {
            let mut p = [0.0; 3];
            p[axis] = bad;
            assert!(bell(p, 0).is_err());
        }
    }
    for p in [
        [-30_000_000.01, 0., 0.],
        [30_000_000., 0., 0.],
        [0., -64.01, 0.],
        [0., 320., 0.],
        [0., 0., -30_000_000.01],
        [0., 0., 30_000_000.],
    ] {
        assert!(bell(p, 0).is_err());
    }
    for p in [
        [-30_000_000., -64., -30_000_000.],
        [29_999_999.99, 319.99, 29_999_999.99],
    ] {
        let sound = bell(p, u64::MAX).unwrap();
        assert_eq!(decode(119, &encode(&sound).unwrap()).unwrap(), sound);
        assert_eq!(project(&sound).unwrap(), None);
    }
    let sound = decode(119, &EXAMPLE).unwrap();
    for x in [-240_000_001, 240_000_000, i32::MIN, i32::MAX] {
        reject(Sound { x, ..sound.clone() });
        reject(Sound {
            z: x,
            ..sound.clone()
        });
    }
    for y in [-513, 2560] {
        reject(Sound { y, ..sound.clone() });
    }
}

#[test]
fn negative_server_position_truncates_toward_zero_before_wire() {
    let sound = bell([-0.11, -2.24, -4.13], 0).unwrap();
    assert_eq!([sound.x, sound.y, sound.z], [0, -17, -33]);
    let body = encode(&sound).unwrap();
    assert_eq!(
        &body[3..15],
        &[0, 0, 0, 0, 255, 255, 255, 239, 255, 255, 255, 223]
    );
}
