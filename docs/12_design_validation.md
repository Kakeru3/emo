# 設計成果物の検査結果

設計版：2026年12月8日、emotion-ai-2026-12-08-v2、schema_version=2。対象は仕様ファイル・合成fixture・学習規則の小さな参照計算のみ。

## 結果

以下の静的・構造検査を実行し、すべて通過しました。実AIやMinecraftを動かした結果ではありません。

| 区分 | 件数 | 結果 |
|---|---:|---|
| schema | 4 | PASS |
| config | 25 | PASS |
| positive | 26 | PASS |
| coverage | 1 | PASS |
| reference_math | 8 | PASS |
| negative | 52 | PASS |
| fixture | 3 | PASS |
| acceptance | 1 | PASS |

JSONL例は17件。追加の合成正例と合わせ、境界14型＋内部payload9型の計23型を構造検査しました。参照blobの実在やモデル資格は検査していません。

Workspaceの参照整合、言語用報告viewの境界、経験由来の比重、SignificanceRecord、HypothesisAssessmentを含みます。reference_mathのPASSは、合成入力上で有界simplex・更新gate・一度だけの信用計上という参照式が整合した意味です。Coreの永続化・並行実行・身体への因果結合が機能した証拠ではありません。

主観的経験の有無は **not_determined**。この検査から「感じている」「感じていない」という判定や確率は出していません。

## 実行していない検証

- 契約適合18件、生活機能6件、研究仮説12件、性能6件の計42受け入れ試験：すべてNOT_RUN。
- Protobuf IDLのコード生成・コンパイル、Rust/Pythonサービス実装、Minecraftとの接続、DBの障害復旧試験：未実施。
- モデル学習、F-HOME-02、再帰共有・自己モデル・生活史の介入比較、100ms周期の性能、24時間運用、保存圧縮率の測定：未実施。

## 検査の詳細

| 区分 | 確認項目 | 結果 |
|---|---|---|
| schema | 05_contracts.schema.json はDraft 2020-12に適合 | PASS |
| schema | 06_reference_config.schema.json はDraft 2020-12に適合 | PASS |
| schema | 08_core_payloads.schema.json はDraft 2020-12に適合 | PASS |
| schema | ローカルregistry内の参照解決 510件 | PASS |
| config | 初期設定の構造と値域 | PASS |
| config | 潜在次元と入力幅 | PASS |
| config | 初期priorは一様で総和1 | PASS |
| config | 身体不足の重み総和 | PASS |
| config | 学習splitの総和 | PASS |
| config | 候補数の順序 | PASS |
| config | 記憶件数の順序 | PASS |
| config | 記憶枠の合計 | PASS |
| config | Betaのpriorと証拠上限 | PASS |
| config | 周期の整数倍 | PASS |
| config | 潜在群の更新順序 | PASS |
| config | 潜在群の時定数順序 | PASS |
| config | p99とdeadline | PASS |
| config | leaseと更新周期 | PASS |
| config | 長期streamと勾配窓 | PASS |
| config | 長期stream splitの整数性 | PASS |
| config | 未資格の実行物を明示 | PASS |
| config | 学習比重の有界simplexが実現可能 | PASS |
| config | 学習比重の型範囲と一致 | PASS |
| config | 長期価値更新の論理時刻gate | PASS |
| config | 信用の単位と未観測軸 | PASS |
| config | Workspace容量とpass上限 | PASS |
| config | 再帰推論でも時間と信用は一回 | PASS |
| config | 言語用報告の独立した容量 | PASS |
| config | 主観的経験の判定は未確定 | PASS |
| positive | JSONL例1: perception_frame | PASS |
| positive | JSONL例2: discrete_observation | PASS |
| positive | JSONL例3: worker_task | PASS |
| positive | JSONL例4: worker_result | PASS |
| positive | JSONL例5: action_intent | PASS |
| positive | JSONL例6: action_receipt | PASS |
| positive | JSONL例7: observation_gap | PASS |
| positive | JSONL例8: observer_annotation | PASS |
| positive | JSONL例9: core_structured_state | PASS |
| positive | JSONL例10: forecast_output | PASS |
| positive | JSONL例11: memory_search_output | PASS |
| positive | JSONL例12: plan_output | PASS |
| positive | JSONL例13: utterance_output | PASS |
| positive | JSONL例14: reflection_output | PASS |
| positive | JSONL例15: head_update_proposal | PASS |
| positive | JSONL例16: outcome_measurement_evidence | PASS |
| positive | JSONL例17: hypothesis_assessment | PASS |
| positive | 追加構造例: inventory_snapshot | PASS |
| positive | 追加構造例: outcome_record | PASS |
| positive | 追加構造例: runtime_state | PASS |
| positive | 追加構造例: core_snapshot | PASS |
| positive | 追加構造例: checkpoint_manifest | PASS |
| positive | 追加構造例: model_manifest | PASS |
| positive | 観測はconfirmedだが帰属不明のため学習信用なし | PASS |
| positive | 死亡eventを指定した再出現ActionIntent | PASS |
| coverage | 23のトップ型を正例で確認 | PASS |
| positive | 非空のWorkspace使用trace・Significance・自己予測を持つ合成状態 | PASS |
| reference_math | 件数が足りないと時間だけでは重みを更新しない | PASS |
| reference_math | 時間が足りないと件数だけでは重みを更新しない | PASS |
| reference_math | 重み更新の総和・境界・L1上限と履歴の方向 | PASS |
| reference_math | 有界simplex射影の上限と総和 | PASS |
| reference_math | 対称履歴で恣意的な軸優先を生まない | PASS |
| reference_math | 同一outcome軸の再受信はEMAも件数も増やさない | PASS |
| reference_math | 部分結果の追補は新規軸だけ更新しoutcome件数を再加算しない | PASS |
| reference_math | 想像は経験由来の重み信用にならない | PASS |
| negative | 疲労が1を超える状態 | PASS |
| negative | 潜在次元の不足 | PASS |
| negative | 言語器官への全数値scope | PASS |
| negative | 提案結果に出力なし | PASS |
| negative | 成功receiptに根拠なし | PASS |
| negative | UNKNOWNを照合済みとするreceipt | PASS |
| negative | 負の消費数量 | PASS |
| negative | 死亡eventがない再出現要求 | PASS |
| negative | 存在しないitemの正の個数 | PASS |
| negative | 推定聴覚位置に位置情報なし | PASS |
| negative | 不明位置に精密座標 | PASS |
| negative | 想像をconfirmed outcomeへ昇格 | PASS |
| negative | replayでも想像をconfirmedにしない | PASS |
| negative | confirmedに観測済み軸なし | PASS |
| negative | UNKNOWN結果の学習mask | PASS |
| negative | LIVE保存点の完全巻戻し宣言 | PASS |
| negative | 実重みなしでqualifiedとするmanifest | PASS |
| negative | 注釈の自動教師化 | PASS |
| negative | 不正な監査日時 | PASS |
| negative | LLMが最終Qを直接採点 | PASS |
| negative | 未来予測を実観測にする | PASS |
| negative | 欠測予測へ数値を捏造 | PASS |
| negative | 内省を実観測にする | PASS |
| negative | 記憶検索から新エピソード追加 | PASS |
| negative | 計画案が最終utilityを指定 | PASS |
| negative | 凍結encoderのオンライン更新 | PASS |
| negative | 観測された測定軸がない証拠 | PASS |
| negative | slowの次元が契約と異なる | PASS |
| negative | v1の固定比重フィールドをv2へ混入 | PASS |
| negative | v1 schema_versionをv2へ混入 | PASS |
| negative | 言語器官へ旧scopeを指定 | PASS |
| negative | 比重の総和が1でない | PASS |
| negative | 経験なしの初期状態が学習済みを装う | PASS |
| negative | Workspaceの3pass目 | PASS |
| negative | Workspace内の重複slot ID | PASS |
| negative | 未共有slotを利用したというtrace | PASS |
| negative | Workspace内で外部workerを待つ | PASS |
| negative | 言語報告を主観の真値にする | PASS |
| negative | 未観測の意味づけ軸に値を捏造 | PASS |
| negative | 将来の選択可能性を報酬へ二重加算 | PASS |
| negative | 自己モデルの不明feedbackを実観測とする | PASS |
| negative | 帰属が不明な結果に新規信用 | PASS |
| negative | 未観測軸に学習信用 | PASS |
| negative | 主観的経験ありを機構評価から断定 | PASS |
| negative | 主観的経験なしを機構評価から断定 | PASS |
| negative | 主観性の確率を捏造 | PASS |
| negative | 実験根拠なしで仮説supported | PASS |
| negative | NaNを含むJSON | PASS |
| negative | 重複keyを含むJSON | PASS |
| negative | 一様priorのずれを設定整合で拒否 | PASS |
| negative | Beta capの不一致を設定整合で拒否 | PASS |
| negative | latent更新周期の非整数倍を設定整合で拒否 | PASS |
| fixture | 例示task/resultの識別子と取消し世代 | PASS |
| fixture | 例示task/resultの元状態と出力schema | PASS |
| fixture | 例示frameの連番と論理時刻 | PASS |
| acceptance | 42受け入れ項目と全NOT_RUN | PASS |

## 再実行

`python validate_design_package.py` をこのパッケージで実行します。Pythonのjsonschema/referencingが必要です。ネットワーク照会や実サービスへの操作は行いません。

チェックを増やしても、それだけで実行時の認証・可視性・因果・成果物の実在を保証できません。09に記載した実行時の検証を実装する必要があります。
