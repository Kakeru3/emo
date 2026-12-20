use super::*;
use language_worker::inference::bounded;
use std::path::Path;
use worker_rpc::coordinator::response::Destination;

impl Route {
    // Public PEM hashes and exact paths are registration properties. The
    // private key stays in the existing TLS implementation. Re-check just
    // before transport too; no lock spans a network call.
    pub(super) fn destination(
        &self,
        address: SocketAddr,
        keys: &Path,
        blobs: Option<&Path>,
    ) -> Result<()> {
        if !address.ip().is_loopback()
            || address.port() == 0
            || keys != self.directory.join("keys/coordinator")
            || keys.canonicalize()? != keys
            || ["ca.pem", "coordinator.pem", "coordinator.key"]
                .iter()
                .any(|name| {
                    !keys
                        .join(name)
                        .symlink_metadata()
                        .is_ok_and(|s| s.is_file())
                })
            || blobs.is_some_and(|b| {
                b != self.directory.join("blobs")
                    || b.canonicalize()
                        .is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound)
                    || b.symlink_metadata().is_ok_and(|s| !s.is_dir())
            })
            || sha256(&bounded(&keys.join("ca.pem"))?) != self.ca
            || sha256(&bounded(&keys.join("coordinator.pem"))?) != self.coordinator
        {
            return Err("wrong route or public certificate for this revision".into());
        }
        Ok(())
    }

    pub(super) fn dispatch(
        &self,
        s: &mut Session<'_>,
        report: &str,
        address: SocketAddr,
        keys: &Path,
        blobs: &Path,
    ) -> Result<Value> {
        let mut locked = s.lock(Some(report))?;
        // Already consumed or closed: read-only replay also works after the
        // old worker and credential directory have been taken out of service.
        if locked.consume.is_none() && locked.decision.is_none() {
            self.destination(address, keys, Some(blobs))?;
        }
        let granted = locked.consume()?;
        let status = locked.commit()?;
        if !granted {
            return Ok(status);
        }

        let locked = s.lock(Some(report))?;
        let (consumed, check, submission) = locked.submission()?;
        let preflight = locked.commit()?;
        let mut timing = Dispatch::new(&status, &check, &preflight)?;
        let received = (|| -> worker_rpc::Result<_> {
            let Submission {
                input,
                request,
                control,
            } = submission.map_err(worker_rpc::err)?;
            self.inputs(&input).map_err(worker_rpc::err)?;
            self.destination(address, keys, Some(blobs))
                .map_err(worker_rpc::err)?;
            let end = timing.authorize(&consumed).map_err(worker_rpc::err)?;
            let dest = Destination {
                address,
                keys,
                blobs,
                input: &input,
            };
            runtime()
                .map_err(worker_rpc::err)?
                .block_on(dest.execute(s.c, request, &control, end))
        })();
        let mut locked = s.lock(Some(report))?;
        locked.record(Observation::from_wire(received), &timing)?;
        let mut done = locked.commit()?;
        done["consume_ack"] = status["commit_ack"].clone();
        Ok(done)
    }

    pub(super) fn cancel(
        &self,
        s: &mut Session<'_>,
        report: &str,
        id: &str,
        generation: u64,
        address: SocketAddr,
        keys: &Path,
    ) -> Result<Value> {
        let mut locked = s.lock(Some(report))?;
        let m = locked.material().clone();
        let pending = locked.cancel(id, generation)?;
        let status = locked.commit()?;
        let Some((pending, cancelled)) = pending else {
            return Ok(status);
        };
        let mut timing = Notification::new(&status)?;
        let reply = (|| -> Result<Value> {
            if !pending.files_match || !contract::unchanged(&pending.input, &m) {
                return Err("cancellation inputs changed".into());
            }
            self.inputs(&pending.input)?;
            self.destination(address, keys, None)?;
            let end = timing.authorize(&cancelled)?;
            Ok(runtime()?
                .block_on(cancel_until(
                    address,
                    keys,
                    &pending.input,
                    &pending.target,
                    end,
                ))
                .map_err(worker_rpc::err)?)
        })();
        let mut locked = s.lock(Some(report))?;
        locked.cancel_ack(reply, &timing)?;
        let mut done = locked.commit()?;
        done["cancellation_ack"] = status["commit_ack"].clone();
        Ok(done)
    }
}
