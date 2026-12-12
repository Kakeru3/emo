# 再出現後の保存点から死亡前の記憶を調べる

`respawn-recall` は T05r で保存された一つの観測記憶を、同じ個体が現在、明示的に引くための専用 CLI です。参照点は最初の再出現後に通常操作の許可を得た第6版と、2回目の許可を得た第12版です。各版の `retained_memory` が保持する、最初の死亡前の位置と所持品を調べられます。

## 信頼する起動者の準備

ワークスペース直下で Rust の固定ツールチェーンと取得済み依存を使用します。起動者が T05r の R2 と同一のローカル PostgreSQL 17 と当時の独立記録を指定します。移行、試験の再実行、世界への接続は不要です。

| 環境変数 | 起動者が固定する値 |
| --- | --- |
| `EMO_RECALL_DATABASE_URL` | 単一の Unix ソケットディレクトリを指す絶対パスの `host`、`port` と T05r 用の `dbname`（`emo_respawn_` と数字）を持つ postgres 接続文字列。接続オプションはプログラムが `-c default_transaction_read_only=on` に固定 |
| `EMO_RECALL_AGENT` | 当時の個体 |
| `EMO_RECALL_BRANCH` | 当時の branch |
| `EMO_RECALL_FRAMES_SHA` | R2 の `frame-digests.tsv` 全体の SHA-256、小文字16進64桁 |
| `EMO_RECALL_INPUTS_SHA` | R2 の `input-digests.tsv` 全体の SHA-256、同形式 |

一覧は改行 LF で終わります。フレームは版順に `revision|原バイトのSHA-256|commit_id`、入力は取込順に `record_id|原バイトのSHA-256` です。照会対象の DB から起動者用の照合値を採り直すと独立性を失います。接続先や照合値を照会者に選ばせず、照会用の引数と結果だけを受け渡してください。環境を変更できる OS 利用者同士を隔離する仕組みはありません。

## 一問ずつ照会する

起動者が上記の環境変数を設定した状態の例です。CLI は試験原本や外部の一覧ファイルを読みません。

```sh
cargo build --locked --offline -p episode-memory --bin respawn-recall
cargo run --locked --offline -p episode-memory --bin respawn-recall -- \
  --agent "$EMO_RECALL_AGENT" --branch "$EMO_RECALL_BRANCH" --revision 6 position
cargo run --locked --offline -p episode-memory --bin respawn-recall -- \
  --agent "$EMO_RECALL_AGENT" --branch "$EMO_RECALL_BRANCH" --revision 12 slot 0
cargo run --locked --offline -p episode-memory --bin respawn-recall -- \
  --agent "$EMO_RECALL_AGENT" --branch "$EMO_RECALL_BRANCH" --revision 12 item minecraft:stone
```

標準出力は `scoped_respawn_recall` 版1の JSON 一行です。`cue` は照会内容、`answer` は回答です。

- `position` は位置を受信した packet 番号と座標3値を `[番号, [x, y, z]]` で返します。
- `slot N` は 0〜45 の1枠を選び、`found` または観測済みの空枠を表す `empty` を返します。
- `item ID` は 先頭が英数字で、半角英数字と `_.:-` からなる1〜128文字の ID を完全一致で検索します。`found` は一致した枠だけ、`absent` は空の配列です。不一致の範囲はこの一記憶に限られます。

`provenance` は個体と branch、観測由来の `observed`、元セッションと元観測の packet 番号、初出版 `original`・適用入力 `input`・参照版 `reference` の ID、SHA-256、身体世代を区別します。体力、配送状況、サーバーの監査資料は照会できません。入力不正、照合失敗、DB 不通では標準出力を空にし、終了コード1で拒否します。

## 検証

```sh
cargo run --locked --offline -p episode-memory -- --help
cargo test --locked --offline -p episode-memory --bin respawn-recall -- --nocapture
cargo build --locked --offline -p episode-memory --bin respawn-recall
EMO_RECALL_ORIGINAL="$TRIAL_DIR" cargo run --locked --offline \
  -p episode-memory --example prove_respawn_recall
```

最後のコマンドだけは、起動者が `TRIAL_DIR` に当時の試験原本のディレクトリを指定します。両バイナリを同じ target とプロファイルで用意してください。通常のパッケージ起動先は引き続き `episode-memory` です。

単体検査はメモリー上の対照を使い、現在値の変更、保持記憶の消失、旧身体や未来の参照、異常な受領などを検査します。実機検査器は原本と PG を独立に読み、子プロセスから原本用の環境変数を外して、両版の位置・46枠・品目の一致と不一致の計98問と拒否例を照合します。実行前後で原本のファイル内容と同一個体・branch の対象10表を比較し、件数と所要時間を出力します。

一問ごとに `REPEATABLE READ READ ONLY` で全12版と配送の対応を検査します。再出現要求のうち最後の配送結果は `UNKNOWN` のままです。再送、追記、信用・学習の更新はありません。二つの一覧だけで DB インスタンスの真正性や全メタデータの収録時点を証明することはできません。

この機能の範囲は `REFERENCE_ONLY` です。試験当時に本人が自発的に思い出したか、想起が選択に作用したか、学習履歴が連続していたかは分かりません。C06 の記憶への取込みや再固定は行いません。正式 G05 は `NOT_RUN`、主観性は `not_determined` のままで、LIVE 資格と研究判定も変更しません。
