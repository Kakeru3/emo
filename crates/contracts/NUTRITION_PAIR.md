# T07o 食料点の成分比較と v2 申告の条件付き照合

D-T07o-01、nutrition-pair-consistency 版1。私有の合成資料だけを対象にする
`REFERENCE_ONLY` の読取 API。emotion-ai-2026-12-08-v2、schema_version 2、
C-050 の栄養項を用いる。既存の全身測定、八軸、レジストリ、転送形式と
低確信度の規則を維持する。

## 使い方

`emo_contracts::nutrition_pair` の二つの関数を使う。

1. `compare(before: Reading, after: Reading)` は各端の `food: Option<i32>`
   と `fatigue: Option<f64>` を検査する。食料点は0〜20、疲労は有限の0〜1。
   相手の値がなくても値域外は `Issue::Range`。返る `Comparison` は
   `before_known`、`after_known`、`paired` の各 `Mask` で栄養と疲労の
   既知性を別々に示す。栄養の片端欠測なら `nutrition_delta=None`。
2. `check_claim(&contracts, &reference, projection, &documents)` には
   `Contracts::new()` で作った既存の検査器、別経路の照合元、通常受信の投影、
   各文書の原 bytes を渡す。結果の `Ok(ConsistentClaim)` は与えた前提の下で
   申告が整合した場合だけ。成分比較と、申告上は栄養だけを使ったことを示す
   `claimed_use` を返す。テストの `tests/nutrition_pair/fixture.rs` に
   入力全体を合成する例がある。

食料点 x の不足を d(x) = 3 × max(0,16−x)² と置き、前後の差
(d(p)−d(q)) / 1280 を求める。分子の減算まで整数で行い、最後に一度だけ
binary64 で割る。6→10 は +0.15、10→6 は −0.15、16→20 と19→20 は
既知の +0。20→20 は算術上 +0 で、空腹時の申告には使えない。
6→10、疲労0.2→0.3でも栄養は +0.15 のまま。疲労の算入や補完はしない。

## 照合元と受信列

`Reference` は候補の結果や測定証拠から生成しない。受領側が本人に許された
原本と次の対応を別経路で保持していると仮定する。

|供給する情報|検査する関係|
|---|---|
|`scope`、`world_origin_ms`、`bridge`、`coordinator`、`gateway`、`perception_policy_digest`|本人・branch・run と世界三項、発行者と boot、重複・発行順、知覚方針、世界時刻と AI 論理時刻|
|`operation`|元 action、step、親 intent、StateRef、目標・世代、身体と所持品の ID・版、通常主手の位置、既定の component digest、本人用の実行参照|
|`window` と `fatigue_before/after`|各境界と採取機会、接続・生命・身体世代と単調時計、両端の人工疲労。疲労の完全な起点や活動の全履歴は呼出し側の責任|
|`originals` の7個の `Pin`、正準 `outcome_id`、O の record ID と M・I・K の artifact ID、K の digest|役割別原文の SHA-256、原本・参照の実体と ID。保存済みの O/M の再読ではその原文 digest も呼出し側で固定する|
|`correspondence`（欠落を表現可能）|独立した一組として与えた規約 digest、Gateway stream、R の digest、action・step・本人用参照、P/Q の ID、正準 outcome が全て一致するか|

`Projection` は `scope` と処理順の `Row` 列。全行は同じ `Domain`
（ホスト・boot・単調時計・接続・生命・身体世代の局所識別子）に属し、
`Mark.ns` は非減少、`order` は同じ ns でも厳密増加。開始、正の login、
前標本 P、投入直前 E、実投入終了 F、採取機会、Q、退出の各位置を
`Window` の独立記録に合わせる。P と E の両方で Survival、主手選択と
副手空を確認する。E の欠落を P の上端で補わない。

login の直後から Q まで、各受信は連続する一つの番号を持つ。
`Packet::Food`、`Hand`、`Other` を区別し、同値の再掲も載せる。
主手は slot.36〜44 の登録位置で、空か既定リンゴ1〜64個。
未分類、死亡、前提喪失や中断は `Event::Break` で表す。
不明な受信を Other に入れない。投影元の分類と全数性は別途必要。

上端は各時点までに処理した最終番号。食料と主手の各列で
**login < 前端の最終受信 ≤ P.cut ≤ E.cut < 最初の実変化 ≤ 後端の最終受信 ≤ Q.cut**
を満たす。P 以降の実変化は食料の上昇と一個減を各一度だけ求める。
二つの変化の順序はどちらでもよい。固定の +4 を代入しない。
F から3,600,000,000 ns 以上経過した最初の所定の読取が Q。
その回が欠測でも後の回を代用しない。開始から退出まで45,000,000,000 ns
以内。観測窓によって実操作の TTL や lease は延長されない。
各読取の上端と frame ID（欠測なら None）を独立の `Window.opportunities`
に照らす。3.6秒未満の読取で frame ID がある場合も、登録済みで他の資料や
採取と重複しない ID を求める。早期の frame は測定の根拠に含めない。

全行合計65,536行以内、受信番号と JSON カウンタは最大 2⁵³−1。
ns と処理順は u64。受信列を並べ替えず、一巡して検査する。
各文書は8 MiB 以内で、重複キー・末尾データ・非有限数・未知欄を拒否する。
局所の ns や監査情報は v2 の Clock に足さない。

## 本人原本と申告の関係

`Documents` の各スライスは原文のまま渡す。公開文書は
`Contracts::validate_record` に役割で固定した完全 URN を指定する。
05 の基底は `urn:emotion-ai:contracts:2026-12-08-v2`、08 は
`urn:emotion-ai:payloads:2026-12-08-v2`。各基底に `#/$defs/` と次の型名を続ける。

|記号|欄|型と照合範囲|
|---|---|---|
|P・Q|`originals.before/after`|05 PerceptionFrame。本人の生存・正の既知 HP、同じ dimension、食料点 / 20 と正規化版、空の entities・visible_cells・audible_event_refs|
|U・V|`originals.inventory_before/inventory_after`|05 InventorySnapshot。各 frame に一致する完全な java.777.player_menu の46枠、本人所有、版の前進。選択枠以外は空|
|D|`originals.delta`|05 DiscreteObservation。U・V の実測を指す一個減。観測時の observed_action_id は null|
|A|`originals.intent`|05 ActionIntent。元の consume 一個、状態・世代・前提条件、開始 tick < 失効 tick、TTL 4,000 ms 以下、lease 300 ms|
|R|`originals.receipt`|05 ActionReceipt。元操作・世代・実行参照、資源の U・V・D と栄養の P・Q|
|O|`outcome`|05 OutcomeRecord。申告の帰属条件、軸、信用欄、M と K の参照|
|M|`evidence`|08 OutcomeMeasurementEvidence。A.state、測定窓、方法、成分、栄養の両端、I の参照|
|I・K|`input/convention`|本人用の局所測定入力と、局所の固定規約|

WorldBridge は P・U・Q・V・D、Coordinator は A・O の順。
R は別の Gateway stream。Clock は有効な UTC、core_step × 100 ms、
この単一 boot の例では登録起点 + game_tick × 50 ms を照合する。
論理・世界時刻とも P = A、P ≤ Q ≤ O、A ≤ R ≤ O。
R と Q の配送順を一律に仮定しない。

O と M の action・goal・正準 outcome・由来・event の集合、O の因果参照を
対応させる。追加の目標や milestone は作らない。P・Q・U・V・D・R を実際の
record ID で照合し、集合の順序は問わず重複・不足・余分な参照を拒否する。
M の各端は `minecraft.food_points` で、独立した P・Q の値を参照する。
`body_balance` のみが観測・適格と申告され、各確信度1、他の七軸は
未観測、保存用数値0であることを確認する。比率と結果は最短往復表現の
十進値と binary64 の符号込みビットの両方で比較し、測定結果の −0 を拒否する。
申告に書かれた confirmed や新規信用の真偽を確定する機能はない。

## 固定資料

`src/nutrition_pair/` に次の原文を同梱する。表は各ファイルの SHA-256。
digest 欄には `sha256:` を前置する。

|ファイル|SHA-256|
|---|---|
|method.txt|cdb8992b739e079232fafbd70bbf346ed5384fb396c694d57eb7917d22987293|
|input.schema.json|3e825e5620adf18564b3d1aaaa3064253c534735d07c4c001e1b5211bd1e5c3c|
|convention.schema.json|f78d2410663cba522a0536c4076e58baf74efb8ddb11ca1b24bd393368ab32a0|
|convention.json|0f3a442d42b8999983952970f0439a0e5c8e570cbff69c9fe219dc0c47b762de|

測定法は独立査定の測定法原文から測定法終まで、UTF-8・末尾 LF 込み。
`private.java777.apple.nutrition-pair.v1` 版1、`observed_delta`。
観測の正規化は `java777.points20.v1`、測定は
`c050.food20.deficit16.weight06.v1`。対象は `activity.own.consume.apple`、
文脈は `survival.mainhand.default-apple.food-below20.v1`。

- I の型は `urn:emo:private:nutrition-pair:input:1`。
  `own_nutrition_input` 版1。方法・正規化・対象・文脈、元の action・step・
  正準 outcome、`originals` の役割ごとの record_id と digest を検査する。
  `before` と `after` は食料点、食料と主手の各最終受信番号、標本上端、
  AI 論理時刻、疲労値と状態（known または unavailable）、成分別の known
  を持つ。`paired`、`claimed_use` も二成分の mask。状態参照は A から引く。
- K の型は `urn:emo:private:nutrition-pair:convention:1`。
  `own_nutrition_attribution_convention` 版1。本人資源の三件に加えて両
  frame を一組で指し、Gateway の独立照合を求める固定規約。
  const と原 bytes の両方を照合する。規約の運用承認を意味しない。
- 両型は局所の閉じた Draft 2020-12。外部解決しない。M・I・K の各 BlobRef は
  異なる許可済み artifact ID、実際の byte_length と digest、
  application/json、schema ID と schema 原文 digest の全6欄を検査する。
  M の schema digest は既存の公開レジストリから得る。

## 診断と検証

拒否時の `Err(Issue)` は固定コードのみ。複数の不備があれば最初の診断で止まる。
原文、任意の ID、下位パーサの文言、拒否した申告の数値を返さない。

|診断|意味|
|---|---|
|MissingObservation|本人の値・生存・実変化・初回採取の根拠が不足|
|ActionUnresolved|操作が unknown・accepted・running|
|AttributionPending|資源だけの succeeded、または別経路の対応がない|
|OutsideClaim|打切り・除外・新規でない記録など、対象とする正の申告の外|
|WindowOrOrder、Discontinuity|窓・上端・順序の違反、または接続・前提の破断|
|OriginalMismatch|原本 digest または固定規約 bytes の不一致|
|Wire、LocalFormat|公開文書または固定局所型の違反|
|Reference、Content|対応関係または内容の矛盾|
|Range、Limit|成分の値域違反または入力過大|

同じ6→10でも、R が U・V・D しか指さない場合は栄養帰属保留。
P・Q の両方を加えても別経路の対応がなければ保留のまま。
片方だけの追加は矛盾。いずれも `compare` で求められる算術値と独立である。

リポジトリ直下での専用試験は次の2件。

```sh
cargo test --locked --offline -p emo-contracts --test nutrition_pair -- --nocapture
cargo test --locked --offline -p body-life --test nutrition_scale -- --nocapture
```

全441組と既知性16通りを同じ独立表に照らす。成分比較はビット一致、
既存 BodyChange の尺度は絶対誤差 1e−15 以内。原本の一バイト変更、
wire 違反、個別に wire を満たす意味違反を分ける。最後の群では検査用の
原本 pin や派生 digest・長さを必要に応じて更新する。100回の再読は
同じ条件で同じ値になることだけを検査する。

|受入条件|専用試験の確認箇所|
|---|---|
|AC1・AC8|変更範囲、既存 lib.rs の宣言以外の同一性、固定資料4件と本書|
|AC2|nutrition_pair の成分比較2件、nutrition_scale の既存計算2件|
|AC3|sequence の7件。45/194/194 と44/200/200 の拒否、194 < 195 と200 < 201 の対照、時刻境界の前後1 ns|
|AC4|originals の5件。原本7件の一バイト差、公開型違反、時計、所持品・意図・結果の不一致|
|AC5・AC6|claims の11件。二端の独立対応、既知零、参照3件各6欄、十進値・符号、保留と除外|
|AC7|上記の公開 API 試験の出力と被検査ソースの同一性。件数0、未実施、skip は合格に含めない|

統合時の必須検査には専用試験に加え、ワークスペースの
`cargo fmt --all -- --check`、
`cargo clippy --workspace --all-targets --locked --offline -- -D warnings`、
`cargo test --workspace --locked --offline` がある。

## 証明限界と保留

発行元の認証・実際の読取権限、個体や目標の実在、全受信・採取機会の
完全性、実行直前の tick・許可・排他・lease 更新、全 writer と競合、実投入・
完了・因果、訂正・別名・過去の計上は未証明。原本と照合元の双方を一貫して
差し替えた場合も検出できない。結果・権限・信用・学習用教師を発行せず、
外部状態を変更しない。実機での成功、N7、C-055 の教師や C-057 の信用・
長期比重更新に算入しない。

T07g は同じ ID、spec_version 2、world-body-loop 版1、AC1・AC2、
H1〜H8・N1〜N8、RELEASED 累計4/4。R4 の指摘と歴史的な固定資料を維持する。
T05y 12/12、T05ab 2/2、T09g、正式判定、TRAINED_CORE の資格、出生保留、
M6-LIVE に変更なし。既存 lib.rs の原文 SHA はモジュール宣言追加により
変わるため、旧登録のソースや実行物として扱わない。
