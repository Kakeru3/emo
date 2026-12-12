//! Sampling and action admission share an ordinary player. A waiting claimant cannot stall the sampling thread.
use super::*;
use emo_minecraft_probe::hud::continuous_case as case;
use std::sync::{Arc, Mutex};
#[derive(Default)]
struct Local {
    origin: Option<Hud>,
    result: Option<Value>,
}
pub(super) struct Capture {
    log: Arc<Mutex<Local>>,
    platform: Value,
    clock_domain: String,
}
impl Capture {
    pub(super) fn capture(&self, w: &World, e: Entity, initial: &Hud, tick: u64) -> Result<Value> {
        let h = sample(w, e, &initial.session)?;
        ensure!(h.same_body(initial), "replaced ordinary login");
        let r = w.resource::<Receiver>();
        let p = w.get::<Position>(e).map(|v| [v.x, v.y, v.z]);
        let sent = w.resource::<Output>().0.get(&e).map_or(0, |(n, _)| *n);
        let mut log = self
            .log
            .lock()
            .map_err(|_| eyre!("local action journal closed"))?;
        if tick == 605 {
            log.origin = Some(h.clone());
        }
        Ok(
            json!({"runtime_witness":self.platform,"clock_domain":self.clock_domain,"hud":h,"position":p,"sight_eligible":r.sight_eligible(),"outgoing_use_count":sent,"local_result":log.result}),
        )
    }
}
pub(super) async fn start(bot: &Client, session: &str) -> Result<Capture> {
    let scope = std::env::var("EMO_HUD_SCOPE")?;
    let arm = case::arm(&scope)?;
    bot.set_direction(0., -85.)?;
    let selected = bot
        .ecs
        .read()
        .resource::<Receiver>()
        .hud_stacks
        .as_ref()
        .and_then(|v| v.get(36..45))
        .and_then(|slots| {
            slots
                .iter()
                .find(|s| s.kind.as_deref() == Some("minecraft:apple"))
        })
        .map(|s| s.slot - 36);
    if let Some(slot) = selected {
        bot.set_selected_hotbar_slot(slot);
    }
    sleep(Duration::from_millis(300)).await;
    let log = Arc::new(Mutex::new(Local::default()));
    if arm == "hungry" {
        let mut permit = respawn_permit::Authority::inherited()?;
        let store = log.clone();
        let bot = bot.clone();
        let session = session.to_owned();
        std::thread::Builder::new()
            .name("ordinary-meal-admission".into())
            .spawn(move || {
                let result = (|| -> Result<Value> {
                    let mut raw = String::new();
                    ensure!(
                        std::io::stdin().lock().read_line(&mut raw)? > 0,
                        "no claimed operation"
                    );
                    let h = store
                        .lock()
                        .map_err(|_| eyre!("origin lost"))?
                        .origin
                        .clone()
                        .ok_or_else(|| eyre!("origin not captured"))?;
                    let op = case::intent(&h, &scope)?;
                    ensure!(
                        raw.trim_end() == serde_json::to_string(&op)?,
                        "claim differs from own immutable origin"
                    );
                    issue(&bot, &session, &h, &op, &mut permit, &|v| {
                        case::origin(v, &scope)
                            && v.transfer
                                .as_ref()
                                .zip(h.transfer.as_ref())
                                .is_some_and(|(a, b)| {
                                    a["world_incarnation"] == b["world_incarnation"]
                                        && a["entity_uuid"] == b["entity_uuid"]
                                        && a["host_boot"] == b["host_boot"]
                                })
                    })
                })();
                if let Ok(mut store) = store.lock() {
                    store.result = Some(match result {
                        Ok(v) => v,
                        Err(e) => json!({"denied":e.to_string()}),
                    });
                }
            })?;
    } else {
        ensure!(
            std::env::var_os("EMO_ENQUEUE_FD").is_none(),
            "full control has an actuator"
        );
    }
    use azalea::bevy_tasks::{AsyncComputeTaskPool, ComputeTaskPool, IoTaskPool};
    let platform = json!({"profile":"azalea.bevy-pools.v1","registration":case::RUNTIME_SHA,"available_cpus":std::thread::available_parallelism()?.get(),"io":IoTaskPool::get().thread_num(),"async_compute":AsyncComputeTaskPool::get().thread_num(),"compute":ComputeTaskPool::get().thread_num()});
    ensure!(
        case::runtime_witness(&platform),
        "client thread pools differ from registered execution profile: {platform}"
    );
    Ok(Capture {
        log,
        platform,
        clock_domain: crate::lifecycle_clock::domain()?,
    })
}
