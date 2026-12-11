# PostgreSQL 上の参照生活ループ

`reference-run` は合成世界のエネルギー観測を読み、C-050/C-053 の固定二候補を選び、実行後に同じ世界の変化を観測して C-057 の信用台帳と対象・文脈別予測を更新する。1 回の要求で原観測、選択、実行意図、観測結果をそれぞれ ID で遡れる。

## 実行

Rust 1.100.1 と PostgreSQL 17 の専用 DB を使う。Unix ソケットの絶対パスを明示する。初期化には DB 内のスキーマ作成権限が必要。以下の各コマンドは別プロセスとして実行できる。

```sh
createdb -h /run/postgresql emo_reference
export EMO_DATABASE_URL='host=/run/postgresql dbname=emo_reference'
cargo build --locked -p reference-run
run=./target/debug/reference-run
"$run" init example main
"$run" step example main sample-01
"$run" inspect example main 2
"$run" recompute example main 3
"$run" resume example main
```

`step` の最後の引数は呼出側で保持する安定した要求 ID。同じ ID を再送すると当該要求の確定済み frame を返す。同じ個体・branch の同時書込みは PostgreSQL の session advisory lock で直列化し、各 DB 書込みに T06a の writer epoch と期待 revision を使う。`inspect` は指定した revision の原バイトから検証して読出し、配送状況だけを読出し時点の値として別項目に返す。`recompute` は直前の保存状態と記録済み入力から明示的に一遷移を計算し、保存済み SHA-256 と照合する。どちらの操作も writer epoch の取得・実行意図の配送・合成世界の書込みを行わない。

## 観測と計数

合成世界は各 branch に 900/1000 のエネルギーと観測連番 0 を持つ。二候補の Q は参照 fixture に固定し、実行可能性と身体圧は現在の観測から導く。avoid-loss が実行されると 1 単位消費し、recover は 1 単位回復する。世界側は観測した開始値・連番を条件にレジスタを更新し、`UPDATE ... RETURNING` で得た結果と実行意図の SHA-256 を同一の世界側トランザクションに保存する。Core は受領結果を確認した上で前後差を body_balance の符号付き観測とする。shelter・recovery v1 の帰属根拠とエピソードには同じ結果イベントを記録する。

各 step は 30000 AI 論理 ms を進める。初期条件では 20 回目まで avoid-loss を選ぶ。600000 ms で確定した比重は 21 回目の選択から使われ、recover が選ばれる。各要求は完結した単発行動なので選択時の incumbent は空。実世界での回避効果や学習済み Q の校正、目標成立前の候補生成は後続の検証対象である。

## フレームと復旧

初期 revision は 1。各正常な step で選択 frame と結果 frame が一つずつ増える。T06a の選択 frame と outbox は同一 DB 取引で確定する。結果 frame で結果入力の適用と状態を一括確定する。JSON の `emo.reference-run.v1` envelope は元 frame の SHA-256、入力・要求・出力 ID、論理時刻、未解決 intent、選択トレース、参照状態の要約を含む。`core_postcard_hex` は postcard 1.1.3 の完全な ReferenceCore を hex 化したもの。固定された struct・enum 順序と BTree の順序を使い、別個の SHA-256、版、再符号化、scope、Core revision、論理時刻を復元時に照合する。v1 のフィールド順や enum 順序の変更には新しい形式版と移行が必要。

credit alias、軸別消費キー、親 journal、計数、測定規則、対象・文脈別の符号付き予測と根拠を復元する。配送 claim と世界 receipt は frame 以後に到着でき、各専用テーブルに残る。Observer は T06a の frame、入力、outbox 原本を参照できる。大きい frame の要約には `reference-run inspect` も使える。参照器は全履歴を各 frame に保持するため、長期稼働の容量や処理時間はこの fixture の検証範囲を超える。

| 停止指定 | 耐久状態 | 次回の resume |
|---|---|---|
| `--stop-after selection` | PENDING、未 claim | 旧 epoch の意図を保持して送り出しを保留 |
| `--stop-after claim` | UNKNOWN、世界 receipt なし | 未解決を維持 |
| `--stop-after effect` | UNKNOWN、世界の確定 receipt あり | ID・作用内容・前後観測・digest が一致した場合だけ confirm、続いて結果 frame を確定 |

未解決の間は異なる要求を保留する。receipt 不一致はエラーとなり、世界への再送も経験の加算も起きない。受領済み scene だけを残して停止した場合は、元の要求 ID によって未適用の入力を再開する。

## ローカル権限と実試験

初期化用ロールには専用 DB の CREATE、通常 writer には Core テーブルの読出しと T06a が要求する INSERT・head の UPDATE・採番、世界 register の SELECT/UPDATE と receipt の SELECT/INSERT が必要。`init` 以外では DDL を実行しない。参照 role は `emo_store` の USAGE と `agent_heads,core_frames,applied_inputs,input_journal,outbound_messages,dispatch_claims,dispatch_receipts` の SELECT で inspect/recompute を使える。DB でデフォルト取引を read-only にした専用接続を利用できる。同一 DB の別スキーマで Core と世界の取引を分離したローカル fixture であり、複数ホストでの信用・認証や LIVE 接続は扱わない。

```sh
export EMO_TEST_DATABASE_URL='host=/run/postgresql dbname=emo_reference'
cargo test --locked -p reference-run
cargo test --locked -p reference-run --test postgres -- --ignored
```

設計は [C-050・C-053・C-057](../../docs/02_affective_core.md)、[INT-009 と実行不確実性](../../docs/09_interfaces_and_invariants.md)、[T06a の保存契約](../persistence/README.md)、[T02b の参照採点](../value-formation/README.md)を参照。
