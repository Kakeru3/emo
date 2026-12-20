//! Azalea の LocalSet と同期的な操作を異なるスレッドで進める。
//! client の終了・死亡・切断・復号や送出の失敗で待機を解除し、操作側も回収する。
use super::*;
use azalea::app::AppExit;
use std::{
    net::Shutdown,
    pin::Pin,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::{sync::mpsc::UnboundedReceiver, time::timeout};
use tracing::{
    Event as Report, Level, Metadata,
    field::{Field, Visit},
};
use tracing_subscriber::{Layer, layer::SubscriberExt};

#[derive(Clone, Default)]
pub(super) struct Monitor {
    failed: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
    completed: Arc<Mutex<Option<ThroughExit>>>,
}
struct ThroughExit {
    rx: Vec<Rx>,
    tx: Vec<Tx>,
    maintenance: Vec<Tx>,
    failure: Option<String>,
}
struct ErrorCounter(Arc<AtomicUsize>);
const CONNECTION: &str = "azalea_client::plugins::connection";

struct Diagnostic(bool);
impl Visit for Diagnostic {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let s = format!("{value:?}");
            self.0 |= s.contains("Error writing packet to server")
                || s.contains("Server closed connection");
        }
    }
}
impl<S: tracing::Subscriber> Layer<S> for ErrorCounter {
    fn enabled(&self, m: &Metadata<'_>, _: tracing_subscriber::layer::Context<'_, S>) -> bool {
        let target = m.target();
        (target == CONNECTION && *m.level() != Level::TRACE)
            || (target.starts_with("azalea_client::plugins::packet") && *m.level() == Level::ERROR)
    }
    fn on_event(&self, e: &Report<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let mut diagnostic = Diagnostic(*e.metadata().level() == Level::ERROR);
        if !diagnostic.0 {
            e.record(&mut diagnostic);
        }
        if diagnostic.0 {
            self.0.fetch_add(1, Ordering::AcqRel);
        }
    }
}

impl Monitor {
    pub(super) fn install() -> Result<Self> {
        let m = Self::default();
        tracing::subscriber::set_global_default(
            tracing_subscriber::registry().with(ErrorCounter(m.failed.clone())),
        )?;
        Ok(m)
    }
    pub(super) fn healthy(&self) -> Result<()> {
        ensure!(
            !self.cancel.load(Ordering::Acquire) && self.failed.load(Ordering::Acquire) == 0,
            "invalid client session"
        );
        Ok(())
    }
    pub(super) fn collect(&self, t: &mut Trace) {
        if let Ok(mut end) = self.completed.lock()
            && end.is_none()
        {
            *end = Some(ThroughExit {
                rx: std::mem::take(&mut t.rx),
                tx: std::mem::take(&mut t.tx),
                maintenance: std::mem::take(&mut t.maintenance),
                failure: t.failure.take(),
            });
        } else {
            self.failed.fetch_add(1, Ordering::AcqRel);
        }
    }
    fn finish(&self, log: &mut GameLog, requested: u64, disconnected: u64) -> Result<()> {
        self.healthy()?;
        let data = self
            .completed
            .lock()
            .map_err(|_| eyre!("terminal journal"))?
            .take()
            .ok_or_else(|| eyre!("ECS did not terminate"))?;
        ensure!(
            data.failure.is_none()
                && data.rx.starts_with(&log.rx)
                && data.tx == log.tx
                && data.maintenance.starts_with(&log.maintenance),
            "unhealthy game tail {:?}",
            data.failure
        );
        log.rx = data.rx;
        log.maintenance = data.maintenance;
        log.finish = Some(Finish {
            requested,
            disconnected,
            stopped: now()?,
            received: log.rx.len() as u64,
            maintenance: log.maintenance.len(),
            actions: log.tx.len(),
            reason: None,
            errors: self.failed.load(Ordering::Acquire),
        });
        Ok(())
    }
    fn interrupt(&self, admin: &Admin, ports: &Ports) {
        self.cancel.store(true, Ordering::Release);
        let _ = admin.0.shutdown(Shutdown::Both);
        for p in ports.values() {
            p.interrupt();
        }
    }
}

// LocalSet を含む future は呼出スレッドで poll し続ける。spawn_blocking
// の仕事は abort では止まらないため、中断時は必ず同期の待機を解き join する。
async fn cooperate<T: Send + 'static>(
    client: Pin<&mut impl Future<Output = AppExit>>,
    interrupted: impl Future,
    action: impl FnOnce() -> Result<T> + Send + 'static,
    monitor: &Monitor,
    admin: &Admin,
    ports: &Ports,
) -> Result<T> {
    let mut worker = tokio::task::spawn_blocking(action);
    let cause = tokio::select! {
        biased;
        exit=client=>eyre!("unexpected client exit {exit:?}"),
        _=interrupted=>eyre!("interrupted while playing"),
        result=&mut worker=>return result?,
    };
    monitor.interrupt(admin, ports);
    let _ = worker.await?;
    Err(cause)
}
type EventsRx = UnboundedReceiver<(Client, Event)>;
async fn interrupted(rx: &mut EventsRx, monitor: &Monitor) {
    while monitor.healthy().is_ok() {
        tokio::select! {
            _=rx.recv()=>break,
            _=tokio::time::sleep(Duration::from_millis(25))=>{}
        }
    }
}
fn clean(event: &Event) -> Result<()> {
    ensure!(
        matches!(event, Event::Disconnect(None)),
        "unclean game exit"
    );
    Ok(())
}

pub(super) async fn drive(
    client: impl Future<Output = AppExit>,
    rx: &mut EventsRx,
    monitor: &Monitor,
    a: &Admit,
    admin: &Admin,
    ports: &Ports,
) -> Result<GameLog> {
    let exited = std::cell::Cell::new(false);
    let client = async {
        let status = client.await;
        exited.set(true);
        status
    };
    tokio::pin!(client);
    let (bot, event) = tokio::select! {
        exit=&mut client=>bail!("unexpected join exit {exit:?}"),
        next=timeout(Duration::from_secs(18),rx.recv())=> next?.ok_or_else(||eyre!("join ended"))?,
    };
    let result=async {
    ensure!(matches!(event, Event::Spawn), "ordinary spawn required");
    monitor.healthy()?;
    let child = bot.clone();
    let local = Admin(admin.0.try_clone()?);
    let admission = a.clone();
    let links = ports.clone();
    let mut log = cooperate(
        client.as_mut(),
        interrupted(rx, monitor),
        move || Game::Connected(child).run(&admission, &local, &links),
        monitor,
        admin,
        ports,
    )
    .await?;
    monitor.healthy()?;
    ensure!(
        matches!(
            rx.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ),
        "unexpected client event"
    );
    {
        let w = bot.ecs.read();
        let trace = w.resource::<Trace>();
        trace.healthy()?;
        ensure!(trace.state.sealed && w.get::<RawConnection>(bot.entity).is_some_and(RawConnection::is_alive)
            && w.resource::<azalea::ecs::message::Messages<azalea::disconnect::DisconnectEvent>>().is_empty(), "connection ended before exit");
    }
    let requested = now()?;
    bot.disconnect();
    let (from, end) = tokio::select! {
        exit=&mut client=>bail!("unexpected exit while disconnecting {exit:?}"),
        next=timeout(Duration::from_secs(3),rx.recv())=>next?.ok_or_else(||eyre!("missing disconnect"))?,
    };
    let disconnected = now()?;
    clean(&end)?;
    ensure!(
        from.entity == bot.entity && bot.ecs.read().get::<RawConnection>(bot.entity).is_none(),
        "disconnect not completed"
    );
    {
        let w = bot.ecs.read();
        let q = w.resource::<Messages<ReceiveGamePacketEvent>>();
        let t = w.resource::<Trace>();
        t.healthy()?;
        ensure!(
            q.oldest_message_count() + q.len() == t.rx.len() && t.state.seq == t.rx.len() as u64,
            "missing receive at disconnect"
        );
    }
    bot.exit();
    let exit = timeout(Duration::from_secs(3), client.as_mut()).await?;
    ensure!(
        matches!(exit, AppExit::Success) && rx.try_recv().is_err(),
        "unclean client end"
    );
    monitor.finish(&mut log, requested, disconnected)?;
    Ok(log)
    }.await;
    if result.is_err() && !exited.get() {
        // 不成立時にもワーカーの回収後、まだ稼働中の ECS に終了を求める。
        // 通常切断の証拠には使わない。終了済み future は再 poll しない。
        bot.exit();
        let _ = timeout(Duration::from_secs(2), client).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use azalea::core::tick::GameTick;
    use std::future::pending;

    #[test]
    fn private_loss_localset_schedules_during_blocking_session_and_drains() -> Result<()> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let (a, b) = machine::pair()?;
            a.set_read_timeout(Some(Duration::from_secs(2)))?;
            let worker = Admin(a.try_clone()?);
            let (started, wait) = tokio::sync::oneshot::channel();
            let (stop, done) = tokio::sync::oneshot::channel();
            let monitor = Monitor::default();
            let copy = monitor.clone();
            let local = tokio::task::LocalSet::new();
            let thread = std::thread::current().id();
            let client = local.run_until(async move {
                wait.await.unwrap();
                let mut app = App::new();
                app.init_schedule(GameTick)
                    .add_message::<ReceiveGamePacketEvent>()
                    .add_plugins(Capture(true, Some(copy)));
                let id = app.world_mut().spawn_empty().id();
                let (world, start, exit) = azalea::start_ecs_runner(app.main_mut());
                start();
                tokio::task::spawn_local(async move {
                    let boss = Admin(b);
                    for (i, p) in synthetic_pre(true, false).into_iter().take(2).enumerate() {
                        world.write().write_message(ReceiveGamePacketEvent {
                            entity: id,
                            packet: Arc::new(p),
                        });
                        while world.read().resource::<Trace>().rx.len() <= i {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        boss.signal(Signal::Inspect).unwrap();
                    }
                    done.await.unwrap();
                    world.write().write_message(AppExit::Success);
                });
                exit.await.unwrap()
            });
            tokio::pin!(client);
            cooperate(
                client.as_mut(),
                pending::<()>(),
                move || {
                    assert_ne!(std::thread::current().id(), thread);
                    started.send(()).unwrap();
                    worker.require(Signal::Inspect)?;
                    worker.require(Signal::Inspect)?;
                    Ok(())
                },
                &monitor,
                &Admin(a),
                &Ports::new(),
            )
            .await?;
            stop.send(()).unwrap();
            assert!(matches!(
                timeout(Duration::from_secs(2), client).await?,
                AppExit::Success
            ));
            let data = monitor.completed.lock().unwrap().take().unwrap();
            ensure!(
                data.failure.is_none() && data.rx.len() == 2,
                "runner failed to drain"
            );
            eprintln!(
                "P6 session LocalSet delivered two separate updates during synchronous waits"
            );
            Ok(())
        })
    }

    #[test]
    fn private_loss_cancelled_session_interrupts_and_joins_worker() -> Result<()> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        runtime.block_on(async {
            for client_exit in [false, true] {
                let (a, _b) = machine::pair()?;
                a.set_read_timeout(Some(Duration::from_secs(3)))?;
                let worker = Admin(a.try_clone()?);
                let (started, wait) = tokio::sync::oneshot::channel();
                let m = Monitor::default();
                let joined = Arc::new(AtomicBool::new(false));
                let end = joined.clone();
                let mut client = std::pin::pin!(async {
                    if client_exit {
                        wait.await.unwrap();
                        AppExit::error()
                    } else {
                        pending().await
                    }
                });
                let trigger = async {
                    if client_exit {
                        pending::<()>().await
                    }
                    tokio::time::sleep(Duration::from_millis(30)).await;
                };
                let start = Instant::now();
                let result = cooperate(
                    client.as_mut(),
                    trigger,
                    move || {
                        started.send(()).unwrap();
                        let result = worker.require(Signal::Inspect);
                        end.store(true, Ordering::Release);
                        result
                    },
                    &m,
                    &Admin(a),
                    &Ports::new(),
                )
                .await;
                assert!(result.is_err() && m.healthy().is_err() && joined.load(Ordering::Acquire));
                ensure!(
                    start.elapsed() < Duration::from_secs(2),
                    "failed to unblock worker"
                );
            }
            Ok(())
        })
    }

    #[test]
    fn private_loss_detects_protocol_and_disconnect_failures() -> Result<()> {
        let monitor = Monitor::default();
        tracing::subscriber::with_default(
            tracing_subscriber::registry().with(ErrorCounter(monitor.failed.clone())),
            || {
                tracing::debug!(target: "azalea_client::plugins::connection","ordinary update");
                assert!(monitor.healthy().is_ok());
                tracing::error!(target: "azalea_client::plugins::connection","Error reading packet");
                tracing::error!(target: "azalea_client::plugins::packet::game::events","Failed to send packet");
                tracing::debug!(target: "azalea_client::plugins::connection","Error writing packet to server");
                tracing::info!(target: "azalea_client::plugins::connection","Server closed connection");
            },
        );
        assert!(monitor.healthy().is_err());
        assert_eq!(monitor.failed.load(Ordering::Acquire), 4);
        clean(&Event::Disconnect(None))?;
        assert!(clean(&Event::Disconnect(Some("abnormal".into()))).is_err());
        assert!(clean(&Event::Death(None)).is_err());
        Ok(())
    }
}
