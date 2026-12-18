# 1秒ごとの目的再評価と実行の照合

`emo_interests::goal_clock`（goal-review-reference 1）は、一個体・一系列・一目的について、目的を選んだ時点と、実行側の報告を受けた時点を別々に追う参照計算である。モードは `REFERENCE_ONLY`、資格は `NOT_QUALIFIED`、P02 は `NOT_RUN`。記録は合成であり、実行命令、権限、成果信用を発行しない。

目的の周期は [D-003](../../docs/01_system_architecture.md)、選択は [C-050](../../docs/02_affective_core.md) と [GR-D01・03・04](../../docs/ai-dev/grilling/decisions.md) に従う。実行との対応は [R-006・015](../../docs/03_runtime_and_minecraft.md) と [INT-005〜009](../../docs/09_interfaces_and_invariants.md) のうち、記録の論理的な照合を対象にする。

## 実行して読む

リポジトリ直下で次を実行する。例は標準出力に JSON を一つ返す。

```sh
cargo run --locked --offline -p emo-interests --example goal_clock
cargo test --locked --offline -p emo-interests --test goal_clock -- --nocapture
cargo test --locked --offline -p emo-interests --test interventions --test cli -- --nocapture
cargo test --locked --offline -p value-formation --test selection -- --nocapture
cargo run --locked --offline -p emo-interests --bin emo-interests -- replay crates/interests/fixtures/evening.json
cargo run --locked --offline -p emo-interests --bin emo-interests -- compare crates/interests/fixtures/evening.json
```

[実行例](examples/goal_clock.rs)は [evening.json](fixtures/evening.json) を読み、同じ活動、体験、予測、比重、圧力、費用枠と約束を新しい系列に置く。元の Review 命令と事後結果は投入しない。約束を知った版、各時点の条件、重要な観測、実行報告をこの実験用に与える。旧試行の解釈は [README](README.md) を参照。

`history[t-1]` が周期 t の記録で、AI 時刻は 100t ms、revision は t+1。例では世界も等速で進む。直前の `after` と今回の `after` で方針と実行枠を比較できる。`review` が null の周期には再評価がない。同一周期に複数の理由があっても `review.id` は一つで、`review.reasons` に全件が並ぶ。

| t | 観測する箇所 |
| --- | --- |
| 1〜5 | t1 に plot を採用。`after.slot.start` は未確認で、t2 に初めて開始の証拠を得る。t3・4 の記憶に続き t5 に実行中の作業へ予算を設定する |
| 6 | t5 発生の所持品変化を初適用。`ordinary` は plot だけ。bright-sky から river に注意が向き、memory.visit を想起して `generated` に追加する |
| 6 の選択 | `review.comparison.baseline` は plot、`selected` は river。20,000 と 28,000 ms の記憶から見積った自己作業の遅れは 24,000 ms。通常配達 490,000 に加えると世界期限 500,000 を 14,000 ms 超える。許容時間 30,000 ms と許容損失 0.04 に収まり、試行を一度消費する |
| 6〜9 | t6 の `after.selected` は river、`after.slot.key.chosen` は旧作業。t7 の End と新たな予測で river の枠が開き、t8 に開始を確認。t9 で保存し、復元後に続行する |
| 10〜19 | 定期と損傷・発言の3理由で1回。t11 の再掲は `receipts[0].duplicate` が true で追加起動なし |
| 20〜23 | 条件は満たし、現計画の Q が欠測。`deferred_missing_current_forecast` となり比較は null。同じ選択と実行を保つ |
| 24〜26 | 権限を失い選択を外す。停止確認待ちの旧枠に t25 の UNKNOWN、t26 の End が届く。遅れの測定値は欠測のまま |
| 27〜31 | 待機を経て t30 の定期に新計画 plot.next を採用。t31 に開始を確認する |

31周期のうち t1・6・7・10・20・24・25・26・30 で再評価する。`reviews` は9、`reasons` は11（初回1、定期3、割込7）。最後の `last_review_ai_ms` は3000、`next_periodic_ai_ms` は4000。復元時の照合用の再計算は起動数に加えない。

## 公開 API の使い方と照合規則

1. [Clock::new](src/goal_clock.rs) に `Setup` を渡し、個体・branch・run・writer 世代、身体と世界の系列、関心の設定と参照予測の profile を固定する。初期 revision は1、step・AI 時刻・世界時刻・方針世代は0、選択・実行枠・前回評価は空。初回は100 ms、次の定期は1000 ms。
2. `position().head` を `Cycle.expected` に、`next_point(world_ms)` を今回の `Current.at` に使う。世界時刻は非減少で、AI の技術停止中は apply を呼ばない。記録のない周期も条件と入力を明示して `apply` する。成功時に revision と step が1、AI 時刻が100 ms 進む。読取や復元だけで進むことはない。
3. `records` は再掲を含め32件まで。受領順に適用し、同じ添字の `receipts` に遅着・重複・初回適用時点を残す。発生は既知の時点か今回に限る。記録ごとの証拠 ID と事後測定の証拠 ID はこの系列で一意にする。再掲は原本と同じ内容・ID で行い、既に解決した旧枠の報告も原本に照合する。別 ID への同一遷移の付け替えは拒否する。
4. 活動の同一性は (topic, skill) の組で扱う。計画 ID ごとに活動、成功述語、測定法、AI 期限を固定し、現在の資源条件一式を版と根拠で渡す。版を戻したり同じ版の事実を変えたりできない。計画と予測の期限は上端を含む。実行可能性、権限、身体の緊急条件の全てを毎周期確認し、不成立や未入手なら即時に代替を評価する。
5. 損傷、所持品変化、発言を聞いた記録、関心の期限・撤回、方針取消、継続不能、初回の UNKNOWN、終端確認が定期外の起動理由になる。開始の受領、記憶提示、予算設定、Q の未着、再掲だけでは起動しない。割込で定期の位相は変わらない。
6. `history()` で全周期を参照する。破損した参照、異系列、未来入力、数値や ID の違反、上限超過などで `apply` が失敗した場合、入力束全体が未適用となる。末尾だけが不正でも同じ次時点に修正して再投入できる。超過分は呼出側が保持する。ID は v2 Identifier、時刻や版の上限は 2^53−1。T04i の活動名や cue は空白のみを許さない。

### 予測から方針へ

[照合と比較](src/goal_clock/review.rs)では、現在条件と別に、前の確定版・方針世代、系列、評価時点、profile、計画、資源の版と証拠、条件、期限を持つ局所の `Forecast` を受け取る。古い予測、再掲、期限超過、条件の不一致は採点から外れ、`dispositions` に候補 ID 別の理由が残る。過去の候補 ID の転用、同じ活動への複数予測、現在より未来の資源版は入力エラー。レビューのない周期の予測も次周期には使えない。この照合規則を遠隔 worker 一般には適用しない。

通常候補と予測は各12件以内。予測だけで候補は発生しない。今の計画に有効な予測があれば継続候補を確保し、先頭に補った際の超過を `dropped_tail` に残す。比較に使えない通常候補は `unavailable` に残し、[T04i](src/lib.rs) と同じ注意・想起・生成で合計12件までとする。適格候補がなく選択もなければ待機する。

[T02b](../value-formation/src/choice.rs) の丸め前の比較で、現選択からの改善が0.05未満なら基準選択を維持する。現選択が有効でもその Q がなければ、代替の Q があっても比較を保留する。寄り道による上書きには、開始確認済みの同じ実行について以前の確定周期に記録された一件の予算を要する。`budget_record` と `within_loss_allowance`、費用の記憶根拠、基準と最終選択、`interests` の試行数を照合できる。約束は前の確定版までに知った読取専用の投影で、版の逆行と同一版の条項・期限の変更を拒む。後着の改訂や End の実測値で過去の見積りを更新しない。選択や発言を同意・履行の証拠には使わない。

### 選択と実行

[実行報告](src/goal_clock/execution.rs)の照合には `slot.key` 全体を使う。同じ方針の再評価では選択 ID と世代を保ち、交代や失効では一周期に一度だけ世代が変わる。枠を開いた後に発生した Start で固有の action・step と開始時点を得る。撤回前の正当な遅着も保持する。取消と同時点の開始は、その周期に取消より先に受けた場合だけ許す。

開始、停止確認待ち、UNKNOWN は独立に残る。方針の交代だけで旧枠を閉じず、同じ活動の再試行を防ぐ。UNKNOWN は一枠に一度の遷移で、開始済みなら同じ action・step を必要とする。開始の遅着や無音では解消しない。確認済みの開始に対応する End、又は未開始の証拠 NeverStarted で閉じる。新しい枠には空きと、今回の条件・予測を用いた選択の両方が必要になる。

### 保存と検査範囲

`save()` は私有形式の版、初期設定、head、全入力と確定結果を含む決定論的な JSON bytes を返す。呼出側は期待する設定・系列と head を別に保持し、`Clock::restore(&setup, head, &bytes)` に渡す。入力を初期状態から再適用し、結果を含む全バイトを照合する。整形やキー順の変更も拒否する。観測や原本の認証、整合する入力と結果全体の同時差し替えの検出は上流で扱う。短い合成系列用に検査中の状態を複製し、全履歴をメモリに置く。

[独立試験](tests/goal_clock.rs)は [06 の設定](../../docs/06_reference_config.json) と周期・割込・容量・切替境界を照合する。[08 の ControlState](../../docs/08_core_payloads.schema.json) の前回・次回再評価に `after.last_review_ai_ms` と `after.next_periodic_ai_ms` が対応する。候補は入力の予測 ID と比較表、計画は `after.selected.plan`、開始済みの操作は `after.slot.start` で追える。完全な v2 snapshot や wire 互換は対象外である。

[P02](../../docs/04_observability_and_validation.md) の実負荷試験は未実施で、例の `worker_latency_ms` は null。次工程では、定期の予定と重要事象の初回利用可能時点を上流で独立に列挙する。同時起動の集計方法、観測窓、停止、欠測の扱いを先に固定し、予定、採用周期、実際の起動と終了を同一ホストの単調時計で測る。元の予定をずらさず、待機・保留・失効・未起動も含む重複除去後の全予定を分母にし、理由別の件数、未起動と時計欠測を併記する。実 worker の投入・開始・並行・完了・棄却・期限切れの量、機器・設定・測定期間で負荷段階を確かめる。200 ms 以上の起動遅れが1%以下かどうかはこの合成時計から判定できない。通常運用の実行・物理停止、実世界との同期、学習、出生・LIVE の資格判定を伴わない。
