# 通常のリンゴ使用で食料と主手に生じる書き込みを検証する

`private-use-writes.v1` は D-T07g-04 の固定手順を再現する私有計測器。Linux の同一利用者が管理する新規 Survival 世界で、通常権限の本人がリンゴを一つ使ったときの栄養と主手の実書き込みを個別に検査する。区分は REFERENCE_ONLY。送信済みは UNKNOWN、未送信は NOT_SENT のまま。成功 receipt、Store.confirm、判断、教師、学習、信用、本人への測定入力はすべて0。世界と DB の原子性、生活判断、G02 や LIVE の達成を判定しない。

## 再現方法

固定した依存をオフラインで用意し、専用 SSD の試行親と Pumpkin のビルド先を所有者専用の 0700 にする。既存の use-route、共有 DB、他の実験の保存先とは分ける。以下はリポジトリのルートで実行する。通常テストは権限、受信列の順序、数値、競合などを検査し、サーバーも PG も起動しない。

```bash
source "$HOME/.local/state/emo-development/ssd-env"
export CARGO_TARGET_DIR="$v/cargo-use-effects"
export EMO_USE_ROOT="$v/trials-use-effects" EMO_USE_BUILD="$v/cargo-pumpkin-effects"
export EMO_USE_UPSTREAM="$s/vendor/Pumpkin" EMO_USE_CONTROL="$s/vendor-target/debug/pumpkin"
export EMO_PG17_BIN="$s/postgres17/bin"
unset DATABASE_URL EMO_DATABASE_URL EMO_TEST_DATABASE_URL EMO_BODY_DATABASE_URL
cargo +nightly-2026-12-09 test --locked --offline --manifest-path crates/minecraft-probe/Cargo.toml --test use_effects -- --nocapture --test-threads=1
```

専用実機検査は次の一回で全5世界・18接続を事前登録し、新規 PG17 を使う。テストが `use-effects run` を呼び、停止後に専用の別プロセスで全例を再読する。原本の複製だけに改変を加えた拒否検査も行う。失敗した操作を新しい ID や別の接続で置き換えない。

```bash
cargo +nightly-2026-12-09 test --locked --offline --manifest-path crates/minecraft-probe/Cargo.toml --test use_effects -- --ignored --nocapture --test-threads=1
```

再読だけを行うときは同じ環境と実行物を使う。RUN に試行ディレクトリの絶対パス、SAVED_DIGEST に実行時の出力 `saved` が示す隣接ファイルから独立に保管した SHA-256 の64桁を指定する。

```bash
"$CARGO_TARGET_DIR/debug/use-effects" read "$RUN" "$SAVED_DIGEST"
```

事前診断を行う場合は同じ環境で `use-effects diagnostic 1` が新規の一人一食、`use-effects diagnostic 2` が別世界の W4 一回を実行する。各回とも専用の登録、原本、DB と外部照合値を使用し、1 の再読と両書き込みの確認後だけ 2 へ進む。診断1では遅れの有無を記録する。正式 W2 の合格には実際の遅れを要する。診断、過去の記録、通常テストを正式実機の成績に数えない。

## 固定した原本と境界

- Minecraft Java 26.3、protocol 777、Azalea `d9735f79bb9837503eb4e72af2090d8c1ed2aee7`。Pumpkin `78a398a077bf4dbc74e42f718a9b042478a47a65` の通常実行物の SHA-256 は `220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9`。
- .git を除く14,289ファイルについて、相対パスの生バイト順で各 SHA-256 の小文字 hex、空白二つ、相対パス、NUL を連結し、全体の SHA-256 `66ca4fe68d7c3a4b7312e6cc9d390effed40bf807af796322708244a109b3659` を確認する。Cargo.lock は `c50048d5c2edea960eedc89bc205b82be24cde4477b1191bc257914e9cd1aef4`。
- 観測点は [固定した原本と挿入行](../src/use_effects/overlay/hooks.rs)、書き込み経路と除外条件は [対象表](../src/use_effects/overlay/WRITERS.md) を参照。新規の私有複製だけに観測用 Rust を追加する。全変換結果と挿入を逆にたどった元のバイト列を検証する。上流本文、複製、実行物を配布しない。Rust 1.100.1 の `cargo +1.100.1 build --offline --locked -p pumpkin --no-default-features` を専用 target で実行する。上限は2,100秒。ツール、引数、追加ソース、複製固有のビルド識別子、計測版と通常版の実行物を照合する。
- 新規世界は fixture/pumpkin.toml の Java ポートだけを変える。設定の補完前後、127.0.0.1 の Java 待受、IPv4・IPv6 のソケット表、起動時刻、PID、UID、実行物、inode と接続両端を照合する。LAN、付加サービス、外部接続、プラグインを無効にする。PG17 は TCP 無効、同期保存、専用 Unix socket。ゲーム子の環境と FD を分離し、研究者のコンソールは親だけが操作する。
- 入場前に対象チャンクの読み込み、y199 の石225個、各地点の床と直上2段の空気、初期スポーンを照合する。起動待ちは25秒、読み込み確認は250 ms を最大60回、その他の照会は3秒、本人の準備は18秒、終了待ちは12秒、サーバー停止は20秒、1接続は45秒、1世界は240秒を上限とする。失敗時は途中記録と理由を残し、子を回収して停止する。

## 登録した実機対照

|対象|固定した順序と必要な証拠|
|---|---|
|W1・W2 共通|同一世界の HudResident にリンゴ3個を準備する。満腹時の送出は0。次に空腹で一度開始し、380 ms 以上置いて専用の許可で一度だけ途中解除する。実開始、解除、clear、本人由来の書き込み0を検査する。|
|W1|同じ生存者が新しい接続で一食ずつ二度使う。各接続内で実際の食料増加と選択枠の一個減、本人の46枠、両軸の変更受信と整合を要求する。|
|W2|三度目はリンゴ一個から生の個数0への代入を記録する。新規ログインの完全な本人46枠でも空を照合する。三食のうち少なくとも一回、最初の食料値変更の受信時点で選択枠は旧値のままであり、同じ接続の後の実受信で変更する必要がある。|
|W3|別世界で準備、満腹、中断を行う。実解除と clear を親が受信し、両許可が閉じた後だけ `effect give HudResident minecraft:saturation 1 3 true` と `clear HudResident minecraft:apple 1` を各一度実行する。別由来の二つの実書き込みと、W1 第一食と同じ食料・数量の前後を検査する。再入場時の絶対値を別に記録する。本人使用由来の証拠は0。|
|W4|空腹で一度開始する。実 active を受信し許可を閉じた後だけ `effect give HudResident minecraft:saturation 1 0 true` を実行する。発生順が active、別原因の実 level 書き込み、本人の eat、主手への代入、clear であることを確認する。食料の帰属は保留する。|
|W5|先に別人 HudVisitor を x=11.5 で準備する。退出後にスポーンを切り替え、x=8.5 の HudResident が11秒待機する間に HudVisitor が再入場し一度使う。両者とも y=200、z=8.5。別プロセス、別 UUID、別接続、通常権限、位置、生存、接地、本人標本と個別の許可を照合する。対象本人は送出0。別人の実完了と二書き込みは研究者用の対照に限る。|
|W6|固定通常版で空腹からの使用を一度行い、本人の食料と在庫を測る。marker、計測 FD、計測資料は0。サーバー側の受信・書き込みは欠測。|

## 原本の照合と出力の読み方

1. 親は `registration.json` に全例を固定する。PG17 の原文、フレーム、outbox、現 writer、実アクチュエータの一度の claim と admission を操作ごとに照合する。解除は同じ使用に結ぶ。期限は事前標本から4秒、局所許可は子の要求から600 ms 以内。ECS 排他内で正の HP、Survival、空腹、空への照準、通常 reach、本人メニュー全46枠と ECS の一致、選択主手の既定リンゴと空の副手を再検査し、直前の受信上限 E と実送信本文を記録する。許可中はサーバー応答を待たない。
2. 子の原本は世界ごとの不透明な nonce 配下の `actor.jsonl` に置く。計測版の専用 SOCK_SEQPACKET は1本で、親が SCM_CREDENTIALS と送信元を照合する。1件4,096バイト、1世界4,096件まで。本人操作からの候補だけを `effects.jsonl`、他の監査資料を `observer.jsonl` に分離する。前者が空の場合もある。再読時に両列の役割と連番、終端、書き込み数を照合する。発生順と送信順は別に扱う。書き込みの明細はゲームのロック外で停止時にまとめて送る。
3. 計測時は直前の marker に nonce と通常 UseItem 本文の SHA-256 を入れる。実接続の受信順、同じ本文、身体、使用世代、active、消費呼び出し、主手一致、実 setter、clear を照合する。栄養では二つの元の load の直前、実計算、level と saturation の各 store の前後、再読を検査する。主手では selected の読取前から、既存の書込ロック内の代入先の旧値、引数、代入後の値までを追う。実書き込み中、marker から clear、事前から事後標本の各範囲で別の writer を検査する。同値再格納、変更と差し戻し、同一 ms の曖昧な標本境界も競合に含める。
4. `changes` は同一 login 内の受信履歴。各軸で login < 事前値の packet ≤ 事前標本 ≤ E < 最初の値変更 ≤ 最終 carrier ≤ 事後標本を検査する。HP だけの変更や同値の再掲を食料の変更に数えない。事後標本は最終投入から3,600 ms 以上置く。`at_first_food` は食料値が最初に変化した packet までの選択枠。`same_batch` が真なら同一 ECS 更新内の受信順だけを示す。二つの表示時刻、期限超過や恒久欠落を推定しない。別 login の絶対標本を過去の受信列へ補わない。`controls` は検証器内の複製だけに遅配、未配送、新鮮な矛盾を与えた結果。
5. `audit` は研究者が照合する実書き込み、競合、本人受信との整合。`measurement` は認証した本人候補から取り出した固有 ID、使用参照、軸別の値と欠測に限る。slot は本人メニュー枠、item ID、個数の前後、component patch 件数の前後の順。食料の帰属を保留したときは `missing_food` に理由を示す。本人の受信が遅れても独立な実書き込みは消さない。本人・他人の子へ監査、介入、測定を返さない。
6. 原本読取の上限は16 MiB、許可フレームは65,536バイト。`read` は外部照合値で `proof.json` を検証し、実行物、原本、ログ、設定、停止した PG17 を別プロセスで読取専用に再起動した結果を再照合する。再送、追記、確定行の変更は0。PG の起動・停止による管理ファイルの更新は生じる。`check-copy` は外側の digest を再計算した改変対照用の構造検査で、実機の証拠は発行しない。外部照合値と全原本を支配する管理者や、悪意あるビルド環境は保証の範囲外。
