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
        path: "crates/pumpkin-core/src/lib.rs",
        sha256: "6c20abe25df5d1cb9cdb2d1ba3b9797220ec41982dfda1704b71b2bc871acce3",
        before: &[
            (10, "mod emo_route;"),
            (276, "crate::emo_route::leave(&player);"),
            (590, "crate::emo_route::finish();"),
        ],
    },
    Hook {
        path: "crates/pumpkin-core/src/server/mod.rs",
        sha256: "a386fdf0c2dace5109d3f5706d3e49c12eb83b96fe729dd4fcacc9c08fb5f009",
        before: &[(844, "crate::emo_route::join(&player);")],
    },
    Hook {
        path: "crates/pumpkin-core/src/entity/player.rs",
        sha256: "4b69d0372ee8fffb661a2a6a8d83472fc5b554e130748db0d0280311319b0270",
        before: &[
            (1478, "crate::emo_route::disconnect(self);"),
            (
                2171,
                "let _watch=pumpkin_inventory::emo::Guard::inventory(self.inventory.as_ref(),2170);",
            ),
            (3310, "crate::emo_route::dequeue(self, &player_arc);"),
            (3311, "crate::emo_route::invalidate();"),
            (
                3733,
                "let mut _watch=pumpkin_inventory::emo::Guard::nutrition(&self.hunger_manager,3733); _watch.written=false;",
            ),
            (3735, "_watch.written=true;"),
            (
                3739,
                "let mut _watch=pumpkin_inventory::emo::Guard::nutrition(&self.hunger_manager,3739); _watch.written=false;",
            ),
            (3740, "_watch.written=true;"),
            (
                5878,
                "let mut _watch=pumpkin_inventory::emo::Guard::nutrition(&self.hunger_manager,5877); _watch.written=false;",
            ),
            (5889, "_watch.written=true;"),
            (5967, "crate::emo_route::invalidate();"),
            (6136, "crate::emo_route::invalidate();"),
            (
                6155,
                "let _watch=pumpkin_inventory::emo::Guard::inventory(self.inventory.as_ref(),6157);",
            ),
            (6215, "crate::emo_route::invalidate();"),
            (
                6526,
                "let _watch=pumpkin_inventory::emo::Guard::inventory(self.inventory.as_ref(),6525);",
            ),
            (
                6572,
                "let _watch=pumpkin_inventory::emo::Guard::inventory(self.inventory.as_ref(),6571);",
            ),
            (
                6671,
                "let mut _watch=pumpkin_inventory::emo::Guard::inventory(self.inventory.as_ref(),6667); _watch.written=false;",
            ),
            (6733, "_watch.written=true;"),
            (
                7039,
                "let mut _watch=pumpkin_inventory::emo::Guard::inventory(self.inventory.as_ref(),7038); _watch.written=false;",
            ),
            (7095, "_watch.written=true;"),
            (
                7523,
                "let _watch=pumpkin_inventory::emo::Guard::inventory(self.inventory.as_ref(),7522);",
            ),
            (
                8047,
                "let _watch=pumpkin_inventory::emo::Guard::inventory(self.inventory.as_ref(),8046);",
            ),
            (
                8285,
                "let _watch=pumpkin_inventory::emo::Guard::inventory(self,8284);",
            ),
            (
                8856,
                "if pumpkin_inventory::emo::bound(&self.hunger_manager) { crate::emo_route::invalidate(); }",
            ),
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
        before: &[
            (113, "crate::emo_route::food(player, hand, held);"),
            (140, "crate::emo_route::invalidate();"),
        ],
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
                3063,
                "let _watch=pumpkin_inventory::emo::Guard::inventory(self,3102);",
            ),
            (
                3391,
                "let _watch=pumpkin_inventory::emo::Guard::inventory(self,3447);",
            ),
            (
                3576,
                "let _watch=pumpkin_inventory::emo::Guard::inventory(self,3580);",
            ),
            (
                3684,
                "if pumpkin_inventory::emo::bound(self) { crate::emo_route::invalidate(); }",
            ),
            (
                4044,
                "if pumpkin_inventory::emo::bound(self) { crate::emo_route::invalidate(); }",
            ),
            (
                4902,
                "crate::emo_route::tick(self, caller.get_player(), item);",
            ),
            (
                4939,
                "crate::emo_route::consume(self,caller.get_player(),item);",
            ),
            (4940, "crate::emo_route::consumed(self);"),
            (4955, "crate::emo_route::invalidate();"),
            (
                4973,
                "crate::emo_route::complete(self, player, item, &held);",
            ),
            (4974, "crate::emo_route::assigned(player);"),
            (4978, "crate::emo_route::invalidate();"),
            (4989, "crate::emo_route::invalidate();"),
            (
                5112,
                "crate::emo_route::applying(self,caller.get_player(),item);",
            ),
            (
                5173,
                "crate::emo_route::remainder(consumed_template,&stack,is_creative);",
            ),
            (5177, "crate::emo_route::remainder_result(&stack);"),
            (
                5232,
                "crate::emo_route::food_call(player,item,food.nutrition as u8,food.saturation);",
            ),
            (5235, "crate::emo_route::food_return(player);"),
        ],
    },
    Hook {
        path: "crates/pumpkin-core/src/item/items/bundle.rs",
        sha256: "01f3986d58ebfad515e54692a16a7d8aa0ef192912d59943ff7fcc2fd499da7a",
        before: &[(96, "crate::emo_route::invalidate();")],
    },
    Hook {
        path: "crates/pumpkin-core/src/entity/hunger.rs",
        sha256: "bccf1cc16b8e62daf6a8984d991a11e5be656f6eda967bb223538b8ff4377ae7",
        before: &[
            (
                31,
                "let mut _watch=pumpkin_inventory::emo::Guard::nutrition(self,30);",
            ),
            (91, "_watch.written=true;"),
            (96, "drop(_watch);"),
            (
                111,
                "let mut _watch=crate::emo_route::eat(self,player,food,saturation);",
            ),
            (112, "crate::emo_route::sample(self,&mut _watch,14);"),
            (
                114,
                "_watch.values[4..6].copy_from_slice(&[i64::from(new_level),i64::from(new_sat.to_bits())]); crate::emo_route::sample(self,&mut _watch,6);",
            ),
            (115, "crate::emo_route::sample(self,&mut _watch,8);"),
            (116, "crate::emo_route::sample(self,&mut _watch,10);"),
            (
                117,
                "crate::emo_route::sample(self,&mut _watch,12); drop(_watch);",
            ),
            (
                129,
                "let _watch=pumpkin_inventory::emo::Guard::nutrition(self,128);",
            ),
            (
                136,
                "let _watch=pumpkin_inventory::emo::Guard::nutrition(self,135);",
            ),
            (
                142,
                "let _watch=pumpkin_inventory::emo::Guard::nutrition(self,141);",
            ),
            (
                146,
                "let _watch=pumpkin_inventory::emo::Guard::nutrition(self,145);",
            ),
            (
                158,
                "let _watch=pumpkin_inventory::emo::Guard::nutrition(self,157);",
            ),
            (
                174,
                "let _watch=pumpkin_inventory::emo::Guard::nutrition(self,173);",
            ),
        ],
    },
    Hook {
        path: "crates/pumpkin-core/src/entity/effect/saturation.rs",
        sha256: "43cd46e978d0e17434e2c586782628845a4e62ee5e36d3ccbe463b906510d052",
        before: &[
            (
                16,
                "let mut _watch=pumpkin_inventory::emo::Guard::saturation(&player.hunger_manager); _watch.values[0]=i64::from(amplifier); crate::emo_route::sample(&player.hunger_manager,&mut _watch,1);",
            ),
            (
                21,
                "crate::emo_route::sample(&player.hunger_manager,&mut _watch,3);",
            ),
        ],
    },
    Hook {
        path: "crates/pumpkin-core/src/command/commands/clear.rs",
        sha256: "5749cb98da5c4110a77e76b5fc8de6daaef3f5d27cbff94e764ebcd5cc6c7b4a",
        before: &[
            (
                44,
                "let mut _watch=pumpkin_inventory::emo::Guard::clear(inventory.as_ref());",
            ),
            (
                53,
                "let _index=usize::from(inventory.get_selected_slot()); _watch.values[0]=_index as i64; _watch.values[2..6].copy_from_slice(&pumpkin_inventory::emo::stack(&main_inv[_index]));",
            ),
            (
                59,
                "_watch.values[1]=i64::from(inventory.get_selected_slot()); _watch.values[6..10].copy_from_slice(&pumpkin_inventory::emo::stack(&main_inv[_index]));",
            ),
        ],
    },
    Hook {
        path: "crates/pumpkin-core/src/net/java/recipe_helper.rs",
        sha256: "b445910f962ff0bbc3d05fc6cb7ef47e7cee5f4a5ffb61695e94a39c9fbaae56",
        before: &[(
            28,
            "let _watch=pumpkin_inventory::emo::Guard::inventory(inventory,32);",
        )],
    },
    Hook {
        path: "crates/pumpkin-core/src/block/blocks/redstone/dispenser.rs",
        sha256: "d43d5eab1c1eb30482e674fc9a6274b6cf1e8152e3fbc2d030b3fd1b3131e4bd",
        before: &[(
            1378,
            "let _watch=pumpkin_inventory::emo::Guard::inventory(living,1387);",
        )],
    },
    Hook {
        path: "crates/pumpkin-inventory/src/lib.rs",
        sha256: "5afa86a971b016b33c7356a79b9652d8e00f60433f143d2927e579558a1db190",
        before: &[(36, "pub mod emo;")],
    },
    Hook {
        path: "crates/pumpkin-inventory/src/entity_equipment.rs",
        sha256: "829788817a8a76ac76152fe0ec08bf52773dd1f9d3d2fdea49362a963b39d159",
        before: &[
            (49, "let _watch=crate::emo::Guard::inventory(self,48);"),
            (73, "let _watch=crate::emo::Guard::inventory(self,72);"),
        ],
    },
    Hook {
        path: "crates/pumpkin-inventory/src/player/player_inventory.rs",
        sha256: "421a34f32e7860873aefa497c13167e1d38fddf70a37ed7d98d8474211acacce",
        before: &[
            (
                111,
                "let mut _watch=crate::emo::Guard::inventory(self,110);",
            ),
            (
                116,
                "_watch.values[0]=selected as i64; _watch.values[10..14].copy_from_slice(&crate::emo::stack(&stack)); _watch.values[14..18].copy_from_slice(&crate::emo::stack(&inv[selected]));",
            ),
            (
                117,
                "_watch.values[1]=i64::from(self.get_selected_slot()); _watch.values[18..22].copy_from_slice(&crate::emo::stack(&inv[selected]));",
            ),
            (121, "let _watch=crate::emo::Guard::inventory(self,120);"),
            (164, "let _watch=crate::emo::Guard::inventory(self,163);"),
            (190, "let _watch=crate::emo::Guard::inventory(self,189);"),
            (207, "let _watch=crate::emo::Guard::inventory(self,206);"),
            (339, "let _watch=crate::emo::Guard::inventory(self,338);"),
            (402, "let _watch=crate::emo::Guard::inventory(self,401);"),
            (421, "let _watch=crate::emo::Guard::inventory(self,420);"),
            (451, "let _watch=crate::emo::Guard::inventory(self,450);"),
            (477, "let _watch=crate::emo::Guard::inventory(self,476);"),
            (503, "let _watch=crate::emo::Guard::inventory(self,502);"),
            (561, "let _watch=crate::emo::Guard::inventory(self,560);"),
            (578, "let _watch=crate::emo::Guard::inventory(self,577);"),
            (608, "let _watch=crate::emo::Guard::inventory(self,607);"),
            (637, "let _watch=crate::emo::Guard::inventory(self,636);"),
        ],
    },
];

#[cfg(test)]
#[test]
fn independent_line_inventory_and_reverse_projection() -> Result<()> {
    // Hand-audited against the writer table. Exercise every coordinate
    // without shipping or requiring the private inputs in an ordinary test.
    const BEFORE: [(&str, &[usize]); 16] = [
        ("core/src/lib.rs", &[10, 276, 590]),
        ("core/src/server/mod.rs", &[844]),
        (
            "core/src/entity/player.rs",
            &[
                1478, 2171, 3310, 3311, 3733, 3735, 3739, 3740, 5878, 5889, 5967, 6136, 6155, 6215,
                6526, 6572, 6671, 6733, 7039, 7095, 7523, 8047, 8285, 8856,
            ],
        ),
        ("core/src/net/java/mod.rs", &[893, 901, 1121, 1193]),
        ("core/src/net/java/play/use_item.rs", &[113, 140]),
        ("core/src/net/java/play/player_action.rs", &[275]),
        (
            "core/src/entity/living.rs",
            &[
                1063, 1086, 1184, 3063, 3391, 3576, 3684, 4044, 4902, 4939, 4940, 4955, 4973, 4974,
                4978, 4989, 5112, 5173, 5177, 5232, 5235,
            ],
        ),
        ("core/src/item/items/bundle.rs", &[96]),
        (
            "core/src/entity/hunger.rs",
            &[
                31, 91, 96, 111, 112, 114, 115, 116, 117, 129, 136, 142, 146, 158, 174,
            ],
        ),
        ("core/src/entity/effect/saturation.rs", &[16, 21]),
        ("core/src/command/commands/clear.rs", &[44, 53, 59]),
        ("core/src/net/java/recipe_helper.rs", &[28]),
        ("core/src/block/blocks/redstone/dispenser.rs", &[1378]),
        ("inventory/src/lib.rs", &[36]),
        ("inventory/src/entity_equipment.rs", &[49, 73]),
        (
            "inventory/src/player/player_inventory.rs",
            &[
                111, 116, 117, 121, 164, 190, 207, 339, 402, 421, 451, 477, 503, 561, 578, 608, 637,
            ],
        ),
    ];
    assert_eq!(count(), 99);
    assert_eq!(FILES.len(), BEFORE.len());
    for ((name, locations), hook) in BEFORE.into_iter().zip(FILES) {
        assert_eq!(hook.path, format!("crates/pumpkin-{name}"));
        assert_eq!(
            hook.before.iter().map(|x| x.0).collect::<Vec<_>>(),
            locations
        );
        assert!(hook.apply(b"").is_err());
        let n = locations.last().copied().unwrap();
        let mut input = b"line\r\n".repeat(n);
        input.extend_from_slice(b"last");
        let mut copy = hook.apply(&input)?;
        assert_eq!(hook.undo(&copy)?, input);
        copy[(locations[0] - 1) * 6] = b'!';
        assert!(hook.undo(&copy).is_err());
    }
    Ok(())
}
