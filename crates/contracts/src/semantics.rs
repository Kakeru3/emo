//! Cross-field rules from the v2 reference validator. Called only after schema validation.
use std::collections::HashSet;

use jsonschema_value::{cmp::equal, numeric::bignum::Decimal};
use serde_json::Value;
use value_formation::STORAGE_SUM_TOLERANCE;

use crate::ContractError;

fn require(condition: bool, rule: &'static str) -> Result<(), ContractError> {
    if condition {
        Ok(())
    } else {
        Err(ContractError::Invariant(rule))
    }
}

// In these semantic rules all integer coordinates are in the safe JSON range.
// JSON Schema permits integral numbers encoded with a decimal point or exponent.
fn number(value: &Value) -> f64 {
    value.as_f64().expect("the pinned schema requires a number")
}

fn numbers(value: &Value) -> impl Iterator<Item = f64> + '_ {
    array(value).iter().map(number)
}

fn decimal(value: &Value) -> Decimal {
    Decimal::parse(
        value
            .as_number()
            .expect("schema requires a number")
            .as_str(),
    )
}

fn array(value: &Value) -> &[Value] {
    value
        .as_array()
        .expect("the pinned schema requires an array")
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs())
}

pub(crate) fn config(cfg: &Value) -> Result<(), ContractError> {
    let values = &cfg["values"];
    let rule = &values["weight_learning"];
    let latent = &cfg["latent"];
    let memory = &cfg["memory"];
    let learning = &cfg["learning"];
    let planning = &cfg["planning"];
    let relationship = &cfg["relationship"];
    let targets = &cfg["performance_targets"];
    let dt = number(&cfg["scheduler"]["core_dt_ms"]);
    let periods = &latent["update_interval_ms"];
    let min_weight = decimal(&rule["min_weight"]);
    let max_weight = decimal(&rule["max_weight"]);

    let prior = Decimal::parse("0.125");

    require(
        array(&values["prior_weights"])
            .iter()
            .all(|p| decimal(p) == prior),
        "initial eight priors must each equal 0.125",
    )?;
    require(
        close(numbers(&values["body_deficit_weights"]).sum(), 1.0),
        "body deficit weights must sum to one",
    )?;
    require(
        close(numbers(&learning["pretrain_split"]).sum(), 1.0),
        "pretraining split must sum to one",
    )?;
    require(
        number(&planning["candidate_count_min"]) <= number(&planning["candidate_count_max"]),
        "candidate count minimum exceeds maximum",
    )?;
    require(
        number(&memory["retrieval_min"]) <= number(&memory["retrieval_max"]),
        "retrieval minimum exceeds maximum",
    )?;
    require(
        numbers(&memory["full_slot_allocation"]).sum::<f64>() == number(&memory["retrieval_max"]),
        "allocated slots must equal retrieval maximum",
    )?;
    require(
        close(
            numbers(&relationship["beta_prior"]).sum::<f64>()
                + number(&relationship["evidence_cap"]),
            number(&relationship["posterior_total_cap"]),
        ),
        "Beta prior and evidence cap must sum to posterior cap",
    )?;
    require(
        numbers(periods).all(|ms| ms % dt == 0.0),
        "latent periods must be multiples of the core step",
    )?;
    require(
        numbers(periods).is_sorted() && array(&latent["tau_s"]).iter().map(decimal).is_sorted(),
        "latent periods and time constants must each be ordered",
    )?;
    require(
        decimal(&targets["core_p99_ms"]) <= decimal(&targets["core_deadline_ms"])
            && equal(
                &targets["core_deadline_ms"],
                &cfg["scheduler"]["core_dt_ms"],
            ),
        "p99 must fit the deadline and the deadline must equal the core step",
    )?;
    require(
        number(&cfg["runtime"]["action_lease_ms"]) > dt,
        "action lease must exceed one core step",
    )?;
    // The schema bounds this product by 1_000_000 * 3_600_000 milliseconds.
    let window_ms = number(&learning["tbptt_updates"][2]) as u64 * number(&periods[2]) as u64;
    let window_seconds = Decimal::parse(&format!("{window_ms}e-3"));
    require(
        window_seconds <= decimal(&learning["pretrain_long_stream_s"]),
        "long stream is shorter than the slow gradient window",
    )?;
    let streams = number(&learning["pretrain_long_stream_count"]);
    require(
        numbers(&learning["pretrain_split"]).all(|portion| {
            let count = portion * streams;
            close(count, count.round())
        }),
        "pretraining split must allocate whole streams",
    )?;
    require(
        cfg["bindings"]["model_bundle_id"].is_null()
            && targets["hardware_profile"] == "UNQUALIFIED",
        "reference profile requires unqualified model and hardware bindings",
    )?;
    require(
        Decimal::parse("0.02") <= min_weight
            && min_weight <= prior
            && prior <= max_weight
            && max_weight <= Decimal::parse("0.35"),
        "weight bounds must admit the uniform prior and fit the v2 weight range",
    )?;
    require(
        number(&rule["min_update_interval_sim_ms"]) % dt == 0.0,
        "weight update interval must be a multiple of the core step",
    )
}

pub(crate) fn core_state(state: &Value) -> Result<(), ContractError> {
    let formation = &state["value_formation"];
    let weight_sum = |weights: &Value| -> f64 {
        weights
            .as_object()
            .expect("the pinned schema requires eight weights")
            .values()
            .map(number)
            .sum()
    };
    for weights in [&formation["prior_weights"], &state["current_value_weights"]] {
        require(
            close(weight_sum(weights), 1.0),
            "value weights must sum to one",
        )?;
    }
    require(
        (weight_sum(&formation["learned_weights"]) - 1.0).abs() <= STORAGE_SUM_TOLERANCE,
        "learned weight sum exceeds the T01 binary32 storage tolerance",
    )?;
    let total = number(&formation["total_unique_credited_outcomes"]);
    if formation["empirical_status"] == "uncalibrated" {
        require(
            total == 0.0
                && number(&formation["weight_update_count"]) == 0.0
                && equal(&formation["prior_weights"], &formation["learned_weights"]),
            "uncalibrated state claims learned history",
        )?;
    }
    require(
        number(&formation["confirmed_outcome_count_since_update"]) <= total,
        "pending outcome count exceeds lifetime count",
    )?;
    for (axis, observed) in formation["observed_axis_mask"]
        .as_object()
        .expect("schema requires axis mask")
    {
        if observed == false {
            require(
                number(&formation["axis_evidence_counts"][axis]) == 0.0
                    && decimal(&formation["history_salience"][axis]) == Decimal::parse("0"),
                "unobserved axis carries evidence or history salience",
            )?;
        }
    }

    let workspace = &state["workspace"];
    require(
        equal(&workspace["source_state"], &state["state"])
            && equal(
                &workspace["logical_sim_time_ms"],
                &state["clock"]["sim_time_ms"],
            ),
        "Workspace source state and logical time must match the commit",
    )?;
    let mut slots = HashSet::new();
    for slot in workspace["slots"]
        .as_array()
        .expect("schema requires slots")
    {
        require(
            slots.insert(slot["slot_id"].as_str().expect("schema requires slot_id")),
            "duplicate Workspace slot ID",
        )?;
    }
    let passes = number(&workspace["passes_completed"]);
    require(
        passes == 0.0 || !workspace["numeric_pass_trace_ref"].is_null(),
        "completed numeric passes require a trace reference",
    )?;
    for usage in workspace["consumer_uses"]
        .as_array()
        .expect("schema requires consumer uses")
    {
        require(
            slots.contains(usage["slot_id"].as_str().expect("schema requires slot_id"))
                && number(&usage["pass_index"]) <= passes
                && equal(&usage["used_at_state"], &workspace["source_state"]),
            "Workspace consumer use must match a published slot, pass and state",
        )?;
    }
    Ok(())
}
