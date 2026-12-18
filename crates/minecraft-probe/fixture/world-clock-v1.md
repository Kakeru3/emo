# 計画停止をまたぐ世界時計の検証

`private-world-clock.v1` は D-T07g-05 の時計部分を調べる専用の Rust 試験。通常権限の HudResident が、同じ世界を開き直した前後に受け取った二つの同期時刻の間に、世界が何 ms 進んだかを測る。結果は REFERENCE_ONLY。本人は通常のログイン、自動通信、読取、離脱だけを行う。移動指令、向きの変更、marker、食事、持物操作、効果付与、判断、PG、学習を行わない。操作の受理時刻や効果時刻、全ゲーム状態の原子的な保存、生活や LIVE の達成は判定しない。

## 実行方法

同一 Linux ホストの同じ利用者で、リポジトリ直下から実行する。事前に親が SSD のマウント、所有者、実パス、専用領域の空き、増分累計 32 GiB 以内を確認する。試行の親と Pumpkin の専用ビルド先を 0700 にし、既存の試行や共有保存先を使わない。次の通常検査と合成対照ではゲームを起動しない。`schema-controls` は一時領域の合成5件を独立した v2 CLI で二度検査する。

```bash
source "$HOME/.local/state/emo-development/ssd-env"
unset DATABASE_URL EMO_DATABASE_URL EMO_TEST_DATABASE_URL EMO_BODY_DATABASE_URL
export CARGO_TARGET_DIR="$v/cargo-world-clock"
export EMO_CLOCK_ROOT="$v/trials-world-clock"
export EMO_CLOCK_BUILD="$v/cargo-pumpkin-clock"
export EMO_CLOCK_UPSTREAM="$s/vendor/Pumpkin"
export EMO_CLOCK_CONTROL="$s/vendor-target/debug/pumpkin"
export EMO_CLOCK_CONTRACTS="$v/cargo-clock-contracts/debug/emo-contracts"
CARGO_TARGET_DIR="$v/cargo-clock-contracts" CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked --offline -p emo-contracts --bin emo-contracts
cargo +nightly-2026-12-09 test --locked --offline --manifest-path crates/minecraft-probe/Cargo.toml --test world_clock -- --nocapture --test-threads=1
"$CARGO_TARGET_DIR/debug/world-clock" schema-controls
```

正式実機は登録済みの1列に限って次のコマンドを1回実行する。内部で `world-clock run` が全計画を新規登録し、終了後の別プロセスで `read` を行う。予行、失敗した boot からの再開、例の入替、条件の抽選はしない。不成立時の後続試行には、登録範囲内で具体的な修正に対する別の査定と親の確認が必要。仮説の反証を再試行で解消しない。

```bash
cargo +nightly-2026-12-09 test --locked --offline --manifest-path crates/minecraft-probe/Cargo.toml --test world_clock -- --ignored --exact private_world_clock --nocapture --test-threads=1
```

読取だけを行う場合は同じ環境と実行物を使う。RUN は出力の試行ディレクトリ絶対パス、SAVED_DIGEST は実行時の `saved` が指す隣接ファイルから独立保管した SHA-256 の64桁。試行内の値から作り直さない。

```bash
"$CARGO_TARGET_DIR/debug/world-clock" read "$RUN" "$SAVED_DIGEST"
```

## 実機の順序と保存範囲

|起動|開始条件と照合|資格|
|---|---|---|
|A|新規の `life` で計測版を開始。親が入場前に overworld のチャンク 0,0 を強制読込し、loaded を確認する。y=199 に石を15×15個置き、中心の床、空気2段、spawn を照合する。|正常離脱、通常停止、全実 tick と保存の確認後に限り B へ進む。|
|B|A の保存先とポートをそのまま使い、新しい計測版プロセスで一度だけ開く。既存の forced ticket、loaded、床、空気、spawn、身体復元を照合する。整地、再指定、テレポート、バックアップからの復旧は禁止。|A と B の全区間を検証し、4標本と1件の gap を照合後に C へ進む。|
|C|別の新規 `control` で固定未改変版を開始し、A と同じ準備と本人採取を行う。|同期値の進行を確認する。ネイティブ電文は0件。内部の発生、実ステップ幅、末尾、継続は欠測。|

各起動で Java 26.3、protocol 777 を status 接続で確認し、本人1人が1回入場する。親は起動物を開いた FD 経由で実行する。環境と FD を分離し、本人側の FD 197 は起動親を照合したうえで事前指定のポート番号を一度だけ受け取る。ゲーム中の制御経路はない。待受と接続前後の IPv4・IPv6、TCP・UDP、UID、PID、起動世代、ネットワーク両端の inode、実行物を検証する。Java の 127.0.0.1 だけを許し、LAN、管理、query、Bedrock、plugin、外部通信を閉じる。

A の停止後はサーバーディレクトリの空ディレクトリを含む全パス、dev、inode、長さ、ctime、ファイル内容の SHA-256 を `A/save.json` に記録し、読取専用の独立した控えを `A/copy` に残す。B の直前に同じ実体を再照合して `B/reopen.json` に保存する。補助設定 `world_gen_settings.dat` と `level.dat` の seed、LastPlayed、spawn、強制読込 ticket、PUMP 形式のチャンク 0,0 の格納範囲とフレーム、UUID、player の NBT、名簿、権限、保存ログを確認する。PUMP の内部ブロックは独自展開せず、B の実ゲーム側で再準備前の床と空気を直接照合する。B の実オープン済み level と player の FD の情報、読込結果、Dimension、`read_nbt` 通過後の座標、既存プレイヤー扱い、実 spawn を検査する。読込失敗からの初期化は不合格。保存の控えや監査資料は本人へ渡さない。

## 固定版と計測点

- Azalea は `d9735f79bb9837503eb4e72af2090d8c1ed2aee7`、Pumpkin は `78a398a077bf4dbc74e42f718a9b042478a47a65`。通常実行物の SHA-256 は `220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9`。fixture/pumpkin.toml の Java ポートだけを変更し、入力 `8c12f6808ff80b23c44db857c61f63ccd58cf816b7ae24c2d407f9302c668baf`、補完後のポート正規化値 `b338b0ee1c0820fa42937f8a283c21bda9b101c79eebdd7f2b21804c6091690e`、seed 1798626643491924375 を照合する。
- Pumpkin の .git を除く14,289ファイルを相対パスの生バイト順に並べ、各 SHA-256 の小文字 hex、空白二つ、相対パス、NUL を連結した SHA-256 は `66ca4fe68d7c3a4b7312e6cc9d390effed40bf807af796322708244a109b3659`、Cargo.lock は `c50048d5c2edea960eedc89bc205b82be24cde4477b1191bc257914e9cd1aef4`。[挿入位置と原本](../src/world_clock/overlay/hooks.rs)に従い私有複製11ファイルの37箇所と専用2モジュールを追加する。原行を保存し、全変換と逆変換を照合する。`cargo +1.100.1 build --offline --locked -p pumpkin --no-default-features` のツール、入力、引数、固有パス、生成物を照合する。原本、複製、実行物は配布しない。
- 固定 Pumpkin の `crates/pumpkin-core/src/world/mod.rs` の539行で時計を作り、`world/time.rs` の94–118行で初期 age は0。通常実行での加算は `world/mod.rs` の2575行の既存ロック下での `tick`。ほかの代入は呼出しのない `load_from`、テスト、無効な WASM ホストに限る。日内時刻の読込や変更は age の根拠に使わない。各 boot の実起点、同一 overworld 実体、全増分前後、`server/mod.rs` の1607行のカウント更新と完了を一対一で検査する。
- `server/ticker.rs` では開始前、反復ごとの `this_tick_nanos` と manager の状態、実カウント、更新完了、二つの停止分岐、ループ脱出後の137行を観測する。通常20 Hz・50,000,000 ns の全実行を要求する。停止要求だけで端点を決めない。上流の待機方法と停止順を変えず、ticker の join を追加しない。
- [記録器](../src/world_clock/overlay/observe.rs)は既存ロック内で固定長領域に一度だけ記録する。新規の I/O、確保、他 writer の待機は行わない。ticker 側で完了済みの連続列を取り出し、FD 196 の専用 SOCK_SEQPACKET から非待機で送る。親だけが SCM_CREDENTIALS、全連番、最初の fault、Java 接続2本、正常終了後の封印、EOF を照合する。欠落、競合、飽和、閉鎖不明では発行しない。
- `server/mod.rs` の1594行から20回ごとに、更新直前の age で周期同期する。`world/time.rs` の152行で空の clock_updates を持つ生成物、156行で実接続への enqueue 試行を観測する。個別の `entity/player.rs` の4694行は接続で復号した時計識別子、day、fraction、rate も照合する。個別通知は標本の時計に使わない。別の全体同期、速度変更、凍結、sprint は失格。

## 本人標本と時刻の再計算

本人と親はそれぞれ Login 後の全受信を先頭から検査する。標本に使わない同期、標本間、離脱時の末尾まで、空の clock_updates を持つ各周期の値 g は `g % 20 = 19`、隣り合う周期の差は20。ほかの受信、ページ境界、個別通知を挟んでもこの順を保つ。途中の周期がすべて確認できれば標本の差は40以上でもよい。実時間の間隔は固定しない。

個別通知は overworld の更新1件を含む。day は独立の値。個別が先なら直後の周期との差を0以上20以下とし、同じ値でも出所を区別する。周期が先なら並べ替えず、直前の周期から個別への進行が0以上20以下で、その後も逆行がないことを確認する。A/B は固定版の `world/mod.rs` 4549行の spawn 観測から4683行の呼出しを経て個別送信を試みる。この間に読んだ値を、spawn 観測までと送信試行までに確定した age の範囲で照合する。C からは Login 前、離脱後の発行や未観測の端点を推測しない。

本人の受信点は Azalea の Update で復号済みメッセージを読んだ時点。回線到着時刻は不明。累積連番、同一受信単位の順序、本人 ECS 実体、単調時計と UTC を残す。Spawn 後1,250 ms 以降に新しい周期通知を受信し、身体と持物の入力が揃った時点で1回、次の新しい通知の後でさらに1回、ECS 排他内の開始・終了と処理済み上端を記録する。Login より後、各上端までの本人フィールド、最新の SetTime、空の全46枠、通常権限、Survival、HP 20、接地、実座標 (8.5, 200, 8.5) を再構成する。二つ目の同期連番は一つ目の上端より大きく、値も進むことを要求する。同じ ms では処理順と連番を使う。生成・送信試行・本人受信・読取・親受領を分け、親受領の実 UTC を `received_at` にする。

各 boot の最初の加算直前を a、最終加算直後を z、実測で裏付けた一歩の ms を d、標本が指す同期値を g とする。`game_tick` はその boot の g。A の base は0、B の base は `(z_A − a_A) × d_A`。各標本の `world_sim_time_ms` は `base + (g − a) × d`。A2→B1 の進行は `(z_A − g_A2) × d_A + (g_B1 − a_B) × d_B` で、両項が正かつ安全整数であることを検査する。壁時間、停止時間、スケジュール上の欠番、補間を足さない。`core_step` と `sim_time_ms` は常に0。

A→B では agent、branch、world、world_epoch を維持し、boot、run、source_boot、接続、embodiment_epoch を替える。`records` の順は A1、A2、gap、B1、B2。各 inventory の source_seq は起動内の標本順1、2。gap は B の identity、専用 source、B1 の clock を使用し、A2 の clock と source、B1 の source を直に参照する。reason は planned_pause で、未観測出来事を経験に加えない。4件の InventorySnapshot と1件の ObservationGap は v2 の emo-contracts record と独立した相互参照検査を両方通す。

## 制限と不成立の扱い

計測版ビルドは2,100秒、1 boot は240秒、起動は25秒、loaded 確認は250 ms 間隔で最大60回、通常コンソールは3秒、本人準備は18秒、終了待ちは12秒、サーバー停止は20秒まで。1 boot あたり8,192 tick、観測元4,096件、単一計測電文4,096バイト、単一検証記録16 MiB が上限。保存物、ソース、実行物は別に容量管理する。

本人は `actor/receipts.jsonl` に復号した原文を順次記録し、受信ごと、各標本の公開前に棄却条件を検査する。異常離脱、期限、client の先行終了でも、記録可能な場合は `actor/aborted.json` に最初の原因、検出時刻、処理済みと検査済みの上端、最後の公開位置、拒否した標本を残す。強制終了で取り出せないキューは不明。親は status、`actor.jsonl` の完成行、`arrivals.jsonl` の受領時刻と SHA-256、既着の本人列と各計測電文を照合する。後から届く計測電文は到着時に照合し、未着だけで欠落としない。準備は本人起動までに終了し、本人照合コマンドは第1標本の受領と検査後から照合時点の接続確認までに限る。最初に違反が分かれば追加取得と後続の照合・起動を止め、子を回収する。

本人照合の各コマンド直前と応答待ちにも、子の終了、最終ページ、計測版の離脱、両ログの切断を調べる。照合が終わる前に判明した離脱で打ち切る。親が終了を確認した時刻と PID・終了コードを `actor-exit.json` に記録する。最終ページの後も終了確認まで許可から18秒と初回受領から12秒の両期限を守る。本人の異常記録は `actor/aborted.tmp` への書込完了後に公開し、強制終了で残った一時ファイルは未完了として扱う。

`registration.json`、`stages.jsonl`、各 boot の `server.json`、`boot.json`、`confirmed.json` から、各段階の開始、実起動、実終了、検証、次段階の順を現存する範囲で照合する。`first-fault.json` の検出位置以前に検査した本人列、標本、計測電文、完了 tick と、直前の確認済み boot を別々に示す。検出時刻より後の受領は除外し、離脱時に判明する同期の欠落も本人列と実送信から再計算する。`reaped.jsonl` は子ごとの回収、`recovery.jsonl` と `cleanup-errors.jsonl` は必要に応じて回収時の観測やエラーを残す。回収時の追加情報で標本を更新しない。

完全閉鎖には `observer.jsonl` の全電文、末尾の封印、実起動に結び付いた `eof.json` が必要。破損や上限超過では有界な検査範囲、拒否位置、全長を区別し、元のファイルを保持する。受信時の電文上限違反では `observer-rejected.bin` に最初の異常電文の先頭最大4,097バイトを残す。`read` は原本全体の外部 digest を照合後、結果と拒否点を再計算し、ゲームの再起動や追記は行わない。不成立を再読しても終了コードは非0のまま。検証不能な記録は理由とともに区別する。媒体障害等で原本自体を保全できない場合には親がその限界を記録して停止する。

`controls` と `schema-controls` は合成対照に限る。実機列では実原本のメモリ上の別コピーを個別に改変し、SHA-256 を再計算してから指定の構造検査で拒否されることを確認する。外部 digest の誤りも別に拒否する。全原本と外部照合値の両方を支配する管理者、悪意あるビルド環境、全ゲーム状態の復元は保証範囲外。
