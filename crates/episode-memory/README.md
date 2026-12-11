# 合成生活の出所付きエピソード記憶

`episode-memory` が対象にするのは PostgreSQL 17 の `reference-run` に登録された一つの個体・生活分岐・実験run。観察した行為結果、聞き取った発話、発話中の未検証の主張、自己モデルによる推論、事前に試算した結果、想起、後日の反省を、原資料と利用可能になった時点に結び付ける。C-060、VAL-007 C06 の参照実装。意味検索・忘却・学習済みCoreの資格確認はこの限定プロファイルとは別の要件である。

## 準備

リポジトリのルートから以下を実行する。専用のローカルUnixソケットDBを `EMO_DATABASE_URL` へ指定する。起動するプロセスには担当ログインの接続設定だけを渡す。

```sh
cargo build --locked -p episode-memory -p reference-run -p emo-workspace-core -p emo-post-reflection --bins
cargo build --locked -p observer --bin emo-observer --example verify_episode_screen
cargo test --locked -p episode-memory
reference-run init resident life
```

所有者が既存の `crates/observer/annotation/install.sql` と `crates/post-reflection/sql/install.sql` を適用し、反省の登録者・生成者・観測専用・注釈者をそれぞれの手順で登録する。元の参照・検証権限を持つ信頼済みの登録者が `capture` と `credit` を実行する。下記は既存のDB所有者が用意した、他に権限のない4つの別々のLOGINに対する設定例。

```sh
psql -X -v ON_ERROR_STOP=1 "$EMO_DATABASE_URL" -f crates/episode-memory/sql/install.sql
psql -X -v ON_ERROR_STOP=1 "$EMO_DATABASE_URL" \
  -v agent=resident -v branch=life -v run=episode-study \
  -v actor=actor -v publisher=publisher -v speaker=speaker -v receiver=receiver \
  -f crates/episode-memory/sql/enroll.sql
psql -X -v ON_ERROR_STOP=1 "$EMO_DATABASE_URL" -v login=obs -f crates/episode-memory/sql/observe.sql
```

| 実行主体 | 通常の操作 |
|---|---|
| 元の生活を動かすCore | `reference-run step resident life visit.1`、`reference-run resume resident life`、`emo-workspace-core derive resident life one-pass 3`。Coreの1回の実測・台帳への適用が唯一の結果信用入口。 |
| 合成の公開部屋に登録された話者 | `episode-memory speak room.1 'I believe the action succeeded.'`。受信者、受信時の元frame、DB時刻、配送順を個別に保存。同じIDの内容差は拒否。 |
| 原資料の登録者 | `episode-memory capture resident life episode-study 1 --imagine avoid-loss --imagine recover` は選択前の同一観測に仮想の身体則を適用。比較用の質問を指定しない `capture` は聞き取り、適用済み結果、その後の実際の自己処理、受理済みの自己申告、生成済みの反省を取り込む。各版のWorkspaceを先にderiveする。過去の観測を後から取り込むと、利用可能版は取込時点になる。 |
| 本人の読出し | `episode-memory history 2` でID/取込順を取得。`episode-memory read ID 2 --through ORD` でその時点に解決できる1件を読む。`episode-memory recall recall.1 room.1 2 ORD` で上限8件の同じ手掛かりの観測と主張を取得し、当時の命題、元ID、由来、digestを新たな想起として保存。 |
| 限定言語入力を読む本人／信頼済み発行担当 | `episode-memory material 3` で現行報告投影・言語入力・使用される原記憶を読む。発行担当が `episode-memory report 3 --llama-completion "$EMO_LLAMA_COMPLETION" --model "$EMO_VERBAL_MODEL"` を実行する。保存した候補と、実生成文中の根拠付き自己推定だけを切り出した私有宛ての提案を区別する。選択できる区間がない場合は提案0。 |
| 私有受信先 | 別プロセスの `episode-memory inbox` で提案一覧を読み、`episode-memory inbox REPORT_ID` で選択済みの文を受け取る。その後の `capture` が受領済み報告を、本人が実際に発行した行為として記憶する。 |
| 信用の監査 | `episode-memory credit resident life 3` が当時の元frameを再計算し、保存済み台帳の元記録、測定軸・元イベント・方法・所有Outcomeを出力。 |
| 観察者 | 既存の `emo-observer --agent resident --branch life` を通常の `EMO_REFLECTION_READER`、`EMO_REFLECTION_PASSWORD`、`EMO_REFLECTION_RUN` とともに起動し、「振り返りと注釈」の本人エピソード欄を開く。全行の検索対象は固定された個体版とUTCの両方で決まる。 |

反省には同じ生活の後日の版が必要。例えば版5まで進めてWorkspaceをderiveし、元の登録者で `emo-post-reflection prepare resident life episode-study 3 5`、別の生成者で `emo-post-reflection produce`、それから登録者で `episode-memory capture resident life episode-study 5` を実行する。反省入力に使った当時の版・実行された行為・根拠は既存の反省スキーマから照合できる。

PGを停止して起動後も同じIDと版・取込順で読める。古い版の初回取込から、過去に存在したことにして言語入力を追加することはできない。同じ想起の再開は同じIDと検索条件、新しく想起する場合は新しいIDを使う。アプリケーションは当時の再計算と既知の出所確認を担当し、元の生活は既存のCoreが確定する。

### 異なる時点にまたがる想起

`recall ID CUE SOURCE_REV THROUGH` の `SOURCE_REV` と `THROUGH` は検索対象の上限。出力の `frame_sha256` はその元の版、`available_frame` は実際に想起を記録した版のSHA-256。`source_ms` と `available_ms` はそれぞれのフレームの個体時刻。`available_ordinal` はこの新規行自身の実際の取込順。同じIDと同じ条件の再試行は保存済みの原本を返す。別のIDで同じ手掛かりを後で想起した場合は、新しい取込順を持つ別の経験になる。

既設のR1データベースには所有者が `psql -X -v ON_ERROR_STOP=1 "$EMO_DATABASE_URL" -f crates/episode-memory/sql/recall_v2.sql` を適用する。新規DBでは通常の `install.sql` が実行する。旧行とそのdigestは保存時のまま保持する。本人の `episode-memory lineage ID REV --through ORD` と履歴の `recall_lineage`、観察画面の明細で、原本と照合した2つのフレームを調べられる。`legacy_same_frame` は元の版と取込版が一致した旧形式。`legacy_admission_hash_in_source_field` は旧形式の元フレーム欄に取込版のSHAが入った履歴で、`read` と同一ID再試行は診断を標準エラーに出して原本を返す。旧記録の原資料を確かめる場合は診断の `source` を使う。`inconsistent` は形式で説明できない矛盾で、通常の想起としての再利用を拒否する。

### C06 の元フレームと結果信用を再現する

リポジトリのルートで、一般ユーザーが以下の Bash ブロックを実行する。固定したRust toolchain、Cargo依存パッケージ、Cリンカー、PostgreSQL 17の `initdb`・`pg_ctl`・`psql`、jq 1.6以上を使う。自分だけが入れる一時ディレクトリに新規クラスタを作り、Unixソケットだけで接続する。終了時に停止し、JSONとDBを表示されたディレクトリに残す。既存の生活DBへの接続情報は使わない。

```bash
set -euo pipefail
umask 077
target=${C06_TARGET_DIR:-target}
cargo build --locked --target-dir "$target" -p episode-memory -p reference-run -p emo-workspace-core --bins
ep="$target/debug/episode-memory"
core="$target/debug/reference-run"
ws="$target/debug/emo-workspace-core"
out=$(mktemp -d)
printf 'C06 %s\n' "$out"
initdb -D "$out/db" -U c06_owner -A trust --no-locale -E UTF8 > "$out/init.log"
pg_ctl -D "$out/db" -l "$out/postgres.log" -o "-k $out -p 55461 -c listen_addresses=''" -w start
trap 'pg_ctl -D "$out/db" -m fast -w stop' EXIT
owner="host=$out port=55461 dbname=postgres user=c06_owner"
export EMO_DATABASE_URL="$owner"
sql() { psql -XqAt -v ON_ERROR_STOP=1 -d "$owner" "$@"; }
actor() { EMO_DATABASE_URL="host=$out port=55461 dbname=postgres user=c06_actor" "$ep" "$@"; }
capture() { "$ep" capture resident life episode-study "$@"; }
"$core" init resident life > "$out/genesis.json"
sql -c 'CREATE ROLE c06_actor LOGIN; CREATE ROLE c06_pub LOGIN; CREATE ROLE c06_talker LOGIN; CREATE ROLE c06_listener LOGIN'
for script in crates/observer/annotation/install.sql crates/post-reflection/sql/install.sql crates/episode-memory/sql/install.sql; do
  sql -f "$script"
done
sql -v agent=resident -v branch=life -v run=episode-study -v actor=c06_actor \
    -v publisher=c06_pub -v speaker=c06_talker -v receiver=c06_listener -f crates/episode-memory/sql/enroll.sql

"$ws" derive resident life one-pass 1 > "$out/ws1.json"
capture 1 --imagine avoid-loss --imagine recover > "$out/imagine.json"
EMO_DATABASE_URL="host=$out port=55461 dbname=postgres user=c06_talker" \
  "$ep" speak room.1 'I say that resident lost energy, a change of minus one.'
capture 1 > "$out/heard.json"
"$core" step resident life visit.1 --stop-after effect > "$out/effect.json"
"$ws" derive resident life one-pass 2 > "$out/ws2.json"
capture 2 > "$out/capture2.json"
actor history 2 > "$out/early.json"
cutoff=$(jq -er 'map(.ordinal)|max' "$out/early.json")
"$ep" credit resident life 2 > "$out/before.json"
"$core" resume resident life > "$out/applied.json"
"$ws" derive resident life one-pass 3 > "$out/ws3.json"
capture 3 > "$out/capture3.json"
"$ep" credit resident life 3 > "$out/actual.json"
"$core" step resident life visit.2 > "$out/later.json"
"$ep" credit resident life 5 > "$out/credit5.before"
actor recall later.1 room.1 2 "$cutoff" > "$out/recall.json"
actor recall later.1 room.1 2 "$cutoff" > "$out/retry.json"
cmp "$out/recall.json" "$out/retry.json"
actor lineage later.1 5 > "$out/lineage.json"
"$ep" credit resident life 5 > "$out/credit5.after"
cmp "$out/credit5.before" "$out/credit5.after"
sql -c "SELECT jsonb_object_agg(revision,jsonb_build_object('sha',encode(sha256(state_bytes),'hex'),'stored',encode(state_digest,'hex'),'ms',convert_from(state_bytes,'UTF8')::jsonb->'sim_ms')) FROM emo_store.core_frames WHERE (agent_id,branch_id)=('resident','life') AND revision IN (2,5)" > "$out/frames.json"
actor history 5 > "$out/history.json"
jq -e --slurpfile f "$out/frames.json" --slurpfile r "$out/recall.json" --slurpfile h "$out/history.json" '
  .status=="verified_two_frames" and .source.revision==2 and .admission.revision==5
  and .source.sim_ms==30000 and .admission.sim_ms==60000
  and .source.sim_ms==$f[0]["2"].ms and .admission.sim_ms==$f[0]["5"].ms
  and $f[0]["2"].sha==$f[0]["2"].stored and $f[0]["5"].sha==$f[0]["5"].stored
  and .source.frame_sha256==$f[0]["2"].sha and .admission.frame_sha256==$f[0]["5"].sha
  and .source.frame_sha256!=.admission.frame_sha256 and .source.frame_sha256==$r[0].frame_sha256
  and .admission.frame_sha256==$r[0].available_frame and .admission.ordinal==$r[0].available_ordinal
  and .admission.ordinal>$r[0].cutoff and ([$h[0][]|select(.id=="later.1")|.ordinal]==[.admission.ordinal])
  and ([$h[0][].episode.kind]|unique)==["asserted","inferred","observed","recalled","simulated"]
  and ([$r[0].matched[]|{id,digest}] - [$h[0][]|{id,digest:.sha256}])==[]
  and ([$r[0].matched[].kind]|sort)==["asserted","observed"]
  and ([$r[0].matched[]|select(.kind=="asserted")|.claim.verification_status]==["unverified"])
' "$out/lineage.json"
jq -e --slurpfile b "$out/before.json" '
  $b[0].credited==0 and .credited==1 and (.measurement_owners|length)==1
  and .journal[0].record.provenance=="Observed" and .journal[0].record.event_ids==["result.visit.1"]
  and .journal[0].record.measurements[0].value == -1 and .measurement_owners[0][1]=="outcome.visit.1"
' "$out/actual.json"
cat "$out/lineage.json"
```

二つの `true` は、聞いた事実と話者の未確認の主張をたどる想起が元の第2版と取込時の第5版に結び付いたこと、および最初の行為の実測だけが第3版で信用を得たことを表す。第5版には別の行為結果もあるので、当時の台帳全体を想起の前後で比較する。発話生成、私有受領、反省、注釈をDBと観察サービスの再起動前後に実Firefoxから確認した試行、および旧データ移行の測定値は[正式なC06試行記録](../../docs/ai-dev/implementation/acceptance-runs/C06-reference.json)にある。
