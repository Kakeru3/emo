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

現在の対象は persistence の full frame・適用入力・配送記録である。個体の状態と同期した latent 表示、介入実験の branch 横断比較、C15/C16 全体の受入、主観性の評価は後続の統合範囲にある。

実験者が保存済みフレームに解釈を追記する場合は、専用ログインで [注釈画面](annotation/README.md) を起動する。

## 保存した 2,048 座標を開く

`emo-latent-observer` は研究者が端末から登録した full / Flex f32 チェックポイントを loopback で開く。各登録に、読みやすい一意なラベル、保存時に記録した manifest.json の SHA-256、ディレクトリを渡す。

```sh
cargo run --locked -p observer --bin emo-latent-observer -- \
  --checkpoint history7 dc42cfe221fc8dc80a897958f209a93072ea19035b9198224c4ac24e946571eb "$RECONFIRMED/slow" \
  --checkpoint history16 aac54bd926dd952512ddca6d517c800a147d1eeb046670125d3cc95a88cdce47 "$CURRICULUM/slow16"
```

印字された研究者専用 URL を開き、A と B を選ぶ。起動ごとに新しい閲覧用 URL を発行する。ヒートマップは fast 512、mid 1,024、slow 512 座標を順に示す。セルをクリックするか、グループと全体 index を指定すると、両側のローカル index と元の f32 値を読める。選択と index を含む URL を保存して再度開ける。「Download all 2,048 coordinates」で manifest が指した forward.json の原文を保存できる。配列は `h[0]`、`h[1]`、`h[2]`。同じファイルには再開用の集約器状態も入る。

起動時に各登録を一時領域へ複製し、T09n の checkpoint 読込処理で manifest の仕様・モデルの重み・カーソル・全ファイルの digest を検証する。Rust サーバーはラベルと manifest の SHA がともに一致する登録を開き、検証済みの forward 原文から SVG の各座標とダウンロード用の data URL を同じ HTML に生成する。ブラウザの表示・移動・保存には標準のリンクとフォームを使う。エラーを含む登録は理由を表示する。研究者専用の読取プロセスとして使い、個体の入力経路に接続しない。

上記 2 記録の slow 学習窓は tick 1–216000。訓練器は各行で recurrent state を進め、最後に optimizer を適用する。保存した h はその学習窓の末尾、保存した重みは更新後に対応する。画面は同一の forward・stream・モデル・設定を照合できたときだけ、同じ座標の生の差を示す。異なる履歴や学習済み基底を並べた場合は各値と照合不能の理由が読める。色の範囲は固定 ±1 または資料内の最大絶対値。異なる色範囲を選ぶと差は保留される。心理的意味と事前の重み digest は未校正・未取得として扱う。

Firefox 実機試験には `firefox` と `geckodriver` を PATH に置き、以下の 4 つの入力を指定する。生成物ディレクトリは新規に作る。再確認版と同じ状態を保存した別 manifest、異なる履歴の候補、独立な 2,048 個の座標列を含む。試験は一時コピー上で部品混入・欠損・起動後のファイル交換を再現し、新規 Firefox プロファイル 2 個の実ダウンロードと境界座標を検査し、最初の画面の SVG 全 2,048 座標を独立な値と照合する。

```sh
cargo build -p observer --locked --bin emo-latent-observer --example verify_latent
target_dir="${CARGO_TARGET_DIR:-target}"
PATH="$target_dir/debug:$PATH" "$target_dir/debug/examples/verify_latent" \
  "$RECONFIRMED/slow" "$ARCHIVE/full-slow" "$CURRICULUM/slow16" \
  "$ORACLE/all-coordinates.json" "$NEW_OUTPUT"
```

### C-030 の 512 入力候補

同じ画面で C-030 の resident checkpoint を開ける。T09j の slow と fast の例では、端末で登録した二つの manifest と六つの構成ファイルを起動時に検証する。slow は 216,000 行の実入力カーソルを合成標準履歴から再構成するため、通常の観測には release build を使う。

```sh
cargo run --release --locked -p observer --bin emo-latent-observer -- \
  --checkpoint slow 714af9fb2269fc5b00f6c15d9df2f0457f68a0085c262b0388831d563ce8ed74 "$RESIDENT/slow" \
  --checkpoint fast f8b1b9917215b8aa504965446e43c66c05482987dc78d16a29314738303c1ee3 "$RESIDENT/fast"
```

Rust は訓練再開と同じ手順で source.json の CycleStream、グループ幅、有限値、集約器の位相、モデルのパラメータ、凍結した事象投影、optimizer を読み戻す。画面で上流 encoder の登録 digest、モデル内で検証した投影、更新後の重み、入力 schema と source.json の digest を別々に確認できる。保存された活性は当該窓の最終 optimizer step より前に得られた。manifest にその時点の再帰重み digest は収録されていない。検証・表示のためにモデルを更新したり現在の個体を実行したりする処理はない。

input24 と resident512 を同時に開くと、各々の値と入力仕様の差を表示する。resident の resume と continuous はモデルファイルの格納 bytes が異なっていても、双方のパラメータを復元・照合し、forward と source の bytes、時刻、設定、モデルと投影の意味的 digest まで一致した場合、同じ保存座標として差を確認できる。

既存の Firefox 実機試験に `--resident "$RESIDENT"` を付けると、同一プロセスで両形式を検証する。`cargo build --release --locked -p observer --bin emo-latent-observer --example verify_latent` でビルドし、上記の実機試験コマンドの `debug` を `release` に置き換える。証跡は `resident/evidence.json` と二つの新規 Firefox プロファイルの実ダウンロードに保存される。
