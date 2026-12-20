# private-own-preflight 1　本人観測から未投入の正本まで

D-T05af-01、emotion-ai-2026-12-08-v2。私有の `REFERENCE_ONLY`、`NOT_QUALIFIED`。Rust の検査であり、ゲームもプレイヤーも接続しない。実際に動かすのは Azalea の受信イベントと World、本人の参照選択、別プロセスの時刻検証、専用 PG17.12 と読取専用での復旧である。サーバー起動と統制・受信するゲーム内容・接続・視線を含む本人の状態は合成する。最初の単調時計 L も試験機で測る。

## 入口とデータ

- `src/own_preflight/input.rs` が受信側。通常の入口は空キューの App と対象 ECS entity、登録を使う `input::attach` と、排他下の `input::sample`。ホストは起動中の喪失を `input::invalidate` で記録する。独自の `Status` と実体の Hunger、Health、PermissionLevel、GameMode、PlayerAbilities、Physics、位置、Inventory 等が必要。検査では `Collector::synthetic` が接続なしの App を用意する。ECS の前提は受信内容と独立に渡す。受信後に値を埋め合わせない。復元は `input::replay`。観測対象は復号済みの必要フィールドであり、通信回線上の bytes や TCP 到着時刻は取得していない。
- 有効な主体は HudResident、世代 1、通常権限、正の HP、Survival。実選択 slot.36 の既定リンゴ 3、ほかは空、menu 0 の全 46 枠。選択用の Hud と、照合用の根拠・キュー上端・各変更元・再掲・世代を分ける。主系列の受信は Login 1、個別 18 が 4、食料 9、全枠 11、周期 19 が 12。J の後に KeepAlive 13 を処理して P、次の周期 39 が 14、KeepAlive 15 を処理して D。過去の試行資料は使わない。
- T07o の前端と同じく、F.body の比率に投影するのは HP と食料点だけである。各値を 20 で割り、それぞれ `health_fraction`、`nutrition_fraction` に置く。`satiety_fraction` と `air_fraction` は null。`SetHealth.saturation` の受信値自体は根拠として保存する。T05ab の別の投影方針をこの欄の判断に持ち込まない。
- 正規化版は java777.points20.v1、在庫は java.777.player_menu。知覚方針 digest の入力は ASCII `java777.points20.v1|own_body|java.777.player_menu|no_enumeration`。既定リンゴの component_digest は ASCII `java.777|azalea.d9735f79bb9837503eb4e72af2090d8c1ed2aee7|minecraft:apple|defaults|patch.0000`。どちらも改行なしの SHA-256 小文字 hex に `sha256:` を付ける。末尾 0000 は追加数と除去数が共に 0 の VarInt。数量は別に比較し、未知の成分には適用しない。
- `src/own_preflight/series.rs` が Coordinator。登録には実際の writer と合成の身体維持目標を照合する。受信者の起動ごとの ID とは別に、供給側の実体、サーバー識別子 7221 と開始 909010、10 区分、通常起動 profile を確認する。これは合成の識別であり、その PID を OS 上で操作しない。
- `src/own_preflight/wire.rs` と `../worker-rpc/examples/own-deadline.rs` は専用 pipe の両端。子は単一系列の登録、capture、選択、終端照合を行い、元の Selected を消費する。登録の原本、局所の符号、F/U/A の各 JSON・Envelope、digest を照合する。任意の DB 接続やゲーム命令を子に渡さない。往復は順・系列・両実行物・単調時計領域を束縛し、4 バイト長を含め各 1 MiB 以下、各系列 4,096 受信以下。無効な入力、喪失、EOF 不整合、異常終了は失敗。再発行で補わない。

## 何をいつ確定するか

1. 実測の CLOCK_MONOTONIC を原点移動せず用いる。L の後、950 ms 以上で最初の周期 I を含む J。時刻 cursor、F、U、次の周期は本人の同じ source と boot でそれぞれ 1、2、3、4。局所 J は `local.capture` と Gateway boot、選択資料 P は `local.decision` と Coordinator の boot、A は Coordinator stream でそれぞれ 1。世界 ID、世代、boot と source 三項の全体が重複キーになる。原本 ID・digest と受領順、適用先も照合する。
2. F は PerceptionFrame、U は InventorySnapshot。各 JSON 原文と `Selection::input_value` に対応する局所 J の原文を別々に ingest し、順に R に一度適用。R は版 1、step 0、論理 0 ms。未解決なし。R には当時の観測、根拠、方針、目標を置き、今回の選択や outbox は置かない。確定応答直後が C。
3. 別接続で R と全原本を再読し、状態から復元した Hud を `hud::decision` に一度渡す。方針は両系列とも `fixture/hud-choice-v1.json`。Q は固定の例示値。欠測・補正・費用・順位・可否・選択を残す。P までの全受信と主体を検査。選択が meal の場合だけ、当初の R の状態参照、同じ Clock、身体・在庫・目標の三前提を持つ消費一個の ActionIntent A と、局所の press、conditional_release を一つの計画にする。局所 Anchor はこの段階で成立する。Anchor の SHA は局所 Stored.original に対する値で、PG frame の SHA は状態全体に対する値である。
4. P 資料だけを新規に ingest し、版 2、step 1、論理 100 ms に選択と共に適用する。meal のときだけ同じ取引で一つの message を追加。成功応答直後が C₀。読取専用 SQL で `outbound_messages.payload` 全体、各入力原文、適用位置、状態と head、配送関係の全範囲を照合する。`Store::outbox` では配送状態だけを確認する。C と C₀ を同じ確定原文に遡って埋め込まない。時刻が同じ場合も trace の呼出順と受信連番を使う。PG の受領 UTC、AI の論理時間、単調 ns、ゲーム時刻、各種の版・通番はそれぞれ独立に保持する。
5. C₀ と別接続の読取を終え、L から 1,950 ms 以上で D を採取。両系列で新しい受信を全て照合する。D を実投入 E とみなさない。meal に限り元の P から g=19、x=99、TTL 4,000 ms、lease 300 ms、H=L+8 s。U(t)=1+floor((t−L)/50 ms)、X=B=L+4,900 ms、U(B−1 ns)=98、D<B。g=39 の新しい周期で元の clock を更新しない。点と [D,B) の検査は採取した D に限り、後の応答時刻へ効力を延ばさない。

## 専用登録と証拠

実行許可はこの文書からは生じない。承認された登録の親だけが T05af の固定 argv、試行・時間・容量の残枠、基準、依存、両 lock と両実行物の SHA を確認し、下記を順に実行する。汎用 DSN、ゲーム、モデル、外部サービス、旧試行を使わない。

1. Linux、Rust 1.100.1、probe は nightly-2026-12-09、locked、offline。root の fmt・clippy・tests の後、同じ登録 target で `cargo build --locked --offline -p worker-rpc --example own-deadline`。別 workspace の probe の fmt・clippy・既存回帰を行う。
2. 新規の非接続検査は probe の `--lib --bin own-preflight --test own_preflight -- --nocapture --test-threads=1`。この時点で EMO_PG17_BIN と EMO_OWN_PREFLIGHT_ROOT は未指定。EMO_OWN_DEADLINE に今回の debug/examples/own-deadline を明示する。実際の受信、選択、W 連携を行い、PG 応答に限り検査用の局所コピーを使う。通常の `cargo test --locked` で子の指定がないときは未指定拒否を検査する。その結果を専用連携の到達に数えない。
3. 最後の登録 1 件に限り probe の `--test own_preflight private_pg17_own_preflight -- --exact --ignored --nocapture --test-threads=1`。CLI は Cargo のこの試験からだけ起動する。親の追加 SSD 上の emo-development を基準に、root 用 target は cargo-workspace-T05af、probe 用は cargo-own-preflight、EMO_OWN_PREFLIGHT_ROOT は所有者専用 0700 の oaf。EMO_PG17_BIN は本人管理領域の postgres17/bin。固定 Nix 実体、postgres、initdb の SHA を照合する。
4. 新規 `oaf/<8桁hex>` に本人所有の 0700 ディレクトリと 0600 原文を用意する。専用 PG17.12 は実パスの私有 Unix socket のみ。fsync、synchronous_commit、full_page_writes は on。`Store::init_with_receiver_reservation(FrameStorage::Raw)` を新設時にだけ使用する。二つの別 scope を食料 20、6 の順に実施する。期待は full → observe、eligible → meal。各 2 版、合計 8 入力、適用 8、未適用 0、outbox 1。
5. `fixed.json` に実行物・版、`first.setup` と `second.setup` に各系列の事前固定、`first.json` と `second.json` に受信列・境界・判断・pipe 原本・時刻、`sql.json` に原文を含む全範囲、`summary.json` に集計、`manifest.json` に各 SHA と DB 識別を残す。別の監督プロセスが照合値を独立に保持し、即時停止前に確認した記録が `external.json`。起動と終了の根拠は `initdb.log`、`postgres.log`、`shutdown.json`。停止対象を自分の直接の子と照合し、SIGQUIT による即時停止を一度だけ行う。
6. 監督プロセスの原本一覧と SHA が一致したときだけ別プロセスで同じ PGDATA を default_transaction_read_only=on で再起動する。`recovery.log` に自動復旧、redo の開始と終了、受付開始が順に必要。システム識別子、データディレクトリと inode、DB 名・OID、設定、schema_versions、receiver_registration、実体を照合する。新しい受領・適用・選択の発行や再送はせず、単一の読取専用 repeatable read snapshot と元受信からの監査再計算を照合。生の PGDATA や sequence の last_value の一致は求めない。通常の fast shutdown と回収後に `verified.json`、`supervisor.json` を残す。失敗時は `hot.err`、`cold.err` と親の検査記録も照合し、取り直しや古い失敗の置換を行わない。

| 検査範囲 | 照合先 |
|---|---|
| AC1、AC8 | 実行対象と lock の親照合、専用フレーム、起動拒否、到達した専用試験の件数 |
| AC2、A〜C | input の合成受信と由来、45/194/194・44/200/200、別実体や一時変更、空手 6 と 10 の rest と observe |
| AC3、AC4、D | J、R と読取、選択、P、R＋1 の順序、全候補、原文・版・前提・誤った親の反例 |
| AC5、E | W の消費終端、bind と check、1 ns 前・等号・後、別 bytes や再計算した digest の反例 |
| AC6、AC7、F | 4 版、原本と復旧、入力・適用先・状態・行数・時系列の変異、未投入と無発行 |

上表は確認項目であり実行結果ではない。正式な件数・観測値・未実施は親の対象識別と独立試験報告で確認する。専用の 0 件、到達不足、検査漏れ、子の未回収を合格にしない。1 登録 1 クラスタ、初回・失敗を含め最大 4 列、同因 2 回で停止・再分類。内部 600 秒のうち最後 60 秒は回収に残し、外側上限 900 秒。原本ファイル各 16 MiB 以下、PGDATA と実行物は別扱い。試行ごとに PGDATA 等を含め 384 MiB、全試行 1.5 GiB、開発全体の追加 SSD 14 GiB。余裕、所有権、時刻、起動、実体、独立照合のいずれかが不明になれば停止し、原本を残す。

## 到達範囲

Coordinator は COMMITTED、配送は Pending、Gateway は Selected まで。専用コードに操作の投入経路がなく、送出監視と PG の不在行も確認する。予約・claim・admission・送信・解除・実行・受領・結果・帰属・信用・教師は 0。既処理通知を新しい効果の証拠にしない。積極的な未投入を、送出可能性を否定できない UNKNOWN と区別する。実受信の網羅、本人性、物理保持、期限内の実使用、停止・更新・結果、学習、電源断・媒体故障・応答不明の COMMIT は未検証。

T07g、T06p、T05y、T05ab、F07transfer の試行上限・既判定、T07o の帰属条件、C-055 と C-057 の信用条件を変えない。T09g、資格付与、出生、LIVE は保留のままである。
