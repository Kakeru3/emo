# 同じ生活で確定版を指定して自己説明を依頼する

D-T10e-01、reference-report-series 1。emotion-ai-2026-12-08-v2、schema_version 2、GR-D01〜08。Linux 1台の合成世界で、確定した行為結果と OnePass の推定から一つの私有文を選ぶ。**REFERENCE_ONLY / NOT_QUALIFIED**。本人の説明と、誰がいつ聞いたかの記録を分離する。発話の生成・受領だけでは本人の理解や主観的経験を判断できない。

## 配備前の条件

- [従来の1件用 profile](README.md) と本書の profile は別の新規 DB に設置する。既存 DB への追加、過去の発行のコピー、既存の PGDATA、anchored-v1 での運用は対象外。既存の生活は従来の実行物と SQL のまま維持する。実行物はビルドごとに識別し、過去の測定には使わない。
- 管理者は他経路や他 DB 上の同じ個体を停止し、古い実子や未完の再配送が残っていないことを確認する。プロキシの再配送、別の submit、複数 worker の並走、資格の複製・貸出しは禁止。確かめられない場合は開始しない。専用 DB の一意性が及ぶのはその DB だけ。同じ agent の別 branch や run に発話権を重ねない。発話権を持たない研究用 branch は残せる。
- 同一 OS と管理者、実行物・配布先、正規の publisher と guarded worker を信頼する。公衆のアクセス、設定や認証情報の途中変更を許さない。publisher の権限を任意 SQL や外部クライアントへ渡さない。正規の Rust が受信・審査した事実までを DB 単体からは証明できない。権限や鍵の変更には先に停止と再確認が要る。

## 初回の設置

Rust 1.100.1 で [ビルド手順](README.md#配備) の3コマンドを実行する。以下はリポジトリのルートから実行する。bin は同じ私有 CARGO_TARGET_DIR の debug ディレクトリ。専用の PG17.12 を新規作成し、私有の絶対パスの Unix socket 一つ、SCRAM-SHA-256、listen_addresses 空、fsync・synchronous_commit・full_page_writes は on とする。管理者だけが psql で接続し、postgres DB の PUBLIC から TEMPORARY を剥奪する。業務用は全て別々の LOGIN NOINHERIT で、所有・管理権限や他 role への所属を持たせない。各 CLI には該当 login 一人分の EMO_DATABASE_URL だけを保護した起動元から渡す。秘密を argv・ログへ入れない。

管理者は raw で初期化する。最初の4組の SQL は従来と共通。最後に series 専用 SQL を一度だけ設置する。生活登録には series/life.sql のみを使う。actor は本人の履歴用、publisher は発行用、receiver は私有文の受領用、speaker は生活内の話者用。通常の発行権を持つ role に直接 offer を付与する区間はない。

~~~sh
"$bin/reference-run" init "$agent" "$branch" --frame-storage raw
psql -X -v ON_ERROR_STOP=1 -f crates/observer/annotation/install.sql
psql -X -v ON_ERROR_STOP=1 -f crates/post-reflection/sql/install.sql
psql -X -v ON_ERROR_STOP=1 -f crates/episode-memory/sql/install.sql
psql -X -v ON_ERROR_STOP=1 -f crates/worker-rpc/sql/install.sql
psql -X -v ON_ERROR_STOP=1 -f crates/report-coordinator/sql/series/install.sql
psql -X -v ON_ERROR_STOP=1 -v agent="$agent" -v branch="$branch" -v run="$run" \
  -v actor="$actor" -v publisher="$publisher" -v speaker="$speaker" -v receiver="$receiver" \
  -f crates/report-coordinator/sql/series/life.sql
~~~

## 1版ごとの準備

同じ agent・branch・run で継続する。管理者が一意の request で step を確定し、settled の revision を rev に、derive の derived_branch を derived に設定する。例えば新規の visit.1 は3、次の visit.2 は5。rev は先頭ゼロなしの十進整数 1〜9007199254740991。現在版の自動選択はない。

~~~sh
"$bin/reference-run" step "$agent" "$branch" "$request"
"$bin/emo-workspace-core" derive "$agent" "$branch" one-pass "$rev"
"$bin/episode-memory" capture "$agent" "$branch" "$run" "$rev"
~~~

publisher が次を実行し、派生先、writer_epoch、原観測と宛先を照合する。JSON を編集して発行する経路はない。

~~~sh
"$bin/episode-memory" material "$rev"
~~~

管理者は版ごとに新しい絶対パスの私有ディレクトリ dir、新規の worker login、専用 CA と鍵を準備する。dir にリンクや相対成分を含めない。鍵形式は [guarded の手順](../worker-rpc/OWNERSHIP.md) に従う。dir/keys/worker と dir/keys/coordinator を分離し、同じ CA が発行する localhost 用 worker は一つに限る。leaf は worker.pem の DER の SHA-256。ca と coordinator は **coordinator 側**の ca.pem と coordinator.pem の PEM ファイルそのままの SHA-256。全て sha256: に続けた小文字16進64桁で指定する。秘密鍵の値やハッシュは登録しない。

~~~sh
psql -X -v ON_ERROR_STOP=1 -v agent="$agent" -v branch="$derived" -v login="$worker" \
  -v leaf="$leaf" -f crates/worker-rpc/sql/enroll.sql
psql -X -v ON_ERROR_STOP=1 -v publisher="$publisher" -v worker="$worker" \
  -v revision="$rev" -v directory="$dir" -v ca="$ca" -v coordinator="$coordinator" \
  -f crates/report-coordinator/sql/series/enroll.sql
~~~

origin と derived の両 head が同じ版で、両 writer がそれぞれ確定した frame の writer と一致する間に登録する。SQL は未登録・同版上書き・過去版への追加・既存の別の派生先を拒否する。登録と配布準備では発行枠を使わない。設定した生活と版は変更できない。登録結果不明なら管理者が enrollment を元の全指定と照合する。

publisher が新規の inputs を作成する。返された id が report。通信には同じ版の keys/coordinator と blobs だけを用いる。

~~~sh
"$bin/report-coordinator" series "$rev" prepare "$dir/inputs"
~~~

未処分の発行があれば新しい版の言語 worker を起動しない。前版の worker と実子を停止・回収して旧鍵・配布先を再起動や再配送に使えないようにする。後の再検査が旧登録と role の実体を検査するので、履歴・登録・権限を消さない。専用 worker を [guarded の通常起動](../worker-rpc/OWNERSHIP.md#登録と通常起動) で一つだけ起動する。worker には worker 側の鍵、読取用の inputs、候補置場 blobs と固定した実行資産を渡す。worker_role_verified の login、agent、派生 branch、leaf、PID、DB 切断、同じ PID の loopback 待受を確認する。その実アドレスを address に使う。通常 mTLS が CA と localhost を検証し、worker が coordinator の証明書を照合する。クライアントがサーバー leaf を直接固定する機能はない。

## 通常操作と復旧

通常の依頼では publisher が次を順に実行する。issue の開始から8秒未満に受信・採否の照合まで行う。CLI の終了コード0でも、保存された拒否や未確定を必ず出力から読み分ける。

~~~sh
"$bin/report-coordinator" series "$rev" issue "$report" "$dir/inputs"
"$bin/report-coordinator" series "$rev" dispatch "$report" "$address" "$dir/keys/coordinator" "$dir/blobs"
"$bin/report-coordinator" series "$rev" decide "$report"
"$bin/report-coordinator" series "$rev" inspect "$report"
~~~

取消、回復、枠処分は個別の明示操作。下記を一括実行しない。cancel_id は従来の形式で全発行に対して一意。generation は 1〜9007199254740991。次版は世代0から始まる。

~~~sh
"$bin/report-coordinator" series "$rev" cancel "$report" "$cancel_id" "$generation" "$address" "$dir/keys/coordinator"
"$bin/report-coordinator" series "$rev" recover "$report"
"$bin/report-coordinator" series "$rev" retire "$report"
~~~

|操作|従来の lib.rs と共通の処理|series の追加確認と再読|
|---|---|---|
|全操作|単独 socket、Session::lock、Authorized::load、対象 ID、原 bytes と clock・journal・contract の同一ソース|接続ごとに一度、DB 所有者用の一時表で REV を選ぶ。生活と両 head を順にロックし、READ COMMITTED で権限・登録・確定行を再読。接続共有禁止|
|prepare|取引内で元の認可材料を照合し確定後に4入力を生成|現在の両 head と登録した絶対パスを検査。先行する別版が未処分の間にも準備できる|
|issue|Window::start、入力再照合、発行確定|新規発行には現在の両 head、未処分0、過去の全発行・処分と単調な版順が必要。既発行の再読は期限を更新しない|
|dispatch|begin_delivery 相当の consume 確定と再認可、Dispatch の残余、Destination::execute、finish_delivery 相当の record 確定|消費前と送信前に配布先・公開 PEM を照合。消費確定を観測した1件だけが送信。送信失敗も受領記録の対象。消費済みは再送せず再読|
|cancel|begin_cancellation 相当の取消確定、Notification と cancel_until、finish_cancellation 相当の通知結果確定|正規の配布先と証明書に限定。通知失敗後も取消を維持。同じ組の反復は無通知。衝突・retire 確定後の新規取消は拒否|
|decide / recover|receipt の実体審査、仮提示と再照合、必要時は両方を巻戻し、決定確定|当該版の一つの候補だけを同じ取引で保存。消費済みで応答不明の recover は不可逆。後着は after_closure で保持し提示しない|
|inspect / retire|当該版の全段階、原文、候補、受領の replay と verify_saved|不変な登録・各段階・候補の指紋を先に取得。再生確定後に改めてロックし再比較。retire だけが処分を追記。後からの受領は指紋と分けて検査|

DB 取引中に外部 RPC を待たない。時刻領域の変更、逆行、欠測、8秒ちょうどで失効する。論理期限の上端は含む。成功した offered の保存標本は仮提示前で、最終検査値は別に保存されない。確定応答や実際の受領までの8秒保証はない。時刻・世代・入力の詳細は [従来の手順](README.md) に従う。消費と取消の確定応答はそれぞれ consume_ack、cancellation_ack に残る。通常の commit_ack と再照合後の slot_commit_ack は別時点の応答。処分の確定識別子は slot.retirement.committed_by。

- ACK 不明時は同じ REV と report で inspect し、未消費・有効なら原発行のまま配送できる。消費後の再起動・通信切断で再配送しない。配送中は inspect で照会する。失効や取消を確定する場合、または応答不明を閉じる場合のみ recover を使う。既存の決定は変わらない。
- slot.held_by が現在の保持者と理由、release_basis が照合対象版の処分可能な根拠、slot.retirement が既確定の処分を示す。未消費の不可逆な拒否決定と、取消があれば通知処分まで揃った場合に never_consumed。消費後は正規 proposed・eligible・offered と取消なしが揃った場合に限り completed_proposal。各処分の反復は元の1行を再読し、現在の別の保持者には作用しない。
- completed_proposal は、単独の worker が生成用の実子の終了成功を回収して初めて提案を返し、同じ実行中の重複呼出しは同じ完了結果を待つという前提に依存する。worker の重複管理は再起動・別実体をまたがない。別実子の継続、同じ要求の複製、終了や回収の不明があれば進めない。
- 消費後の failed、無効、失効、取消 ACK、未解決、閉鎖後受信は永久保留。取消通知処分の欠落も解放しない。次の言語依頼を止め、Core・身体・記憶・観察は継続できる。別 ID、別 DB、記録削除や手動フラグで救済しない。

### 採否と退役の間の取消

D-T10e-01 の取消境界の補足（2026-12-20）に従い、decide の確定後も **retire が確定する前** は初回の取消を受ける。消費後に応答不明を確定しても、計算が続いている可能性があるため。元の決定や時刻は変更しない。cancel_rpc の true は通知の検証済み ACK、false は通知失敗の確定、null は通知処分の記録なし。取消記録があって通知処分が null なら解放できない。旧指紋を使った処分は再審査を要する。

inspect の slot.held_by.reason は取消後の通知処分が未記録なら notification_pending を示す。処分が true、false のいずれでも、採否の確定までは cancelled_awaiting_decision を示す。消費の有無にかかわらず配送も退役もできない。保持中の版を指定して consumed と cancel_rpc を確認する。recover が取消を理由に拒否を確定すると理由は cancelled に変わり、未消費の場合だけ release_basis が never_consumed になる。すでに提示した後の取消では通知処分後に cancelled_after_offer を示し、その他の既決定では元の決定理由を維持する。

|発行後の未消費の列|決定理由|明示的な retire の可否|
|---|---|---|
|decide のみ|advanced、writer_changed、logical_time、inputs_changed、expired_or_unknown_clock|可|
|cancel → cancel_rpc → decide または cancel → decide → cancel_rpc|cancelled|可|
|decide → cancel → cancel_rpc|先の拒否理由を維持|可|
|取消済みだが通知処分または拒否決定が欠落|途中までの確定|不可|

消費後の offered → cancel は、本人がまだ聞いていなくても提示と受領権を残す。取消なしという処分条件を満たせず永久保留になる。後で本人が聞いても同じ版を再送・解放しない。同じ生活にある別の提示済みの文もそのまま読める。

## 受領と記憶

receiver がキューを照会し、個別 ID を選んで受領する。再読しても初受領の版と1行を維持する。受領は枠処分条件に入らない。

~~~sh
"$bin/episode-memory" inbox
"$bin/episode-memory" inbox "$report"
~~~

例として版3と5の提示を版5で初受領し、版7まで進める。管理者が版5を再捕捉し、actor が履歴と個別の episode ID を読む。

~~~sh
"$bin/episode-memory" capture "$agent" "$branch" "$run" 5
"$bin/episode-memory" history 7
"$bin/episode-memory" read "$episode" 7
~~~

source.schema が reference.private-report-reception.v1 の行で source.id が元 report、source_revision と receipt_revision は5、available_revision は7。earlier_episode と input_source は各版の原観測を指す。本人の自己推定を聞いたという事実だけを保存する。未採用候補や区間外を受領文に含めず、新たな信用、学習、世界操作を生じない。途中状態の受領の自動捕捉は対象外。

## 検査と限界

[通常の fmt、clippy、test](README.md#検査) では PG を起動しない。binary 用に同じ共通ソースをコンパイルするため既存18件が重複する。series 単体は別に数える。専用検査は親が新規登録した SSD 私有先、PG17.12、ビルド済み実行物、接続・モデル変数を除いた環境だけで次の1件を実行する。

~~~sh
cargo test --manifest-path crates/report-coordinator/Cargo.toml --locked --offline --lib pg17::lab::series::same_life -- --ignored --exact --nocapture --test-threads=1
~~~

|ケース|検証対象|
|---|---|
|L|新規の旧 profile で7操作と混用拒否を確認し、停止・回収する|
|A|同じ生活の3→5→7、未消費処分、実 mTLS 競合、モデル不在による実 failed と保持|
|B|試験限定の受領境界で合成 v2 を2回入力。通常の決定、別々の提示・受領・記憶を照合|
|C|消費後に同一 PGDATA を実再起動し全表比較。保存した送信前標本で遅着と衝突を照合|
|D|未消費取消と実通知、消費後取消、通知未完、世代衝突、処分と発行の実ロック待機|
|E|役割・接続後の権限変化、登録・派生 writer・入力・経過時間と合成応答改変による拒否|

下表は実行前に定めた最終期待件数。L の2回目の行為では元だけを進める。A〜E のイベント数は A 6、B 8、C 6、D 24、E 22。D では旧処分の INSERT 待機中に次版の発行2件が同じ処分者の生活ロックを待つことを確認する。先に待機した未処分時の発行は拒否し、処分確定後に通る発行行は1件。新設の lives と events の採番はそれぞれ確定数より1大きい。二重登録と取消 ID の拒否で発生した穴である。

|profile|生活|行為結果|両系合計 head / frame|入力 / 適用|送信・claim・結果・世界の結果 各|記憶 / view|版登録 / worker 登録|イベント / 処分|提示 / 初受領|
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
|L|1|2|2 / 8|4 / 4|2|2 / 1|1 / 1|2 / 対象外|0 / 0|
|A〜E|12|20|24 / 104|40 / 40|20|42 / 20|20 / 20|66 / 7|4 / 4|

取消の解釈を明確にした際、当初の試験案の49段階に17段階を追加した。各行の番号は resident 名の末尾。DB の life は登録・採番時の実際の値を照合する。通知 true は専用 guarded への実 Cancel、false はこの試験では送信前の拒否。合成の応答を実推論の結果に数えない。

|群と本人|当初案 → 期待イベント|処分|提示 / 受領|応答や通知の条件|
|---|---:|---:|---:|---|
|L 1|2 → 2|対象外|0 / 0|旧未消費の進行|
|A 1|6 → 6|1|0 / 0|版3の2段階と5の実 Execute 4段階。7は発行なし|
|B 2|8 → 8|2|2 / 2|版3と5の合成提案。版7で受領記録2件を追加|
|C 3|4 → 6|0|0 / 0|再起動と未解決確定後に取消と port 0 拒否 false を追加。合成の後着|
|D 4|5 → 5|1|0 / 0|未消費の通知 true、拒否決定と次版発行|
|D 5|5 → 5|0|0 / 0|消費後の通知 true、保持|
|D 6|3 → 4|0|0 / 0|取消後・決定後の通知 null で保持。元の通知を完了し true で処分可能。処分は未実行|
|D 12|0 → 10|1|2 / 2|合成提案2版。後の版は offered 後に通知 true。両版の初受領・再読と後の版の保持|
|E 7|4 → 4|1|0 / 0|進行後の拒否、退役後に新規取消拒否。次版の片側 writer 交代|
|E 8|2 → 4|1|0 / 0|未消費期限超過後の取消と期限失効 false を追加。旧指紋拒否|
|E 9|4 → 6|0|0 / 0|合成の task 不一致、無効決定後に取消と port 0 拒否 false を追加|
|E 10、11|各4 → 各4|0|0 / 0|合成の attempt 不一致、digest 改変|

両私有先を合わせて内部1200秒・2 GiB 以内、1060秒または1536 MiB で停止・回収に移る。steps.jsonl に子の PID・時刻・終了・原本 SHA-256、待機、拒否理由、全業務表と sequence の binary COPY 参照を記録する。relations 以下に同一 bytes を一度だけ保存する。各 result.json と最後の complete.json は個別確認用。運用ファイルに秘密を含むためディレクトリ全体を公開・Git 保存しない。専用検査の失敗・未実施を通常試験や過去の結果で補わない。

本検査に実モデルやデコーダーは含まない。合成応答は生成の終了証明に使えない。実生成で複数版を継続する測定、長時間の保存量・遅延、実環境接続、複数ホストの排他、観察・復旧との統合、正式な C08・C17、TRAINED_CORE 1パスの資格確認は別途必要。2パスは研究分岐に残す。
