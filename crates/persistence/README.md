# PostgreSQL 状態保存

`persistence` と `emo-store` で、一つの個体・branch の入力受領から revision 確定、配送状態の照会、保存値の読出しまでを実行できる。状態は呼出側が直列化したバイト列をそのまま保存する。ここで扱う合成データの範囲では各 revision は自己完結した full frame である。

## 準備

PostgreSQL 17 のローカル Unix ソケットと専用の空データベースを用意する。接続ロールに初回の schema 作成権限が必要。測定時の組合せは Rust 1.100.1 と PostgreSQL 17.12。たとえばローカルサーバーのソケットが `/run/postgresql` にある場合、リポジトリ直下から以下を実行する。

```sh
createdb -h /run/postgresql emo_store_demo
export EMO_DATABASE_URL='host=/run/postgresql dbname=emo_store_demo'
```

## 操作例

各コマンドは新しいプロセス・DB 接続で実行される。新しい agent 名で繰り返せる。

```sh
set -eu
store() { cargo run --quiet --locked -p persistence --bin emo-store -- "$@"; }
work=$(mktemp -d)
agent="demo-$(basename "$work")"
branch=main
printf '{"tick":1}\n' > "$work/event"
printf '\000\377state\n' > "$work/state"
printf 'synthetic-step' > "$work/action"
printf 'synthetic-receipt' > "$work/receipt"

store init
epoch=$(store acquire "$agent" "$branch")
store ingest "$agent" "$branch" "$epoch" r1 world 0 boot1 eyes eye-boot1 1 "$work/event"
store ingest "$agent" "$branch" "$epoch" r1 world 0 boot1 eyes eye-boot1 1 "$work/event"
store pending "$agent" "$branch"
hash=$(sha256sum "$work/state" | cut -d' ' -f1)
store commit "$agent" "$branch" "$epoch" 0 tx1 "$work/state" "$hash" --input r1 --message "step1=$work/action"
store lookup "$agent" "$branch" tx1
store replay "$agent" "$branch" 1 > "$work/replayed"
cmp "$work/state" "$work/replayed"
store input "$agent" "$branch" r1 > "$work/recovered-input"
cmp "$work/event" "$work/recovered-input"

store outbox "$agent" "$branch" step1
store claim "$agent" "$branch" "$epoch" step1 > "$work/claimed"
cmp "$work/action" "$work/claimed"
store outbox "$agent" "$branch" step1
store confirm "$agent" "$branch" "$epoch" step1 "$work/receipt"
store outbox "$agent" "$branch" step1
```

2 回の ingest は同じ ingest_seq を返し、2 回目の duplicate は true になる。入力は commit が確定した時に pending から外れる。同じ record_id または同じ世界・送信元の 6 項目 tuple に別の内容が届くと、原本を保持したまま到着 bytes と tuple を隔離テーブルへ記録する。ingest_seq には rollback や再送で欠番が生じる。

`commit` の先頭の版番号は期待する前 revision。1 回の取引で最大 32 入力の適用順、state bytes と SHA-256、message ID と payload、head 更新を記録する。Rust API の `frame` は commit ID と関連入力・message ID も返す。応答が失われた場合は同じ commit ID を `lookup` し、元の revision を読む。最新状態の読出しは `replay AGENT BRANCH` を使う。読出しでは再計算や外部送信を実行しない。

配送の照会結果は順に PENDING、UNKNOWN、CONFIRMED になる。claim は DB に取得を確定してから payload を返す。標準出力への書込みや後続の送信に失敗しても UNKNOWN が残り、2 回目の claim を拒否する。confirm には照合を行った呼出側が根拠 bytes を渡す。同一根拠は再受領でき、異なる根拠への書換えは拒否する。照合できない間は UNKNOWN のまま保持する。

`acquire` は再起動・引継ぎのための明示操作で、実行のたびに旧 token を失効させる。取得前に確定済みの UNKNOWN は新 writer から照合できる。旧 epoch の PENDING は記録を残し、古い命令の claim を拒否する。Gateway の世代合意と再検証、照合の根拠収集、実際の送信は後続統合の範囲にある。

## 実 PostgreSQL 試験

専用 DB に対し、接続ロール自身の試験用 backend を切断する。各試験が一意の agent を作る。以下は用意済みの使い捨て DB を指定する例。

```sh
export EMO_TEST_DATABASE_URL='host=/run/postgresql dbname=emo_store_test'
cargo test --locked -p persistence --test postgres -- --ignored
```

試験は二重取得、同じ前版の競合、二重 claim、入力競合の隔離、制約違反による取引の rollback、outbox 書込み待機中の backend 切断、再接続時の UNKNOWN と入力の一度限り適用、過去版の exact bytes を検査する。通常の `cargo test` では上記の実 DB 試験を明示的に ignore する。

## 統合に残る範囲

v1 SQL migration は専用 schema `emo_store` を作り、適用した SQL の SHA-256 を検査する。全 revision・入力・意図・receipt は追記保存する。現段階ではローカルの信頼済み coordinator が、入力の認証・schema 検証と安定した message ID の割当てを担う前提である。typed Core と信用台帳、外部 blob の参照閉包、Parquet、実世界を含む checkpoint、v1→v2 の個体移行、mTLS/権限分離、LIVE 時の復旧・性能評価は今後の統合項目である。
