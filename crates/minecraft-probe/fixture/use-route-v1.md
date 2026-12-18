# 通常の食料使用を本人の処理位置まで追う私有実験

private-use-route v1 は D-T07g-03 の通信経路だけを検証する。対象は同一 Linux ホストの新規 Survival 世界と専用の普通の参加者 HudResident。指示は固定、区分は REFERENCE_ONLY。人間や他サービスの参加しない単一利用者の試験環境を使う。既設の世界、共有サーバー、外部接続、LIVE には適用しない。

## 再現

リポジトリのルートで以下を実行する。専用 SSD 上の既存の出力親とビルド先は本人所有の 0700 とし、原本、ビルド先、実行記録を分離する。固定された依存と二つの Rust toolchain をオフラインで使用する。通常検査にはサーバーと DB を使わない。実機検査は毎回、新規の計測版と固定した無改変版、専用 PG17 を実行する。

```bash
source "$HOME/.local/state/emo-development/ssd-env"
export CARGO_TARGET_DIR="$v/cargo-use-route"
export EMO_USE_UPSTREAM="$s/vendor/Pumpkin" EMO_USE_CONTROL="$s/vendor-target/debug/pumpkin"
export EMO_USE_ROOT="$v/trials" EMO_USE_BUILD="$v/cargo-pumpkin-route" EMO_PG17_BIN="$s/postgres17/bin"
unset DATABASE_URL EMO_DATABASE_URL EMO_TEST_DATABASE_URL EMO_BODY_DATABASE_URL
cargo +nightly-2026-12-09 test --locked --offline --manifest-path crates/minecraft-probe/Cargo.toml --test use_route -- --nocapture --test-threads=1
cargo +nightly-2026-12-09 test --locked --offline --manifest-path crates/minecraft-probe/Cargo.toml --test use_route -- --ignored --nocapture --test-threads=1
```

実機検査は同じビルドの `use-route run` の出力にある `run` と、隣接する独立ファイル `saved` に保存した SHA-256 を別プロセスへ渡す。再確認には実機検査の記録に出た RUN の絶対パスと SAVED_DIGEST の64桁を使う。

```bash
"$CARGO_TARGET_DIR/debug/use-route" read "$RUN" "$SAVED_DIGEST"
```

## 実行物と試行

- Minecraft Java 26.3、protocol 777。Azalea のリビジョンは `d9735f79bb9837503eb4e72af2090d8c1ed2aee7`。Pumpkin `78a398a077bf4dbc74e42f718a9b042478a47a65` の通常実行物は SHA-256 `220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9`。
- Rust の準備処理が .git を除く14,289ファイルを生バイトの相対パス順に読み、各 SHA-256 の小文字 hex、空白二つ、相対パス、NUL の連結を SHA-256 `66ca4fe68d7c3a4b7312e6cc9d390effed40bf807af796322708244a109b3659` と照合する。Cargo.lock は `c50048d5c2edea960eedc89bc205b82be24cde4477b1191bc257914e9cd1aef4`。原本や複製のリンクを拒否する。
- 新規の私有複製だけに `src/use_route/overlay/hooks.rs` で指定した原本ハッシュと行位置で宣言と呼出しを挿入し、観測用の自作 Rust を加える。既存のゲーム処理とイベント順を維持する。Rust 1.100.1 の `cargo +1.100.1 build --offline --locked -p pumpkin --no-default-features` を専用 target で実行する。上限は2,100秒。変更後の全内容、固定版と計測版、ツール、引数、当該コピー固有のビルド識別子を照合する。変更後の実行物の SHA-256 は試行ごとに記録する。上流の本文・複製・サーバー実行物を配布しない。
- 両世界の起動より前に登録情報を保存する。新しい PG17 の TCP は無効、同期保存を有効にし、0700 の専用ディレクトリに Unix socket を置く。長いパスは親が開いた同一ディレクトリの /proc 経由で短く指定する。
- 新規世界ごとに fixture/pumpkin.toml の Java ポートだけを変更する。設定は補完前後で固定する。LAN、追加サービス、認証、プラグイン、テレメトリ、更新確認を無効にする。実行前のポート確保と各接続直前の設定、PID、実行物、/proc の IPv4・IPv6 の待受と inode を照合する。許可先は当該プロセスの 127.0.0.1 だけ。入場後もプレイヤーとサーバーの両端を照合する。ゲーム子の環境は消去し、コンソールは親だけが持つ。
- 参加前に Overworld の対象チャンクの読み込みを一意の応答で確認する。y199 の石225個、(8,199,8) の床と直上2段の空気を照合し、初期スポーンを (8,200,8) に設定する。移動と転送は行わない。毎回、新しい接続とし、本人の位置、接地、生存、UUID を本人とサーバーで個別に照合する。起動待ち25秒、読み込み確認250 msを最大60回、通常のコンソール照会3秒、本人の準備18秒、終了待ち12秒、サーバー停止20秒。失敗時は後続を中止し、子を回収して理由と途中記録を残す。同じ試行をやり直さない。

|世界|登録した接続順|固定手順と照合点|
|---|---|---|
|計測版|setup|リンゴ3個を準備する。送信0|
|計測版|full|満腹時の使用指示を拒否し送信0。標本後に次の接続用に空腹効果を設定する|
|計測版|interrupt|通常使用1回、380 ms以上置いて事前登録した途中解除1回。実開始、解除、クリアを照合する|
|計測版|first、second|同じ世界の同じ生存者が接続し直し、各回1回だけ通常使用する。固有の開始と完了分岐への到達、クリアを照合する|
|通常版|setup、control|リンゴと空腹を準備した後、通常使用1回。計測経路を用意せずサーバー側の受信数は欠測|

## 原本と判定

各操作前の本人標本を Store の入力、フレーム、outbox に結び、試行、世界、起動、接続の照合記録、世代、writer、nonce、期限、操作を固定する。解除は同じフレーム内で元の操作に結んだ専用メッセージとする。一度だけ claim し、送信ごとに T05r の実アクチュエータを対象とした admission を取得する。期限は標本から4秒、ローカル許可は要求から600 ms以内。ECS 排他内で本人と現在の権限、接地、正の HP、空腹、46枠と ECS の一致、主手と副手、通常 reach と空への照準を再確認する。直前の受信済み上限 E と実際の送信イベント、時刻、手、向き、seq、本文を記録する。許可区間でサーバー応答を待たない。

計測時には一回限りの16バイト nonce と UseItem 本文の SHA-256 を `emo:use` で直前に送る。既存の UseItem 本文に識別子を埋め込まない。実接続の受信順、本文、Player、実際の set_active_hand と item の生存期間を検査する。完了分岐では消費処理から戻り、主手が一致した箇所を観測する。取消、手や世代の不一致、別開始、切断、死、同期不能、欠落、順序矛盾では相関を採用しない。判定に ACK、経過 tick、統計、音、初回実績、HUD や個数の差を使わない。

計測版だけに渡す Unix SOCK_SEQPACKET で4,096バイト以下の連番付き原本と終了を受け取り、SCM_CREDENTIALS の PID と uid、版、時系列を照合する。発生と親が発見した時刻は別々の CLOCK_MONOTONIC ミリ秒値を使う。世界 tick も記録する。本人 HUD、所持品の生値と欠測をそのまま保持する。計測記録は本人の観測、選択、推論、教師、学習に渡さない。

`proof.json` を外部 SHA-256 で照合し、実行原本、全登録接続、別プロセスで読取専用に再起動した PG17 の入力、フレーム、outbox、claim、admission を照合する。再読の前後で確定行の一致を要求し、再送も追記もしない。PG 自体の起動・停止に伴う物理管理ファイルの更新は起こる。`check-copy` は改変対照専用の構造検査であり、実機判定は発行しない。外部照合値と全原本の両方を支配する管理者、悪意あるホストやビルド環境への耐性は範囲外。

全送信で汎用消費結果は UNKNOWN、未送信は NOT_SENT。栄養・在庫の因果関係、生活判断、G02 達成を主張しない。Store の成功確定、C-055/057、教師、信用は0件。
