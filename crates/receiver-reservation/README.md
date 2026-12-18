# 一回の局所信号と物理受信者の予約

`emo-receiver-reservation` は Linux と私有 PostgreSQL 17 の合成検証用ライブラリ。
適用範囲は `REFERENCE_ONLY`、契約は `receiver-reservation` v1。
子が専用の監査ファイルへ書く `S` と `T` の一行ずつが、ここで実行する信号の全て。
ゲームや外部サービスには接続しない。継続 lease、世界の結果確定、学習、本人向け知覚には使えない。
v2 の R-010、R-014〜016、R-019 と INT-006、008、010 に関する部分検証に限定する。

## 正本と API

1. ローカルの専用 PG17 を新規に用意し、空の DB に
   `Store::init_with_receiver_reservation(profile)` を実行する。profile は raw か anchored-v1。
   Unix socket は所有者の専用の絶対パス一つ、モード 0700。TCP は無効。WAL の耐久設定は on。
   既存の schema、通常 DB、他のオブジェクトがある DB への追加は拒否する。
   通常版と同じ初期化ロックで 0001、0002、指定の物理形式と 0003 を一取引で確定する。
   既存の専用 DB は同じ profile でだけ再開する。SQL digest、実表・view・制約・
   索引・FK の内部 trigger を含む有効状態、system identifier、DB 名・OID、PGDATA と socket を照合する。
   不一致は運用停止とし、自動修復しない。
2. `Supervisor::connect` は専用 DB の検査を通った一接続を所有する。
   接続後も予約、境界の閉鎖、照会、退役と再照会の各取引で登録表に共有ロックを取り、
   版番号 1・2・3 と対応する各 digest、anchored-v1 では保存形式の実登録行と
   digest も再照合する。ロックは各取引内で解放する。
   監督者の固定 Rust 実行物は起動時に `CHILD_ARGUMENT` を判定し、該当時はすぐ
   `child_main()` へ渡す。検証例の `main.rs` がこの入口。
   `Receiver::launch` で同じ実行物の子と専用 pipe を作る。
   受信者や送信端を複数の scope、接続で使い回す経路は設けない。
3. 実入力を `Store::ingest` で確定してから、`Receiver::original` の全 bytes を
   一つの安定した message ID の outbox として、状態と入力適用と同じ `Store::commit` に含める。
   8 KiB 以下の JSON の原文は DB 識別、scope、発行 writer、版、ID、受信者、
   接続と一回の開始・接続喪失時の一回の停止を含む。許可用の別名や停止専用 ID を発行しない。
4. `Receiver::ask` で子が CLOCK_MONOTONIC の起点を採る。
   `Supervisor::reserve` は READ COMMITTED で 0002 と共通の scope mutex、
   head 行の順に取得する。直近の版、現在と発行時の writer、入力、原文と digest、
   受信者、未使用・未照合・非 legacy を検査する。予約・claim・ticket を同期確定し、
   成功応答を確認した一つの呼出しだけが `Permit` を得る。
   `Receiver::present` がそれを消費する。応答や送達が不明なら同じ ID で
   `Supervisor::status` と `Store::outbox` を照会する。照会、再接続、再起動から許可は発行しない。
5. `Supervisor::acknowledge` は同じ子の ACK を確認して短い境界だけを閉じる。
   送信時から最大 750 ms を ACK 待ちに割り当て、喪失時は所有 pidfd にだけ停止要求を出す。
   受領済み ACK の再照会は子を停止せず拒否する。
   両端で改行込み 4096 bytes までの一行を読み、先読みした後続行を接続ごとに保持する。
   分割受信や先行応答の照合で待機期限を延長しない。
   監督者が `Receiver::reap` で実終了を回収する。待ちは最大 2 秒。
   受渡し・継続・子の終了を待つ間に DB 取引や head、advisory lock を保持しない。
   `Supervisor::observe_disconnect` は元の backend の喪失を専用路で知らせる。
   開始 ACK が未読、保留、喪失のいずれでも、読み取りに先立って停止を通知する。
   同じ要求の開始 ACK と停止応答を別々に照合する。切断後の応答で境界は閉じない。
   子は最初の処理機会に、開始済みの場合に限って事前に束縛した一回の停止を消費する。
   両信号の書込み前後を同じ時計で挟み、元の要求から 600 ms 未満だけを許す。
   境界一致と超過は拒否する。書込み中に期限に触れた場合も検証失敗とし、結果は不明のまま扱う。
6. `Supervisor::retire` は正本から同一の予約・受信者・ticket を照合する。
   同一の host、boot、UID、PID と time namespace、procfs の観測条件で
   `pidfd_open` の ESRCH を確認し、元の私有ファイルの dev、ino、固有値と
   独立に開いた FD による排他 flock を確認する。確定までその錠を保持する。
   実終了で未完の境界を `observed_exit` として閉じ、同じ取引で物理保持を一度だけ外す。
   既に閉じた `gateway_boundary` は維持する。退役後の同じ照会は無害。
   DB の証跡は監督者の観測を関連付ける digest で、OS の署名ではない。

| 永続事実 | writer 交代 | 同一 scope の追加投入 |
| --- | --- | --- |
| 短い境界が未完、物理保持あり | 拒否 | 拒否 |
| 短い境界を閉鎖、物理保持あり | 拒否 | 拒否 |
| 終了を確認して退役、効果は UNKNOWN | 許可 | 拒否 |

`holding_epoch` から head への即時 FK が単独の UPDATE にも働く。
保持中も同じ分岐の独立した入力・状態確定と別分岐の処理は可能。
古い CLI が閉鎖済み ticket に対する回復を無変更で完了しても、物理保持は別に検査する。
v1 は退役後も別 ID を含む新規投入を禁じ、原操作、claim、発行時の writer と未照合を保つ。
停止や退役で receipt を作らない。

## 信頼と故障の範囲

同じ Linux ホストの専用の利用者、監督者と DB 管理者を信頼する。子を任意の PID から登録できない。
固定実行物の SHA-256 と実体、UID、PID と開始 tick、namespace、pidfd、専用 pipe の両端を照合する。
子は空の環境で起動し、専用の標準入出力、監査先、保持 FD だけを受け取る。
直後に CLOEXEC を設定する。許可後の fork、別実行物への exec、FD の転送・複製を行わない。
`Mode::RetainWitness` だけは検査のため、操作権のない保持 FD のコピーを親に残す。
pidfd だけで転送済み FD を失効させることはできない。

停止要求、タイムアウト、Z 表示、DB session 喪失、読取失敗、再起動の推定では退役しない。
PID 再利用を疑う生存者、名前空間の差、保持 FD 残存、保持ファイル欠落・差替えの場合も保留する。
回復処理は観測した PID に信号を送らない。
任意のスケジューリング停止、悪意ある同一 UID や管理者、外に渡ったデータ、PGDATA の複製や
過去への巻戻しに対する保証はない。元の PGDATA と世代、全台帳を確認できない場合は停止する。
復元した別 DB は履歴照会に限定する。古いバックアップには以後の予約が写らない。
Core frame だけの復元や効果不明のままの世界の再開は認めない。

## 検証例

通常の単体テストは `cargo test --locked --offline -p emo-receiver-reservation --lib`。
実 DB の検証は承認済みの専用試行でのみ行う。実行例は次の変数を使う。

| 変数 | 条件 |
| --- | --- |
| `EMO_PG17_BIN` | PG17 の initdb、pg_ctl、postgres、pg_dump、pg_restore がある bin |
| `EMO_RESERVATION_ROOT` | UUID でマウントした SSD の私有作業領域直下の 0700 試行用ディレクトリ |
| `CARGO_TARGET_DIR`、`EMO_REGISTERED_CARGO_TARGET` | 同じ作業領域直下の別の専用ビルド先。双方を同じ値にする |
| `EMO_LEGACY_STORE` | 上記から独立した読取専用の旧 emo-store |
| `EMO_LEGACY_STORE_SHA256` | `801431d50f585c7e87d6235cb03008e351efb14a6d8651eae6e78ab46928faf6` |

標準の Rust 1.100.1 と PG17.12 を使い、作業ツリー直下で親が指定した検査を実行する。

```sh
env -u DATABASE_URL -u EMO_DATABASE_URL -u EMO_TEST_DATABASE_URL \
    -u EMO_TEST_ANCHORED_DATABASE_URL -u EMO_BODY_DATABASE_URL \
    cargo run --locked --offline -p emo-receiver-reservation --example verify-reservation
```

試行ごとに `rr-<8桁>` を新規に作る。同じ場所を再利用しない。
0700 の私有 Unix socket 一つ、TCP 無効、fsync・synchronous_commit・full_page_writes が on の
新しい cluster 一つを初期化する。初期化競合、変更した専用制約や物理形式の検出、旧バイナリの実 DML、
移行と既存の PostgreSQL 試験、別 session 間の実際の待ち、受渡し・停止と各障害、終了回復、
同一 PGDATA の冷再起動を調べる。破損対照は専用の別 DB 内でのみ作る。
両形式で digest を保った版番号だけの変更と digest だけの変更を試す。
anchored-v1 では保存形式の登録行の欠落と誤 digest も試す。
接続済みの監督者と新規接続の双方で拒否を確認し、保護対象の履歴を処理前後で比較する。
通常版の既存試験は postgres 7 件を両形式と anchored 1 件。実際の argv と成績を残す。
応答を利用せず監督者が終了する対照と、実 backend を切断する故障を区別する。
開始 ACK の読取前にも実 backend を切断し、通常、保留、喪失の各条件で
停止が一度だけ生じ、実終了確認まで保持と未完の境界が残ることを確認する。
監査先の S、T、前後時刻と拒否を別プロセスで検査する。
全 DB の dump と別 DB への restore を通常・専用の各形式と移行対照で比較する。
別プロセスの READ ONLY 照会で全行、原文、digest、入力適用、物理 delta、論理 bytes、
保護と退役を再構成する。sequence は last_value と is_called を保存し、欠番を履歴件数に使わない。

`events.jsonl` に実行物、時刻、予定・実施ケース、SQL の観測、起動・終了、使用量を順次記す。
番号付きの `.out`、`.err` は実 argv に対応し、読取照合時の `.out` は全行の JSON。
`*.audit`、`postgres.log`、`runner.err`、PGDATA と dump も試行別に残す。
途中終了なら最後に完了した観測までが証拠で、欠測は未確認扱い。
内部全体は 1,200 秒以内、試行 2 GiB 以内、4 回・累計 8 GiB 以内。
回収に余裕を取り 1,130 秒または 1,900 MiB で停止させる。
開発用に 6 GiB を分離し、登録ビルド先は 10 GiB まで監視する。監視は周期的で、
OS のハードクォータや任意の停止に対する時間保証は提供しない。
未実施・未回収・件数不足・skip・途中失敗は不合格。

### 別機器で旧版を照合する場合

基準 `f5b74640967347d5fa75d04e8f2c34d02c918f99` または
`737a61f0cf7e052ad26f9c232490a2e9d828bea8` の未変更の別ツリーで、当時の
workspace manifest と Cargo.lock をそのまま使う。空の隔離先を `CARGO_TARGET_DIR` に設定する。
ビルド前に commit・tree、manifest、lock、persistence のソースと当時の migration、固定依存の
SHA と Rust 版、対象機器を記録する。

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
    cargo +1.100.1 build --locked --offline -p persistence --bin emo-store
sha256sum "$CARGO_TARGET_DIR/debug/emo-store"
```

生成物を別の識別子で記録する。ここに固定した旧版 SHA は今回の対照実行物の読取照合値。
他の機器のビルドで得た値で今回の登録を置き換えない。
