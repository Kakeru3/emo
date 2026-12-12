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

初期 revision は 1。各正常な step で選択 frame と結果 frame が一つずつ増える。T06a の選択 frame と outbox は同一 DB 取引で確定する。結果 frame で結果入力の適用と状態を一括確定する。JSON の `emo.reference-run.v2` envelope は元 frame の SHA-256、入力・要求・出力 ID、論理時刻、未解決 intent、選択トレース、参照状態の要約を含む。`core_postcard_hex` は postcard 1.1.3 の完全な ReferenceCore を hex 化したもの。固定された struct・enum 順序と BTree の順序を使い、別個の SHA-256、版、再符号化、scope、Core revision、論理時刻を復元時に照合する。既存 v1 の入力、フィールド順、Core の enum 順序は既存の履歴再計算で保持する。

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
cargo test --locked -p reference-run -- --ignored
```

設計は [C-050・C-053・C-057](../../docs/02_affective_core.md)、[INT-009 と実行不確実性](../../docs/09_interfaces_and_invariants.md)、[T06a の保存契約](../persistence/README.md)、[T02b の参照採点](../value-formation/README.md)を参照。

## 保存済み v1 と継続時の符号化

新規の初期化・選択・結果は `emo.reference-run.v2` を発行する。値形成 Core の `ValueState.learned_weights` と `SelectionTrace.choice.previous_weights` を binary32 から binary64 に正確に拡幅し、JSON のオブジェクトキーを各投影の内側で辞書順に固定する。Core の postcard、入力、操作、receipt の表現は共通。

旧 v1 は Cargo の機能統合によって、上記の2配列に binary32 の最短小数を使う履歴と、拡幅した binary64 の最短小数を使う履歴がある。`recompute` は直前の Core、元フレーム digest、耐久化した入力から選択または結果を実行し、同じ型付きの計算結果を2通りに符号化する。元のバイト列および SHA-256 と両方一致したときだけ成功する。v2 が受け付ける表現は1通り。過去の `inspect` は保存時の情報を表示し、新規の step と resume は現在の親フレームを再計算してから進める。どちらの v1 履歴からでも、次の v2 が実際に読んだ v1 の digest を保持する。

単独ビルドは `cargo test --locked -p reference-run`、Observer との統合時は `cargo test --locked -p reference-run -p observer` で検査する。別の旧 writer で保存した2履歴の revision 41〜43 の digest を回帰試験に固定している。使い捨ての PostgreSQL Unix socket を `EMO_TEST_DATABASE_URL` に指定し、`cargo test --locked -p reference-run -- --ignored --test-threads=1` で再起動・偽投影・後続書き込みの検査を実行できる。

T06c の入力照合は fixture 専用の producer 契約に従う。選択では親 frame に保存した身体観測から `Observation`、結果では親の確定 intent から `Receipt::expected` を生成し、旧・新 writer が使う型付き JSON writer で符号化する。入力行の payload と SHA-256、scope と record ID、world/stream の ID・起動世代・sequence を全て照合する。outbox の intent payload・digest・元 revision を照合し、settled の実測には同一操作を claim した後の正確な dispatch receipt を求める。選択の PENDING/UNKNOWN は後続 receipt がなくても検証できる。保存値の `inspect` も、この資料照合を通したうえで当時の投影を表示する。frame 内の固定済み v1/v2 表現は維持し、入力 digest は確定済みの親状態と typed wire 契約から検証のたびに独立計算する。

書込みコマンドが成功として返す frame は、対象の確定 revision を指定して、親・入力・生成トレース・保存バイト列まで再計算する。完了済み request の再送は、その request 自身の結果 revision を照合する。既存 scope の init、進行のない resume、中断位置で返す選択・結果にも同じ規則を用いる。inspect は保存当時の投影を表示する。参照用の scope と request は1〜100文字の ASCII 識別子で、先頭に英数字、後続には英数字と `_.:-` を使用できる。通常発行、フレーム再計算、outbox 内の request は同じ検査を通す。recompute が検証する範囲は指定 revision に入る1遷移であり、履歴全体を照合する場合は各 revision を順に指定する。

## T07i　採用済みの研究用予測を次の行動に使う

`research-init` は、`emo-online-head` の **別commitで明示採用された** エネルギー差予測を、同じ個体の新しい研究分岐に結び付ける。採用前後の実artifactを同じ行為候補・当時の身体・前回Coreで実行する。実際の `step` は採用後の予測を入力に C-050 の評価を一度確定し、選択と予測をPostgreSQLに保存してから外部の参照worldで操作を行う。過去の重みでの比較は独立したCoreコピー上で行い、追体験や追加信用を生成しない。

### 既存の学習台帳で実行する

初めに、`crates/online-head/README.md` のローカル手順で、本人の新規実測、別個体の過去資料、さらに別個体の留保資料から実際に `train` し、`decide … --allow-research` で研究用に明示採用した台帳を用意する。元のPG資料を読めるUnixソケット接続を `EMO_DATABASE_URL` に設定する。下の例ではfresh系列のagent IDを `resident` とする。二つの環境変数は運用者が信頼するローカルのパスを明示する。プロバイダの正確なバイナリは元台帳のgenesisで固定されている。

```sh
cargo build --release --locked -p reference-run -p emo-online-head
export EMO_RESEARCH_JOURNAL=/absolute/path/to/adopted-journal
export EMO_RESEARCH_PROVIDER=/absolute/path/to/original/reference-run
r=target/release/reference-run
"$r" research-init resident research-standard standard
"$r" step resident research-standard visit.1
"$r" step resident research-standard visit.2
"$r" inspect resident research-standard 2
"$r" recompute resident research-standard 3
"$r" resume resident research-standard
```

`research-init resident research-deficit half-deficit` は同じ個体の独立した新分岐を作る。初期条件は通常の900または不足域の中点400に固定し、行動・結果・モデル係数・初期energyを任意指定する引数はない。研究分岐の論理時計は読み取った学習台帳の確定時刻から開始し、選択はその後の時点になる。元系列の身体、C-057の信用、過去の行動履歴を新分岐の経験として複製しない。

### 新しい専用DBで採用済み台帳を作る例

次のコマンドはローカルの空の専用DB、空きディレクトリ、上でビルドしたCLI、jqを使う。元の実行ファイルを後からリビルドしても台帳のpinを保てるよう、そのバイナリをデータと一緒に保存する。

```bash
art=$(mktemp -d)
cp target/release/reference-run "$art/provider"
export EMO_RESEARCH_PROVIDER="$art/provider"
export EMO_RESEARCH_JOURNAL="$art/head"
p=$EMO_RESEARCH_PROVIDER
h=target/release/emo-online-head
for pair in resident:2 archive:21 evaluation:21; do
  agent=${pair%:*}
  "$p" init "$agent" life >/dev/null
  for i in $(seq "${pair#*:}"); do "$p" step "$agent" life "t$i" >/dev/null; done
done
journal() { "$h" "$EMO_RESEARCH_JOURNAL" "$@"; }
journal init "$p" resident life archive life evaluation life
for role in replay heldout; do
  for rev in 2 3 42 43; do journal import "$p" "$role" "$rev" 0 >/dev/null; done
done
for rev in 2 3 4 5; do journal import "$p" fresh "$rev" "$((rev / 2 * 30000))" >/dev/null; done
journal train 60000 12 > "$art/candidate.json"
journal decide "$(jq -er .candidate "$art/candidate.json")" "$(jq -er .active "$art/candidate.json")" 60000 13 --allow-research
journal verify --provider "$p"
target/release/reference-run research-init resident research-deficit half-deficit
target/release/reference-run step resident research-deficit visit.1
target/release/reference-run step resident research-deficit visit.2
target/release/reference-run recompute resident research-deficit 5
```

この資料は留保の各行為につき1実測。手続上の採用条件を通ったモデルにも、ごく限られた裏付けしかない。APIは生成した任意の重みを受け付けず、指定台帳の独立した採否commit、入力特徴の順序、実artifact、元の三系列の実測を再照合する。開始時には台帳の `.writer` を含めて保存しておく。

### 単位と結果の読み方

headが返すのは、同じ合成worldで行為を実行して次の受領証を得るまでのエネルギー差。energyの範囲は0～1000。旧fixtureの `unit-energy` が記録する単位差を、C-050の正規化済み `body_balance` と区別する。この研究分岐では、既存の対応 `nutrition_fraction = energy / 1000` と `body-life::physiology::body_outcome` を使う。予測時は現在のenergyと「現在値＋headの予測差」、結果時は本人の受領証の前後実測を入れる。導出値は `0.6 × max(0,(0.8−n)/0.8)²` の前後の減少量で、疲労は両時点とも欠測とする。現実の食事・疲労・健康への換算を提供するものではない。

`snapshot.research` には両head、各候補の物理予測と8軸の `Option`、学習資料の識別子、親フレームと場面のhash、実際の留保件数・誤差がある。候補ごとの他7軸は `null`。既存の加法的な採点器には、欠測軸を両候補とも寄与0として渡し、重みの再正規化を行わない。推定された不確実性は未校正。この参照比較ではその罰則を両候補とも省略する。中断操作はない。標準初期値の付近では両候補の予測結果が不足域の外なので、異なる物理予測から同じ身体点が得られる。全候補が同点なら従来どおり入力順 `recover, avoid-loss`。選択と実測で確定するまで信用は増えない。未選択候補は反実仮想として保持し、教師を割り当てない。

同一リクエストの再試行、確定済みの世界受領証の照合、未確認の操作の扱いは従来の安全な搬送手順に従う。未実行の可能性が残る発行済み操作は未解決のまま表示し、自動再送しない。冷再計算は固定した元台帳のprefixをプロバイダ・元DB・元headに照合し、研究分岐の全先行遷移を再計算する。台帳への後の追記は過去に発行した予測を変えない。入力資料が失われるか不一致なら研究分岐の次の操作を停止する。全履歴の再計算時間、学習後の新たなheadの再採用、LIVE・Minecraft・C-030モデル資格はこの実装の範囲外。

### Recovering an interrupted genesis

The first research enrollment uses a new branch. Initialization checks the scoped fixture register while holding the branch writer lock. If ordinary initialization stopped after creating its sequence-zero, energy-900 register, retry `init AGENT BRANCH`. Both research scenes preserve that ordinary origin. If the enrollment input transaction failed, the research register rolls back with its pending initialization.

A durably recorded `research.enrollment` fixes the scene, individual, branch, original source and exact training journal prefix. With the original provider and journal configured, `resume AGENT BRANCH` or the matching `research-init` can finish revision 1. This covers interruptions before the world transaction committed and after the register became durable. A completed retry returns the verified existing frame. With neither a frame nor a pending research enrollment, `resume` leaves initialization to the original explicit command.

If a historical database already contains a pending enrollment and a contradictory register, recovery reports the discrepancy and preserves both original facts. An initializer cannot overwrite either record. Keep the conflicting branch for investigation and use a separate new branch for a fresh experiment.

For a new dedicated PostgreSQL database, `reference-run init AGENT BRANCH --frame-storage anchored-v1` chooses exact one-hop frame storage. Subsequent step, inspect, recompute and resume commands use the installed profile automatically. Omitting the flag on a new database retains the original raw storage. Scope, grants, compatibility with SQL readers and the measurement procedure are documented in the [state-store operator guide](../persistence/README.md#exact-frame-storage-profiles).

## C18 合成実験での同一個体の結果信用と予測候補

`credit` は専用の `emo.reference-credit-head-cycle.v1` 形式を使う
`REFERENCE_ONLY` 実験。通常の CLI、既存の研究分岐、学習済みモデルの資格には変更を加えない。
Rust と PostgreSQL 17 の `initdb`、`pg_ctl` を使える一般ユーザーで実行する。

```sh
cargo test --locked -p reference-run --test credit
EMO_C18_PG_BIN=/path/to/postgresql-17/bin cargo run --locked -p reference-run --example c18-credit -- prove
```

実行ごとに `/tmp` に専用クラスタと私有の Unix ソケットを作り、TCP で待ち受けない。
既存の DB 接続指定を使わない。検証終了後にクラスタを停止・削除し、標準出力の
`evidence=` に示す別ディレクトリに証拠を残す。保存先の親は既定で `/tmp`。
`EMO_C18_OUTPUT` で作業ツリー外の既存ディレクトリを指定できる。

### 実験手順と保存単位

1. 別の合成個体 2 名で通常の `Run` を 21 行為ずつ完了する。`Profile::experiment`
   の既定名は `archive` と `validation`、分岐は `life`。両履歴の先頭から
   revision 43 までを再検証し、各 2 組の選択と実測を replay と留保に分ける。
   `Resident::open` に元の `Profile` と専用 DB のローカル接続を渡す。
   開始時に時刻列、測定方法、帰属先、モデル、過去資料を固定する。
2. `resident.prepare()?.commit()?` が入力を適用し、発行時だけ一回限りの
   `Claim` を返す。そこで `claim.apply()?` すると世界が別取引で変化し、
   世界の受領証が残る。`complete()` まで繰り返す。選択には身体と安全の
   合成 Q と文脈圧を使用する。未採用の予測 head は同じ選択を旧モデルで予測し、
   行為後の照合まで発行時の入力と版を保つ。発行・結果資料の番号、PG revision、
   head 内の各イベントの revision はそれぞれ別に記録する。
3. 身体の教師は本人による観測で帰属が確かめられた栄養不足の減少量。
   energy を 1000 で割り、疲労は欠測とする。head の教師は照合済みの
   物理的な energy の増減量。測定不能、因果イベントなし、確信度ゼロには教師を与えない。
   確信度 0.25 の身体測定は、物理的な前後値を独立に確認できる例。
   別名での再配信後、実行器の確認と本人が選んだ活動の成立が揃ったときに
   agency 軸だけを追補する。再検討は一つの観測を二回読み直す台帳の試験。
4. 入力の先行保存と世界側の処理を分け、適用済み参照、意図、Core の postcard、
   head の全状態、学習記録を一つの `Store::commit` で確定する。再開時は
   全履歴を原資料と再照合して保存済みバイトを読み戻す。取得済みの操作権限は再発行しない。
   未確認の操作には対応する受領証が必要で、存在しない場合は未解決のまま残る。
   学習候補は保留し、次の境界で研究採用を要求せず棄却する。

### 証拠と限界

`continuous.jsonl` と `recovered.jsonl` は同一の予定を別 DB で実行した各サイクルの
入力、判断、適用軸、時計、キュー、候補、更新記録。前者は連続実行、後者は
未確認、ロールバック後の未適用入力、候補保留の各時点で PG とプロセスを再起動する。
`*-hashes.json` は全フレーム SHA-256、`*-world.jsonl` は観測者が後から取り出した
世界の原受領証。`observer.json` は観測者専用の注釈。個体には渡さない。
`permutation` と `*-mapped.json` は名前と ID の置換、`zero` は測定値 0 のみの
更新試行、`edge` は非ゼロ、欠測、実測 0 の順で履歴を確認する例。
`rollback.json` と `negative.json` に重複、衝突、未送信操作の再開等の結果を残す。

この検査は対照可能な短い合成履歴に限る。二回の再検討から Workspace の複数パスの
効果は判断しない。長期的な選択の偏り、達成の一般的な因果推定、主観性、学習済み
モデルの採用、Minecraft や LIVE の適格性、受入一覧の合否は評価していない。

## C18 の追加試験で注釈と根拠を追跡する

`c18-evidence` は同じ `REFERENCE_ONLY` 形式を使う独立した合成試験。
一般ユーザーで PostgreSQL 17 の `initdb`、`pg_ctl`、`psql` を用意し、
リポジトリのルートから実行する。

```sh
cargo test --locked -p reference-run --test credit_evidence -- --nocapture
export EMO_C18_PG_BIN=/path/to/postgresql-17/bin
export EMO_C18_OUTPUT="$(mktemp -d)"
cargo run --locked -p reference-run --example c18-evidence -- prove
```

実行ごとに `/tmp` の私有 Unix ソケットで専用クラスタを起動し、TCP を無効にする。
既存 DB は使用しない。入力予定と各個体・分岐を `plans.json` に事前保存する。
実行後の `evidence=` が示すディレクトリに生データと `summary.json` を残す。
保存先の親は作業ツリー外の既存ディレクトリを指定でき、省略時は `/tmp`。
成功時には専用クラスタを停止・削除する。

- `noted` と `control` は別 DB で同じ個体・予定を走らせる。各 DB の replay と
  留保の履歴は別個体で各 21 行為。主系列は 1100 ms の確定版を T11a の SQL に
  登録し、制限付き LOGIN で注釈・訂正を追記する。誤った分岐とダイジェストを
  拒否し、再起動して再読する。両系列を 1300 ms の未確認後、600000 ms の
  比重更新後、全行為の完了後にそれぞれ停止し、PG とプロセスを再起動する。
  入力、保存状態、世界効果、学習結果が対照と一致するかを全版で確認する。
- 主系列の 60000 ms では同じ行為を帰属不能のまま閉じる。本人には前後値だけが
  見え、世界側では効果を一度確認する。未確認が先行するので head は Tick 後に
  先行教師だけで Train する。`early` は 59999 ms で閉じて次の選択で訓練し、
  `gapless` はこの行為の先行未確認を省いて Gap 後に訓練する。各候補の棄却まで追う。
- 比重は待ち 20 件の 599000、599999、600000 ms と、次の待ち 19 件の
  1200000 ms、20 件目の 1201000 ms を追う。更新後の別名再送と agency 追補も検査する。
  `gate` は更新と同時の選択、次の選択を比べる。`fast` と `slow` は同じ実測の間隔を変え、
  `absent` は 2 回目の実測ゼロを欠測にする。履歴 EMA と比重試行の時計を分けて検算する。
- `names` は候補名、`places` は対象を UUID 形式の別名に置き換える。
  各々を元の位置に対応させた `mapped.jsonl` で得点・選択・予測・信用・対象別履歴を比較する。
  ここでの名称は候補と合成の場所に限る。

各系列の `frames.jsonl` と `inputs.jsonl` の行番号が revision に対応する。
`world.jsonl` は発行順の世界受領証と一致を確認した配送確認の原バイトを含む。
`episodes.json` はこの試験で作成した局所索引。対象と文脈版、発行、結果、測定方法、
入力の版と SHA-256 を保存し、適用時点で使用できたイベントだけを原資料に再照合する。
`ledger.jsonl` では観測、内部要求、実適用、結果の新規計上、新規の物理教師、除外理由を
分ける。再検討は元の要求を読み直し、追加の台帳行を作らない。確信度 0 の実測には
内部要求があるが信用・教師は増えない。05 では適格軸に正の確信度が必要であり、内部要求の
直写を拒否する。これらの検査記録は公式の 05・08 形式への変換を行わない。

`summary.json` では永続化した 11 系列と直接検査の件数を別に示す。
`peer` は同一 DB の別個体。その受領証を主個体の `check_receipt` に渡す拒否検査は、
外部から本人の身体を変化させる実験には該当しない。`noted/direct-bindings.json` は
保存済みの結果直前の Core の複製で、同じ 1 結果を 1 対象と 2 対象に割り当てた比較。
永続化した系列は毎回両対象への割当を維持する。`noted/direct-negatives.json` は
索引の欠落・改変・入替等と信用の誤表示を拒否する検査。直接検査による世界効果や
本人への注釈入力はない。長期の選択の偏り、LIVE 資格、正式な受入判定は扱わない。
