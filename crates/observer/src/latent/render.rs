use super::{Catalog, Entry, Frozen, Inputs, html::escape};
use axum::{
    extract::{Query, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use emo_training_model::{Profile, RATES};
use serde::Deserialize;
use std::fmt::Write;

const START: [usize; 3] = [0, 512, 1536];
const GROUP: [&str; 3] = ["Fast", "Mid", "Slow"];

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Scale {
    #[default]
    Native,
    Peak,
}
impl Scale {
    fn name(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Peak => "peak",
        }
    }
    fn domain(self, f: &Frozen) -> f32 {
        match self {
            Self::Native => 1.,
            Self::Peak => f.peak,
        }
    }
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Selection {
    a: Option<String>,
    b: String,
    i: usize,
    sa: Scale,
    sb: Scale,
}
fn key_syntax(s: &str) -> bool {
    s.len() <= 129
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'~' | b'_' | b'-'))
}
fn group(i: usize) -> usize {
    match i {
        0..512 => 0,
        512..1536 => 1,
        _ => 2,
    }
}
fn option(out: &mut String, key: &str, label: &str, selected: bool) {
    let mark = if selected { " selected" } else { "" };
    write!(
        out,
        r#"<option value="{}"{mark}>{}</option>"#,
        escape(key),
        escape(label)
    )
    .unwrap();
}
fn selector(out: &mut String, catalog: &Catalog, id: &str, current: &str) {
    write!(
        out,
        r#"<label>Checkpoint {}<select id="{id}" name="{id}">"#,
        id.to_uppercase()
    )
    .unwrap();
    if id == "b" {
        option(out, "", "Choose checkpoint", current.is_empty());
    }
    if !current.is_empty() && !catalog.contains_key(current) {
        option(out, current, "Unavailable selection", true);
    }
    for (key, e) in catalog.iter() {
        option(out, key, &e.label, key == current);
    }
    out.push_str("</select></label>");
}
fn scale_control(out: &mut String, id: &str, value: Scale) {
    write!(
        out,
        r#"<label>Scale {}<select id="s{id}" name="s{id}">"#,
        id.to_uppercase()
    )
    .unwrap();
    option(out, "native", "Native · fixed ±1", value == Scale::Native);
    option(
        out,
        "peak",
        "Relative · artifact peak",
        value == Scale::Peak,
    );
    out.push_str("</select></label>");
}
fn pair_status(
    a: Option<&Frozen>,
    b: Option<&Frozen>,
    sa: Scale,
    sb: Scale,
) -> Option<&'static str> {
    let (Some(a), Some(b)) = (a, b) else {
        return Some("Select two verified checkpoints.");
    };
    if sa != sb || sa.domain(a) != sb.domain(b) {
        return Some("Incompatible heatmap scales. Use matching scales to compare.");
    }
    let (x, y) = (&a.manifest, &b.manifest);
    // Matching post-update weights cannot prove that a different forward state
    // was produced under the same pre-update parameters.
    if x.architecture != y.architecture || x.input_schema_sha256 != y.input_schema_sha256 {
        return Some(
            "Incompatible input profiles. Recurrent coordinate correspondence is unverified.",
        );
    }
    if x == y {
        None
    } else {
        Some("Unverified coordinate correspondence. Pre-update basis alignment is unavailable.")
    }
}
fn maps(out: &mut String, data: &Frozen, scale: Scale, links: &str, index: usize) {
    out.push_str(r#"<p class="caption legend"><span></span> Negative <i></i> Positive · zero is white</p><div class="maps">"#);
    let domain = scale.domain(data);
    for (g, h) in data.groups.iter().enumerate() {
        let start = START[g];
        let end = start + h.len() - 1;
        write!(out,r#"<span class="map-label">{} · {start}–{end}</span><svg viewBox="0 0 64 {}" aria-label="{} coordinates">"#,GROUP[g],h.len()/64,GROUP[g]).unwrap();
        for (local, &v) in h.iter().enumerate() {
            let global = start + local;
            let (x, y) = (local % 64, local / 64);
            let end = if v < 0. {
                [50., 105., 140.]
            } else {
                [168., 82., 46.]
            };
            let intensity = if domain == 0. {
                0.
            } else {
                (v.abs() / domain).min(1.)
            };
            let [r, bg, b] = end.map(|c| (255. + (c - 255.) * intensity).round() as u8);
            write!(out,r##"<a href="{links}{global}" tabindex="-1"><path data-value="{v}" fill="#{r:02x}{bg:02x}{b:02x}" d="M{x} {y}h1v1h-1z"><title>{global} · {v}</title></path></a>"##).unwrap();
        }
        if (start..=end).contains(&index) {
            let local = index - start;
            write!(out,r##"<rect x="{}" y="{}" width=".8" height=".8" fill="none" stroke="#101810" stroke-width=".2" pointer-events="none"/>"##,(local%64) as f64+0.1,(local/64) as f64+0.1).unwrap();
        }
        out.push_str("</svg>");
    }
    out.push_str("</div>");
}
fn row(out: &mut String, label: &str, value: impl AsRef<str>) {
    write!(
        out,
        "<dt>{}</dt><dd>{}</dd>",
        escape(label),
        escape(value.as_ref())
    )
    .unwrap();
}
fn panel(
    out: &mut String,
    slot: &str,
    key: &str,
    entry: Option<&Entry>,
    scale: Scale,
    links: &str,
    index: usize,
) {
    let label = entry
        .map(|e| e.label.as_str())
        .unwrap_or(if key.is_empty() {
            "Choose checkpoint"
        } else {
            "Unavailable"
        });
    write!(
        out,
        r#"<section id="panel-{slot}"><div class="title"><h2>{} · {}</h2>"#,
        slot.to_uppercase(),
        escape(label)
    )
    .unwrap();
    let Some((entry, f)) = entry.and_then(|e| Some((e, e.data.as_ref()?))) else {
        let reason = entry
            .and_then(|e| e.problem.as_deref())
            .unwrap_or(if key.is_empty() {
                ""
            } else {
                "Checkpoint unavailable for the selected label and manifest digest"
            });
        write!(
            out,
            r#"</div><p class="status">{}</p></section>"#,
            escape(reason)
        )
        .unwrap();
        return;
    };
    let m = &f.manifest;
    let status = match m.inputs {
        Inputs::Input24 { .. } => "candidate",
        Inputs::Resident512 { .. } => "unqualified research candidate",
    };
    write!(out,r#"<span class="where">Tick {}</span></div><p class="status">Saved forward · {status} · uncalibrated</p>"#,m.tick).unwrap();
    maps(out, f, scale, links, index);
    // The link embeds precisely the same immutable bytes used to parse h.
    // Firefox never needs a second artifact request to download the selection.
    write!(out,r#"<a class="export" download="forward-{}.json" href="data:application/json;base64,{}">Download all 2,048 coordinates (forward.json)</a><dl class="metadata">"#,entry.pin,f.forward_base64).unwrap();
    row(out, "Manifest SHA-256", &entry.pin);
    row(out, "Forward SHA-256", &m.forward_file);
    match &m.inputs {
        Inputs::Input24 { .. } => row(out, "Stream SHA-256", &m.cursor_file),
        Inputs::Resident512 {
            source_weights,
            projection,
        } => {
            row(out, "Cycle source SHA-256", &m.cursor_file);
            row(out, "Source encoder reference", source_weights);
            row(out, "Verified event projection", projection);
            row(
                out,
                "Verified pool positions",
                format!(
                    "mid {}/{} · slow {}/{}",
                    m.tick % RATES[1] as u64,
                    RATES[1],
                    m.tick % RATES[2] as u64,
                    RATES[2]
                ),
            );
            row(
                out,
                "Source verification",
                "Standard synthetic C-040 history replayed through the saved tick. The saved model contains the verified projection.",
            );
        }
    }
    row(out, "History", m.history.to_string());
    row(out, "Training stage", m.stage.to_string());
    let window = RATES[m.stage] * Profile::Full.windows()[m.stage];
    row(
        out,
        "Window ticks",
        format!("{}–{}", m.tick - window as u64 + 1, m.tick),
    );
    row(out, "Architecture", &m.architecture);
    row(out, "Backend", &m.backend);
    row(out, "Input profile", &m.input_profile);
    row(out, "Schema SHA-256", &m.input_schema_sha256);
    row(out, "Config SHA-256", &m.effective_config_sha256);
    row(out, "Post-update weights", &m.weights_sha256);
    row(
        out,
        "Color limits",
        format!("{} · ±{}", scale.name(), scale.domain(f)),
    );
    row(out, "Prior weight digest", "Absent from manifest");
    row(out, "Calibration", "Unavailable");
    out.push_str("</dl></section>");
}
pub(super) async fn page(State(c): State<Catalog>, Query(s): Query<Selection>) -> Response {
    let a =
        s.a.as_deref()
            .unwrap_or_else(|| c.keys().next().map(String::as_str).unwrap_or(""));
    if !key_syntax(a) || !key_syntax(&s.b) || s.i >= 2048 {
        return (
            StatusCode::BAD_REQUEST,
            "Invalid checkpoint selector or index",
        )
            .into_response();
    }
    let a_entry = c.get(a);
    let b_entry = c.get(&s.b);
    let left = a_entry.and_then(|e| e.data.as_ref());
    let right = b_entry.and_then(|e| e.data.as_ref());
    let links = format!(
        "?a={a}&amp;b={}&amp;sa={}&amp;sb={}&amp;i=",
        s.b,
        s.sa.name(),
        s.sb.name()
    );
    let mut out = String::from(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="referrer" content="no-referrer"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Checkpoint coordinates · EMO observer</title><link rel="stylesheet" href="style.css"><link rel="stylesheet" href="latent.css"></head><body><header><div class="bar"><span class="brand">EMO observer</span><span class="scope">Offline research artifacts</span></div></header><main><h1>Checkpoint coordinates</h1><p>Full recurrent state saved at a synthetic training boundary. The activations precede the window’s optimizer step. The saved weights reflect any update. These candidates have no calibrated interpretation.</p><section class="controls"><form method="get">"#,
    );
    selector(&mut out, &c, "a", a);
    selector(&mut out, &c, "b", &s.b);
    scale_control(&mut out, "a", s.sa);
    scale_control(&mut out, "b", s.sb);
    write!(out,r#"<label>Global index<input id="index" type="number" name="i" min="0" max="2047" value="{}" required></label><button id="open">Open</button></form><div class="groups">"#,s.i).unwrap();
    let g = group(s.i);
    for (idx, name) in GROUP.iter().enumerate() {
        let current = if idx == g {
            " aria-current=\"true\""
        } else {
            ""
        };
        write!(
            out,
            r#"<a id="group-{idx}" href="{links}{}"{current}>{name} · {}</a>"#,
            START[idx],
            Profile::Full.dims()[idx]
        )
        .unwrap();
    }
    let local = s.i - START[g];
    let value = |f: Option<&Frozen>| {
        f.map(|v| v.groups[g][local].to_string())
            .unwrap_or_else(|| "—".into())
    };
    let reason = pair_status(left, right, s.sa, s.sb);
    let delta = left
        .zip(right)
        .filter(|_| reason.is_none())
        .map(|(a, b)| (f64::from(b.groups[g][local]) - f64::from(a.groups[g][local])).to_string())
        .unwrap_or_else(|| "—".into());
    let description = reason
        .unwrap_or("Identical verified saved activation and cursor. Raw coordinates coincide.");
    write!(out,r#"</div></section><section class="reading"><div><h2 id="address">{} · local {local} · global {}</h2><span class="caption">A / B · native f32</span><p id="pair">{} / {}</p></div><div><h2>Difference · B − A</h2><output id="delta">{delta}</output><p id="correspondence">{description}</p></div></section><div class="duo">"#,GROUP[g],s.i,value(left),value(right)).unwrap();
    panel(&mut out, "a", a, a_entry, s.sa, &links, s.i);
    panel(&mut out, "b", &s.b, b_entry, s.sb, &links, s.i);
    out.push_str("</div></main></body></html>");
    ([(header::CONTENT_SECURITY_POLICY,"default-src 'none'; style-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"),(header::CACHE_CONTROL,"no-store")],Html(out)).into_response()
}
