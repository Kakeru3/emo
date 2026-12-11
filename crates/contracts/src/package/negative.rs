use super::{Report, Result, Samples, axis_values};
use crate::Contracts;
use serde_json::{Value, json};

pub(super) fn check(report: &mut Report, contracts: &Contracts, samples: &Samples) -> Result<()> {
    let mut reject = |name: &str, kind: &str, mutate: fn(&mut Value)| -> Result<()> {
        let (id, valid) = samples
            .get(kind)
            .ok_or_else(|| format!("missing validated fixture {kind}"))?;
        let mut bad = valid.clone();
        mutate(&mut bad);
        report.check(
            "negative",
            name,
            contracts
                .validate_record(id, &serde_json::to_vec(&bad)?)
                .is_err(),
        )
    };
    reject("疲労が1を超える状態", "core_snapshot", |bad| {
        bad["artificial_body"]["fatigue"] = json!(1.1);
    })?;
    reject("潜在次元の不足", "core_snapshot", |bad| {
        bad["latent_fast"] = json!(vec![0; 511]);
    })?;
    reject("言語器官への全数値scope", "worker_task", |bad| {
        bad["task_type"] = json!("verbalize");
        bad["input_scope"] = json!("numerical_core_slice");
    })?;
    reject("提案結果に出力なし", "worker_result", |bad| {
        bad["outputs"] = json!([]);
    })?;
    reject("成功receiptに根拠なし", "action_receipt", |bad| {
        bad["status"] = json!("succeeded");
        bad["resources_reconciled"] = json!(true);
        bad["evidence_event_ids"] = json!([]);
    })?;
    reject(
        "UNKNOWNを照合済みとするreceipt",
        "action_receipt",
        |bad| {
            bad["resources_reconciled"] = json!(true);
        },
    )?;
    reject("負の消費数量", "action_intent", |bad| {
        bad["command"] = json!({"type": "consume", "item_ref": "minecraft:bread", "quantity": -1});
    })?;
    reject(
        "死亡eventがない再出現要求",
        "action_intent",
        |bad| {
            bad["command"] = json!({"type": "respawn", "dead_embodiment_epoch": 2});
        },
    )?;
    reject(
        "存在しないitemの正の個数",
        "inventory_snapshot",
        |bad| {
            bad["inventory"]["slots"][0]["item_ref"] = json!(null);
            bad["inventory"]["slots"][0]["quantity"] = json!(2);
        },
    )?;
    reject(
        "推定聴覚位置に位置情報なし",
        "discrete_observation",
        |bad| {
            bad["payload"] = json!({"type": "sound", "sound_kind": "footstep", "perceived_location": {"position": null, "location_quality": "estimated", "position_error_radius_blocks": 2}, "confidence": 0.5});
        },
    )?;
    reject("不明位置に精密座標", "perception_frame", |bad| {
        bad["entities"][0]["location_quality"] = json!("unknown");
    })?;
    reject(
        "想像をconfirmed outcomeへ昇格",
        "outcome_record",
        |bad| {
            bad["provenance"]["kind"] = json!("simulated");
        },
    )?;
    reject(
        "replayでも想像をconfirmedにしない",
        "outcome_record",
        |bad| {
            bad["new_evidence_credit"] = json!(false);
            bad["provenance"]["kind"] = json!("simulated");
        },
    )?;
    reject(
        "confirmedに観測済み軸なし",
        "outcome_record",
        |bad| {
            bad["observed_axis_mask"] = axis_values(json!(false));
        },
    )?;
    reject("UNKNOWN結果の学習mask", "outcome_record", |bad| {
        bad["status"] = json!("unknown");
        bad["new_evidence_credit"] = json!(false);
    })?;
    reject(
        "LIVE保存点の完全巻戻し宣言",
        "checkpoint_manifest",
        |bad| {
            bad["restores_world_and_core_exactly"] = json!(true);
        },
    )?;
    reject(
        "実重みなしでqualifiedとするmanifest",
        "model_manifest",
        |bad| {
            bad["qualification_status"] = json!("qualified");
        },
    )?;
    reject("注釈の自動教師化", "observer_annotation", |bad| {
        bad["used_as_training_target_by_default"] = json!(true);
    })?;
    reject("不正な監査日時", "perception_frame", |bad| {
        bad["clock"]["received_at"] = json!("not-a-date");
    })?;
    reject("LLMが最終Qを直接採点", "forecast_output", |bad| {
        bad["axes"]["body_balance"]["source"] = json!("LLM_SCORE");
    })?;
    reject(
        "未来予測を実観測にする",
        "forecast_output",
        |bad| {
            bad["provenance"]["kind"] = json!("observed");
        },
    )?;
    reject("欠測予測へ数値を捏造", "forecast_output", |bad| {
        bad["axes"]["body_balance"]["available"] = json!(false);
    })?;
    reject("内省を実観測にする", "reflection_output", |bad| {
        bad["provenance"]["kind"] = json!("observed");
    })?;
    reject(
        "記憶検索から新エピソード追加",
        "memory_search_output",
        |bad| {
            bad["new_episode"] = json!({"text": "invented"});
        },
    )?;
    reject("計画案が最終utilityを指定", "plan_output", |bad| {
        bad["final_score"] = json!(1.0);
    })?;
    reject(
        "凍結encoderのオンライン更新",
        "head_update_proposal",
        |bad| {
            bad["updated_components"] = json!(["encoder"]);
        },
    )?;
    reject(
        "観測された測定軸がない証拠",
        "outcome_measurement_evidence",
        |bad| {
            bad["measurements"]["body_balance"] = bad["measurements"]["safety"].clone();
        },
    )?;
    reject(
        "slowの次元が契約と異なる",
        "core_structured_state",
        |bad| {
            bad["latent_runtime"]["slow"]["dimensions"] = json!(1024);
        },
    )?;
    reject(
        "v1の固定比重フィールドをv2へ混入",
        "core_structured_state",
        |bad| {
            bad["base_value_weights"] = axis_values(json!(0.125));
        },
    )?;
    reject(
        "v1 schema_versionをv2へ混入",
        "core_structured_state",
        |bad| {
            bad["schema_version"] = json!(1);
        },
    )?;
    reject("言語器官へ旧scopeを指定", "worker_task", |bad| {
        bad["task_type"] = json!("verbalize");
        bad["input_scope"] = json!("partial_self_view");
    })?;
    reject(
        "比重の総和が1でない",
        "core_structured_state",
        |bad| {
            bad["value_formation"]["learned_weights"]["body_balance"] = json!(0.2);
        },
    )?;
    reject(
        "経験なしの初期状態が学習済みを装う",
        "core_structured_state",
        |bad| {
            bad["value_formation"]["empirical_status"] = json!("uncalibrated");
        },
    )?;
    reject("Workspaceの3pass目", "core_structured_state", |bad| {
        bad["workspace"]["passes_completed"] = json!(3);
    })?;
    reject(
        "Workspace内の重複slot ID",
        "core_structured_state",
        |bad| {
            let slot = bad["workspace"]["slots"][0].clone();
            bad["workspace"]["slots"]
                .as_array_mut()
                .expect("validated slots")
                .push(slot);
        },
    )?;
    reject(
        "未共有slotを利用したというtrace",
        "core_structured_state",
        |bad| {
            bad["workspace"]["consumer_uses"][0]["slot_id"] = json!("not_present");
        },
    )?;
    reject(
        "Workspace内で外部workerを待つ",
        "core_structured_state",
        |bad| {
            bad["workspace"]["waited_for_external_worker"] = json!(true);
        },
    )?;
    reject(
        "言語報告を主観の真値にする",
        "core_structured_state",
        |bad| {
            bad["verbal_report_view"]["subjective_truth_access"] = json!(true);
        },
    )?;
    reject(
        "未観測の意味づけ軸に値を捏造",
        "core_structured_state",
        |bad| {
            bad["significance_records"][0]["predicted_outcome"]["relationship"] = json!(0.5);
        },
    )?;
    reject(
        "将来の選択可能性を報酬へ二重加算",
        "core_structured_state",
        |bad| {
            bad["significance_records"][0]["future_affordance_predictions"][0]["extra_reward_credit"] =
                json!(true);
        },
    )?;
    reject(
        "自己モデルの不明feedbackを実観測とする",
        "core_structured_state",
        |bad| {
            bad["minimal_self_model"]["action_observation_predictions"][0]["observation_status"] =
                json!("unknown");
        },
    )?;
    reject(
        "帰属が不明な結果に新規信用",
        "outcome_record",
        |bad| {
            bad["learning_credit"]["attribution_basis"] = json!("unresolved");
        },
    )?;
    reject("未観測軸に学習信用", "outcome_record", |bad| {
        bad["learning_credit"]["eligible_axis_mask"]["relationship"] = json!(true);
        bad["learning_credit"]["confidence_by_axis"]["relationship"] = json!(1);
    })?;
    reject(
        "主観的経験ありを機構評価から断定",
        "hypothesis_assessment",
        |bad| {
            bad["subjective_experience_verdict"] = json!("present");
        },
    )?;
    reject(
        "主観的経験なしを機構評価から断定",
        "hypothesis_assessment",
        |bad| {
            bad["subjective_experience_verdict"] = json!("absent");
        },
    )?;
    reject(
        "主観性の確率を捏造",
        "hypothesis_assessment",
        |bad| {
            bad["consciousness_probability"] = json!(0.9);
        },
    )?;
    reject(
        "実験根拠なしで仮説supported",
        "hypothesis_assessment",
        |bad| {
            bad["status"] = json!("supported");
        },
    )?;
    Ok(())
}
