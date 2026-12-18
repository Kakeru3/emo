//! Coordinates refer to lines in each SHA-256-pinned input. All changes are
//! standalone observer calls or a module declaration before existing lines.
use eyre::{Result, ensure};

pub(super) struct Hook {
    pub path: &'static str,
    pub sha256: &'static str,
    before: &'static [(usize, &'static str)],
}

impl Hook {
    pub fn apply(&self, input: &[u8]) -> Result<Vec<u8>> {
        let mut output = Vec::new();
        let mut calls = self.before.iter().peekable();
        for (i, line) in input.split_inclusive(|c| *c == b'\n').enumerate() {
            if let Some((_, call)) = calls.next_if(|(line, _)| *line == i + 1) {
                output.extend_from_slice(call.as_bytes());
                output.push(b'\n');
            }
            output.extend_from_slice(line);
        }
        ensure!(
            calls.next().is_none(),
            "invalid insertion locations in {}",
            self.path
        );
        Ok(output)
    }
}

pub(super) const FILES: &[Hook] = &[
    Hook {
        path: "crates/pumpkin-core/src/lib.rs",
        sha256: "6c20abe25df5d1cb9cdb2d1ba3b9797220ec41982dfda1704b71b2bc871acce3",
        before: &[(10, "mod emo_route;"), (590, "crate::emo_route::finish();")],
    },
    Hook {
        path: "crates/pumpkin-core/src/entity/player.rs",
        sha256: "4b69d0372ee8fffb661a2a6a8d83472fc5b554e130748db0d0280311319b0270",
        before: &[
            (1478, "crate::emo_route::disconnect(self);"),
            (3310, "crate::emo_route::dequeue(self, &player_arc);"),
            (3311, "crate::emo_route::invalidate();"),
            (5967, "crate::emo_route::invalidate();"),
            (6136, "crate::emo_route::invalidate();"),
        ],
    },
    Hook {
        path: "crates/pumpkin-core/src/net/java/mod.rs",
        sha256: "0c6c56d8dc2a2c494ca8ae2faaf666662d4c91db6986e1617c9118f95101ab6b",
        before: &[
            (893, "crate::emo_route::invalidate();"),
            (
                901,
                "crate::emo_route::packet(self, player, packet, packet_id, payload);",
            ),
            (1121, "crate::emo_route::released();"),
            (1193, "crate::emo_route::started(player);"),
        ],
    },
    Hook {
        path: "crates/pumpkin-core/src/net/java/play/use_item.rs",
        sha256: "ac0af69dab6e3e8afb3c8186b96b632af6d3e3997bc359b0e8084d9287d66516",
        before: &[(113, "crate::emo_route::food(player, hand, held);")],
    },
    Hook {
        path: "crates/pumpkin-core/src/net/java/play/player_action.rs",
        sha256: "48aa2672ff12e78b84082865b25f13cd3c44280417fc5fda240a90988de7aacb",
        before: &[(275, "crate::emo_route::release(player, &stack);")],
    },
    Hook {
        path: "crates/pumpkin-core/src/entity/living.rs",
        sha256: "4c6bf84e3ae11b7ac18cf5b73e71f9c593ec6631b45c69676fd8632b0e7a7d0e",
        before: &[
            (1063, "crate::emo_route::setting(self, hand, &stack);"),
            (1086, "crate::emo_route::active(self);"),
            (1184, "crate::emo_route::clear(self, prev.as_ref());"),
            (
                4902,
                "crate::emo_route::tick(self, caller.get_player(), item);",
            ),
            (
                4973,
                "crate::emo_route::complete(self, player, item, &held);",
            ),
        ],
    },
];
