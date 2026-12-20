# 参照生活二件の言語報告を照合する

`reference-report-trial 1` は `reference-report-delivery 1` の通常 CLI を監督する Linux 用 Rust example。適用範囲は D-T10d-01、T10c R3、emotion-ai-2026-12-08-v2、schema_version 2、GR-D01〜08、C-035/070/080、R-010〜013/016〜019、INT-002〜004/007/008。

**REFERENCE_ONLY、NOT_QUALIFIED。正式 C17 は NOT_RUN。** T10d の検査は静的な対照と専用 DB の準備・再起動まで。実提案、実受領、8 秒内の成立と実推論中の前進は、別途承認を要する F10report の観測事項。T10d の採用だけで実測権は生じない。旧試行、実験、学習、出生、公開、Minecraft、LIVE、資格、T07g・T05y・T06p・T09g 等の保留は変更しない。初回 LIVE は独立した資格確認を経た 1 パスに限り、2 パスは研究限定。

## 使い分け

| 実行器に続く固定引数 | 対象と効果 |
| --- | --- |
| `setup-check` | T10d の専用登録検査。新規の 2 生活で通常の準備と未発行の照会を行い、DB を再起動してそのまま回収。実測へ移行できる P は発行しない |
| `prepare DIR COMMIT REPO PGBIN DECODER MODEL` | 後続の事前許可を得てから使用。未使用の DIR を作り `plan.json` の SHA-256 を P として出力。実行物と資産を読み、PG・worker・デコーダーを起動しない |
| `measure DIR P` | 後続機能の登録 1 回だけ。承認した P と実体を照合し、開始済みなら停止。成功または失敗を記録し、終端まで保存できたとき E を出力 |
| `verify DIR P E` | 保管した P と E で原本を読取り、独立に照合。子、通信、DB、モデル、元の checkout、秘密、再実行、修復、追加書込みを使わない |

通常の `report-coordinator prepare INPUTS` は発行前の 4 ファイルだけを作る。実測原簿を作る `real-report prepare` は T10d で実行しない。

## T10d の登録

親が実行する `T10d.json` の全 12 件を正本とする。Linux、Rust 1.100.1、locked offline、指定 SSD を使用。親が対象 tree、基準、依存と権限、ビルド先、検査ログ、テスター・レビュー原本を保持する。T10c の基準コミットは `9430692087d033cae1ca54f53e270c78536a1b13`。R3 の src/lib.rs、sql/install.sql、src/clock.rs、src/journal.rs、src/journal/body.rs、src/journal/policy.rs、src/contract.rs 等の固定参照を実行器と突き合わせる。登録時は未コミットの候補を含むので、原簿の `head` はビルドした checkout の HEAD、`rules.baseline` は上記の T10c 基準。未コミット部分を含む識別は親の検査対象一覧と照合する。

通常 workspace とこの独立 crate の fmt、clippy、通常テストを分ける。新規 example の単体テストは次の列で明示的に数える。実行 0 件、skip、従来の PG 試験や候補の差替えによる補填を認めない。

```text
cargo test --manifest-path crates/report-coordinator/Cargo.toml --locked --offline --example real-report -- --nocapture --test-threads=1
```

P・E、排他、同名差替え、リンク、集合、内側改変、別人・版・attempt、通常の入力検査、応答の型、候補原文、区間、採否前の再起動、受領数、時刻・CPU・PID・容量・終結の正負対照を含む。既存の小さな静的な v2 例は型と原文の検査にだけ用い、試行記録や提案の実績には加えない。

専用の `CARGO_TARGET_DIR` に次の順で release 版を揃える。以後の後続機能でも、別の空の専用領域に同じ順で作り直す。

```text
cargo build --release --locked --offline -p reference-run -p emo-workspace-core -p episode-memory -p worker-rpc --bins
cargo build --release --locked --offline -p worker-rpc --example lab-pki
cargo build --manifest-path crates/report-coordinator/Cargo.toml --release --locked --offline --bin report-coordinator
cargo build --manifest-path crates/report-coordinator/Cargo.toml --release --locked --offline --example real-report
```

PG 検査の登録列では DATABASE_URL、EMO_DATABASE_URL、EMO_TEST_DATABASE_URL、EMO_TEST_ANCHORED_DATABASE_URL、EMO_BODY_DATABASE_URL、EMO_VERBAL_MODEL、EMO_LLAMA_COMPLETION を除去する。固定 `EMO_PG17_BIN` は `/home/kakeru/.local/state/emo-development/postgres17/bin`。固定 `EMO_REPORT_ROOT` は `/run/media/kakeru/94cde630-4e6a-4414-9e7a-4bb9406fbada/emo-development/trials`。その後に登録済みの次の引数を用いる。

```text
cargo run --manifest-path crates/report-coordinator/Cargo.toml --release --locked --offline --example real-report -- setup-check
```

初回込み最大 4 列、専用先は各列で新規。PGDATA・WAL・証拠・一時物を合わせ 1 列 2 GiB、全列 8 GiB。ビルド増分は別に 16 GiB、開発 4 GiB と正式用 12 GiB。内部 600 秒、作業は 480 秒で打切り、外側はビルド込み 1,800 秒。親の上限が小さければその範囲に限定。同因 2 回、権限や版の不一致、回収の不明、容量・時間不足では原本と未達項目を親へ返す。実モデルの確認、読込み、複写、代用 worker や decoder、通常版への正解注入は行わない。

## 運用上の境界と保存先

- 生成する私有ディレクトリは所有者限定 0700、記録は 0600。trials 直下の絶対パスを使い、socket の実パス `DIR/s/.s.PGSQL.56533` を 107 バイトまでに制限。外部からシェルやコマンド列を受け取らない。実行物は実行器の release 直下、例はその examples 配下、PG17.12 は指定先が指す固定 Nix 実体だけを使用する。
- 子の環境を空にして HOME と TMPDIR を設定し、PG 認証は役割ごとに分離。owner の initdb 用パスワードファイルだけを一時作成し、終了時に除去する。psql は環境中の専用資格、通常 CLI は専用 Unix socket の EMO_DATABASE_URL、guarded は本人専用の秘密を stdin から 1 回だけ使用。秘密と鍵の本文は証拠に含めない。余剰 FD は exec 時に閉じる。信頼した管理者・ビルド・同一 OS 利用者の下での権限確認で、OS 利用者間の強制隔離までは証明しない。
- Linux の CLOCK_MONOTONIC と UTC を記録する。時計領域は machine-id、boot_id、time namespace のリンク先、timens_offsets の原文字列を順にタプルとして符号化した SHA-256。各子を直接監督し、PID、PPID、開始 tick、実行実体の dev・ino、実 argv、時計領域、起動前後と出力回収・終了確認時刻を記録する。特に短命な psql、lab-pki と、起動直後に別の実体に移る Nix の initdb ラッパーに限り、自分の子が PTRACE_TRACEME で最初の exec に停止し、読取り後すぐに DETACH する。initdb は同じ Nix パッケージの .initdb-wrapped も原簿に固定し、内側の exec の追跡は行わない。worker、実推論、報告 CLI、本人の step にはこの停止を用いない。
- 子の起動前に SIGCHLD を既定に戻し、シグナルによる中断と上限を監視する。直下の子を waitpid で確認し、個別の待機で ECHILD を含むエラーが生じたときはその PID への送信を打ち切る。正常な PG 停止では SIGINT 後の終了成功、pidfile と socket の消滅を確認。worker は通常の RPC 終了後に SIGTERM で停止する。停止通知や継続通知を終結に数えない。孤児は専用プロセスの subreaper で確認し、残留を検出したときは回収に成功しても不成立。通常のデコーダーを wait するのは worker。監督側は応答と個体消滅を照合する。SIGKILL・電源断等で終端が残らないものは未完と扱う。
- 証拠の原本は `proof/` の番号付き JSON。stdout と stderr は取得した UTF-8 原文、PG の bytea は hex、検査行は列ごとの値、selectors と時計は型を保った JSON として保存する。固定 SQL と所有者の REPEATABLE READ READ ONLY スナップショットを照合。該当表だけでなく全業務表と sequence を列挙し、版と登録、権限、生活ごとの行追加・変更を確認する。UTC は監査用で採否の時計には用いない。
- `setup-only.json`、`start.json`、`end.json`、`proof/` が専用検査の記録。検査専用入力、秘密鍵、可変 PGDATA、コマンド作業ファイルを含む `work/`、`data/`、`commands/`、`tmp/`、`s/` は検証用複製に含めず再利用もしない。終了・証拠確認後に親が扱う破棄対象とする。失敗時は途中原本と中断理由を残す。配送や復旧が成立しなかった場合も、時間・容量・停止指示が許す範囲で終了前の PG 行を読取り専用で記録する。既存データの復旧や上書きは行わない。

## 二つの生活の準備

1. 専用 initdb を UTF-8、no-locale、SCRAM で 1 回実行。listen_addresses を空にして Unix socket だけを使い、fsync、synchronous_commit、full_page_writes は on。PUBLIC の TEMPORARY を取り消す。通常 `reference-run init resident1 life --frame-storage raw` の後に observer/annotation、post-reflection/sql、episode-memory/sql、worker-rpc/sql、report-coordinator/sql の install.sql をこの順で適用する。2 件目も同じ raw DB へ init する。
2. 各生活に actor、publisher、speaker、receiver、worker を専用 LOGIN NOINHERIT として登録。元の枝は life、run は delivery。各生活で `step visit.1 → derive one-pass 3 → capture 3 → step visit.2 → derive one-pass 5 → capture 5 → material 5` を実行する。元の writer は 2、3、派生は 1、2。版 5 の sim は 60000 ms。元の保存 bytes と非表示の Core、派生の保存 digest と構造 digest、world の行為と receipt、信用、観測・自己推定、参照した slot と出典、view と宛先を検査する。
3. 版 5 は result.visit.2 に基づく変化量 −1。承認文は `I estimate that the action changed my energy by minus one.`、seed は 42、予算は 8000 ms、両論理期限は 68000 ms、候補上限は 1。異なる入力を探さない。各 lab-pki の別 CA、別鍵と worker 葉証明書の DER SHA、本人、派生枝を登録。publisher の直接 offer は不可。通常の prepare と inspect で未発行を確かめ、task、view、intent、control の 4 原文と両生活の識別子を同期保存する。
4. setup-check は両者とも未発行のまま接続を閉じて PG を停止し、同じ PGDATA を再起動する。system identifier、実体、パス、設定と全業務行の不変、postmaster の交代を確認し、再度両者を inspect して回収する。発行・消費・worker・推論・提示・個別受領は全て 0 件。

## 後続機能を実施できる条件

T10c、T10d 両方の正式採用、検査・審査原本と対象の一致、F10report の独立した事前査定と実行許可が必要。過去の計測との並走や代入はしない。親は同一の採用済み完全 SHA、清浄な checkout、専用の新しい空のビルド先、Rust と外部依存、実コマンドと出力、SSD、CPU、boot、時計領域、/proc の利用可否、所有者、資源、停止条件を事前に照合する。実行器は checkout の HEAD と対象ファイルを照合し、Git の採用判断と tree 全体の清浄性は親が確認する。linked worktree の .git ファイルと detached HEAD にも対応する。

| 引数 | 固定する値 |
| --- | --- |
| DIR | 固定 trials 直下の未使用の短い私有先。prepare で作成する |
| COMMIT、REPO | ビルドに使った採用済み 40 桁 SHA とその checkout の絶対パス |
| PGBIN | EMO_PG17_BIN と同じ固定パス |
| DECODER | 承認された llama-completion の実パス。SHA-256 は `b1d24dcab32f1e1fcdf4f76b74c12554d98d942f95041f5e7bb2dba8a99f3fb0` |
| MODEL | 承認された Qwen GGUF の実パス。491400032 bytes、SHA-256 は `74a4da8c9fdbcd15bd1f6d01d621410d31c6fc00986f5eb687824e7b93d7a9db` |
| P、E | 親が別管理する `sha256:` 付き小文字 16 進の準備原簿と終端原簿の digest |

実行器のパスと全引数、機器、環境、原本保管先、試行数、上限を先に固定する。後続の承認後に限り prepare で P を確定し、親が外側に保管する。登録検査は変更範囲なし、max_check_runs=1、当該実行器の絶対パスと `measure DIR P` だけの直接 argv。開始記録は排他作成し、ディレクトリまで同期後に副作用を開始する。失敗・時刻超過・提案欠落・観測不足でも再開、再測定、入力交換や成績に応じた条件変更は行わない。

上限は内部 600 秒、作業 480 秒、外側 900 秒。専用先全体 4 GiB、モデル以外 2 GiB、匿名モデルは同時 491400032 bytes、累計 982800064 bytes。unlink 済み分を予約し、開始前と途中の空き・使用量を標本で照合する。作業中の可視使用量 1536 MiB で停止し、回収と保存に余裕を残す。予約量と標本は物理書込量や瞬間最大値の実測ではない。監督側の全量ハッシュは時間窓の外で実施する。worker 自身の匿名ファイルへの全量複写・検算は当初の 8 秒に含む。

### 実測時の順序

- A、B 各 1 依頼、配送権各 1、Execute と実子各 1、同時実行上限 1。各 guarded 起動は専用の空の作業先を使い、worker_role_verified と葉、本人、枝、PID、DB 切断、127.0.0.1 の実待受を確認してから発行する。PG 以外の通信はこの worker への loopback mTLS のみ。
- A は発行後の別プロセスで配送・応答受領、さらに別プロセスで採否。両 head は版 5、観測は eligible、判定は offered。receiver の inbox 一覧と個別受領 1 回の前後で候補・実受領を (1,0) → (1,1) と照合する。候補全体、根拠付き Unicode 半開区間、聞いた一文を区別する。A の worker を終了してから B へ進む。
- B は execute_started と推論開始の独立行を読み、全 TID の children、PID、PPID、開始 tick、実行物、実 argv、匿名モデルと実 prompt、CPU 増加を確認してから、同じ本人の元の枝で visit.3 を 1 回だけ開始する。約 10 ms 間隔の独立した採取で、先の読取開始から次の読取完了まで 100 ms 以内、step の起動前と成功応答・終結確認後を同じ生存個体で挟み、CPU がさらに増加し、両側で worker と dispatch が未終結であることを要求する。各 PID は有効で、開始 tick は正、監督者・worker・dispatch・実子は別個体とし、標本の先頭と末尾でも照合する。各 dispatch の pending tick も照合する。消費 ACK が stdout に現れるのは受領後なので、同期には使用できない。
- B の元だけが版 7、writer 4、sim 90000 ms へ進む。派生は版 5 のまま。行為、receipt、信用 1 件、版 6 と 7、各入力の適用と対応する採番以外の余分な効果を拒否。両方の応答が rejection なしの実提案、evidence.reason は eligible であることを確認。B の観測は advanced。writer や論理期限も変化するため、進行だけの効果とは断定しない。
- 受領 ACK・配送終了の後、B の採否前に worker と接続を終了し、A の 4 行と B の 3 行を保ったまま PG を正常停止・再起動する。B の recover は at_receive.advanced、提示・個別受領 0。再度両 ID に dispatch、decide、recover、inspect を実施し、再 dispatch の consume_ack 欄なし、再配送・再推論・重複提示・追加行なしを調べる。最後は各 4 行、全 8 書込取引、取消 0。これは受領後の通常終了からの復旧で、電源断の再現ではない。

### 証拠の再検算

元の S = issue.window.start.ns、終了端は S + 8000000000 ns。発行 check と ACK、消費 check、受領本文の consume_ack・submission・submission_ack・deadline.read、受領 check と ACK、採否 check と ACK の順に、同じ時計領域で非減少を要求する。消費 ACK は CLI と原文の両方を照合。A は採否 ACK、B は受領 ACK までが端未満。A の採否 ACK と B の受領 ACK は端と同時でも失敗とする。B の復旧時の採否 ACK だけは端以降も許し、元の S からの経過と残余、期限到達、PG 停止・再起動時間を別記する。

実子の最初の読取完了から最後の読取開始までを L、消費 ACK から受領 check までを U、worker の切捨て経過 ms を m とする。0 < L ≤ U、0 < m < 8000、L < (m+1) × 1000000、m × 1000000 ≤ 受領 check − deadline.read ≤ U を照合する。読み取ったログの時刻だけで通信時間やトークン生成の瞬間を特定しない。CPU tick は実子の全スレッドの合計。

親は終端の E を保管し、独立テスターと `verify DIR P E` および要所の原本を照合する。検証用の別の私有先に必要なのは `plan.json`、`start.json`、`end.json`、`proof/` のみ。固定手順の呼出しを順に再構成し、生成された実 ID、実行物と引数、PG の原 bytes と digest、入力と宛先、権限、世代、時刻、個体・実行回数、状態変化、回収、容量と処分を照合する。受領 Envelope と実 blob から通常の Job、Control、response::verify、fixed_rpc_outcome で wrapper を再構成し、archive と聞いた一文を検査する。再検算では当時の DB 認証や推論を再現せず、記録を外側の P・E と結び付ける。管理者が全証拠と外部 digest を共に偽造できる環境への保証は含まない。

## 適用の限界

この試行の単位は異なる 2 生活で各 1 版。現行の enrollment は life 主キー、events は (life,stage) 主キーで、publisher は 1 依頼を特定する。同じ生活での多版継続には恒久的な権限と版別の不変登録の分離、依頼単位の履歴、両 head のロック下での現版選択、旧依頼と宛先の再認可、遅着・取消・重複が別版に作用しない処理が必要になる。旧計算の終結や実行不能を確認するまで同一生活の次枠を開かず、直接 offer 禁止と原文再照合も維持する。今回の 2 生活からこの継続性や感情の真偽は評価できない。
