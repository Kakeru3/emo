# 本人の全受信と Gateway の継続期限

`worker_rpc::gateway_lease::bound` は、一つの私有の通常起動、本人の接続、主手でリンゴ一個を使う保存済みの操作を追う **REFERENCE_ONLY** の合成 Rust ライブラリです。契約は `gateway-tick-binding` 版 1 です。[本人の時刻検査](GAME_TICK.md)と [Gateway の判断](GATEWAY_LEASE.md)を同じ受信者の中で直列に呼びます。対象は D-T05ae-01、[R-003〜010、014〜016、019](../../docs/03_runtime_and_minecraft.md)、[v2 の Clock、SourceStream、ActionIntent、ActionReceipt](../../docs/05_contracts.schema.json)、[INT-002〜006、008〜011](../../docs/09_interfaces_and_invariants.md)、[Gateway の RPC](../../docs/14_rpc_contract.proto) です。

## 再現方法

リポジトリ直下で固定済みの Rust ツールチェーンと依存キャッシュを使います。実時間待機、ゲーム、サーバー、PG、通信を必要としません。

```sh
cargo test --locked --offline -p worker-rpc --lib gateway_lease::bound::
cargo test --locked --offline -p worker-rpc --test bound_lease -- --nocapture
```

[公開統合検査](tests/bound_lease.rs)は自前の[起動と受信](tests/bound_lease/support.rs)、[原文](tests/bound_lease/originals.rs)、[時系列](tests/bound_lease/driver.rs)を使います。合成の確定原本は版順にテスト側のメモリに保持し、その都度独立した読取を渡します。既存例や過去の試行記録は使いません。テスト出力中の JSON 一件に ns の時刻と上端、各更新の元の要求と応答の hex、停止の根拠が入ります。`relative_to_P` 内の時刻だけが P からの差です。`initial` は要求開始、受領、適用、継続失効、停止上端の順です。別の行で時刻の反例、DB 断、最初の制御機会ごとの解除件数を確認できます。

## ホストが順に渡すもの

以下では本人の時刻検査を `game_tick`、既存の受信判断を `gateway_lease` と呼びます。受信者は同じスレッドで一つだけ作ります。起動、時刻源、相手、統制の継続、受信の網羅、実際の保持、確定応答と原本、同じ ns 内の処理順の真正性は信頼したホストが保証します。RPC の相手が提示した値からこれらを作ることはできません。

1. **起動前から受信開始まで**　`bound::Registration` にホストの時計の対応表一組、`Binding`、一つの `Registry` とそこから発行した Coordinator と Gateway の `Peer` を渡します。`prepare(game_tick::Plan)` で起動前下端 L と固定通常版、初期 age 0、全統制、期待する本人・身体・世界・全世代・PID と開始・実体・ECS 世代・接続を登録し、`Prepared::activate` に実際の `Launch` を渡します。局所 clock ID と host・OS boot・time namespace・CLOCK_MONOTONIC の対応を固定します。単位は ns に限ります。別登録の同名の相手、切捨て ms、異なる時計領域には切り替えられません。
2. **本人入力の固定 J**　`Receiver::receive` に 1 から全件の `Arrival` を渡します。各行には受信番号、取込単位と index、本人の時刻と packet があります。周期の SetTime にだけ、受信時に発行された本人の `StreamCursor` を付けます。世界三項、source ID と boot、source_seq を後の `Sync` と突き合わせます。本人と意図側の source は別です。受信番号、index、各 source_seq、ingest_seq、revision、core_step は独立です。`sample` が初期通知の未着で `Pending` なら待てます。最後の時刻通知が個別なら周期を待ちます。`capture` には排他下で全入力を固定した `Boundary` と `Input` を渡します。同期の受信時刻 I と J、同期の受信番号と全受信上端を区別します。J で本人の Reading、入力 ID と原文、受領 UTC、適用予定版 R を保持します。
3. **元版 R と選択 P**　R への適用が成功した確認時刻を C とし、`Captured::select` に `AtSelection`、独立した `Choice`、`Selection`、R に対応する局所 `Stored` を渡します。局所 Anchor は P で確定済みの R と選択の対応を記録できます。C の時点で以後の選択を知る必要はありません。J 後 P までの各 `Observation` を実際の順で渡し、同じ同期・前提の Other だけを許します。P の全上端を `Choice.cut` に使い、`Selection.own` は J のまま保ちます。P は同じ実読取で、既知の追加期限の最小値もこのときに渡します。同じ Session の表を P で切って一度だけ Gateway を登録します。**select の成功だけでは Choice の UTC と wire・config digest の正しさは確定しません。** この段階での長さの検査と、次の保存原文に対する `bind` の照合が必要です。
4. **outbox 版 R＋1 と保持**　確定成功 C₀ 後に取得した独立の原本と、受信者が実際に保持を確認した時点の `Boundary`、`Current`、P 後そこまでの全行を `Selected::commit` に渡します。予約名だけでは保持になりません。時刻の順は **I ≤ J ≤ C ≤ P ≤ C₀ ≤ 保持確認時刻** です。P 後は新しい周期を許し、元の C で新しい I を制限しません。途中の身体・所持品・目標の版や値、使用状態の変化は拒否します。保存意図を `bind` し、候補と Envelope 全 bytes が一致することを要求します。再生成した同値 JSON や別 wire で救済しません。既存のサイズ上限は Envelope 8 MiB、更新・ACK 各 4096 bytes です。登録後の全行を同じ Gateway に渡し、実際の原本に `Commit` を一度通します。返された `Report` の成功と `Committed` を確認します。
5. **受領・適用・開始**　以後は同じ `Owner::process(frame, read, event)` に一本化します。毎回、本当のイベント直前の状態と、必要なときは最新の独立した `Stored` を読み直します。一度の `Claim`、原要求の `Submit` と局所の保存済み受領、`Apply`、実際に制御可能な境界での `Start` を分けます。開始時点の全上端 E を固定します。次の正常な Core 版の `Commit`、更新の `Issue`、`Renew` 到着、`Apply`、元の応答の `Reply` も個別の判断です。無音時の `Watch` に DB の再読は要りません。発行側が予定や返答の失効を検知したら `CheckSchedule` を渡します。

準備段階の各遷移はその所有者を消費します。一時的な喪失も復帰で消さず、確定前に検知したらその準備を破棄します。確定後は `Frame.loss` や該当する現在の事実で直ちに伝えます。再登録、別の原文、再接続、再起動による同じ操作の再開はありません。

### 各判断の境界と返値

- `Frame.boundary` は本人の現在の起動・統制、時刻、排他、全受信と処理済みの各上端、Login と carrier を独立に含みます。`current.now_ns` は同じ読取です。受信がなければ `earlier` は空、`last` は None で直前の Reading をそのまま再確認します。受信があれば末尾の `Observation` と現在の Reading を一致させます。周期のときだけ新しい Sync があり、手や身体の変化は Other の別の行にします。
- 一取込内で制御機会のなかった先行行は `Earlier` に実際の受信時の `Current` と組で渡せます。全件と現在の上端を照合してから、先行行を順に Watch で反映し、末尾と実際のイベントを一度判断します。途中で別の制御・確定・喪失検知や最初の制御機会があれば、そこを独立した境界にします。機会を false に変更して一括処理することはできません。行の欠落を補完しません。
- **`Report.outcome.release` は RPC の成功、拒否、Pending、履歴応答のいずれでも必ず確認します。** `Report.time` は同じ保存原文を使った検査の根拠または喪失理由です。成功時も `evidence().point` と `span` に期限到達の判定を含み得ます。`outcome` の result、phase、stopped、isolation は別の事実です。外来の不正な要求だけでは原文や継続は変わらず、そのときに確認した本人の時刻は残ります。
- 受信や統制の異常で検査が途中で終わっても、`Report.time` に最初の異常を残し、[停止時刻](tests/bound_lease/stop_clock.rs)の信頼性を別に確認します。前回の判断から先行行、末尾の受信、今回の判断まで、同じ時計領域の ns で等時刻を許し、逆行・単位混入・欠測・対応する読取の不一致があれば新たな `Stop.at_ns` は `None` です。既に記録した停止理由と時刻は変えません。
- `Owner` の `input_sample`、`choice`、`selection`、`forecast`、`reading`、`gateway`、`stop_history` から J、P、最新の検証済みの読取、原本、元版と現在版、初回・最新適用、更新原文と ACK、開始と停止後の証拠を読めます。外来への履歴応答には現在の閲覧資格と元の bytes を要求し、過去の応答で継続期限を取り直しません。

## 期限と停止

起動からの表のうち終端が P より後の行を残し、先頭の始端だけを P に切ります。保証終端 H は維持します。周期は受信時に g＋1 ≤ U が必要で、下界は g のままです。選択時と操作可能な現在時刻 t に n ≤ g ≤ U(t) < x を要求します。TTL の終端 T は P 起算、X は U が初めて x に達する時刻で、適用範囲外なら H です。B は T、X、H、他の全短縮条件の最小です。`Current.limit_ns` は以後も残る短縮に使います。省略や後の長い期限で B は延びません。

適用の前に両部品の B を照合し、t < B と半開区間 [t,B) 全体を検査します。要求開始 s、適用 r に対し e = r＋300 ms、b = min(s＋600 ms, B) で **e < b** が必要です。次の適用は前の e 未満、開始は初回 e 未満、更新予定は初回 r から 100 ms ごとです。閉区間の終了 z = B は不成立です。`Owner::finish` に入口の `Assessment` と実際の終了の境界を渡すと、その境界の Watch と時刻条件の照合を返します。停止中の実施や物理到達の証明は含みません。

DB 断、Coordinator 断、目標の撤回、失効、UNKNOWN では、元の本人と停止先の手、時計、排他が確かなら b より前の最初の機会に限り一度だけ局所解除を判断できます。目標だけを撤回するときは `Current.authority` に反映し、受信の Scope は維持します。開始不能・積極的な未投入は NotStarted、欠落や競合のない同一使用の E < on < off は Ended、機会待ちは Waiting です。時計・統制・受信の喪失、保証域外、停止先不明、競合、停止上端到達では解除できません。矛盾や未証明の処分を Unproved とし、未投入と成功の矛盾は停止後も元の履歴で照合します。

## 公開検査での期待値

L = 12,345,678,901 ns。以下は L からの差を ms で示します。個別 398 の後、I = 19950 に周期 399 を受け、J = 19954 で全上端 6、周期番号 5 を固定します。R = 40、step 17、C = 19960 です。P = 20012.5 の全上端は 7、g = 399、U = 401、世界経過 19950、論理時間 1700 です。先頭は [20012.5, 20050)、末尾は [25000, 25001.5) で上界 501 です。x = 481、T = 24012.5、X = B = 24000、U(B−1 ns) = 480 です。

| P からの差（ms） | 観測する判断 |
|---|---|
| 3、5、7、8、10、12 | Other、C₀、Commit、Claim、Submit、初回 Apply。版 41、step 18、e₀ = 312、b₀ = 608 |
| 18、20、30 | Other、開始 E = 9、MainOn = 10 |
| 100i、100i＋12、＋17、＋22、＋27 | i = 1〜10。版 41＋i、step 18＋i。eᵢ = 100i＋322、bᵢ = 100i＋612。最初の応答は失い、150 に再送、155 に照合。245 の再送でも最新は版 43 |
| 937.5 | 一取込で周期 419 と Other。全上端 12、周期番号 11、U = 420。1 ns 早い周期は EarlyPeriodic で失効 |
| 1100 | 版 51、step 28。MainOff = 13、Ended、解除 0 件、結果 UNKNOWN |

off のない別の列で、1050 の DB 断と不正 RPC の同時入力では拒否と一度の解除が両立します。早期の検知がない列では 1322 の 1 ns 前まで継続、等号で失効します。最初の機会が 1322 または 1612 の 1 ns 前なら解除 1 件、1612 以降なら 0 件です。[確定順](tests/bound_lease/chronology.rs)、[本人列](tests/bound_lease/intake.rs)、[期限](tests/bound_lease/expiry.rs)、[停止と履歴](tests/bound_lease/continuity.rs)の各検査には原文の再 hash、n = 400、x = 407・408・410、旧 e や B の前後 1 ns などの対照があります。

## 保証しない範囲

T06p の物理受信子、固定例、PG や実サービスへの配線は含みません。実経路の初回要求 a は予約後の Claim 時刻 c より早く、ここでの初回 s は c です。実経路では初回だけ min(a＋600 ms, B, Gateway の初回停止上端) にさらに制限し、初回 e が収まることを適用前に確認する必要があります。a＋600 ms を恒久的な短縮にすると正常な更新後も止まります。実際の PG 確定と再読、物理排他、停止枠の交代、最終送出、CPU の実行時間、書込・送達・サーバーの ingress と完了・因果は未証明です。任意のプロセス停止でも時刻内に動ける保証はありません。

実権限、実 lease、送信、操作、ActionReceipt、観測、測定、信用、学習、資格を発行しません。未解決は UNKNOWN のままです。本人の通常の HUD・所持品による測定、resources_reconciled と帰属、canonical outcome_id と軸の対応、同じ根拠集合・milestone・軸・測定法での二重信用禁止を維持します。GR-D01〜08 の八軸、関心、費用、約束、長期比重、1 パス資格、出生保留、LIVE は不変です。T07g は RELEASED 4/4、T05y は 12/12、T05ab は 2/2 のままです。N8 の欠測、旧試行や判定を変更しません。
