//! Ordinary player side of the isolated stationary-oracle checkpoints.
use super::*;
use azalea::{
    ClientMovementState, core::game_type::GameMode, movement::LastSentInput,
    player::GameProfileComponent,
};
use std::io::Write;

fn sample(bot: &Client, account: &str, session: &str, phase: &str, index: usize) -> Result<Value> {
    let world = bot.world_name()?.to_string();
    let ecs = bot.ecs.read();
    let actor = ecs.entity(bot.entity);
    let profile = actor
        .get::<GameProfileComponent>()
        .ok_or_else(|| eyre!("missing own profile"))?;
    let uuid = actor
        .get::<azalea::entity::EntityUuid>()
        .ok_or_else(|| eyre!("missing own UUID"))?;
    ensure!(
        profile.name == account && profile.uuid == **uuid,
        "own login identity mismatch"
    );
    let movement = actor
        .get::<ClientMovementState>()
        .ok_or_else(|| eyre!("missing movement state"))?;
    let physics = actor
        .get::<Physics>()
        .ok_or_else(|| eyre!("missing physics"))?;
    let keys = actor
        .get::<LastSentInput>()
        .map(|s| s.0.clone())
        .unwrap_or_default();
    let r = ecs.resource::<Receiver>();
    let width = actor
        .get::<EntityDimensions>()
        .ok_or_else(|| eyre!("missing dimensions"))?
        .width;
    let frame = frame_from_ecs(&ecs, bot.entity, account, &world)?;
    let scope = std::env::var("EMO_G01_SCOPE")?;
    Ok(
        json!({"scope":scope,"source_session":session,"phase":phase,"index":index,
        "clock_domain":crate::lifecycle_clock::domain()?,"stamp_ms":crate::lifecycle_clock::millis()?,"actor":profile.name,"uuid":profile.uuid.to_string(),
        "entity":r.actor,"login":r.hud_login,"alive":r.body.normal(1) && !r.body.currently_dead(),
        "survival":actor.get::<GameMode>()==Some(&GameMode::Survival),"standing_width":width,
        "forward":movement.move_direction == WalkDirection::Forward,"sent_forward":keys.forward,
        "connection_alive":ecs.get::<azalea::connection::RawConnection>(bot.entity).is_some_and(|c| c.is_alive()),
        "motion_packets":ecs.resource::<MotionPackets>().snapshot(), "collision":physics.horizontal_collision,"protocol":frame["protocol"],"dimension":world,
        "watermark":r.seq,"game_tick":r.game_time,"body":frame["body"],"sight_source":frame["sight_source_packet_seq"],
        "visible_cells":frame["visible_cells"], "absolute_teleport":r.absolute_pos}),
    )
}
fn emit(row: &Value) -> Result<()> {
    println!("{row}");
    std::io::stdout().flush()?;
    Ok(())
}
async fn pause(bot: &Client, account: &str, session: &str, phase: &str) -> Result<()> {
    emit(&sample(bot, account, session, phase, 0)?)?;
    wait_release().await
}
async fn wait_release() -> Result<()> {
    let release = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        Ok::<_, std::io::Error>(line)
    })
    .await??;
    ensure!(release == "continue\n", "missing checkpoint release");
    Ok(())
}
async fn forward(
    bot: &Client,
    account: &str,
    session: &str,
    phase: &str,
    count: usize,
) -> Result<()> {
    bot.walk(WalkDirection::Forward);
    let start = tokio::time::Instant::now();
    for i in 1..=count {
        tokio::time::sleep_until(start + Duration::from_millis(i as u64 * 100)).await;
        emit(&sample(bot, account, session, phase, i)?)?;
    }
    Ok(())
}
pub(super) async fn run(bot: &Client, account: &str, mode: &str, session: &str) -> Result<Value> {
    ensure!(account == "MoveResident", "G01 actor mismatch");
    if mode == "_g01-setup" {
        let ready = timeout(Duration::from_secs(15), async {
            loop {
                let ready = {
                    let w = bot.ecs.read();
                    let r = w.resource::<Receiver>();
                    r.chunks.contains_key(&(0, 0)).then(|| {
                        Ok::<_, std::io::Error>((r.seq, crate::lifecycle_clock::millis()?))
                    })
                };
                if let Some(ready) = ready {
                    return ready;
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await??;
        let (ready, stamp) = ready;
        emit(
            &json!({"phase":"terrain","watermark":ready,"stamp_ms":stamp,"clock_domain":crate::lifecycle_clock::domain()?,"source_session":session}),
        )?;
        wait_release().await?;
        timeout(Duration::from_secs(12), async {
            let mut stable = 0;
            loop {
                let row = sample(bot, account, session, "setup_grounded", 0)?;
                let p = &row["body"]["position"];
                let expected = [8.5, 200., 3.5];
                let grounded = row["body"]["grounded"] == true
                    && row["absolute_teleport"][0]
                        .as_u64()
                        .is_some_and(|n| n > ready)
                    && (0..3).all(|i| {
                        p[i].as_f64()
                            .is_some_and(|v| (v - expected[i]).abs() < 0.001)
                    });
                stable = if grounded { stable + 1 } else { 0 };
                if stable == 2 {
                    emit(&row)?;
                    return Ok::<_, eyre::Report>(());
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await??;
        wait_release().await?;
    } else if mode == "_g01-rejoin" {
        pause(bot, account, session, "rejoined").await?;
    } else {
        bot.set_direction(0., 0.)?;
        sleep(Duration::from_millis(250)).await;
        pause(bot, account, session, "start").await?;
        bot.set_direction(180., 0.)?;
        sleep(Duration::from_millis(250)).await;
        pause(bot, account, session, "turned").await?;
        bot.set_direction(0., 0.)?;
        sleep(Duration::from_millis(250)).await;
        forward(bot, account, session, "clear", 8).await?;
        bot.walk(WalkDirection::None);
        sleep(Duration::from_millis(800)).await;
        pause(bot, account, session, "free_stop").await?;
        forward(bot, account, session, "toward_wall", 32).await?;
        sleep(Duration::from_millis(100)).await;
        pause(bot, account, session, "held").await?;
        bot.walk(WalkDirection::None);
        sleep(Duration::from_millis(500)).await;
        pause(bot, account, session, "stopped").await?;
    }
    let ecs = bot.ecs.read();
    Ok(
        json!({"complete":mode,"source_session":session,"clock_domain":crate::lifecycle_clock::domain()?,"connection_alive":ecs.get::<azalea::connection::RawConnection>(bot.entity).is_some_and(|c| c.is_alive()),
        "motion_packets":ecs.resource::<MotionPackets>().snapshot(),
        "watermark":ecs.resource::<Receiver>().seq,"stamp_ms":crate::lifecycle_clock::millis()?}),
    )
}
