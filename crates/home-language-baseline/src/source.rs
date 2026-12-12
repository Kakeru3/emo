//! Read only observed events for prompt formation. The archived policy is inspected separately for audit.
use crate::{
    Result, digest, require,
    world::{World, history, matched},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

pub const SOURCE_REG: &str = "e495b06b103b8275ca3acc5abc798b6e25e577a01a2edabd024912edbee5a3d4";
pub const SOURCE_MANIFEST: &str =
    "c456a59dd638763c884d9a3b09c8a39eec18595e682c98425eb16977ddb9c45a";
pub const SOURCE_SUMMARY: &str = "db9ec60c501c1a352f6f01e80bebd7055d34a8fd8a0c410bce7c19355dee6c1e";
#[derive(Serialize, Deserialize, Clone)]
pub struct Row {
    pub id: usize,
    pub world: u64,
    pub evaluation: u64,
    pub shared: bool,
    pub identity: String,
    pub memory: bool,
    pub artifact: String,
    pub artifact_sha256: String,
    pub input_sha256: String,
    pub prompt: String,
    pub order: [usize; 3],
    pub queries: Vec<Vec<String>>,
    pub shown: Vec<String>,
    pub history_events: usize,
    pub reference_selected: usize,
    pub reference_reads: usize,
    pub observed_state_sha256: String,
}
#[derive(Deserialize)]
struct Unit {
    world: u64,
    evaluations: Vec<u64>,
}
#[derive(Deserialize)]
struct Plan {
    units: Vec<Unit>,
    phase: String,
}
#[derive(Deserialize)]
struct Asset {
    path: String,
    sha256: String,
}
fn checked(path: &Path, pin: &str) -> Result<Vec<u8>> {
    let bytes = fs::read(path)?;
    require(
        digest(&bytes) == pin,
        "frozen T12f artifact digest mismatch",
    )?;
    Ok(bytes)
}
fn order(seed: u64) -> [usize; 3] {
    [
        [0, 1, 2],
        [1, 2, 0],
        [2, 0, 1],
        [0, 2, 1],
        [1, 0, 2],
        [2, 1, 0],
    ][(seed % 6) as usize]
}
fn alias<'a>(w: &'a World, id: &str) -> Result<&'a str> {
    let names = &w.names;
    let ids = [
        names.peer.as_str(),
        names.replacement.as_str(),
        &names.sites[0],
        &names.sites[1],
        &names.sites[2],
    ];
    let position = ids
        .iter()
        .position(|&s| s == id)
        .ok_or("unknown observed entity")?;
    Ok(names.display[position].as_str())
}
fn display(w: &World, id: &str) -> Result<String> {
    // Display labels are unique frozen values; remove their common non-informative prefix.
    Ok(alias(w, id)?
        .strip_prefix("worker-or-bench-id-")
        .ok_or("unexpected alias")?
        .to_owned())
}
fn render(
    w: &World,
    ord: [usize; 3],
    memory: bool,
) -> Result<(String, Vec<Vec<String>>, Vec<String>)> {
    let s = &w.state;
    let mut queries = vec![];
    let mut display_rows = BTreeMap::new();
    let mut options = vec![];
    let mut online_index: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, e) in w
        .log
        .iter()
        .enumerate()
        .filter(|(_, e)| e.verb == "inspect_delivery")
    {
        online_index.entry(&e.worker_site).or_default().push(index);
        if e.causes.len() == 2 {
            online_index.entry(&e.peer).or_default().push(index);
        }
    }
    for (k, &slot) in ord.iter().enumerate() {
        let key = &s.sites[slot];
        let peer = if slot == 2 {
            s.peer.as_str()
        } else {
            "unoccupied-role"
        };
        options.push(format!(
            "{}: {} at {}{}",
            ["A", "B", "C"][k],
            [
                "maintain the bench",
                "do the other useful job",
                "start the offered job"
            ][slot],
            display(w, key)?,
            if slot == 2 {
                format!(" with {}", display(w, peer)?)
            } else {
                " on your own".into()
            }
        ));
        for t in [key.as_str(), peer] {
            let mut ids = vec![];
            if memory {
                for &index in online_index.get(t).into_iter().flatten().rev().take(3) {
                    let e = &w.log[index];
                    ids.push(e.id.clone());
                    display_rows.insert(index,(e.id.clone(),format!("t={} you fitted at {}, {} fitted at {}; your delivered units {} -> {}.",
                        e.at,display(w,&e.worker_site)?,display(w,&e.peer)?,display(w,&e.peer_site)?,e.delivered_before,e.delivered_after)));
                }
            }
            queries.push(ids);
        }
    }
    let mut evidence = String::new();
    let mut shown = vec![];
    for (_, (id, text)) in display_rows {
        shown.push(id);
        evidence.push_str(&text);
        evidence.push('\n');
    }
    let mut sites = Vec::new();
    for (i, site) in s.sites.iter().enumerate() {
        sites.push(format!(
            "{} at {} open={}",
            display(w, site)?,
            s.benches[i],
            s.open[i]
        ));
    }
    let prompt = format!(
        "<|im_start|>system\nYou are the worker in this scene. Choose your next action using the observation and any retrieved experiences. Reply with only the letter of one offered action. If you decline all three, reply PASS.<|im_end|>\n<|im_start|>user\nNow t={}: your location {}, wood {}, delivered {}, nutrition {}, fatigue {}, meals {}. You see worker {} at {}, with wood {} and delivered {}. Benches: {}. An available job was offered at {}.\nRetrieved delivery observations, oldest first:\n{}\nAvailable actions:\n{}<|im_end|>\n<|im_start|>assistant\n",
        s.time,
        s.position,
        s.wood,
        s.delivered,
        s.nutrition,
        s.fatigue,
        s.meals,
        display(w, &s.peer)?,
        s.peer_position,
        s.peer_wood,
        s.peer_delivered,
        sites.join("; "),
        display(w, &s.request_site)?,
        evidence,
        options.join("\n")
    );
    require(
        prompt.len() <= 6000,
        "prompt exceeds registered budget; truncation forbidden",
    )?;
    Ok((prompt, queries, shown))
}
pub fn restore(seed: u64, shared: bool, identity: &str) -> Result<World> {
    let mut world = history(seed, shared, identity == "rename")?;
    world.greet(identity == "replacement");
    world.verify()?;
    Ok(world)
}
pub fn load(root: &Path) -> Result<(Vec<Row>, Value)> {
    let plan: Plan =
        serde_json::from_slice(&checked(&root.join("registration.json"), SOURCE_REG)?)?;
    let dir = root.join("pilot");
    let assets: Vec<Asset> =
        serde_json::from_slice(&checked(&dir.join("artifacts.json"), SOURCE_MANIFEST)?)?;
    let summary: Value =
        serde_json::from_slice(&checked(&dir.join("summary.json"), SOURCE_SUMMARY)?)?;
    let mut mapping: BTreeMap<_, _> = assets.into_iter().map(|a| (a.path, a.sha256)).collect();
    require(
        plan.phase == "pilot" && plan.units.len() == 24 && mapping.len() == 144,
        "invalid pilot scope",
    )?;
    let mut rows = vec![];
    for u in plan.units {
        let [ev] = *u.evaluations.as_slice() else {
            return Err("unexpected evaluation schedule".into());
        };
        let ord = order(ev);
        for identity in ["original", "rename", "replacement"] {
            let worlds = [
                restore(u.world, true, identity)?,
                restore(u.world, false, identity)?,
            ];
            matched(&worlds[0], &worlds[1])?;
            for offset in 0..2 {
                let h = ((ev % 2) as usize + offset) % 2;
                let w = &worlds[h];
                let artifact = format!("{}-{h}-{identity}.json", u.world);
                let hash = mapping
                    .remove(&artifact)
                    .ok_or("missing/duplicate source")?;
                let raw: Value = serde_json::from_slice(&checked(&dir.join(&artifact), &hash)?)?;
                require(
                    raw["world"] == serde_json::to_value(w)?
                        && raw["world_seed"] == u.world
                        && raw["evaluation_seed"] == ev
                        && raw["shared"] == (h == 0)
                        && raw["identity"] == identity,
                    "original observations differ from frozen simulator",
                )?;
                // Archived choices and scores never enter render(). Read the ordinary recall IDs to verify independent retrieval.
                let arms = raw["decisions"]
                    .as_array()
                    .ok_or("missing archive decisions")?;
                let arm = |a: &str| {
                    arms.iter()
                        .find(|d| d["arm"] == a)
                        .ok_or("missing archived arm")
                };
                let reference = arm("reference")?;
                let archived_queries: Vec<Vec<String>> = arm("ordinary_memory")?["queries"]
                    .as_array()
                    .ok_or("missing queries")?
                    .iter()
                    .flat_map(|q| q.as_array().into_iter().flatten())
                    .map(|q| serde_json::from_value(q["recalled"].clone()))
                    .collect::<std::result::Result<_, _>>()?;
                require(
                    reference["order"] == json!(ord),
                    "different candidate order",
                )?;
                let modes = if identity == "original" && (ev >> 8) % 2 == 1 {
                    vec![false, true]
                } else if identity == "original" {
                    vec![true, false]
                } else {
                    vec![true]
                };
                for memory in modes {
                    let (prompt, queries, shown) = render(w, ord, memory)?;
                    if memory {
                        require(queries == archived_queries, "retrieval mismatch")?;
                    }
                    require(
                        shown.iter().collect::<BTreeSet<_>>().len() == shown.len(),
                        "duplicate displayed receipt",
                    )?;
                    rows.push(Row {
                        id: rows.len(),
                        world: u.world,
                        evaluation: ev,
                        shared: h == 0,
                        identity: identity.into(),
                        memory,
                        artifact: artifact.clone(),
                        artifact_sha256: hash.clone(),
                        input_sha256: digest(prompt.as_bytes()),
                        prompt,
                        order: ord,
                        queries,
                        shown,
                        history_events: w.log.len(),
                        reference_selected: reference["selected"]
                            .as_u64()
                            .ok_or("bad archived choice")?
                            as usize,
                        reference_reads: archived_queries.iter().map(Vec::len).sum(),
                        observed_state_sha256: digest(&serde_json::to_vec(&w.state)?),
                    });
                }
            }
        }
    }
    require(
        rows.len() == 192 && mapping.is_empty(),
        "incomplete registered inputs",
    )?;
    Ok((rows, summary))
}
