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

### 振り返りと研究者注釈を個体の履歴から読む

通常の `emo-observer` で個体・ブランチを選んで起動し、任意の版を開いて「振り返りと注釈」を選ぶ。T11r の履歴ビューと既存の注釈ビューを導入した同一 PostgreSQL 17 データベースを使う。元資料用の `EMO_DATABASE_URL` は単一の接続先とデータベース名を明示する。運用者は、T11r でその個体・ブランチ・runに登録した観測専用 login を `EMO_REFLECTION_READER`、その認証情報を `EMO_REFLECTION_PASSWORD`、登録済みrun IDを `EMO_REFLECTION_RUN` として環境で渡す。これらはURLや画面に載せない。追加の接続は元資料と同じ設定を使い、loginとパスワードだけを置き換える。読取専用トランザクション内で実際の認証とT11r観測者の権限を確認する。追加設定やスキーマ、読取権限がない場合も「履歴」「現在」から元フレームを読める。

`/reflections?rev=203` の版番号は個体の時計に対応する。振り返った版が上限を超える解釈は表示しない。UTC欄には「その時点までに発行された追記」という別の上限を、マイクロ秒付きの `YYYY-MM-DDTHH:MM:SS.ffffffZ` で指定する。省略時は読取トランザクションの開始時刻を採用し、決定した版・UTC付きURLで開く。再読込・ブラウザの「戻る」でも上限を保ち、一覧・詳細・ページ移動・訂正元リンクに引き継ぐ。振り返り画面から受領原文・版履歴・比較に進んでも、URLに個体の版上限とUTC上限を保持する。主メニューから振り返りに戻ると同じ時点が開く。別の時点はフォームで指定し、「最新の版と追記を表示」で両方の上限を更新できる。たとえば元の版3を後から開くと、その版を対象に後日付けられた研究者注釈を各発行時刻付きで読める。個体が版3時点でその注釈を知っていたことを表すものではない。限定報告には登録済みの自己モデル項目と記憶根拠だけが入り、研究者注釈は専用欄に表示される。

振り返りの詳細には選択した行為とその時刻、観測された結果、対応する限定報告、後日の仮説・別の説明・次の照会がある。操作・受領証・適用入力と選択時、結果時、振り返り時のフレームの原文へ移動できる。リンク先の元バイトのSHA-256を登録時の原資料と照合する。限定報告・解釈は保存時の原文とSHA-256を開ける。画面は既存記録を読み、モデルを再実行する処理や注釈を投稿する操作は持たない。表示例のモデルは合成参照生活を対象とした未校正テンプレートである。

Rust の実機確認は停止済みT11r実験の PGDATA、同じツリーからビルドしたバイナリ、未作成の出力先を使う。PostgreSQL 17 の `pg_ctl` と `psql`、Firefox、geckodriver を PATH に用意する。実行ユーザーは専用コピーの所有者としてpeer認証できる環境を使う。

```sh
cargo build --locked --offline --bin emo-observer --bin emo-local-runner \
  --bin emo-workspace-core --bin emo-post-reflection --example verify_reflections
"$CARGO_TARGET_DIR/debug/examples/verify_reflections" \
  "$STOPPED_T11R_PGDATA" "$CARGO_TARGET_DIR/debug/emo-observer" "$NEW_OUTPUT"
```

検査は新規コピーに専用DBを作り、Firefoxで保存済み100件の一覧、原文、注釈と訂正元を照合する。PGと観測プロセスを再起動して固定時点のHTMLを比較し、20表のバイナリCOPYを照合する。その後別の個体履歴を通常のlocal-runnerで作り、対応する振り返りを用意して同じrunを再開し、local-runner自身が案内したURLからFirefoxで後日の解釈を開く。証拠の取得は元のPGDATAに書き込まない。

### 保存した本人 HUD の履歴で潜在次元をたどる

T07w の本人 HUD を観測したときに保存した、1 パスの内部状態を閲覧する。対象は出生から始まる一つの v2 Core アーカイブ。管理者は保存時に別途保管した元 manifest の SHA-256 を指定する。T06h の派生表は再検証時だけ使う。モデル・ゲーム・DB は不要。

```sh
cargo build --locked --offline -p trace-export -p observer \
  --bin trace-export --bin emo-hud-observer
bin="${CARGO_TARGET_DIR:-target}/debug"
"$bin/emo-hud-observer" --source "$HUD_ARCHIVE" --manifest-sha256 "$HUD_MANIFEST_SHA256"
```

同じビルド先の信頼できる `trace-export` を隣に置く。起動時に `hud-history` が全 part と HUD の専用条件を検証する。検証完了後、標準出力に表示された `127.0.0.1` の専用 URL を管理者のブラウザで開く。ポートは自動選択で、必要なら `--port` を指定する。検証に失敗すると閲覧を開始しない。画面と保存は起動時に固定した同じ記録を使う。URL を共有せず、終了時は端末で Ctrl+C を押す。再起動時は同じ元資料と SHA-256 を指定し、新しい URL で全体番号と版を再選択する。URL を知るローカル利用者は全履歴を取得できる。データ・保存ファイル・画面証跡は私有領域に置く。

1. 全体番号 0〜2047 と標本版を入力するか、セルと時系列上の位置を選ぶ。Fast、Mid、Slow の群内番号はそれぞれ全体 0、512、1536 から 0 始まり。地図の色の濃さはその版の群別の最大絶対値を基準にする。時系列の点は保存済みの値で、縦軸は選択した次元の全期間の最大絶対値を基準にする。版は論理 tick に 1 を加えた番号。出生は版 1、終端・未適用の試行は標本から除外している。
2. 完走履歴で全体 1536、版 600 を開く。Slow 0 は tick 599 で初期値を保持し、次の版で初回更新、その次の版で保持になる。値の差がなくても更新と保持は保存した時計で区別する。「最終更新」から更新版へ、「直前の状態」から更新前の全群へ移動できる。Fast、Mid、Slow の更新周期は 1、10、600 tick。最後の更新 tick を u、周期を p とすると、対象の入力は u−p+1 から u まで。初回更新前には更新入力がない。
3. 版 602 の「この版の入力」は tick 601。Slow 0 の更新に使われ得た入力は tick 1〜600。「窓内の tick」で指定した標本から、入力 512 語、マスク、HUD の新着と保持、採用事象の元受信、適用参照と SHA-256 を調べる。画面の戻り先やブラウザの「戻る」、再読込で選択を保てる。受信した周期と事象を採用した周期は異なる場合がある。窓の集約や更新前の自己・他群にも依存するため、個別入力の因果効果は確定できない。
4. 更新の論理時計は 1 tick あたり 100 ms。採取・処理・確定応答はホストの単調時計、journal 受領は UTC の Unix µs。終端未記録の末尾で確定応答が不明な場合や、不完了側で起床・ECS 取得が未記録の場合は補完しない。教師・新規信用は 0、記憶参照と行動候補は記録なし。研究用の REFERENCE_ONLY / NOT_QUALIFIED で、感情名・主観性・資格や正式受入を判定しない。
5. 「全標本を保存」で取得する `emo.hud-history.v1` は私有 JSON。元の登録と pin、モデル識別、出生・終端と `steps` を含む。各標本の `latent_bits` は Fast 512、Mid 1024、Slow 512 の順。`input_bits` は 512 語。各整数を Rust の `f32::from_bits` で戻せる。端末で同じ JSON を得る場合は `"$bin/trace-export" hud-history --source "$HUD_ARCHIVE" --manifest-sha256 "$HUD_MANIFEST_SHA256"` を使う。

#### 実 Firefox での再検証

Firefox と geckodriver を PATH に置き、DuckDB の実行ファイルを `EMO_DUCKDB` に指定する。T06h 検証で保管した `inputs.json` の絶対パスを `EMO_HUD_TRACE_INPUTS`、その独立した SHA-256 を `EMO_HUD_TRACE_INPUTS_SHA256` に設定する。各キー `complete`、`open`、`incomplete` が元アーカイブの `source` と `manifest_sha256` を持つ。これらと同名の派生表ディレクトリを含む親を `EMO_HUD_HISTORY_VIEWS`、派生 manifest の独立した SHA-256 を上記順にカンマ区切りで `EMO_HUD_HISTORY_VIEWS_SHA256` に設定し、すべて export する。

```sh
umask 077
export EMO_HUD_HISTORY_PROOF_ROOT="$(mktemp -d "$PRIVATE_ROOT/hud-history.XXXXXXXX")"
cargo build --locked --offline -p trace-export -p observer \
  --bin trace-export --bin emo-hud-observer --bin emo-latent-observer
cargo test --locked --offline -p observer -p trace-export --bin emo-hud-observer --lib
cargo run --locked --offline -p observer --example verify_hud_history
```

`PRIVATE_ROOT` は既存の私有ディレクトリの絶対パス。検査ごとに新しい空の出力先を使う。Firefox で各履歴の操作と保存を行い、DuckDB で別に読み出した元の入力・出典と派生表の全 3,016,704 座標を照合する。破損・混入・検証後の交換には専用コピーを使う。実ダウンロード、画面、件数・版・照合結果を出力先に残す。

## 対象評価と配達の約束をたどる

`emo-appraisal-observer`（target-appraisal-observer 1）は [T08z の合成例](../workspace-core/TARGET_APPRAISAL.md) と [T04p の配達履歴](../commitments/README.md) を管理者がローカルで読む画面です。3条件とも個体 agent、分岐 main、対象 pat の保存済み記録です。約束は独立した読取列です。条件変更や分岐の実行、本人への入力はできません。

これは研究用の REFERENCE_ONLY / NOT_QUALIFIED です。主観的経験は not_determined のままです。相手の人格・感情名・学習済みの意味や本人の発言を判定しません。C15・C16 のうち対象評価と約束を追う例を扱います。全状態の閲覧、版移行、C17、学習・研究の採用、資格、出生・LIVE の正式判定は別に残ります。

### 原本を準備する

Linux の管理者本人のアカウントで、同じ checkout と同じ Cargo のビルド先・debug profile を使います。以下はリポジトリ直下で実行します。`PRIVATE_ROOT` には、指定したビルド先と同じ SSD にある作業ツリー外の私有ディレクトリを実絶対パスで設定します。保存先や作業ツリー、実行物をほかの利用者が変更できないようにしてください。

```sh
umask 077
export EMO_APPRAISAL_PROOF_ROOT="$(mktemp -d "$PRIVATE_ROOT/appraisal.XXXXXXXX")"
cargo build --locked --offline -p commitments --bin commitments
cargo build --locked --offline -p emo-workspace-core --example target_appraisal
cargo build --locked --offline -p observer --bin emo-appraisal-observer --example verify_appraisal
cargo run --locked --offline -p observer --example verify_appraisal -- prepare
```

`prepare` は新しい本人所有・0700 の空ディレクトリを使います。シンボリックリンクや別名、既存の内容は拒否します。`appraisal.json` は正式例の標準出力、`delivery.json` は追跡中の原票、`replay-A.json` 〜 `replay-G.json` と `replay-X.json` は独立に実行した8読取の標準出力です。末尾改行を含めた長さと SHA-256、引数、終了状態、実行物を `manifest.json` で確認できます。表示された appraisal.json の SHA-256 を `appraisal.sha256` と照合して別途保管してください。64桁の小文字16進表記を `APPRAISAL_SHA256` に設定します。後日、開こうとしているファイル自身から pin を作り直すと、取り違えの検出に使えません。

### 通常の起動と停止

```sh
bin="${CARGO_TARGET_DIR:-target}/debug"
"$bin/emo-appraisal-observer" --source "$EMO_APPRAISAL_PROOF_ROOT/appraisal.json" \
  --source-sha256 "$APPRAISAL_SHA256" --port 0
```

入口は本人所有の通常ファイルを一つ受け取ります。同じビルド先の `examples/target_appraisal` を再生し、原本の全バイトと照合します。さらに隣の `commitments` で同じツリーの [配達例](../commitments/examples/delivery.json) を読み、8点すべての投影と根拠を照合します。読取上限は合成例 2 MiB、原票と各 replay はそれぞれ 8 MiB です。実行物を同一権限で置換できる相手に対する認証は提供しません。

全件一致したら、端末に一度だけ表示される 127.0.0.1 の専用 URL を専用の Firefox プロファイルで開きます。`--port` は省略時も自動選択です。URL を知るローカル利用者は全原本にアクセスできます。共有や同期を避け、端末の出力、閲覧履歴、画像、保存ファイルを非公開で管理してください。記録は起動中メモリに固定され、原本が交換されても変わりません。停止は端末で Ctrl+C。再開時は同じ原本と別に保管した pin で起動し、新しい URL から版を選び直します。古い専用 URL は失効します。

1. **現在** は選択条件の終端です。条件、版、成分、系列を指定し「表示する」を押します。版 1 は初期状態で、標本は版 2 〜 15 です。時点のリンクや前後の版、表の数値から移動できます。同じ起動中は選択を含む URL で再読込できます。リンクは Tab と Enter でも開けます。
2. **時間をたどる** で成分の点図を開きます。行は現在値、短期、中期、長期。横軸は版、縦軸は保存値です。点を選び、表の値・確信度・欠測、旧値の印と比較します。× は入力欠測で残る値もない点、○ は入力がなくても群に値が残る点、◆ は一部の入力で計算した点です。小さい符号付き値の拡大は目盛で示します。三群は毎周期更新し、時定数は 2 / 120 / 7200 秒です。潜在座標の更新間隔はこの画面で扱いません。
3. 版 13 の「進行の阻害」で delay の前後と優先度を見て「delay を受けた翌周期の圧力（版 14）」を開きます。版 14 の計画軸の緊急度・阻害・圧力・相対比重を、版 15 の「今回の評価用」と照合します。「根拠を読む」から seen の否定応答、翌周期の期待、重複した観測と初回の想起を追えます。発行時の候補へ移り、ブラウザの「戻る」で元の点に戻ります。管理者用の発行記録や栄養の実測まとめは終端で照合した情報です。
4. **比較実験** で左右の条件と版を指定します。自己予測の誤差を版 13 の通常・未校正と合成校正の仮定で比較すると差が保留されます。同じ版の校正仮定と栄養変更で価値の予測誤差を比べると、身体と安全の2軸での差を確認できます。ほかの6軸は未観測です。尺度・校正・比較軸がそろわない場合や入力を欠く場合は、数値の差を確定しません。
5. **本人の約束** で D と F を並べ、当時の期限と票を確認します。E から読める choice は受領版 5 の証拠で detour を選んだ記録です。後着の lee.assent は発生と受領の両時計を開いて確かめます。F と X はともに評価版 7 です。X は E から世界 1001 ms で読んだ別の点で、変更への同意が未着です。G では履行の根拠と、除外による既知の 0 を確認できます。
6. 「出典と再開点」でモデル、入力仕様、復元した版と終端の照合値を読みます。「原本を保存」で例、原票、各読取を個別に保存できます。各読取の `view_sha256` は JSON を Value として再直列化した照合値です。保存したファイルの SHA-256 は `manifest.json` の標準出力の欄と比べます。保存状態の本体は含みません。

### Firefox での再検証

`firefox` と `geckodriver` を PATH に置き、loopback を使用できる外部通信のない環境で実行します。専用単体は原本の生成前にも実行できます。実画面の検査は上記の `prepare` 後、同じ環境・実行物・証跡先で一度だけ実行します。

```sh
cargo test --locked --offline -p observer --bin emo-appraisal-observer --example verify_appraisal -- --nocapture
cargo run --locked --offline -p observer --example verify_appraisal -- verify
```

正式例と読取を再生成し、準備済みの原本、pin、実行物に照合します。通常入口での改変拒否、HTTP の異常な指定、作業用コピー交換後の表示、選択と履歴、広幅・狭幅の実画像、全42画面の可視表、10原本の実ダウンロードを検査します。再起動後は新しいプロファイルで旧認証経路の拒否、代表点と全保存内容を再確認します。

`verify/report.json` に結果と照合値、`verify/first` と `verify/restart` に操作と可視文字列の `actions.jsonl`、HTTP の結果、PNG と保存ファイルが残ります。`verify/first` の `forecast-result.png` と `narrow-forecast-result.png` では、発行の説明と価値誤差の見出しの間に両時計の7段階が並びます。`actions.jsonl` の `clock_layout` で要素の順と表示位置を照合できます。画像で長い ID と凡例、選択とフォーカス、表と比較の重なりや欠けを確認し、終了後に子プロセスと待受が残っていないことを確認してください。失敗時も既存の領域を上書きせず、新しい空の証跡先を割り当てて準備からやり直します。証拠は Git に含めません。

## Workspace の共有・想起と行為の結果をたどる

`emo-workspace-observer`（workspace-observer 1）は、確定した一つの合成生活史と、同じ原状態を再生した3条件をローカルの管理者が読む画面です。専用 DB から Rust の `workspace_snapshot` で一度資料を取得します。以後は資料と別に保管した SHA-256 で検証して開けます。起動時も閲覧中も、閲覧サーバーに DB やモデルは不要です。

全条件が **合成 REFERENCE_ONLY / NOT_QUALIFIED** です。主観的経験は **not_determined** です。2パスと想起遮断は研究専用で、各分岐の状態、経験信用、学習を合流しません。初回 LIVE には独立に資格確認した1パスの TRAINED_CORE が必要です。この画面は C15 の共有内容・自己推定・原本と C17 の利用・同時刻の一部を扱います。潜在状態全体、外部 worker の遅延と再起動、介入、因果検定、資格、出生・LIVE の判定は対象外です。

### 合成例の生成と権限設定は DB を変更する操作です

すでに通常の v2 原履歴と3条件の派生枝がそろっていれば、生成を省いて権限を確認します。使えるのは管理者が全対象と両校正資料を読む権限を持つ、ローカル Linux の専用 PostgreSQL 17.12 と専用 DB です。共有・本番・過去の試験・研究登録付きの DB は使いません。作成側のロールを `ws_owner`、DB 名を `wsdata` とした例です。

- 管理者本人が所有する環境で、port 5432、listen_addresses 空、unix_socket_directories には本人所有 0700 の実ディレクトリを一つ指定し、fsync・synchronous_commit・full_page_writes をすべて on にします。パスワード不要の Unix socket 認証はこの管理範囲内に限定します。
- 作業ツリーとビルド先の外に本人専用の新しい 0700 ディレクトリを用意します。以下の `/PRIVATE` と `/PRIVATE/socket` はそれぞれ実際の絶対パスに置き換えてください。接続設定・原資料・確認値をログや Git に残さないでください。
- 同じ checkout の直下、同じビルド先で、各コマンドの成功を確認しながら進めます。新しい DB を使う場合は `init` と `step` が原状態と世界に書き込み、`derive` が派生枝に書き込みます。既定の raw ストレージを使います。受信予約を有効にした DB、anchored、研究登録や v1 は対象外です。

```sh
umask 077
export EMO_WORKSPACE_PG_SOCKET=/PRIVATE/socket
export EMO_WORKSPACE_PG_DB=wsdata
export EMO_WORKSPACE_PG_READER=ws_reader
export EMO_DATABASE_URL="host=$EMO_WORKSPACE_PG_SOCKET port=5432 dbname=$EMO_WORKSPACE_PG_DB user=ws_owner"
cargo build --locked --offline -p reference-run --bin reference-run
cargo build --locked --offline -p emo-workspace-core --bin emo-workspace-core --example workspace_snapshot
bin="${CARGO_TARGET_DIR:-target}/debug"
"$bin/reference-run" init fit life
"$bin/reference-run" step fit life a
"$bin/reference-run" step fit life b
"$bin/reference-run" init hold life
"$bin/reference-run" step hold life a
"$bin/reference-run" step hold life b
"$bin/reference-run" init subject life
"$bin/reference-run" step subject life a
"$bin/reference-run" step subject life b
"$bin/emo-workspace-core" calibrate fit life 2 hold life 2 > /PRIVATE/calibration.json
"$bin/emo-workspace-core" derive subject life one-pass 5 --calibration /PRIVATE/calibration.json
"$bin/emo-workspace-core" derive subject life two-pass 5 --calibration /PRIVATE/calibration.json
"$bin/emo-workspace-core" derive subject life block-recall 5 --calibration /PRIVATE/calibration.json
unset EMO_DATABASE_URL
```

`calibrate` は別々の2履歴から、選択、受理、次の観測を読み取ります。未校正の例なら対象だけを生成し、`calibrate` を省き、各 `derive` と照合コマンドから `--calibration` とその値を外します。

次の SQL は同じ専用 DB で DB 管理者が実施する権限変更です。PUBLIC からの剥奪は他ロールにも影響します。読取役は非所有・非特権で、他ロールへの所属なしとし、public スキーマの CREATE、他の表への権限や書込権限を与えません。

```sql
CREATE ROLE ws_reader LOGIN;
ALTER ROLE ws_reader SET default_transaction_read_only = on;
REVOKE TEMPORARY ON DATABASE wsdata FROM PUBLIC;
GRANT USAGE ON SCHEMA emo_store, emo_reference_world TO ws_reader;
GRANT SELECT ON emo_store.agent_heads, emo_store.core_frames, emo_store.input_journal,
  emo_store.applied_inputs, emo_store.outbound_messages, emo_store.dispatch_claims,
  emo_store.dispatch_receipts, emo_reference_world.receipts TO ws_reader;
```

### 書込みを止め、読取役で照合・取得する

書込み・権限変更・スキーマ変更を停止し、準備済みトランザクションが残っていないことを確認します。複数接続で対象を照合するため、取得前後に head・writer・根拠を確認しても単一取引のスナップショットは保証できません。設定の変更や再起動も避け、以下の確認が終わるまで静止状態を保ちます。

**取得直前と取得終了後の2回、クラスタ管理者が全 socket 先を照合します。** PostgreSQL 17.12 の `unix_socket_directories` を読める既存の管理者（スーパーユーザーまたは `pg_read_all_settings` の権限を持つロール）が、指定した Unix socket から同じ DB に接続し、非公開の端末で次を実行します。DB や表の所有権だけではこの設定を読めません。`ws_reader` には追加権限を与えません。

以下は psql 17 で、取得と同じ `EMO_WORKSPACE_PG_SOCKET` を照合に使う例です。接続情報やパラメータをログに残さない環境で行います。

```sql
\getenv expected_socket EMO_WORKSPACE_PG_SOCKET
SELECT current_setting('unix_socket_directories') = $1
   AND inet_client_addr() IS NULL AND inet_server_addr() IS NULL
   AND current_setting('listen_addresses') = ''
   AND current_setting('port') = '5432' AS socket_ok
\bind :expected_socket
\g
\q
```

`socket_ok` が `t` の場合だけ進みます。`unix_socket_directories` の値全体が指定した単一の実パスと一致する必要があります。確認不能・不一致なら取得を中止し、取得後に判明した場合も資料を使用しません。取得中は管理者を含む他ロールの接続をすべて閉じます（待機中も含む）。

`workspace_snapshot` は接続前と取得の前後に、指定ディレクトリの実パス・本人所有・0700 と、その直下の `.s.PGSQL.5432` の種別・所有者を検査します。読取役で実際の Unix 接続、TCP 待受なし、ポート、版、永続化と読取専用の設定、権限を照合します。次の `recompute`、`verify`、`report-view` は任意の追加照合です。

```sh
export EMO_DATABASE_URL="host=$EMO_WORKSPACE_PG_SOCKET port=5432 dbname=$EMO_WORKSPACE_PG_DB user=$EMO_WORKSPACE_PG_READER"
"$bin/reference-run" recompute subject life 4
"$bin/emo-workspace-core" verify subject life two-pass 5 --calibration /PRIVATE/calibration.json
"$bin/emo-workspace-core" report-view subject life two-pass 4 --calibration /PRIVATE/calibration.json
unset EMO_DATABASE_URL
cargo run --locked --offline -p emo-workspace-core --example workspace_snapshot -- \
  --agent subject --branch life --through 5 --fit fit life 2 --heldout hold life 2 \
  --out /PRIVATE/session.json
```

管理者が上の `socket_ok` をもう一度確認して切断し、取得用の環境変数を解除します。

```sh
unset EMO_WORKSPACE_PG_SOCKET EMO_WORKSPACE_PG_DB EMO_WORKSPACE_PG_READER
```

- 取得には `EMO_WORKSPACE_PG_SOCKET`（ASCII 英数字と `_./-` だけの絶対実パス）、`EMO_WORKSPACE_PG_DB` と `EMO_WORKSPACE_PG_READER`（ASCII 英字か `_` で始まり英数字と `_` で計63字以内）を使います。既存資料から取得だけを行う場合も、上で示した3変数を設定します。
- 対象の個体・枝・要求は ASCII 英数字で始まり英数字と `_.:-` で計100字以内。`reference.init` で始まる通常の `emo.reference-run.v2` の版1から `--through`（1〜16）までを収録します。校正時は `--fit` と `--heldout` それぞれに個体・枝・選択版を指定し、各選択版の2版先までを同じ上限内で取得します。対象と両校正には別々の個体・枝の組が必要です。未校正は両方を省きます。
- 出力は新規 0600 の通常ファイル一つです。資料は末尾 LF 込み8 MiB 以内、個別原文は1 MiB 以内です。大きい場合は短い範囲で再取得します。成功時の標準出力の `bytes` は全長、`originals` は資料自体を除く原文の総数、`through` は収録上限です。**`sha256` の小文字64桁を資料とは別に安全に保管してください。** 後から資料自身で確認値を更新すると取り違えを検出できません。両方を書き換えられる相手に対する署名ではありません。

### 資料を起動し、版ごとの使い道をたどる

DB への接続情報を持たない端末で、別に保管した確認値を `WORKSPACE_SHA256` に設定し、同じ checkout から次を実行します。資料は本人が所有する 0700 ディレクトリ直下の単一の 0600 通常ファイルを実絶対パスで指定します。リンクは使えません。

```sh
cargo run --locked --offline -p observer --bin emo-workspace-observer -- \
  --source /PRIVATE/session.json --source-sha256 "$WORKSPACE_SHA256" --port 0
```

取得時には原状態と派生の全版を再計算し、起動時には別保管の確認値と厳密な JSON、原文、各版の関係、共有・使用、推定と結果を照合します。Core の復元は取得時だけです。全件を確認後に端末に一度表示される 127.0.0.1 の管理用 URL を、同期のない専用 Firefox プロファイルで開きます。ポートは省略時も自動です。管理用 URL を知るローカル利用者は全原本を取得できます。端末・閲覧履歴・画像・保存先を私有領域に限定し、URL を共有しないでください。

1. **現在** は収録上限です。**時間をたどる** で原版を選び、条件・回・注目する枠の種類や処理を選んで「表示する」を押します。前後の版、条件や回のリンク、再読込やブラウザの戻る操作でも選択をたどれます。Tab と Enter でも移動できます。同じ時刻の選択版と受理版は別々です。経過時間、原入力、経験信用は各版で一度だけ数えます。
2. **比較実験** は同じ原版を再生した3列です。例の版4で `recall`、`prediction`、`action` に注目します。過去の `result.a` を検索し、TwoPass の2回目だけが想起を再共有する経路を追えます。次回見積り 898 と再考の推薦は未送信です。原意図 `action.b` と受理は元の生活史で確かめます。OnePass に2回目はなく、BlockRecall でも記憶検索は残ります。
3. **入力順と行き先** で枠番号（0始まり）と実際の使用先を往復します。回は1始まりです。共有可能先と未実行の処理は、使った枠や局所入力と区別します。入力一式と出力から同版の `blobs` に移動できます。検索欄には行為・入力 ID や完全な SHA-256 を入力します。同じ ID や内容が校正履歴や複数の処理にあるときは、版と所属ごとに選びます。
4. **行為前の自己予測** では発行と受理を区別します。例の版2では30秒後の予測が 899。版3で結果を受理しても誤差はまだ出ません。後続版へのリンクから版4の「前回発行と今回の観測」を見ると初めて誤差 0 を確認できます。観測なし、予測値なし、受理前は別の状態です。限定自己推定は最終回の観測に基づく言語用の読出しで、発話や worker への送信原文は未収録です。
5. **原本一覧** は後続版・校正元を含む全期間の索引です。「全文」で該当する原文を開き、「保存」で元の全バイトを個別に保存します。限定投影は読出し時に再構成した通常の `report-view` の整形 JSON と末尾 LF です。表示の折返しや表の抜粋をコピーする代わりに保存リンクを使い、`sha256sum` と `wc -c` で確認します。保存バイトの SHA-256、派生の親に使う H(frame)、H(blob) は別の欄です。H は JSON を Value 化して再出力した場合の SHA-256 です。
6. 端末で Ctrl+C を押して停止します。起動中は検査済みの全バイトをメモリに固定します。再開時は同じ資料と別保管の確認値で再検証し、新しい URL から版・条件・回を選び直します。以前の URL は失効します。

### 単体検査

```sh
cargo test --locked --offline -p emo-workspace-core --example workspace_snapshot -- --nocapture
cargo test --locked --offline -p observer --bin emo-workspace-observer --example verify_workspace -- --nocapture
```

### Workspace の実検査（専用の新しい試験環境に限る）

運用中の DB からの収録や閲覧とは別の手順です。既存データ・モデル・研究環境の設定を渡さず、Linux の本人 UID（非 root）、umask 077、外部通信を絶った loopback のみのネットワークで行います。Rust 1.100.1、PostgreSQL 17.12 の EMO_PG17_BIN（initdb、pg_ctl、postgres を含む実ディレクトリの絶対パス）、PATH に Firefox 161.0.1 と geckodriver 0.37.1 が必要です。専用の CARGO_TARGET_DIR と同じ SSD 上でリポジトリ・target の外に空で本人専用の 0700 ディレクトリを新設し EMO_WORKSPACE_PROOF_ROOT に実絶対パスで指定します。EMO_WORKSPACE_TEST_SOCKET には当回専用の別の空の 0700 ディレクトリを短い実絶対パスで指定します（ASCII 英数字と / _ . - のみ、例 /tmp/emo-ws-XXXXXX を mktemp -d で作成）。全検査列で新しい証拠先を使います。

```sh
cargo build --locked --offline -p reference-run --bin reference-run
cargo build --locked --offline -p emo-workspace-core --bin emo-workspace-core --example workspace_snapshot
cargo build --locked --offline -p observer --bin emo-workspace-observer --example verify_workspace
cargo run --locked --offline -p observer --example verify_workspace -- prepare
cargo run --locked --offline -p observer --example verify_workspace -- verify
```

prepare は証拠先の pgdata で初期化・生成・読取権限設定を行います。A は校正あり5版、B は未校正の claim 停止6版、C は A の先頭2版です。独立採取した原本、CLI 応答、読取前後の論理内容と取得ファイルを照合し DB を停止します。verify は同じ証拠先で DB 停止と実行物・原本の一致を確認し、通常サーバーと新しい Firefox を起動して検査します。prepare/ と manifest.json に取得・照合の根拠、verify/ に拒否・操作・再開、PNG、実ダウンロード、report.json を保存します。出力先全体を非公開で保持し、実行物の独立コピー・コマンドログとともに別途照合してください。失敗・中断時も既存の証拠を上書きせず当回の pgdata とブラウザ・サーバーの停止、子・待受の残存を確認します。アーカイブや private URL を公開しないでください。
