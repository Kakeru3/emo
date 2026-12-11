"""Validate the design artifacts; does not run the proposed AI.

Requires the Python packages jsonschema and referencing.
Run: python validate_design_package.py
Writes only 11_acceptance_matrix.csv and 12_design_validation.md beside this file.
Fixture IDs, hashes, and blob references are synthetic, never operational bindings.
The small weight/credit functions check the design arithmetic, not a trained AI.
"""
from __future__ import annotations

from copy import deepcopy
from datetime import datetime
import csv
import json
import math
from pathlib import Path
import re

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry, Resource

BASE = Path(__file__).resolve().parent
CHECKS: list[tuple[str, str]] = []


def reject_constant(value: str):
    raise ValueError(f"Non-JSON numeric constant: {value}")


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"Duplicate JSON key: {key}")
        result[key] = value
    return result


def parse_json(text: str):
    return json.loads(text, parse_constant=reject_constant, object_pairs_hook=unique_object)


def finite_tree(value):
    if isinstance(value, float) and not math.isfinite(value):
        raise ValueError("Non-finite numeric value")
    if isinstance(value, dict):
        for item in value.values():
            finite_tree(item)
    elif isinstance(value, list):
        for item in value:
            finite_tree(item)


def record_check(group: str, label: str, condition: bool):
    if not condition:
        raise AssertionError(label)
    CHECKS.append((group, label))


def refs_in(value):
    if isinstance(value, dict):
        if "$ref" in value:
            yield value["$ref"]
        for child in value.values():
            yield from refs_in(child)
    elif isinstance(value, list):
        for child in value:
            yield from refs_in(child)


def config_semantics(cfg):
    rules = {
        "潜在次元と入力幅": cfg["latent"]["group_dims"] == [512, 1024, 512] and cfg["latent"]["input_dim"] == 512,
        "初期priorは一様で総和1": cfg["values"]["prior_weights"] == [.125] * 8 and math.isclose(sum(cfg["values"]["prior_weights"]), 1.0),
        "身体不足の重み総和": math.isclose(sum(cfg["values"]["body_deficit_weights"]), 1.0),
        "学習splitの総和": math.isclose(sum(cfg["learning"]["pretrain_split"]), 1.0),
        "候補数の順序": cfg["planning"]["candidate_count_min"] <= cfg["planning"]["candidate_count_max"],
        "記憶件数の順序": cfg["memory"]["retrieval_min"] <= cfg["memory"]["retrieval_max"],
        "記憶枠の合計": sum(cfg["memory"]["full_slot_allocation"]) == cfg["memory"]["retrieval_max"],
        "Betaのpriorと証拠上限": math.isclose(sum(cfg["relationship"]["beta_prior"]) + cfg["relationship"]["evidence_cap"], cfg["relationship"]["posterior_total_cap"]),
        "周期の整数倍": all(ms % cfg["scheduler"]["core_dt_ms"] == 0 for ms in cfg["latent"]["update_interval_ms"]),
        "潜在群の更新順序": cfg["latent"]["update_interval_ms"] == sorted(cfg["latent"]["update_interval_ms"]),
        "潜在群の時定数順序": cfg["latent"]["tau_s"] == sorted(cfg["latent"]["tau_s"]),
        "p99とdeadline": cfg["performance_targets"]["core_p99_ms"] <= cfg["performance_targets"]["core_deadline_ms"] == cfg["scheduler"]["core_dt_ms"],
        "leaseと更新周期": cfg["runtime"]["action_lease_ms"] > cfg["scheduler"]["core_dt_ms"],
        "長期streamと勾配窓": cfg["learning"]["tbptt_updates"][2] * cfg["latent"]["update_interval_ms"][2] / 1000 <= cfg["learning"]["pretrain_long_stream_s"],
        "長期stream splitの整数性": all(math.isclose(x * cfg["learning"]["pretrain_long_stream_count"], round(x * cfg["learning"]["pretrain_long_stream_count"])) for x in cfg["learning"]["pretrain_split"]),
        "未資格の実行物を明示": cfg["status"] == "design_default_unvalidated" and cfg["bindings"]["model_bundle_id"] is None and cfg["performance_targets"]["hardware_profile"] == "UNQUALIFIED",
        "学習比重の有界simplexが実現可能": 0 < cfg["values"]["weight_learning"]["min_weight"] <= .125 <= cfg["values"]["weight_learning"]["max_weight"] < 1 and 8 * cfg["values"]["weight_learning"]["min_weight"] <= 1 <= 8 * cfg["values"]["weight_learning"]["max_weight"],
        "学習比重の型範囲と一致": cfg["values"]["weight_learning"]["min_weight"] >= .02 and cfg["values"]["weight_learning"]["max_weight"] <= .35,
        "長期価値更新の論理時刻gate": cfg["values"]["weight_learning"]["min_update_interval_sim_ms"] % cfg["scheduler"]["core_dt_ms"] == 0 and cfg["values"]["weight_learning"]["trigger_mode"] == "count_and_logical_time",
        "信用の単位と未観測軸": cfg["values"]["weight_learning"]["credit_policy"] == "branch_outcome_axis_once" and cfg["values"]["weight_learning"]["outcome_counter_policy"] == "branch_outcome_once" and cfg["values"]["unobserved_axes_update"] is False,
        "Workspace容量とpass上限": cfg["workspace"]["slot_capacity"] <= 16 and cfg["workspace"]["max_recurrent_passes_per_commit"] <= 2,
        "再帰推論でも時間と信用は一回": cfg["workspace"]["time_advance_per_commit"] == cfg["workspace"]["event_impulse_applications_per_commit"] == cfg["workspace"]["evidence_credit_applications_per_commit"] == 1 and cfg["workspace"]["wait_for_external_workers"] is False,
        "言語用報告の独立した容量": cfg["verbal_report_view"]["items_max"] <= 8 and cfg["verbal_report_view"]["memory_evidence_max"] <= 2 and cfg["verbal_report_view"]["limits_define_conscious_capacity"] is False,
        "主観的経験の判定は未確定": cfg["research"]["subjective_experience_verdict"] == "not_determined" and cfg["minimal_self_model"]["subjective_selfhood_verdict"] == "not_determined",
    }
    return rules


def reference_weight_update(previous, history_salience, prior, new_outcomes, elapsed_ms, rule):
    """Pure design arithmetic over synthetic data; never a production learner."""
    if new_outcomes < rule["min_new_confirmed_outcomes"] or elapsed_ms < rule["min_update_interval_sim_ms"]:
        return list(previous)
    raw = [p * math.exp(rule["history_gain"] * h) for p, h in zip(prior, history_salience)]
    normalized = [v / sum(raw) for v in raw]
    lower, upper = rule["min_weight"], rule["max_weight"]
    # Euclidean projection to sum(w)=1 and lower<=w_j<=upper.
    lo, hi = min(normalized) - upper, max(normalized) - lower
    for _ in range(80):
        shift = (lo + hi) / 2
        projected = [min(upper, max(lower, v - shift)) for v in normalized]
        if sum(projected) > 1:
            lo = shift
        else:
            hi = shift
    target = [min(upper, max(lower, v - (lo + hi) / 2)) for v in normalized]
    distance = sum(abs(a - b) for a, b in zip(previous, target))
    fraction = min(1, rule["max_l1_change"] / distance) if distance else 0
    return [a + fraction * (b - a) for a, b in zip(previous, target)]


def reference_credit_update(history, axis_ledger, outcome_ledger, outcome, alpha):
    """One branch's synthetic ledger; the real Core needs durable transactions."""
    if not outcome["new_evidence_credit"] or outcome["status"] != "confirmed" or outcome["provenance"]["kind"] != "observed" or outcome["learning_credit"]["eligibility"] != "grounded_observed":
        return 0
    credited = False
    for axis, eligible in outcome["learning_credit"]["eligible_axis_mask"].items():
        key = (outcome["outcome_id"], axis)
        if eligible and outcome["observed_axis_mask"][axis] and key not in axis_ledger:
            history[axis] = (1 - alpha) * history[axis] + alpha * abs(outcome["value_outcome"][axis]) * outcome["learning_credit"]["confidence_by_axis"][axis]
            axis_ledger.add(key)
            credited = True
    if credited and outcome["outcome_id"] not in outcome_ledger:
        outcome_ledger.add(outcome["outcome_id"])
        return 1
    return 0


def main():
    schema_names = ["05_contracts.schema.json", "06_reference_config.schema.json", "08_core_payloads.schema.json"]
    schemas = [parse_json((BASE / name).read_text(encoding="utf-8")) for name in schema_names]
    common, cfg_schema, payload = schemas
    registry = Registry().with_resources((s["$id"], Resource.from_contents(s)) for s in schemas)
    formats = FormatChecker()

    # The optional RFC3339 package is not required: use the project's UTC profile.
    @formats.checks("date-time")
    def utc_timestamp(value):
        if not isinstance(value, str):
            return True  # the schema's string type handles this case
        if not re.fullmatch(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,9})?Z", value):
            return False
        try:
            datetime.fromisoformat(value[:-1] + "+00:00")
        except ValueError:
            return False
        return True
    for name, schema in zip(schema_names, schemas):
        Draft202012Validator.check_schema(schema)
        CHECKS.append(("schema", name + " はDraft 2020-12に適合"))
    ref_count = 0
    for schema in schemas:
        resolver = registry.resolver(schema["$id"])
        for reference in refs_in(schema):
            resolver.lookup(reference)
            ref_count += 1
    CHECKS.append(("schema", f"ローカルregistry内の参照解決 {ref_count}件"))

    validators = {}
    for schema in [common, payload]:
        for choice in schema["oneOf"]:
            name = choice["$ref"].rsplit("/", 1)[-1]
            kind = schema["$defs"][name]["properties"]["kind"]["const"]
            validators[kind] = Draft202012Validator({"$ref": schema["$id"] + "#/$defs/" + name}, registry=registry, format_checker=formats)

    def valid(instance):
        finite_tree(instance)
        validators[instance["kind"]].validate(instance)
        if instance["kind"] == "core_structured_state":
            value = instance["value_formation"]
            weights = [value["prior_weights"], value["learned_weights"], instance["current_value_weights"]]
            if not all(math.isclose(sum(w.values()), 1.0, abs_tol=1e-10) for w in weights):
                raise ValueError("Value priorities must sum to one")
            if value["empirical_status"] == "uncalibrated" and (value["total_unique_credited_outcomes"] or value["weight_update_count"] or value["learned_weights"] != value["prior_weights"]):
                raise ValueError("Uncalibrated initialization cannot claim learned history")
            if value["confirmed_outcome_count_since_update"] > value["total_unique_credited_outcomes"]:
                raise ValueError("Pending outcome count exceeds lifetime unique count")
            workspace = instance["workspace"]
            slots = {s["slot_id"]: s for s in workspace["slots"]}
            if len(slots) != len(workspace["slots"]):
                raise ValueError("Duplicate Workspace slot ID")
            if workspace["source_state"] != instance["state"] or workspace["logical_sim_time_ms"] != instance["clock"]["sim_time_ms"]:
                raise ValueError("Workspace must match the committed state and logical instant")
            for use in workspace["consumer_uses"]:
                # Eligibility/content may change between passes. Compare their
                # immutable per-pass snapshots at runtime, not the final slots.
                if use["slot_id"] not in slots or use["pass_index"] > workspace["passes_completed"] or use["used_at_state"] != workspace["source_state"]:
                    raise ValueError("Workspace consumer usage has no matching slot, pass, or state")
            if workspace["passes_completed"] and workspace["numeric_pass_trace_ref"] is None:
                raise ValueError("Completed numeric passes require trace reference")
            for axis, observed in value["observed_axis_mask"].items():
                if not observed and (value["axis_evidence_counts"][axis] != 0 or value["history_salience"][axis] != 0):
                    raise ValueError("Unobserved history axis cannot carry learned evidence")

    config = parse_json((BASE / "06_reference_config.json").read_text(encoding="utf-8"))
    config_validator = Draft202012Validator(cfg_schema, registry=registry, format_checker=formats)
    config_validator.validate(config)
    CHECKS.append(("config", "初期設定の構造と値域"))
    for label, okay in config_semantics(config).items():
        record_check("config", label, okay)

    samples = [parse_json(line) for line in (BASE / "07_example_records.jsonl").read_text(encoding="utf-8").splitlines() if line.strip()]
    sample_count = len(samples)
    by_kind = {x["kind"]: x for x in samples}
    for index, sample in enumerate(samples, start=1):
        valid(sample)
        CHECKS.append(("positive", f"JSONL例{index}: {sample['kind']}"))

    frame = by_kind["perception_frame"]
    identity = deepcopy(frame["identity"])
    clock = deepcopy(frame["clock"])
    state = deepcopy(by_kind["worker_task"]["state"])
    digest = "sha256:" + "0" * 64

    def blob(name, schema_id="urn:emotion-ai:fixture-payload"):
        return {"artifact_id": name, "digest": digest, "byte_length": 123, "media_type": "application/json", "schema_id": schema_id, "schema_digest": digest}

    def base(kind):
        return {"schema_version": 2, "kind": kind, "record_id": "synthetic." + kind, "identity": deepcopy(identity), "source": {"source_id": "synthetic_validator", "source_boot_id": "synthetic_boot", "source_seq": 1}}

    extra = []
    extra.append(base("inventory_snapshot") | {"clock": clock, "inventory": deepcopy(frame["own_inventory"]), "perception_policy_digest": digest})
    axes = list(config["values"]["axes"])
    extra.append(base("outcome_record") | {
        "outcome_id": "outcome.example", "clock": clock, "action_ids": ["action.example"], "goal_ids": ["goal.example"],
        "measurement_evidence": blob("measurement.example", payload["$id"] + "#/$defs/OutcomeMeasurementEvidence"),
        "event_ids": ["event.example"], "status": "confirmed", "value_outcome": {axis: 0 for axis in axes},
        "observed_axis_mask": {axis: axis == "body_balance" for axis in axes}, "milestone_id": None,
        "learning_credit": {"eligibility": "grounded_observed", "eligible_axis_mask": {axis: axis == "body_balance" for axis in axes},
                            "confidence_by_axis": {axis: 1 if axis == "body_balance" else 0 for axis in axes},
                            "attribution_basis": "observed_body_change", "attribution_contract_ref": blob("synthetic.attribution.contract"),
                            "causal_evidence_event_ids": ["event.example"], "exclusion_reason": None,
                            "credit_unit": "branch_outcome_axis_once", "outcome_counter_unit": "branch_outcome_once"},
        "new_evidence_credit": True, "provenance": {"kind": "observed", "source_event_ids": ["event.example"], "confidence": 1, "created_sim_time_ms": clock["sim_time_ms"]}})
    extra.append(base("runtime_state") | {
        "writer_epoch": 1, "embodiment_epoch": 1, "goal_epoch": 1, "source_cursors": [],
        "input_journal_ref": blob("journal.input"), "task_ledger_ref": blob("ledger.task"), "action_ledger_ref": blob("ledger.action"),
        "result_journal_ref": blob("journal.result"), "known_map_ref": blob("map.known"), "unprocessed_ingest_sequences": [], "pending_result_ids": [], "blob_closure_refs": []})
    extra.append(base("core_snapshot") | {
        "state": state, "clock": clock, "runtime_state": blob("runtime.example"), "observed_body": deepcopy(frame["body"]),
        "artificial_body": deepcopy(config["artificial_body"]["initial"]), "latent_fast": [0] * 512, "latent_mid": [0] * 1024, "latent_slow": [0] * 512,
        "structured_state": blob("structured.example"), "memory_index": blob("memory.index"), "parameter_bundle": blob("parameters.example"), "rng_state": blob("rng.example"),
        "pending_tasks": [], "pending_actions": [], "applied_event_sequence": 1})
    extra.append(base("checkpoint_manifest") | {
        "checkpoint_id": "checkpoint.example", "state": state, "clock": clock, "capture_mode": "live_observation_boundary",
        "core_snapshot": blob("snapshot.example"), "world_snapshot": None, "action_ledger": blob("ledger.action"), "model_bundle": blob("model.example"),
        "pending_unknown_action_ids": [], "restores_world_and_core_exactly": False})
    extra.append(base("model_manifest") | {
        "model_bundle_id": "model.unbound", "qualification_status": "unbound", "encoder": None, "recurrent_model": None, "prediction_heads": None,
        "language_model": None, "qualification_report": None, "input_schema_digest": digest, "latent_dimensions": 2048, "trained_with_emotion_labels": False})
    extra[-1].update(workspace_model=None, minimal_self_model=None, value_learning_rule=None)
    for instance in extra:
        valid(instance)
        by_kind[instance["kind"]] = instance
        CHECKS.append(("positive", "追加構造例: " + instance["kind"]))
    unattributed = deepcopy(by_kind["outcome_record"])
    unattributed["new_evidence_credit"] = False
    unattributed["learning_credit"].update(eligibility="excluded", eligible_axis_mask=dict.fromkeys(axes,False), confidence_by_axis=dict.fromkeys(axes,0),
                                          attribution_basis="unresolved", attribution_contract_ref=None, causal_evidence_event_ids=[], exclusion_reason="unresolved_attribution")
    valid(unattributed)
    CHECKS.append(("positive", "観測はconfirmedだが帰属不明のため学習信用なし"))
    respawn = deepcopy(by_kind["action_intent"])
    respawn["command"] = {"type": "respawn", "death_event_id": "death.example", "dead_embodiment_epoch": 2}
    respawn["embodiment_epoch"] = 2
    valid(respawn)
    CHECKS.append(("positive", "死亡eventを指定した再出現ActionIntent"))
    record_check("coverage", "23のトップ型を正例で確認", set(by_kind) == set(validators) and len(validators) == 23)

    # One deliberately synthetic non-empty state exercises the new nested shapes.
    enriched = deepcopy(by_kind["core_structured_state"])
    enriched["value_formation"].update(empirical_status="grounded_history", total_unique_credited_outcomes=1, confirmed_outcome_count_since_update=1)
    enriched["value_formation"]["observed_axis_mask"]["body_balance"] = True
    enriched["value_formation"]["axis_evidence_counts"]["body_balance"] = 1
    enriched["value_formation"]["history_salience"]["body_balance"] = .02
    enriched["significance_records"] = [{
        "significance_id": "synthetic.shared_recovery", "target_ref": "synthetic.shelter", "context_ref": "synthetic.shared_repair",
        "predicted_outcome": {a: .02 if a == "body_balance" else 0 for a in axes},
        "observed_axis_mask": {a: a == "body_balance" for a in axes},
        "confidence_by_axis": {a: .8 if a == "body_balance" else 0 for a in axes},
        "evidence_count_by_axis": {a: 1 if a == "body_balance" else 0 for a in axes},
        "grounded_outcome_ids": ["outcome.example"], "grounded_episode_refs": [blob("synthetic.shared_repair.episode")],
        "shared_activity_history_ref": blob("synthetic.shared_repair.history"),
        "future_affordance_predictions": [{"affordance_id": "synthetic.rest", "context_ref": "synthetic.shelter", "predicted_availability_delta": .2, "confidence": .5,
                                          "grounded_outcome_ids": ["outcome.example"], "evidence_refs": [blob("synthetic.shelter.evidence")],
                                          "epistemic_status": "predicted_not_observed", "extra_reward_credit": False}],
        "last_update_sim_time_ms": 0, "credit_ledger_ref": blob("synthetic.significance.credit"),
        "interpretation": "contextual_grounded_outcome_prediction", "subjective_feeling_verdict": "not_determined"}]
    workspace = enriched["workspace"]
    workspace["slots"] = [{"slot_id": "synthetic.slot", "content_id": "synthetic.body.content", "content_ref": blob("synthetic.body.content"),
                            "content_kind": "body", "source_state": deepcopy(enriched["state"]), "confidence": 1, "salience": .5,
                            "provenance": {"kind": "observed", "source_event_ids": ["synthetic.event"], "confidence": 1, "created_sim_time_ms": 0},
                            "eligible_consumers": ["action", "self_model"], "created_sim_time_ms": 0, "expires_sim_time_ms": 1000}]
    workspace["passes_completed"] = 2
    workspace["numeric_pass_trace_ref"] = blob("synthetic.numeric.pass.trace")
    workspace["consumer_uses"] = [{"slot_id": "synthetic.slot", "consumer": "self_model", "pass_index": 2, "consumer_model_id": "synthetic.numeric.model",
                                   "input_digest": digest, "output_ref": blob("synthetic.self_model.output"), "used_at_state": deepcopy(enriched["state"])}]
    enriched["minimal_self_model"]["action_observation_predictions"] = [{
        "prediction_id": "synthetic.self.prediction", "candidate_id": "synthetic.candidate", "action_id": "synthetic.action", "embodiment_epoch": 0,
        "predicted_observation_ref": blob("synthetic.prediction"), "observed_feedback_ref": blob("synthetic.feedback"), "prediction_error_ref": blob("synthetic.error"),
        "observation_status": "confirmed", "evidence_event_ids": ["synthetic.event"], "confidence": .5,
        "provenance": {"kind": "inferred", "source_event_ids": ["synthetic.event"], "confidence": .5, "created_sim_time_ms": 0},
        "direct_external_evidence_credit": False}]
    valid(enriched)
    CHECKS.append(("positive", "非空のWorkspace使用trace・Significance・自己予測を持つ合成状態"))
    by_kind["core_structured_state"] = enriched

    rule = config["values"]["weight_learning"]
    prior = list(config["values"]["prior_weights"])
    salience = [1] + [0] * 7
    record_check("reference_math", "件数が足りないと時間だけでは重みを更新しない", reference_weight_update(prior, salience, prior, 19, 600000, rule) == prior)
    record_check("reference_math", "時間が足りないと件数だけでは重みを更新しない", reference_weight_update(prior, salience, prior, 20, 599900, rule) == prior)
    updated = reference_weight_update(prior, salience, prior, 20, 600000, rule)
    record_check("reference_math", "重み更新の総和・境界・L1上限と履歴の方向", math.isclose(sum(updated), 1, abs_tol=1e-12) and all(.02 <= w <= .35 for w in updated) and sum(abs(a-b) for a,b in zip(prior,updated)) <= .020000000001 and updated[0] > prior[0])
    projected = reference_weight_update(prior, salience, prior, 20, 600000, dict(rule, max_l1_change=2))
    record_check("reference_math", "有界simplex射影の上限と総和", math.isclose(projected[0], .35, abs_tol=1e-12) and math.isclose(sum(projected), 1, abs_tol=1e-12))
    record_check("reference_math", "対称履歴で恣意的な軸優先を生まない", all(math.isclose(a,b,abs_tol=1e-12) for a,b in zip(prior,reference_weight_update(prior,[.3]*8,prior,20,600000,rule))))
    evidence = deepcopy(by_kind["outcome_record"])
    evidence["value_outcome"]["body_balance"] = .8
    history, axis_ledger, outcome_ledger = dict.fromkeys(axes,0.0), set(), set()
    first_count = reference_credit_update(history,axis_ledger,outcome_ledger,evidence,.05)
    after_first = dict(history)
    repeated_count = reference_credit_update(history,axis_ledger,outcome_ledger,evidence,.05)
    record_check("reference_math", "同一outcome軸の再受信はEMAも件数も増やさない", first_count == 1 and repeated_count == 0 and history == after_first and math.isclose(history["body_balance"],.04))
    evidence["observed_axis_mask"]["project"] = True
    evidence["learning_credit"]["eligible_axis_mask"]["project"] = True
    evidence["learning_credit"]["confidence_by_axis"]["project"] = .5
    evidence["value_outcome"]["project"] = .6
    extra_count = reference_credit_update(history,axis_ledger,outcome_ledger,evidence,.05)
    record_check("reference_math", "部分結果の追補は新規軸だけ更新しoutcome件数を再加算しない", extra_count == 0 and math.isclose(history["project"],.015) and math.isclose(history["body_balance"],.04) and history["relationship"] == 0)
    simulated = deepcopy(evidence)
    simulated["outcome_id"] = "synthetic.unobserved"
    simulated["provenance"]["kind"] = "simulated"
    before_simulated = dict(history)
    record_check("reference_math", "想像は経験由来の重み信用にならない", reference_credit_update(history,axis_ledger,outcome_ledger,simulated,.05) == 0 and history == before_simulated)

    def reject(label, kind, mutation):
        instance = deepcopy(by_kind[kind])
        mutation(instance)
        try:
            valid(instance)
        except (ValueError, jsonschema_error):
            CHECKS.append(("negative", label))
            return
        raise AssertionError("Expected structural rejection: " + label)

    from jsonschema.exceptions import ValidationError as jsonschema_error

    reject("疲労が1を超える状態", "core_snapshot", lambda x: x["artificial_body"].update(fatigue=1.1))
    reject("潜在次元の不足", "core_snapshot", lambda x: x.update(latent_fast=[0] * 511))
    reject("言語器官への全数値scope", "worker_task", lambda x: x.update(task_type="verbalize", input_scope="numerical_core_slice"))
    reject("提案結果に出力なし", "worker_result", lambda x: x.update(outputs=[]))
    reject("成功receiptに根拠なし", "action_receipt", lambda x: x.update(status="succeeded", resources_reconciled=True, evidence_event_ids=[]))
    reject("UNKNOWNを照合済みとするreceipt", "action_receipt", lambda x: x.update(resources_reconciled=True))
    reject("負の消費数量", "action_intent", lambda x: x.update(command={"type": "consume", "item_ref": "minecraft:bread", "quantity": -1}))
    reject("死亡eventがない再出現要求", "action_intent", lambda x: x.update(command={"type": "respawn", "dead_embodiment_epoch": 2}))
    reject("存在しないitemの正の個数", "inventory_snapshot", lambda x: x["inventory"]["slots"][0].update(item_ref=None, quantity=2))
    reject("推定聴覚位置に位置情報なし", "discrete_observation", lambda x: x.update(payload={"type": "sound", "sound_kind": "footstep", "perceived_location": {"position": None, "location_quality": "estimated", "position_error_radius_blocks": 2}, "confidence": .5}))
    reject("不明位置に精密座標", "perception_frame", lambda x: x["entities"][0].update(location_quality="unknown"))
    reject("想像をconfirmed outcomeへ昇格", "outcome_record", lambda x: x["provenance"].update(kind="simulated"))
    reject("replayでも想像をconfirmedにしない", "outcome_record", lambda x: (x.update(new_evidence_credit=False), x["provenance"].update(kind="simulated")))
    reject("confirmedに観測済み軸なし", "outcome_record", lambda x: x.update(observed_axis_mask={axis: False for axis in axes}))
    reject("UNKNOWN結果の学習mask", "outcome_record", lambda x: x.update(status="unknown", new_evidence_credit=False))
    reject("LIVE保存点の完全巻戻し宣言", "checkpoint_manifest", lambda x: x.update(restores_world_and_core_exactly=True))
    reject("実重みなしでqualifiedとするmanifest", "model_manifest", lambda x: x.update(qualification_status="qualified"))
    reject("注釈の自動教師化", "observer_annotation", lambda x: x.update(used_as_training_target_by_default=True))
    reject("不正な監査日時", "perception_frame", lambda x: x["clock"].update(received_at="not-a-date"))
    reject("LLMが最終Qを直接採点", "forecast_output", lambda x: x["axes"]["body_balance"].update(source="LLM_SCORE"))
    reject("未来予測を実観測にする", "forecast_output", lambda x: x["provenance"].update(kind="observed"))
    reject("欠測予測へ数値を捏造", "forecast_output", lambda x: x["axes"]["body_balance"].update(available=False))
    reject("内省を実観測にする", "reflection_output", lambda x: x["provenance"].update(kind="observed"))
    reject("記憶検索から新エピソード追加", "memory_search_output", lambda x: x.update(new_episode={"text": "invented"}))
    reject("計画案が最終utilityを指定", "plan_output", lambda x: x.update(final_score=1.0))
    reject("凍結encoderのオンライン更新", "head_update_proposal", lambda x: x.update(updated_components=["encoder"]))
    reject("観測された測定軸がない証拠", "outcome_measurement_evidence", lambda x: x["measurements"].update(body_balance=deepcopy(x["measurements"]["safety"])))
    reject("slowの次元が契約と異なる", "core_structured_state", lambda x: x["latent_runtime"]["slow"].update(dimensions=1024))
    reject("v1の固定比重フィールドをv2へ混入", "core_structured_state", lambda x: x.update(base_value_weights={a: .125 for a in axes}))
    reject("v1 schema_versionをv2へ混入", "core_structured_state", lambda x: x.update(schema_version=1))
    reject("言語器官へ旧scopeを指定", "worker_task", lambda x: x.update(task_type="verbalize", input_scope="partial_self_view"))
    reject("比重の総和が1でない", "core_structured_state", lambda x: x["value_formation"]["learned_weights"].update(body_balance=.2))
    reject("経験なしの初期状態が学習済みを装う", "core_structured_state", lambda x: x["value_formation"].update(empirical_status="uncalibrated"))
    reject("Workspaceの3pass目", "core_structured_state", lambda x: x["workspace"].update(passes_completed=3))
    reject("Workspace内の重複slot ID", "core_structured_state", lambda x: x["workspace"]["slots"].append(deepcopy(x["workspace"]["slots"][0])))
    reject("未共有slotを利用したというtrace", "core_structured_state", lambda x: x["workspace"]["consumer_uses"][0].update(slot_id="not_present"))
    reject("Workspace内で外部workerを待つ", "core_structured_state", lambda x: x["workspace"].update(waited_for_external_worker=True))
    reject("言語報告を主観の真値にする", "core_structured_state", lambda x: x["verbal_report_view"].update(subjective_truth_access=True))
    reject("未観測の意味づけ軸に値を捏造", "core_structured_state", lambda x: x["significance_records"][0]["predicted_outcome"].update(relationship=.5))
    reject("将来の選択可能性を報酬へ二重加算", "core_structured_state", lambda x: x["significance_records"][0]["future_affordance_predictions"][0].update(extra_reward_credit=True))
    reject("自己モデルの不明feedbackを実観測とする", "core_structured_state", lambda x: x["minimal_self_model"]["action_observation_predictions"][0].update(observation_status="unknown"))
    reject("帰属が不明な結果に新規信用", "outcome_record", lambda x: x["learning_credit"].update(attribution_basis="unresolved"))
    reject("未観測軸に学習信用", "outcome_record", lambda x: (x["learning_credit"]["eligible_axis_mask"].update(relationship=True), x["learning_credit"]["confidence_by_axis"].update(relationship=1)))
    reject("主観的経験ありを機構評価から断定", "hypothesis_assessment", lambda x: x.update(subjective_experience_verdict="present"))
    reject("主観的経験なしを機構評価から断定", "hypothesis_assessment", lambda x: x.update(subjective_experience_verdict="absent"))
    reject("主観性の確率を捏造", "hypothesis_assessment", lambda x: x.update(consciousness_probability=.9))
    reject("実験根拠なしで仮説supported", "hypothesis_assessment", lambda x: x.update(status="supported"))

    for label, raw in [("NaNを含むJSON", '{"x":NaN}'), ("重複keyを含むJSON", '{"x":1,"x":2}')]:
        try:
            parse_json(raw)
        except ValueError:
            CHECKS.append(("negative", label))
        else:
            raise AssertionError("Expected JSON parser rejection: " + label)

    for label, mutate in [
        ("一様priorのずれ", lambda x: x["values"]["prior_weights"].__setitem__(0, .3)),
        ("Beta capの不一致", lambda x: x["relationship"].update(evidence_cap=100)),
        ("latent更新周期の非整数倍", lambda x: x["latent"]["update_interval_ms"].__setitem__(1, 1050)),
    ]:
        changed = deepcopy(config)
        mutate(changed)
        record_check("negative", label + "を設定整合で拒否", not all(config_semantics(changed).values()))

    task, result = by_kind["worker_task"], by_kind["worker_result"]
    record_check("fixture", "例示task/resultの識別子と取消し世代", all(task[k] == result[k] for k in ["task_id", "attempt_id", "embodiment_epoch", "goal_epoch", "cancellation_generation", "read_set", "model_artifact_id"]))
    record_check("fixture", "例示task/resultの元状態と出力schema", task["state"] == result["based_on"] and task["expected_output_schema_id"] == result["outputs"][0]["schema_id"])
    record_check("fixture", "例示frameの連番と論理時刻", frame["sensor_sequence"] == frame["source"]["source_seq"] and frame["clock"]["sim_time_ms"] == frame["clock"]["core_step"] * config["scheduler"]["core_dt_ms"])

    categories = {"C": "契約適合", "G": "生活機能", "R": "研究仮説", "P": "性能"}
    rows = []
    for line in (BASE / "04_observability_and_validation.md").read_text(encoding="utf-8").splitlines():
        if not re.match(r"^\|\s*[CGRP]\d{2}(?:\s|\|)", line):
            continue
        cells = [x.strip() for x in line.strip().strip("|").split("|")]
        match = re.match(r"^([CGRP]\d{2})(?:\s+(.*))?$", cells[0])
        if not match:
            raise AssertionError("Unexpected acceptance row")
        test_id, title = match.groups()
        scenario = cells[1]
        metrics = cells[2] if len(cells) == 4 else ""
        criterion = cells[-1]
        rows.append([test_id, categories[test_id[0]], title or test_id, scenario, metrics, criterion, "NOT_RUN"])
    counts = {prefix: sum(row[0].startswith(prefix) for row in rows) for prefix in categories}
    record_check("acceptance", "42受け入れ項目と全NOT_RUN", counts == {"C": 18, "G": 6, "R": 12, "P": 6} and len({r[0] for r in rows}) == 42)
    with (BASE / "11_acceptance_matrix.csv").open("w", encoding="utf-8-sig", newline="") as file:
        writer = csv.writer(file)
        writer.writerow(["id", "category", "title", "scenario", "metrics", "acceptance_criterion", "status"])
        writer.writerows(rows)

    group_counts = {group: sum(g == group for g, _ in CHECKS) for group, _ in CHECKS}
    report = [
        "# 設計成果物の検査結果", "", "設計版：2026年12月8日、emotion-ai-2026-12-08-v2、schema_version=2。対象は仕様ファイル・合成fixture・学習規則の小さな参照計算のみ。", "",
        "## 結果", "", "以下の静的・構造検査を実行し、すべて通過しました。実AIやMinecraftを動かした結果ではありません。", "",
        "| 区分 | 件数 | 結果 |", "|---|---:|---|",
    ]
    report.extend(f"| {group} | {count} | PASS |" for group, count in group_counts.items())
    report.extend([
        "", f"JSONL例は{sample_count}件。追加の合成正例と合わせ、境界14型＋内部payload9型の計23型を構造検査しました。参照blobの実在やモデル資格は検査していません。", "",
        "Workspaceの参照整合、言語用報告viewの境界、経験由来の比重、SignificanceRecord、HypothesisAssessmentを含みます。reference_mathのPASSは、合成入力上で有界simplex・更新gate・一度だけの信用計上という参照式が整合した意味です。Coreの永続化・並行実行・身体への因果結合が機能した証拠ではありません。", "",
        "主観的経験の有無は **not_determined**。この検査から「感じている」「感じていない」という判定や確率は出していません。", "",
        "## 実行していない検証", "", "- 契約適合18件、生活機能6件、研究仮説12件、性能6件の計42受け入れ試験：すべてNOT_RUN。",
        "- Protobuf IDLのコード生成・コンパイル、Rust/Pythonサービス実装、Minecraftとの接続、DBの障害復旧試験：未実施。",
        "- モデル学習、F-HOME-02、再帰共有・自己モデル・生活史の介入比較、100ms周期の性能、24時間運用、保存圧縮率の測定：未実施。", "",
        "## 検査の詳細", "", "| 区分 | 確認項目 | 結果 |", "|---|---|---|",
    ])
    report.extend(f"| {group} | {label} | PASS |" for group, label in CHECKS)
    report.extend(["", "## 再実行", "", "`python validate_design_package.py` をこのパッケージで実行します。Pythonのjsonschema/referencingが必要です。ネットワーク照会や実サービスへの操作は行いません。", "",
                   "チェックを増やしても、それだけで実行時の認証・可視性・因果・成果物の実在を保証できません。09に記載した実行時の検証を実装する必要があります。", ""])
    (BASE / "12_design_validation.md").write_text("\n".join(report), encoding="utf-8")
    print(json.dumps({"status": "PASS", "scope": "design_artifacts_and_synthetic_reference_arithmetic_only", "schema_version": 2, "checks": group_counts, "top_level_types": len(validators), "acceptance_tests": {"total": len(rows), "status": "NOT_RUN"}, "subjective_experience_verdict": "not_determined"}, ensure_ascii=False))


if __name__ == "__main__":
    main()
