# 身体・行為・次の選択の参照ループ

`body-life` は、起動時の身体観測から候補を選び、次の実行・観測レシートを照合して身体、関連エピソード、相手別の期待を更新する。各操作の結果は PostgreSQL に個体・branch ごとの revision として保存する。モードは **REFERENCE_ONLY**。同梱入力は、食事・作業・休息・依頼への応答を独立に指定したローカル実験記録である。

## 実行

専用の PostgreSQL データベースと Unix ソケットを用意し、プロジェクト直下で実行する。ソケットへの接続、当該 DB のスキーマ作成・読み書きの権限が必要。既存の reference-run と異なる agent/branch を選ぶ。

```sh
export EMO_BODY_DATABASE_URL='host=/absolute/path/to/socket port=5432 dbname=emo_body_trial'
cargo build --locked -p body-life
f=crates/body-life/fixtures
for event in 01-spawn 02-meal 03-work 04-rest; do
  cargo run --locked -q -p body-life -- learner workshop apply "$f/$event.json"
done
cargo run --locked -q -p body-life -- learner workshop inspect 2
cargo run --locked -q -p body-life -- learner workshop recover
```

最初の観測では nutrition=0、fatigue=0.1。登録済みの食事予測から meal を選ぶ。実際の食料 ID と nutrition=0.6 の次観測を受けて work を選び、実作業を観測して rest を選ぶ。第 4 revision では疲労 0.1033333 が 0.0704167 に下がる。この時の nutrition=null は記録したまま、疲労に対応する結果のみを測定する。`inspect 2` は保存済みフレームの digest と入力の系譜を検証して返す。再選択や世界操作を行う経路は持たない。

相手別の履歴は同じ名前、同じ本人 ID、同じ現在場面で比較できる。

```sh
for history in helped declined; do
  cargo run --locked -q -p body-life -- learner "$history" apply "$f/partner-spawn.json"
  cargo run --locked -q -p body-life -- learner "$history" apply "$f/partner-$history.json"
done
```

いずれも work が利用可能になる直前、Kai（`person.r`）へ依頼している。明確な応答を観測した場合は workshop の Beta が (3,2) になり ask_help を継続し、明確な拒否を観測した場合は (2,3) になり continue_work へ切り替える。名前が同じ別 ID と、同じ ID の別 context は事前値 (2,2) を使う。無応答や未解決レシートは否定的な観測に変換しない。

## 測定と因果

- C-020 の基準値は `docs/02_affective_core.md` と `docs/06_reference_config.json` に従う。疲労は移動・作業・実際にモデル上で比較した回数 / 12（上限 1）を使い、秒単位で 3600 分母の負荷と 900 分母の回復を積分する。静止、歩行、走行は 0、0.25、1。建築、採掘は 0.6、0.8。確定 REST、停止した作業・移動、脅威なしがそろった時だけ立位休息 0.5 または成立した休息 1 を用いる。運動、作業、脅威は回復を中断する。不明な負荷は疲労の推定値を保持し、完全性を落とす。その後も絶対疲労の確定信用を与えない。
- 区間は連続した 0 超 300 秒以下で、負荷と毎論理秒の比較・イベント数が同一と観測した区間を一行で表す。条件が変われば区間を分ける。arousal は基準 0.2 と重み 0.4、0.25、0.15、時定数 10 秒。load_trace は active goal、前の採点表の競合、関連イベントを 0.5、0.3、0.2 で合わせて時定数 120 秒で追従する。競合は二つの排他的実行可能候補と実測可能な二軸の対立から計算する。欠測による低確信を mask に残す。
- C-050 の体調差は栄養不足の二乗項（目標 0.8、係数 0.6）と疲労の二乗項（係数 0.4）の同じ前後成分だけを比較する。食料効果は照合した消費レシート、体力差は直接帰属を示すレシート、作業成果は該当する実作業に限る。計画外の体力・栄養変化は次の身体観測として保持できる。個別レシートが不明の場合、エピソードは未確定のまま残る。
- 30 秒先の候補予測には使ったエピソード ID と軸別の未知を保存する。食事は同じ食料・文脈の直近結果を使い、飽和した結果は同じ開始栄養でのみ再利用する。本人への依頼は相手と文脈で Beta を引く。過去の観測を再カウントせず、元のエピソードを残して証拠量を 96 に抑える。関連する依頼を選ばなかった人物は近くにいても更新しない。選択は T02b の八軸の exact scorer・制約・切替幅を通る。緊急時は到達可能と観測済みの退避だけを候補にする。到達可能な退避がなければ選択は null。
- 合成プロファイルでは作業と退避の見積もりを入力で明示し、食料の学習結果には観測確信度を反映する。Beta は符号付き期待値の事後標準偏差を不確実性の見積もりに使う。身体上の負荷は結果予測に含める。帰属できた損失の最大値を関連損失として使い、C-052 の符号付き誤差は以前の重みで測定可能な軸だけを足す。予測期限と観測時刻が一致しない場合は誤差を欠測にする。遅れた実観測を過去の予測の成功には変えない。
- 取り込みと確定には T06a の writer fence、元 revision、原本バイト列、commit ID を使う。同時の適用は branch ごとに直列化する。確定済みイベントの同じバイト列は元 revision を返し、異なるバイト列は拒否する。取り込み後・確定前の停止は `recover` で保存済み入力を適用できる。`body-life-v1` は独立のスナップショット形式で、既存の reference-run 形式は変更しない。

ローカルレシートを書ける実験者を信頼する有限候補の試験で、稼働中の Minecraft からの継続的な行為認証や outbox、C-057 の全個体信用台帳、一般化したエピソード検索、12 成分すべての学習済み評価は後続統合に残る。履歴は短い実験を想定して全件を保存する。

`cargo test --locked -p body-life` は境界、欠測、因果、相手別の対照を確認する。専用 DB を指定して `cargo test --locked -p body-life --test postgres -- --ignored` を実行すると、別プロセスからの適用、履歴再読、重複排除と未確定入力の復元も確認できる。

C-052 の体調予測は、発行時に候補別の栄養・疲労の寄与を記録する。`body_prediction_difference` に、期限と帰属が一致し、予測と観測の双方で算出できた成分ごとの「観測−予測」を残す。栄養だけを照合できる食事では、その差に以前の体調重みを掛けて2で割る。照合できる成分が0個なら体調軸を誤差から除く。他の軸はそれぞれの予測と帰属済み観測で照合する。個別成分の記録がない旧snapshotは、その時点の身体・場面・エピソードから同じ推定式で再構成し、元の体調予測値と一致した場合に使う。
