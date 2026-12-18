# T09t　次の要求を一度だけ変える合成実験

同じ履歴を読んだ直後に、次の100ミリ秒だけ食事（Eat）か休息（Rest）を要求する。続く9 tickは元の方策を使い、起点から1秒後に本人が観測した栄養と疲労を比較する。拒否や受付記録の欠測も残す。合成分岐による本人の経験信用は0。出生資格は `NOT_QUALIFIED` で、LIVEの実行権限はない。

[事前設計](../../../crates/training-model/profiles/single-request-v1.md)と[検証条件](../../../crates/training-model/profiles/single-request-v1.json)に対象・係数・予算・解釈を固定した。R6への移植で実験の条件は変えていない。過去の訓練だけの技術再現と今回の結果を分ける。

## 検証する入力

- 親はT09sの登録 `8963418800863aa951da0044e90ef6bcde6ec95e37df3d828c21a1fe43eb32b7` を完走した74更新のアーカイブ。最終意味重みは `7ee0191cef38e849cbe319214d9ce15e072d44e98e5b005e45ab23ec2be0ec29`。登録された各保存境界の `chunk-001` から `chunk-074` までを保管する。公開原本の最終manifestは `169b487e6608b97fd4c519342ef580456d70fba93f0f73523773e508e0bdf929`。原本の更新には当時の実行IDがないため、原本と実訓練記録を併用する。代替には最初の更新から訓練IDをたどれ、同じ意味重みを復元できる全履歴が必要。
- [読取実装の固定表](../../../crates/training-model/profiles/single-request-parent-r6.json)は T09s `09b1187f29a732fa19341bcf1075f32dc1441d8f`（tree `892981c5885fe436998056713bb5fe7d79f4a2d4`）に対応する。R6は今回の読取実装で、当時の訓練実行物の扱いは変わらない。ビルドに含まれた親のコード、依存関係、ツールチェーン、生成器、読出しなど17件をSHA-256で照合する。親の復元では履歴・観測分母・損失・モデルとAdamWのパラメータID、形状、時刻、モーメントを検証する。
- H8の既報は36,000起点の `report.json`（`0d6481e6c38a405bb8a3177e93d137e3712fc5dbb984d8eec4d4b810fd52d7af`）と訓練分だけで作った `train-only.json`（`2e39d6913d48292352ad3dba5c62cc0ba5c138d3df45d2e34ef7c03daf025ade`）。どちらも原本をそのまま使用する。
- 今回の登録は `emo.c040.single-request.registration.v4`。訓練前に読取実装、親の訓練履歴、訓練器・評価器のソースと両実行物、比較器、[訓練用の独立期待値](../../../crates/training-model/profiles/single-request-oracle-v1.tsv)を固定する。旧版の登録、別の実行物で作った学習途中の記録、封印のハッシュが異なる評価入力は受け付けない。

## 実行手順

Linux、リポジトリのRustツールチェーン、`timeout`、`prlimit` を使用する。入力は読取専用で用意する。以下ではルートの `inputs/campaign` と `inputs/h8-reference` を例にする。出力先は未作成のディレクトリを指定し、冷再開のため同じファイルシステム内のハードリンクを使用可能にしておく。ビルドの出力と実験の記録は別に計量する。

```sh
cargo build --locked --offline --release -p emo-training-model --bin single-request-study --bin single-request-evaluate
export RAYON_NUM_THREADS=1
export EMO_SINGLE_REQUEST_ARCHIVE="$(realpath inputs/campaign)"
export EMO_SINGLE_REQUEST_H8_PREFIX="$(realpath inputs/h8-reference)"
export EMO_SINGLE_REQUEST_RUN="$PWD/single-request-results"
export EMO_SINGLE_REQUEST_EVALUATOR="$(realpath "${CARGO_TARGET_DIR:-target}/release/single-request-evaluate")"
sha256sum "${CARGO_TARGET_DIR:-target}/release/single-request-study" "$EMO_SINGLE_REQUEST_EVALUATOR"
```

両実行物のSHA-256と対象ソースを保存する。次の登録検査は訓練から初回のvalidation、既報H8の回帰診断まで実行する。訓練だけを確認する場合は実行しない。

```sh
cargo run --locked --release -p emo-training-model --bin single-request-study -- gate
```

CPUは1スレッド。各子プロセスに `timeout 7200` と `prlimit --as=12884901888 --cpu=7200` を適用する。検査全体も7200秒に制限する。両腕、冷再開、一時ファイルを含む実験の新規保存量の上限は2 GiB。空きと使用量を開始前、各段階、完了時に確認する。上限到達や検証失敗時は登録・進捗・失敗の記録を保存し、評価済みの結果を見て条件を変えない。

## 保存境界と読み方

1. `prefix` で通常系列と600 tick分の観測・512次元の入力を照合し、指定した起点の再帰状態・プールと候補順序を確かめる。`register` で登録を公開する。
2. 訓練はseed 713で32族、各16対。通常の最初の200 tickには全5時点の教師を用い、分岐では終点の身体2軸と観測を通した再帰状態だけを加える。終点に身体または進捗の観測があるときだけ再帰状態を勾配から切り離して教師にする。対応を崩す対照は各族・各位相で8対中4対の身体と再帰状態を欠測マスクごと交換する。両腕とも更新は遷移Tの重みとバイアスだけ。新しいAdamWを腕ごとに一度用意し、族ごとに1回、計32回更新する。
3. `after-01`・`after-02`・`after-16`・`after-32` にモデルとAdamW、更新ごとの六目的の和と分母、受付の受理・拒否・欠測、時点別の有効数・二値の陽陰数、発行前の状態・予測、発行・結果のハッシュを保存する。各腕でTの重みとバイアスのID、形状、AdamWの更新時刻と4つのモーメントを保存前・復元後に照合する。1回目から別プロセスで再開した2回目を連続更新と比べ、重み、AdamW、予測、教師、比較器の一致を確認する。復元・`counts`・封印時に通常系列と分岐を再構成し、両腕の順序付き教師、マスク、分母を検査する。
4. 訓練器が返した最終manifestのSHA-256で `seal` を作る。評価器は指定された封印とH8原本を検証し、自身の実行物とソースを `bind` で記録する。この後に初めてvalidationの4族（8、18、28、38）各16対を生成する。過去に評価したことがある族で、今回は登録済みの別seedを使う。testの4族（9、19、29、39）は生成・読込みを禁止する。
5. `evaluation/` 以下に発行前の予測、分岐の実観測、採点、既報H8の回帰診断を別々に保存する。主指標は栄養・疲労別に、起点・両終点・全方式がそろう対でEatとRestの差の絶対誤差を族内で平均し、4族を等重みで平均する。正しい対応が両軸で対照と凍結した親の双方を厳密に上回ったときだけ、本条件の改善とする。現在値と訓練時の要求別平均変化による予測も比較する。位相・族別の必須セルが空なら判定を保留する。腕別の絶対誤差と有界読出しによるその下限は、差の誤差とは別に記録する。
6. H8は既報の行・親出力との一致、全5時点の6出力、二値の陽陰数とBrierスコア・校正、長期側の出力のビット一致を確認する。連続値の表示順は正しい腕、対応を崩した腕、親、現在値、訓練時の行為別回帰。`current_missing` は未来の教師や各モデルの予測の有無にかかわらず、全起点で観測された現在値の欠測数を数える。劣った条件も報告する。点数の優劣は実装の合否に用いない。

## v4での単独検証と再開

通常の検査では `gate` が次の引数を渡す。個別に検証するときも、同じ実行物、入力、環境変数、時間とメモリの上限を使う。各操作で標準出力・標準エラー・終了コードを保存する。

| `single-request-study` の引数 | 呼出し元が保管する値 |
|---|---|
| `prefix ARCHIVE` | 通常系列との照合結果 |
| `register ARCHIVE RUN` | `registration_sha256` |
| `train ARCHIVE RUN END PRIOR_SHA` | 初回の `PRIOR_SHA` は登録SHA、続きは直前の保存時点のmanifest SHA。返値 `published` に今回発行した全保存時点と各SHAが並ぶ |
| `compare ARCHIVE RUN COLD WARM_SHA COLD_SHA` | 連続、冷再開の順で、各訓練器が返した末尾のmanifest SHAを渡す。2回目の状態を比較する |
| `counts ARCHIVE RUN TIP_SHA` | 検証する末尾のmanifest SHAを渡す |
| `seal ARCHIVE RUN FINAL_SHA` | 訓練器の32回目の `last_manifest_sha256` を渡し、返値 `seal_sha256` を評価器へ渡す |

連続の1・2回目は一つの訓練プロセスで発行する。冷再開では `registration` と `after-01` だけを別ディレクトリにハードリンクし、1回目のSHAを渡して2回目を再現する。連続の2回目のSHAで再開し、16・32回目を発行する。両腕は同じ親のパラメータIDを引き継ぐため、腕の入替を検出するには呼出し元が受け取った値を保存先から独立に保管する必要がある。障害時は公開済み境界と訓練器が出力した当該SHAの照合が必要で、保存先から後で計算し直した値を期待値にしない。
