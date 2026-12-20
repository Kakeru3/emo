//! Durable publisher transport. Preserve the decoded Envelope on rejection,
//! including the actual blob if the verified reference could be read.
use super::*;

pub struct Reply {
    pub envelope: Envelope,
    pub candidate: Option<Vec<u8>>,
    pub rejection: Option<String>,
}

pub struct Destination<'a> {
    pub address: SocketAddr,
    pub keys: &'a Path,
    pub input: &'a Path,
    pub blobs: &'a Path,
}

impl Destination<'_> {
    pub async fn execute(
        &self,
        c: &Contracts,
        request: Envelope,
        control: &Control,
        end: Instant,
    ) -> Result<Reply> {
        let task = c.verify_envelope(TASK, &request)?;
        let job = prepare(c, self.input, &request.payload_utf8_json)?;
        job.check(control).map_err(err)?;
        let current = || -> Result<Control> {
            let raw = bounded(&self.input.join("control.json")).map_err(err)?;
            let live = serde_json::from_value(c.validate_language_control(&raw)?)?;
            if raw != serde_json::to_vec(&serde_json::to_value(control)?)? {
                return Err("control differs from fixed publication".into());
            }
            Ok(live)
        };
        current()?;
        if bounded(&self.input.join("task.json")).map_err(err)? != request.payload_utf8_json {
            return Err("task file differs from outbox".into());
        }
        if Instant::now() >= end {
            return Err("deadline before connection".into());
        }
        let (envelope, _) =
            exchange(self.address, self.keys, "coordinator", request, end, &task).await?;
        // A concurrent cancellation or file replacement must reject use, but
        // cannot erase the received bytes. Check the response under its
        // original control and independently sample live files on both sides.
        let initial = current();
        let mut candidate = None;
        let checked = receive_with(
            c,
            &task,
            &job,
            &envelope,
            |digest| {
                let path = artifact_path(self.blobs, digest)?;
                if !path.symlink_metadata()?.is_file() {
                    return Err("output is not a regular blob".into());
                }
                let bytes = bounded(&path).map_err(err)?;
                candidate = Some(bytes.clone());
                Ok(bytes)
            },
            control.sim_ms,
            || Ok(control.clone()),
        );
        let last = current();
        let rejection =
            initial.and(checked).and(last).err().map(err).or_else(|| {
                (Instant::now() >= end).then(|| "deadline while validating result".into())
            });
        Ok(Reply {
            envelope,
            candidate,
            rejection,
        })
    }
}

/// Recheck the original RPC response directly from the journal. No filesystem
/// reads or application of the current logical clock to a historical result.
pub fn verify(
    c: &Contracts,
    task: &Value,
    job: &Job,
    control: &Control,
    reply: &Reply,
) -> Result<Value> {
    let mut used = false;
    let checked = receive_with(
        c,
        task,
        job,
        &reply.envelope,
        |_| {
            used = true;
            Ok(reply.candidate.clone().ok_or("missing RPC blob")?)
        },
        control.sim_ms,
        || Ok(control.clone()),
    )?;
    if used != reply.candidate.is_some() {
        return Err("extraneous RPC blob".into());
    }
    Ok(checked)
}
