# 個体観測

`emo-observer` は PostgreSQL に確定した一つの個体・ブランチを読む、ローカルの研究者用画面。ブラウザの「現在」で最新 revision、「履歴」で過去版、「比較」で任意の二つの版を開く。入力 ID から受領 bytes、操作 ID から確定 payload、確認済み操作から receipt の根拠 bytes にたどれる。

## 起動

すでに保存した履歴を使う場合は対象 DB と ID を指定する。リポジトリ直下で実行する。

```sh
export EMO_DATABASE_URL='host=/run/postgresql dbname=emo_store_demo'
cargo run --locked -p observer --bin emo-observer -- --agent demo --branch main --port 8741
```

表示された `http://127.0.0.1:8741` を開く。サーバーは IPv4 loopback のみに bind し、閲覧中のエンドポイントは個体・ブランチを変更できない。閲覧用 DB 接続を read-only に設定し、保存 schema を参照する。SELECT と schema の USAGE 権限を持つ既存ロールで利用できる。DB やロールの作成、権限変更は実行しない。終了は起動端末で Ctrl+C。

## 合成履歴で試す

`EMO_DATABASE_URL` には、書込みが許可された専用の試験 DB を設定する。以下は一意の個体に 2 個の状態、入力の原文、確認済み・結果不明の操作を保存する例。DB の作成と Unix socket の準備は persistence の README に従う。

```sh
set -eu
work=$(mktemp -d)
agent="observer-$(basename "$work")"
branch=main
store() { cargo run --quiet --locked -p persistence --bin emo-store -- "$@"; }
printf '%s\n' '{"記録種別":"合成","入力":{"標本":1}}' > "$work/input"
printf '%s\n' '{"記録種別":"合成","観測":{"系列":[1,2],"判定":null}}' > "$work/a"
printf '%s\n' '{"記録種別":"合成","観測":{"系列":[1,2,3],"判定":"確認済み"}}' > "$work/b"
printf '合成操作\n' > "$work/action"
printf '合成確認記録\n' > "$work/receipt"
store init
epoch=$(store acquire "$agent" "$branch")
store ingest "$agent" "$branch" "$epoch" input1 world 0 boot1 sensor sensor-boot1 1 "$work/input"
store commit "$agent" "$branch" "$epoch" 0 first "$work/a" "$(sha256sum "$work/a" | cut -d' ' -f1)" --input input1
store commit "$agent" "$branch" "$epoch" 1 second "$work/b" "$(sha256sum "$work/b" | cut -d' ' -f1)" --message "step1=$work/action" --message "step2=$work/action"
store claim "$agent" "$branch" "$epoch" step1 > "$work/claim1"
store claim "$agent" "$branch" "$epoch" step2 > "$work/claim2"
store confirm "$agent" "$branch" "$epoch" step1 "$work/receipt"
cargo run --locked -p observer --bin emo-observer -- --agent "$agent" --branch "$branch" --port 8741
```

DB の原文とブラウザから保存したファイルは `cmp` で照合できる。SHA-256 は PostgreSQL に保存されたバイト列に対応する。JSON は入れ子・同名キー・原文の数値表現を保って表示する。型を識別できない内容には「型未確認」と表示する。1 画面の内容表示は最大 16 KiB、履歴と操作一覧は各 24 件。次ページまたは分割範囲へ移動でき、ダウンロードは元 bytes を 64 KiB ごとに転送する。操作の UNKNOWN は、配送取得後に結果の証拠が未確定であることを示す。

## 検証範囲

```sh
cargo test --locked -p observer
export EMO_TEST_DATABASE_URL='host=/run/postgresql dbname=emo_store_test'
cargo test --locked -p observer --test postgres -- --ignored
```

実 DB 試験は一意の agent に合成履歴を保存する。その HTTP 画面を通じて別 branch の隔離、照合不能・確認済みの区別、入力の原文、異なる 2 版の比較、複数 chunk の export を検証する。

現在の対象は persistence の full frame・適用入力・配送記録である。スキーマと単位を束縛した全 latent 表示、介入実験の branch 横断比較、C15/C16 全体の受入、主観性の評価は後続の統合範囲にある。

実験者が保存済みフレームに解釈を追記する場合は、専用ログインで [注釈画面](annotation/README.md) を起動する。
