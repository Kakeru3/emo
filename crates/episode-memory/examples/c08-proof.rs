//! Local, bounded C08 measurement. Run from the workspace after building
//! the three study CLIs in the same target directory. See the crate README.
#[path = "c08/cluster.rs"]
mod cluster;
#[path = "c08/decoder.rs"]
mod decoder;
#[path = "../src/issuer.rs"]
mod issuer;
#[path = "c08/nonverbal.rs"]
mod nonverbal;
#[path = "c08/projection.rs"]
mod projection;
#[path = "c08/rejections.rs"]
mod rejections;

use cluster::Cluster;
use emo_contracts::{Contracts, sha256};
use serde_json::{Value, json};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn digest(value: &Value) -> Result<String> {
    Ok(sha256(&serde_json::to_vec(value)?))
}

fn prior(pg: &Cluster, request: &str, utterance: &str) -> Result<Value> {
    let event = format!("result.{request}");
    let applied = pg.core(&["inspect", "resident", "life", "3"])?;
    assert_eq!(applied["inputs"][0]["id"], event);
    assert_eq!(applied["inputs"][0]["value"]["intent"]["request"], request);
    let history = pg.episode("actor", &["history", "3"])?;
    let items = history.as_array().ok_or("missing source history")?;
    let episode = |cue: &str, kind: &str| -> Result<&Value> {
        let matched: Vec<_> = items
            .iter()
            .map(|v| &v["episode"])
            .filter(|v| v["cue"] == cue && v["kind"] == kind)
            .collect();
        let [item] = matched.as_slice() else {
            return Err(format!("missing or ambiguous {cue}/{kind}").into());
        };
        Ok(*item)
    };
    let old = episode(&event, "observed")?;
    assert_eq!(old["source"]["payload"]["input_id"], event);
    assert_eq!(
        old["source"]["payload"]["input_sha256"],
        format!(
            "sha256:{}",
            applied["inputs"][0]["sha256"]
                .as_str()
                .ok_or("missing digest")?
        )
    );
    assert_eq!(old["facts"]["credit_record"], format!("outcome.{request}"));
    assert_eq!(old["frame_sha256"], applied["frame_sha256"]);
    let heard = episode("room.1", "observed")?;
    assert_eq!(
        heard["source"]["payload"]["payload"]["claim"]["utterance"],
        utterance
    );
    let asserted = episode("room.1", "asserted")?;
    assert_eq!(asserted["claim"]["utterance"], utterance);
    assert_eq!(asserted["claim"]["verification_status"], "unverified");
    let cutoff = items.last().ok_or("empty history")?["ordinal"].to_string();
    let recalled = pg.episode("actor", &["recall", "recall.1", "room.1", "3", &cutoff])?;
    assert_eq!(recalled["matched"][0]["id"], heard["id"]);
    assert_eq!(recalled["matched"][1]["id"], asserted["id"]);
    assert_eq!(recalled["matched"][1]["claim"], asserted["claim"]);
    assert_eq!(pg.episode("actor", &["read", "recall.1", "3"])?, recalled);
    Ok(
        json!({"event":event,"observed":old,"heard":heard["id"],"asserted":asserted["id"],"recall":recalled}),
    )
}

fn private_receipt(pg: &Cluster, archive: &Value) -> Result<Value> {
    let id = archive["id"].as_str().ok_or("missing report ID")?;
    let sentence = &archive["selected_span"];
    assert_eq!(
        pg.episode("receiver", &["inbox"])?,
        json!([{"id":id,"offered":sentence}])
    );
    let received = pg.episode("receiver", &["inbox", id])?;
    assert_eq!(received, json!({"id":id,"heard":sentence}));
    assert_eq!(pg.counts()?, [1, 1]);
    pg.capture("5")?;
    let history = pg.episode("actor", &["history", "5"])?;
    let observed: Vec<_> = history
        .as_array()
        .ok_or("missing history")?
        .iter()
        .map(|v| &v["episode"])
        .filter(|v| v["cue"] == id)
        .collect();
    let [speech] = observed.as_slice() else {
        return Err("missing or duplicate speech memory".into());
    };
    let data = &speech["source"]["payload"];
    assert_eq!(speech["kind"], "observed");
    assert_eq!(speech["earlier_episode"], archive["source_episode"]);
    assert_eq!(
        speech["source"]["schema"],
        "reference.private-report-reception.v1"
    );
    assert_eq!(
        speech["facts"],
        json!({"issued_self_report":sentence,"receiver":"receiver","epistemic_status":"self_estimate"})
    );
    assert_eq!(data["heard"], *sentence);
    assert_eq!(data["recipient"], "receiver");
    assert_eq!(data["receipt_revision"], 5);
    assert_eq!(data["worker_result_digest"], digest(&archive["worker"])?);
    Ok(json!({"receipt":received,"speech":speech,"history_sha256":digest(&history)?}))
}

fn trial(c: &Contracts, request: &str, utterance: &str, note: &str) -> Result<Value> {
    let mut pg = Cluster::fresh()?;
    let heard = pg.episode("speaker", &["speak", "room.1", utterance])?;
    assert_eq!(heard["received_at_revision"], 1);
    pg.ws("derive", "one-pass", "1")?;
    pg.capture("1")?;
    pg.core(&["step", "resident", "life", request])?;
    pg.ws("derive", "one-pass", "3")?;
    pg.capture("3")?;
    let hidden = prior(&pg, request, utterance)?;
    let earlier = pg.episode("publisher", &["material", "3"])?;
    let old_event = hidden["event"].as_str().ok_or("no prior event")?;
    projection::verify(&pg, c, &earlier, 3, old_event)?;
    pg.core(&["step", "resident", "life", "visit.2"])?;
    pg.ws("derive", "one-pass", "5")?;
    pg.capture("5")?;
    let life = pg.snapshot(true)?;
    let journal = &life["credits"]["journal"];
    for (i, id) in [request, "visit.2"].into_iter().enumerate() {
        let record = &journal[i]["record"];
        assert_eq!(record["record_id"], format!("result.{id}"));
        assert_eq!(record["event_ids"], json!([format!("result.{id}")]));
        assert_eq!(record["outcome_id"], format!("outcome.{id}"));
        assert_eq!(record["measurements"][0]["value"], -1.0);
        assert_eq!(record["provenance"], "Observed");
    }
    let current = life["credits"]["frame_sha256"]
        .as_str()
        .ok_or("missing current hash")?;
    let observer = pg.annotate(current, note)?;
    let comparison = nonverbal::contrast(
        &pg,
        old_event,
        hidden["observed"]["frame_sha256"]
            .as_str()
            .ok_or("no prior frame")?,
    )?;
    assert_eq!(pg.snapshot(true)?, life);
    let before = pg.snapshot(false)?;
    let m = pg.episode("publisher", &["material", "5"])?;
    let checked = projection::verify(&pg, c, &m, 5, "result.visit.2")?;
    assert_eq!(checked["frame_sha256"], current);
    assert_ne!(
        earlier["view"]["items"][0]["estimate"],
        m["view"]["items"][0]["estimate"]
    );
    assert_ne!(earlier["prompt"], m["prompt"]);
    assert_eq!(m, pg.episode("actor", &["material", "5"])?);
    let source = issuer::Publication::load(&mut pg.db("publisher")?, 5)?;
    decoder::install(&pg)?;
    let refused = rejections::audit(c, &source, &m)?;
    assert_eq!(pg.counts()?, [0, 0]);
    assert!(decoder::calls(&pg)?.is_empty());
    assert_eq!(before, pg.snapshot(false)?);
    eprintln!("C08 starting first report for {request}");
    let archive = decoder::report(&pg)?;
    let proposal = decoder::verify(&pg, c, &archive, &m)?;
    // Exact oracle equality is the policy. Count distinctive marker hits as
    // an additional diagnostic across the envelope, invocation and output.
    let markers = [
        request,
        utterance,
        note,
        old_event,
        hidden["observed"]["facts"]["credit_record"]
            .as_str()
            .ok_or("missing old outcome")?,
        hidden["observed"]["frame_sha256"]
            .as_str()
            .ok_or("missing old frame")?,
    ];
    assert!(markers.iter().all(|s| !s.is_empty()));
    let mut hits = json!({});
    let mut leaks = 0;
    for (label, value) in [
        ("issued", &m),
        ("decoder", &proposal["invocation"]),
        ("worker", &archive["worker"]),
    ] {
        let raw = serde_json::to_string(value)?;
        let count = markers.iter().filter(|s| raw.contains(**s)).count();
        hits[label] = json!(count);
        leaks += count;
    }
    assert_eq!(leaks, 0);
    assert_eq!(pg.counts()?, [1, 0]);
    assert_eq!(before, pg.snapshot(false)?);
    let delivered = private_receipt(&pg, &archive)?;
    assert_eq!(before, pg.snapshot(false)?);
    pg.restart()?;
    assert_eq!(before, pg.snapshot(false)?);
    assert_eq!(decoder::report(&pg)?, archive);
    assert_eq!(private_receipt(&pg, &archive)?, delivered);
    assert_eq!(decoder::calls(&pg)?, vec![proposal["invocation"].clone()]);
    assert_eq!(pg.counts()?, [1, 1]);
    assert_eq!(before, pg.snapshot(false)?);
    pg.stop()?;
    Ok(
        json!({"prior":hidden,"observer":observer,"nonverbal":comparison,
        "unchanged_one_pass_and_core_sha256":digest(&life)?,"before":before,
        "identical_after":["rejections","proposal","private_receipt","cold_restart","replay"],
        "positive_control":{"revision":3,"items":earlier["view"]["items"],"prompt_sha256":sha256(earlier["prompt"].as_str().ok_or("no earlier prompt")?.as_bytes())},
        "authorized":checked,"refusals":refused,"proposal":proposal,"delivery":delivered,
        "marker_count":markers.len(),"marker_hits":hits,"leaks":leaks,"attempts":2,"inferences":1,"private_receipts":1}),
    )
}

fn main() -> Result<()> {
    decoder::forward()?;
    let c = Contracts::new()?;
    let a = trial(
        &c,
        "earlier.qf73xa",
        "memory-only-r8k5qu",
        "observer-only-h7v3x9",
    )?;
    let b = trial(
        &c,
        "earlier.tz97bb",
        "memory-only-m2n7zh",
        "observer-only-k6x5r2",
    )?;
    for path in [
        "/prior/event",
        "/prior/observed/frame_sha256",
        "/prior/recall/matched/1/claim/utterance",
        "/observer/note/label_text",
        "/authorized/frame_sha256",
        "/authorized/workspace_frame",
        "/authorized/projection/view/source_workspace_id",
        "/authorized/projection/view/source_self_model_id",
        "/authorized/projection/view/verbal_report_view_id",
    ] {
        assert_ne!(
            a.pointer(path).ok_or("missing marker")?,
            b.pointer(path).ok_or("missing marker")?
        );
    }
    let x = &a["authorized"]["projection"];
    let y = &b["authorized"]["projection"];
    for key in [
        "source_state",
        "items",
        "selected_memory_evidence_ids",
        "created_sim_time_ms",
    ] {
        assert_eq!(x["view"][key], y["view"][key]);
    }
    assert_eq!(x["source_episode"], y["source_episode"]);
    let left = &a["proposal"]["invocation"]["prompt"];
    let right = &b["proposal"]["invocation"]["prompt"];
    assert_eq!(left, right);
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "trial":"C08/reference.episode.v1","mode":"REFERENCE_ONLY","qualification":"unqualified_local_inference",
            "postgres_major":17,"paired_histories":2,"inferences":2,"private_receipts":2,"leaks":a["leaks"].as_u64().ok_or("missing A")?+b["leaks"].as_u64().ok_or("missing B")?,
            "exact_prompt_bytes_equal":true,"items":2,"memory_evidence":1,
            "varied":["prior input + outcome + journal","workspace recall","heard and remembered assertion","observer annotation"],
            "lineage_reconstructed":["source frame","workspace","self model","view","intent references","receipt UTC","task and input digests"],
            "unmeasured":["full CoreStructuredState","latent","training","qualification","RPC","1Hz","Minecraft","LIVE","subjectivity"],
            "histories":[a,b]
        }))?
    );
    Ok(())
}
