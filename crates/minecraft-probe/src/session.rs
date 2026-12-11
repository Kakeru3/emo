use crate::{Position, Sample};
use azalea::{JoinOpts, WalkDirection, prelude::*};
use eyre::{Result, WrapErr, bail, eyre};
use std::{
    net::{Ipv4Addr, SocketAddr},
    num::NonZeroU16,
    time::Duration,
};
use tokio::{
    sync::mpsc,
    time::{sleep, timeout},
};

#[derive(Component, Default, Clone)]
struct State {
    events: Option<mpsc::UnboundedSender<(Client, Event)>>,
}

async fn handle(bot: Client, event: Event, state: State) {
    if matches!(
        event,
        Event::Spawn | Event::Disconnect(_) | Event::ConnectionFailed(_) | Event::Death(_)
    ) && let Some(events) = state.events
    {
        let _ = events.send((bot, event));
    }
}

fn position(bot: &Client) -> Result<Position> {
    let p = bot.position()?;
    Position::new(p.x, p.y, p.z)
}

async fn sample(bot: &Client, walk: bool) -> Result<Sample> {
    sleep(Duration::from_secs(2)).await;
    let before = position(bot)?;
    if walk {
        bot.set_direction(0., 0.)?;
        bot.walk(WalkDirection::Forward);
        sleep(Duration::from_secs(1)).await;
        bot.walk(WalkDirection::None);
        sleep(Duration::from_secs(2)).await;
    }
    let after = position(bot)?;
    if walk {
        before.require_motion(after)?;
    }
    Ok(Sample { before, after })
}

pub async fn run(port: NonZeroU16, account: &str, walk: bool) -> Result<Sample> {
    let (events, mut rx) = mpsc::unbounded_channel();
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port.get()));
    let client = crate::manual_client()
        .set_handler(handle)
        .set_state(State {
            events: Some(events),
        })
        .reconnect_after(None)
        .start_with_opts(
            Account::offline(account),
            addr.to_string(),
            JoinOpts::default().custom_socket_addr(addr),
        );
    tokio::pin!(client);

    let controller = async {
        let (bot, event) = timeout(Duration::from_secs(30), rx.recv())
            .await
            .wrap_err("30-second deadline waiting for spawn")?
            .ok_or_else(|| eyre!("event stream closed before spawn"))?;
        if !matches!(event, Event::Spawn) {
            bot.disconnect();
            bot.exit();
            bail!("login failed: {event:?}");
        }
        let measurement = tokio::select! {
            result = sample(&bot, walk) => result,
            signal = rx.recv() => Err(eyre!("session interrupted during observation: {:?}",signal.map(|(_, evt)|evt))),
        };
        bot.walk(WalkDirection::None);
        bot.disconnect();
        let close = timeout(Duration::from_secs(3), async {
            while let Some((_, event)) = rx.recv().await {
                if matches!(event, Event::Disconnect(_)) {
                    return Ok(());
                }
            }
            Err(eyre!(
                "event stream closed without disconnection acknowledgment"
            ))
        })
        .await;
        bot.exit();
        let sample = measurement?;
        close.wrap_err("3-second disconnect deadline exceeded")??;
        Ok(sample)
    };

    let result = tokio::select! {
        biased;
        result = controller => result,
        exit = &mut client => bail!("Azalea stopped before the session completed: {exit:?}"),
    };
    if result.is_ok() {
        timeout(Duration::from_secs(3), &mut client)
            .await
            .wrap_err("Azalea shutdown deadline exceeded")?;
    }
    result
}
