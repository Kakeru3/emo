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

    // Work backwards from the actual output, using output line numbers.
    // Every skipped line must be exactly the registered addition and every
    // remaining byte, including line endings, must hash to the pinned input.
    pub fn undo(&self, output: &[u8]) -> Result<Vec<u8>> {
        let mut removed = 0;
        let mut original = Vec::with_capacity(output.len());
        for (i, bytes) in output.split_inclusive(|b| *b == b'\n').enumerate() {
            match self.before.get(removed) {
                Some((line, statement)) if i + 1 == line + removed => {
                    ensure!(
                        bytes.strip_suffix(b"\n") == Some(statement.as_bytes()),
                        "unregistered addition to {}",
                        self.path
                    );
                    removed += 1;
                }
                _ => original.extend_from_slice(bytes),
            }
        }
        ensure!(
            removed == self.before.len(),
            "missing additions to {}",
            self.path
        );
        Ok(original)
    }
}

pub(super) fn count() -> usize {
    FILES.iter().map(|h| h.before.len()).sum()
}

pub(super) fn coordinates() -> Vec<serde_json::Value> {
    FILES.iter().map(|h| serde_json::json!({
        "path":h.path, "sha256":h.sha256, "before":h.before.iter().map(|(line,_)| *line).collect::<Vec<_>>()
    })).collect()
}

pub(super) const FILES: &[Hook] = &[
    Hook {
        path: "crates/pumpkin-world/src/lib.rs",
        sha256: "32a7cd411f0178a70d49d9e215213ada1ff53dba95706721453f6ac3f34557c8",
        before: &[(4, "pub mod emo_clock;")],
    },
    Hook {
        path: "crates/pumpkin-world/src/world_info/anvil.rs",
        sha256: "d94e413521f59a1baf40cdc2aa3a1752e6596f4c359b8d84c437ea36d267c197",
        before: &[(
            391,
            "crate::emo_clock::opened(&file, &crate::emo_clock::LEVEL);",
        )],
    },
    Hook {
        path: "crates/pumpkin-world/src/data/player_data.rs",
        sha256: "45b6ff3f28f263ab76c6c52637d1db2f7410ef6c91e72a89c4039b22766a3197",
        before: &[
            (87, "crate::emo_clock::missing();"),
            (
                99,
                "crate::emo_clock::opened(&file, &crate::emo_clock::BODY);",
            ),
        ],
    },
    Hook {
        path: "crates/pumpkin-core/src/lib.rs",
        sha256: "6c20abe25df5d1cb9cdb2d1ba3b9797220ec41982dfda1704b71b2bc871acce3",
        before: &[
            (10, "mod emo_clock;"),
            (276, r#"crate::emo_clock::player(&player,"leave");"#),
            (590, "crate::emo_clock::seal(master_client_id);"),
            (658, "crate::emo_clock::accept(client_id,client_addr);"),
        ],
    },
    Hook {
        path: "crates/pumpkin-core/src/server/mod.rs",
        sha256: "a386fdf0c2dace5109d3f5706d3e49c12eb83b96fe729dd4fcacc9c08fb5f009",
        before: &[
            (215, "crate::emo_clock::loaded(&level_info);"),
            (226, r#"crate::emo_clock::emit("new", &[]);"#),
            (
                303,
                r#"crate::emo_clock::emit("rate", &[basic_config.tps.to_bits() as i64, tick_rate_manager.tickrate().to_bits() as i64, tick_rate_manager.nanoseconds_per_tick()]);"#,
            ),
            (508, "crate::emo_clock::world(&world);"),
            (
                810,
                r#"crate::emo_clock::emit("dimension",&[(dimension.minecraft_name==Dimension::OVERWORLD.minecraft_name) as i64]);"#,
            ),
            (826, "crate::emo_clock::body(&world, nbt.is_some());"),
            (837, "crate::emo_clock::read(&player);"),
            (844, r#"crate::emo_clock::player(&player,"join");"#),
            (
                1609,
                r#"crate::emo_clock::emit("count",&[tick_count as i64]);"#,
            ),
        ],
    },
    Hook {
        path: "crates/pumpkin-core/src/server/ticker.rs",
        sha256: "069ab0d5de978c6e11bbc0a7ba36294369d2880d600ee0b7795a97305e289965",
        before: &[
            (59, "crate::emo_clock::open(server);"),
            (
                88,
                "crate::emo_clock::begin(server, tick_number, sprinting, this_tick_nanos);",
            ),
            (124, "crate::emo_clock::done(server,tick_number);"),
            (126, "crate::emo_clock::stop(server,1);"),
            (132, "crate::emo_clock::stop(server,2);"),
            (137, "crate::emo_clock::close(server);"),
        ],
    },
    Hook {
        path: "crates/pumpkin-core/src/server/tick_rate_manager.rs",
        sha256: "3dc7bf3743855ff64bfceb9c3e202af1e196330a995f5aa4c4a215a6286be45f",
        before: &[
            (104, "crate::emo_clock::fail(10);"),
            (113, "crate::emo_clock::fail(11);"),
            (118, "crate::emo_clock::fail(12);"),
            (137, "crate::emo_clock::fail(13);"),
        ],
    },
    Hook {
        path: "crates/pumpkin-core/src/world/mod.rs",
        sha256: "aad8ec692d4cacc840caf1b367db7a55df4194df403710a1cf96b6fc9089a9e0",
        before: &[
            (
                509,
                "if dimension.minecraft_name==Dimension::OVERWORLD.minecraft_name { crate::emo_clock::forced(forced_chunks.len(),forced_chunks.iter().any(|pos|pos.x==0 && pos.y==0)); }",
            ),
            (2575, "let emo_before = level_time.world_age;"),
            (
                2576,
                "crate::emo_clock::age(self,emo_before,level_time.world_age);",
            ),
            (
                3559,
                "crate::emo_clock::period(self, server,level_time.world_age);",
            ),
            (
                4549,
                "crate::emo_clock::spawn(player,position.x,position.y,position.z);",
            ),
        ],
    },
    Hook {
        path: "crates/pumpkin-core/src/world/time.rs",
        sha256: "be9a9a741a75ef83c97ea9a314a04fe5004ff24b848bf917c61ffa427b017918",
        before: &[
            (122, "crate::emo_clock::fail(14);"),
            (
                152,
                r#"crate::emo_clock::emit("generated",&[java.game_time, java.clock_updates.len() as i64]);"#,
            ),
            (156, "crate::emo_clock::send(player,&java,false);"),
        ],
    },
    Hook {
        path: "crates/pumpkin-core/src/entity/player.rs",
        sha256: "4b69d0372ee8fffb661a2a6a8d83472fc5b554e130748db0d0280311319b0270",
        before: &[(4694, "crate::emo_clock::send(self,&clock_packet,true);")],
    },
    Hook {
        path: "crates/pumpkin-core/src/data/player_server.rs",
        sha256: "48c1fad84349f123ba1fb9937bad2307aea989139fdcce67c17b43fbded1e7ea",
        before: &[(150, "crate::emo_clock::fail(15);")],
    },
];
