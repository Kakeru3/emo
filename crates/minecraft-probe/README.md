# Pumpkin と Azalea の実接続試験

同じ offline account で専用の Java 世界に 2 回接続する。最初のプロセスが spawn 後に自身の XYZ を測定し、1 秒前進して停止後の XYZ を記録する。次のプロセスが新しい接続から同じ account の XYZ を読み取り、3 軸を照合する。

| 項目 | 固定値 |
|---|---|
| Pumpkin | `78a398a077bf4dbc74e42f718a9b042478a47a65`、Rust 1.100.1 |
| Azalea | `d9735f79bb9837503eb4e72af2090d8c1ed2aee7`、nightly-2026-12-09 |
| Minecraft Java | 26.3、protocol 777 |
| 接続 | `127.0.0.1:25579`、IPv4 loopback、offline login |
| 判定 | 水平移動距離が 0.1 block 以上、再接続時の各座標の絶対差が 0.000001 block 以下 |

## ビルド

プロジェクト直下から端末 A で以下を実行する。この crate は独立した Cargo workspace と lockfile を持つ。Pumpkin のビルドには C リンカー等の上流ソースのビルド環境が必要。

```sh
set -eu
probe=$(realpath crates/minecraft-probe)
fixture=$(mktemp -d)
printf '%s\n' "$fixture"
git clone https://github.com/Pumpkin-MC/Pumpkin.git "$fixture/source"
git -C "$fixture/source" checkout --detach 78a398a077bf4dbc74e42f718a9b042478a47a65
CARGO_TARGET_DIR="$fixture/build" cargo +1.100.1 build --locked \
    --manifest-path "$fixture/source/Cargo.toml" --package pumpkin --no-default-features
mkdir "$fixture/server"
cp "$probe/fixture/pumpkin.toml" "$fixture/server/pumpkin.toml"
cd "$fixture/server"
"$fixture/build/debug/pumpkin"
```

コンソールに Java Edition が 127.0.0.1:25579 で起動したことを確認する。専用世界は `$fixture/server/world` に保存される。既存の同一世界を再開する際は同じ `$fixture/server` で同じ binary を起動する。

## G01 私有世界の歩行、視線、壁との衝突と再接続

G01 は固定した Minecraft Java 26.3（protocol 777）の通常プレイヤーで **PASS / REFERENCE_ONLY**。新規の私有世界3個で、同じサバイバル個体 MoveResident の歩行・視線変更・衝突・切断と再接続を測定した。研究者は準備ログインで通路と目印を設置し、測定時は独立したサーバー照会で位置・向き・体力・UUID・時刻・目印を照合した。プレイヤーは各観測点で次へ進む合図だけを受け取る。[試験条件](fixture/movement-g01.md)・[補正と時計の登録](fixture/movement-g01-corrections.md)・[3試行の測定値と以前の失敗例](../../docs/ai-dev/implementation/acceptance-runs/G01-reference.json)

3世界とも幅0.600000024の身体が同じ前進入力で空いた通路を2.944652ブロック進み、壁面 z=11 の手前で中心が z=10.699999988 に止まった。登録した各8標本の区間は通路698〜723 ms、接触686〜701 msで、接触区間の変位は全て0だった。開始時は前方の発光壁に9本の視線が当たり、背後の目印は見えなかった。180度向くと壁は視野から外れ、背後の目印に342本の視線が当たった。停止時と新しい接続で前方の壁に当たった視線は各1836本で、UUID・位置・向き・体力もサーバーと一致した。各試行の証拠は本人の46標本、測定中の6定点×7応答と準備時の7応答。試験器は学習モデルを使わず、実参加者との生活は M6-LIVE で扱う。

### 原本3試行を再読する

公開した3試行の圧縮ファイルには、各回の `receipt.json` とそれに束縛された14ファイルの原文を収めた。Linux、Git、Rustup、Cリンカー、tar/gzip、sha256sum、jq を使用する。次のコマンドをリポジトリ直下から実行すると、受入時のソースと独立した lockfile で通常プレイヤーと測定器をビルドし、保存済みの各試行を別プロセスで検証できる。依存の初回取得にはネットワークか事前に用意した Cargo キャッシュが必要。

```sh
set -eu
g01_runs=$(realpath docs/ai-dev/implementation/acceptance-runs)
g01_report="$g01_runs/G01-reference.json"
g01_tmp=$(mktemp -d)
mkdir "$g01_tmp/src" "$g01_tmp/captures"
git archive cb1fdeecf19c119820323afa2c34ac3f94347baa -o "$g01_tmp/source.tar"
tar -xf "$g01_tmp/source.tar" -C "$g01_tmp/src"
g01_manifest="$g01_tmp/src/crates/minecraft-probe/Cargo.toml"
export CARGO_TARGET_DIR="${G01_TARGET_DIR:-$g01_tmp/build}"
cargo +nightly-2026-12-09 build --locked --bins --manifest-path "$g01_manifest"
g01_runner="$CARGO_TARGET_DIR/debug/gateway-trial"

g01_capture="$g01_runs/G01-r4-captures.tar.gz"
printf '%s  %s\n' "$(jq -er .replay_archive.sha256 "$g01_report")" "$g01_capture" | sha256sum -c -
tar -xzf "$g01_capture" -C "$g01_tmp/captures"
for name in formal tester-movement tester-combined; do
    receipt=$(jq -er --arg name "$name" '.physical_runs[] | select(.directory == $name).receipt_sha256' "$g01_report")
    "$g01_runner" movement-read "$g01_tmp/captures/$name" "$receipt" > "$g01_tmp/$name.json"
    jq -e --arg name "$name" --slurpfile actual "$g01_tmp/$name.json" \
        '.physical_runs[] | select(.directory == $name).cold_read == $actual[0]' "$g01_report"
done
```

3回とも `true` なら当時の測定値を再計算できた。履歴の改変に対する検査も同じ原本から実行できる。次は検査用コピーの入力・衝突・視覚・再接続・サーバーログの参照先を変更し、正しい原本との差を検出する Rust の検査である。包み直した記録に正しいダイジェストを付けて行う補正・時計対照も含め、各コマンドで1テストが実行される。

```sh
export EMO_G01_ARCHIVE="$g01_tmp/captures/formal"
export EMO_G01_CONTROL_DIR="$g01_tmp/motion-controls"
export EMO_G01_CLOCK_CONTROLS="$g01_tmp/clock-controls"
for check in independent_recorded_controls rejects_interval_and_pre_sample_corrections host_clock_controls; do
    cargo +nightly-2026-12-09 test --locked --manifest-path "$g01_manifest" \
        --bin gateway-trial "$check" -- --ignored
done
```

### 新しい私有世界で測定する

上記のビルド済み測定器に加え、登録済みの Pumpkin 実行ファイルを `PUMPKIN` に指定する。上流のソースは commit `78a398a077bf4dbc74e42f718a9b042478a47a65`、Rust 1.100.1、`--no-default-features`。取得とビルド例は本書冒頭にある。原本と同じ登録で起動するには下記のバイナリ SHA-256 が一致する必要がある。同じ commit の別ビルドでもリンカーや環境でバイト列は変わり得る。サーバーバイナリは外部依存で、上記の保存原本の再読はビルドした測定器だけで行える。

```sh
: "${PUMPKIN:?登録済みの Pumpkin 実行ファイルを指定してください}"
printf '%s  %s\n' 220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9 "$PUMPKIN" | sha256sum -c -
port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
g01_new=$(mktemp -d)
"$g01_runner" movement "$PUMPKIN" "$g01_new/world" "$port" > "$g01_new/result.json"
receipt=$(jq -er .receipt_sha256 "$g01_new/result.json")
"$g01_runner" movement-read "$g01_new/world" "$receipt" > "$g01_new/read.json"
jq -es '.[0].measurements == .[1] and .[1].g01_qualified and
    .[1].motion_attribution == "ordinary_uncorrected" and .[1].ordinary_samples == 46' \
    "$g01_new/result.json" "$g01_new/read.json"
```

この手順は Python 3 で空き loopback port を選ぶ。測定器とプレイヤーは同一Linuxホスト・時刻名前空間で動かし、試行の receipt を観測ファイルと別に保管する。タイミング、ゲームtick、接続ID、receiptは新しい世界ごとに変わる。中断時は `"$g01_runner" movement-timeline "$g01_new/world"` で残った標本を診断できる。サーバーで照合したのは停止した定点で、途中の身体は標本ごとに観測した。ほかの衝突形状や連続的なサーバー軌跡の測定は別の試験を要する。

## 実行と保存確認

プロジェクト直下から端末 B で実行する。run_report.json はこの実行専用の場所に保存する。

```sh
set -eu
cd crates/minecraft-probe
cargo test --locked
cargo run --locked -- status 25579
run_dir=$(mktemp -d)
cargo run --locked -- run 25579 EmoWalk > "$run_dir/run_report.json"
cat "$run_dir/run_report.json"
```

`run` の JSON は Java status の protocol と版名、port、account、移動前後と再接続後の XYZ を含む。初回接続後は明示的に切断してプロセスの終了を待つ。spawn 待ち 30 秒、status 5 秒、client プロセス全体 50 秒が上限。接続失敗・再接続時の座標差・移動量不足・timeout は非ゼロで終了する。地形などで歩行できなかった試行も失敗として残す。再試行、テレポート、世界のリセットは行わない。

端末 A のサーバーコンソールに `stop` を入力して正常終了を待つ。そのまま端末 A で以下を実行して同じ保存世界を起動する。

```sh
"$fixture/build/debug/pumpkin"
```

端末 B で前回の報告と新プロセスからの再観測を照合する。verify は移動を指示せず、一致した XYZ を JSON で返す。終わったら端末 A で再度 `stop` を実行する。

```sh
cargo run --locked -- verify 25579 EmoWalk "$run_dir/run_report.json"
```

この probe の観測対象は本人の位置である。WorldBridge の知覚フィルター、inventory、技能、死亡・再出現、操作台帳の UNKNOWN 照合、TRAINED_CORE の生活は後続試験に残る。

## R-007 の局所観測試験

`gateway PORT ACCOUNT` は、指定した loopback サーバーに通常の offline プレイヤーとして入り、前方の観測、300 ms の前進と停止後の観測、180 度回転後の観測を JSON で返す。身体は本人の位置、視点、向き、接地と受信済みの体力・食料・満腹度。スロットは本人用メニュー 0 の全 46 枠を絶対状態として受信した場合に限り `observed_complete=true` を返す。各スロットから item ID と個数を読む。アイテムの内部属性は収集しない。他のメニューや未対応のスロット更新、欠測が入ると次の完全同期まで `observed_complete=false` とする。同じゲーム接続で受けた本人宛てのダメージ・被弾アニメーション・拾得だけを最近 32 件まで返す。攻撃者の正体、被弾元の正解座標、他人の装備や所持品は出力対象外である。

`local_gateway_sample` は限定した観測プロファイルで、`docs/05_contracts.schema.json` の完全な PerceptionFrame への変換は未実装。身体と受信状態を一つのクライアント ECS 読み取り中に採取する。`source_session` と `client_packet_seq` が接続単位の来歴であり、`own_inventory.revision` と `sight_source_packet_seq` は別々の受信位置を指す。再掲イベントの識別にもセッションと個別の受信順を使う。`latest_server_game_tick` は最後に受信した SetTime の値。全観測を一括したサーバー revision は未知。空気量、音声、遠隔エンティティや会話は未対応として null を返す。セル配列は今回の観測だけを表し、配列にないセルや対象の世界での状態は未知のままとする。

視覚はデフォルト overworld の水平 100 度、垂直 70 度内を 2 度間隔でサンプリングする。各 ray は最長 32 ブロックで、視点の chunk の境界、未観測データ、格子境界の曖昧な交差、最初の非空セルで停止する。形が既知の発光立方体と、直前の空気セルで同一パケットの block light が 8 以上の登録済み立方体を識別する。スカイライトは明るさ判定に使用しない。`sample_hits` はその表面に届いた ray の本数。同じ LevelChunkWithLight の地形と光を組み合わせ、後続の地形または光更新後は新たな完全パケットまで対象 chunk の観測を保留する。クライアント内部の受信キャッシュから取り出すのは地形セクションと光で、ブロックエンティティ、収納データ、heightmap を gateway に保管しない。完全 chunk、レイの途中で棄却したセル、公共・私信の混在しうるチャット、サーバー監査ログは本人の出力に入らない。

### 専用世界で再現する

先の手順に従って固定 SHA の Pumpkin をビルドする。この crate のディレクトリで実行する。試験には未使用のポート、CPU、専用世界用ディスクが必要。実験者が Rust の gateway-trial ハーネスを起動し、新規ディレクトリにサーバー、監査、本人出力を別々に作る。

```sh
export CARGO_TARGET_DIR="$(mktemp -d)"
cargo build --locked --bins
cargo test --locked
root=$(mktemp -d)
"$CARGO_TARGET_DIR/debug/gateway-trial" /absolute/path/to/pumpkin \
  "$root/trial" 25593
cat "$root/trial/audit/check.json"
```

ハーネスは研究者側のコンソールで足場、前方の glowstone、壁の後ろの sea lantern、後方の shroomlight を設置し、本人へリンゴ 3 個を渡す。本人は再接続で絶対所持品を受信する。被弾イベントの入力には試験用の damage 命令を使う。観測中にコンソール FD を本人プロセスへ継承しない。壁を撤去して再接続した試行でも元の向きと回転後の両方を測る。専用の研究者用バイナリ `gateway-fixture-check` が正負の観測、本人所持品、移動、被弾を照合する。`audit/` に配置コマンド、実バイナリ SHA-256、サーバー側配置結果を記録し、`agent/` にプレイヤーの観測だけを保存する。

この試行の認証境界は私有 loopback 内の offline セッションと、Login がこの接続に割り当てた player entity ID。Mojang 認証による本人確認や OS ユーザー間の隔離は試験範囲外。操作の試験は移動・停止・回転までで、採掘、設置、消費、死亡・再出現、操作受領証による復旧、Core への正規 PerceptionFrame 取り込みは後続の対象となる。

本人の Blindness・Darkness・Nausea は受信後から解除通知まで視覚を保留し、発光ブロックも含めて `visible_cells=null` とする。効果が重なる場合はすべての解除を待つ。接続先が本人の画面に指定した PostEffects パイプラインも、空リストによる解除まで視覚を保留する。サーバーによる期限切れの解除も同じ受信経路で扱い、壁時計の経過だけで視覚を復帰させない。本人の所持品と体力はそれぞれの受信状態を保つ。体力・食料・満腹度の `body.vitals.source_packet_seq` はその値を更新した SetHealth、`vision_condition_packet_seq` は本人の視覚条件の受信順を示す。解除後に、その時点で整合している地形・光と現在の視点から再度 ray を追う。実サーバー試験の `agent/vision.json` に同一接続の付与前・効果中・解除後を記録する。

The private [explicit respawn trial](RESPAWN.md) keeps automatic respawn disabled and records body epochs, observed resynchronization and the durable normal-player request.

The [survival resource trial](RESOURCES.md) mines one visible oak log, tracks its pickup into own inventory, and crafts four planks through the ordinary 2×2 menu. A separate interruption run exercises unresolved delivery between clicks.

## 通常の本人HUDから確定する次行動（T07n, REFERENCE_ONLY）

起動には Linux、専用 PostgreSQL database、空き loopback port と、上記の固定版 Pumpkin / Azalea を使用する。環境変数 `EMO_DATABASE_URL` は実験専用DBの接続先。プレイヤーは offline の通常 survival account `HudResident`。Rust runner が新規世界の準備、正常停止、同じ世界の再開、プレイヤーの新 login、別プロセスからの履歴照合を行う。

```sh
cd crates/minecraft-probe
export CARGO_TARGET_DIR="$(mktemp -d)"
cargo +nightly-2026-12-09 build --locked --bins
export EMO_DATABASE_URL='host=/private/socket port=55433 dbname=hud_experiment'
trial=$(mktemp -d)
"$CARGO_TARGET_DIR/debug/gateway-trial" hud-meal /absolute/path/to/pumpkin "$trial/world" 37190
"$CARGO_TARGET_DIR/debug/gateway-trial" hud-meal-read "$(jq -r .hungry "$trial/world/branches.json")"
```

満腹対照と空腹試行は別々の resident branch に保存する。r1 は本人の HUD・選択・元の use intent。使用は世代・生存・正 HP・通常 reach の空への照準・通常権限・選択 hotbar 36–44 と主手のローカル状態・空の副手・既知の vanilla component patch を確認する。実送出前に元の outbox claim を照合し、同じ ECS ロック内で要件と期限を再確認する。通常 UseItem の main hand・回転・予測 seq を含む protocol 777 の packet body、送出順、送出時の本人の受信 watermark を記録する。単発の使用開始後に手・移動・使用を変更せず4.8秒間観測する。本人宛ての living metadata の使用中・解除や buffered status 9 は受信した場合だけ残す。

r2 は新たな本人 SetHealth の栄養を使い、C-053 のマスク付き圧力と C-050 の共有選択器で、競合しない休息または観察を確定する。この次行動の記録範囲は選択まで。疲労は欠測、身体軸の栄養寄与は `0.6 × max(0, (0.8 − food/20)/0.8)²`。生存・観測整合性が欠ける場合は新しい決定の根拠を欠測として残す。食事操作の状態は UNKNOWN、同じ消費資源は予約済みとなり新規送出できない。消費との因果関係に基づく C-055/C-057 教師・適格軸・件数・新規信用は全て0。満腹対照では PRECONDITION_DENIED、outbox と use packet は0。r3 は再接続で新たに受けた絶対値と当時の次選択 ID を結ぶ。受信順は接続内でのみ比較する。

選択器の固定条件は `fixture/hud-choice-v1.json`。初期重みは全軸0.125、meal/rest/observe の Q は固定した実験予測で、費用も固定。同じ r2 の履歴・手・時刻・候補を使い、入力栄養だけを6/10、6/8、10/20で差し替えた再計算と、実際の前後値を使う同条件の比較を記録する。研究者の初期配置、空腹付与、サーバーログと保存状態は選択入力に含めない。上り enqueue の位置は下りのローカル下限に限られる。使用操作の帰属、学習済み生活、実世界 LIVE の判定は今後の別検証に残る。T07g の保存履歴はそのまま保持する。

## 30秒後の本人HUDを予測する独立観測試行（T09o）

Linux の専用 loopback 世界と PostgreSQL を使う。固定した T09r 候補 checkpoint と train-only fit が必要。計測対象は、通常の main-hand use を1回送った状況で、30秒後に本人が新しい接続で見た栄養値。食事成功の帰属を表す教師は作らない。予測プロセスと通常プレイヤーは別で、本人の選択器には予測を渡さない。

```sh
# Project root. Provide a dedicated database DSN, unused port and fresh output path.
cargo build --release --locked -p emo-training-model --bin observed-hud-forecast
CARGO_TARGET_DIR="$PROBE_BUILD" cargo +nightly-2026-12-09 build --locked \
  --manifest-path crates/minecraft-probe/Cargo.toml --bins
export EMO_DATABASE_URL='host=/private/socket port=55433 dbname=private_hud_transfer'
"$PROBE_BUILD/debug/gateway-trial" hud-transfer "$PUMPKIN" "$FRESH_OUTPUT" "$PORT" \
  "$FORECAST_BIN" "$FROZEN_CHECKPOINT" "$TRAIN_ONLY_FIT"
# The first command emits the study identifier after the graceful server stop.
"$PROBE_BUILD/debug/gateway-trial" hud-transfer-read "$STUDY" \
  "$FORECAST_BIN" "$FROZEN_CHECKPOINT" "$TRAIN_ONLY_FIT"
```

試行開始前に登録文とworker実行ファイルのSHAを保存する。研究者は満腹1・空腹2の順を固定し、測定中は同じサーバープロセス・同じ通常accountを保持する。返りの接続で通常ログインが与えた profile UUID と本人 entity UUID、専用世界起動 ID、host boot ID、writer 世代、セッション、同接続内の生存状態・投入・栄養の変化を照合する。対象はこの実験者管理の offline サーバー上の継続性に限られる。観測に使うのは通常プレイヤーのHUDで、セットアップのコンソール出力・サーバーの正解データをモデルや採点器へ渡さない。

試行群は実行前に固定する。原点では本人の生存・scope・writer世代・接続後のHUD受信時刻を検証し、満腹群は20/20、空腹群は20未満かつ通常使用可能な主手のリンゴを要求する。満腹群のプレイヤーには使用の送出権限を渡さない。条件不成立時は実測した原点と理由を保存し、その試行は採点0対のまま残す。新規の満腹対照はクライアントの実測UseItem件数0を保存し、cold readでoutbox・ローカル送出・送出後標本の有無と照合する。初期版の対照は保存済みの満腹原点・選択・空のoutbox・ローカル送出記録の不在から検算できる。

原点は最初の本人標本の Linux 単調時計。事前の512 f32入力・マスク、モデルの全30 head・readout bits、比較器の値を保持する。workerの予測原本・受領時刻・digestを、実際の選択と同じ初回commitに結び付ける。実際のuseの outbox・claim・packet は同じ元scope。新loginの観測区間は原点から `[30000,30100)` ms。本人がHUDを採取した時刻と最後の SetHealth を処理した時刻を別々に示す。現HUDを採取できた対と、nutrition carrier 自体もこの100ms区間だった対の二つを別集計とする。各方式の `n` とMAEは同じ対だけから計算し、空集合ではMAEをnullに保つ。意図的なendpoint非開示の対照は保存履歴のコピーにだけ適用する。29個の未観測headは欠測となる。

`hud-transfer-read` は保存した本人入力・送出・原outboxを読んで、記録時と同一digestの別プロセスworkerで全bitsを検算する。CPU Build・実行ファイル・checkpoint・fitは初回分を保持する。C055、C057、歴史的な `same_pairs` の今回追加分はすべて0。空腹時の元操作はUNKNOWN、完了receiptはnullに保つ。この限定試行は身体の予測可能性の比較に使い、モデル採用・LIVE判定まで拡張しない。

集計の `methods` は保存したreadoutのbinary32 bitsを復元しf64へ拡張して誤差を求める。現場commitが表示用小数で記録した誤差も `original_display_methods` で保持する。両方の対象となる対は同じ。

## 同じ生存中の本人を62秒間測る（T07w, REFERENCE_ONLY）

専用の Linux loopback 世界と PostgreSQL database、T09r の固定 checkpoint を使う。Rust の `gateway-trial` がサーバー準備と通常プレイヤーを管理し、別プロセスの `continuous-hud` が実際の入力を1回ずつ処理し保存する。

```sh
cargo build --release --locked -p emo-training-model --bin continuous-hud
CARGO_TARGET_DIR="$PROBE_BUILD" cargo +nightly-2026-12-09 build --locked \
  --manifest-path crates/minecraft-probe/Cargo.toml --bins
export EMO_DATABASE_URL='host=/private/socket port=55433 dbname=private_continuous'
"$PROBE_BUILD/debug/gateway-trial" continuous-hud "$PUMPKIN" "$NEW_OUTPUT" "$PORT" \
  "$CONTINUOUS_HUD_BIN" "$FROZEN_CHECKPOINT"
scope=$(cat "$NEW_OUTPUT/scope.txt")
"$CONTINUOUS_HUD_BIN" inspect "$scope"
"$CONTINUOUS_HUD_BIN" verify "$FROZEN_CHECKPOINT" "$scope"
```

通常権限の本人が生存し、同一UUID/接続/身体世代で絶対HUDを得てから単調時計を開始する。`tick n` の採取区間は `[origin+100*n, origin+100*(n+1))` ms。専用スレッドが起床とECS取得・採取の各時刻を記録し、上限8行のキューを経て別のスレッドが出力する。本人固有の SetHealth の受信時刻、food、HP、saturation、下りwatermarkと今回採取した時刻を区別する。同じwatermarkでも、実際に新しい周期で読んだ現在値とその古さを記録できる。秒数の経過だけで新しいpacketや信用は発生しない。時刻の飛び、身体世代・接続中断、500msを超える入力遅延、未送信キューの詰まりがあれば確定済みprefixを残す。準備時だけ足場・easy難易度・通常の空腹効果を設定し、測定中に管理命令もモデル発の操作も送らない。

`inspect` は保存済みの途中または終了状態、群ごとの更新時計とベクトルhash、窓の区分別支持数を読む。`verify` は完全な620刻みの記録に対し、別CPUプロセスでゼロからの再計算と、tick 307からの途中復元を比較する。短いprefixでは `recompute CHECKPOINT SCOPE FROM_TICK` で実在する範囲だけを検査できる。いずれも再接続や新しい作用・価値学習は行わない。tick n の本人原本は入力ID `hud.n`、モデル状態はrevision n+1。既存の `emo-store` 読取コマンドで原バイトを取り出せる。再計算には最初と同じ検証済みモデル・CPUの実装/版、永続DBが必要。私有offline世界の個別記録とモデルの復元が範囲で、Minecraft世界全体の復元や学習済み自律生活の認定は別工程。

同じ登録条件下の最初の履歴は535周期で止まった。tick 536の採取は期日より127ms遅く、生じなかった入力は空欄のままである。捕捉スレッドと出力を分けた別スコープの履歴は620周期・62秒に達し、栄養は20から12、実SetHealth 20件、追加SetHealthのない実標本は609件だった。二履歴は別個に保存した。

G01 の時計登録では、同じ Linux 起動・time namespace の CLOCK_MONOTONIC をミリ秒に切り捨てて使う。親が記録した setup・walk・rejoin のプロセス起動前／待機完了時、各接続の login、同期・観測・終了を session-clock.jsonl と元の各行で照合する。親のオラクル読取りも観測から次の解放後サンプルの間に入る。等しいミリ秒には受信順と実際の待機順を使う。サーバー tick、ログ内オフセット、session 識別子の UTC 値は別の尺度で扱う。旧R3に保存済みの時計が矛盾すれば読取は失敗する。整合する旧R3は元の測定値と legacy_handover_unbounded を返す。

同じ生存世界で食料の取得・使用・譲渡と通常再接続時の46枠在庫復元を試すには、[G02の実行・再読手順](G02.md)を参照する。

## G03 共同で建てた自宅の途中保存と再開

[G03 の受入結果と再読手順](G03.md)では、T05h 第4版の1試行を、新しい世界を起動せずに検証できる。判定は **PASS / REFERENCE_ONLY**。現在の取得形式は `g03.home.v4`。この節の末尾で説明する `g03.home.v3` で導入した接続監視を引き継ぎ、設置時のプロセスと時刻も記録する。以下の `home-build` は新しい測定に使う。

`fixture/home-build-g03.md` に登録した私有サバイバル世界で、HomePartner が左の板壁に石を設置し、HomeResident が中央と右の区画を順に仕上げる。ここでの目的は固定した比較用のもの。本人が先に見た支持面と、それが変わった際の受信packet・照準を保存する。相手が発行した設置packetとその相手の材料消費は相手側に記録される。本人の観測に一意な行為者が現れない場合、その帰属はnullで保持する。実験後の照合では、相手の設置packetと観測の対象・世界・時間順が一致することを検査する。

中央までの施工を確認した時点で、本人の石は1個。目的と材料、未完の右区画、共同作業の原記録の参照をPostgreSQLへ確定する。通常切断の後に別のコントローラーが同じ稼働中の世界へ接続し、新しいwriter世代で元の入力と結果を再検査する。右の設置には、現在の観測、残りの石、元の目的から選んだ次の区画の一致が必要。設置候補、永続化した同一IDのclaim、送信packet、後続の本人在庫と視覚をたどれる。

R2以降に取得する `g03.home.v4` は、本人・相手それぞれの原観測にある世界、セッション、カーソルを、実際にその状態へ適用したjournal行と照合する。発行時の候補の全バイト、outboxのrevision、writerとclaim/確認の世代、閉じたenqueue許可、実際のプレイヤーPID、原観測の受理と後続ログイン・確認の順序も調べる。この共通検査はデータベース読取、実ワールド資料との照合、途中復旧で実行される。

新規試行では、コントローラーが実行中のプレイヤーのプロセス世代・ホスト・名前空間を取得し、claim前後のUTC・単調時計、DBの実claim時刻・ticketを保管する。確認には新しい本人観測を要する。コントローラーが別に保存する `custody-fit.*.json` は、確認前後の時刻とDBの実記録時刻を結び、ワールドのreceiptに含まれる。読取結果の `dispatch_custody` は研究者用で、プレイヤーには確定した操作のバイトだけが渡る。`g03.home.read.v2` と `g03.home.read.v3` では当時記録したセッションとDB時刻から検査できる順序だけを扱う。旧試行のclaim前後の時計やプロセス世代の独立計測値は未取得である。

読取時には、二人の9件の原入力を実際の取込番号で並べ、共同作業前の観測、相手の設置と本人による視認、途中保存、再接続、右区画の施工が順に確定したかも調べる。保存番号には欠番を許し、別々の出来事に同じUTCマイクロ秒が記録されても番号順を保つ。途中の復旧では、その時点までの6件と2操作を検査する。

3回の設置で、同じホストのUTCに記録された原観測の取込、claim前標本、DBのclaim、操作を渡す直前のclaim後標本、結果観測の取込、確認前標本、DBの確認の順を照合する。左区画を本人が視認した入力の取込下限もclaim後標本になる。物理資料では各確認後標本から次の接続までを調べる。単調時計では意図生成、両claim標本、enqueue復帰と送信packet、後続のログイン・身体観測、確認の順を検査する。復帰と送信の前後は固定しない。異なる時計を換算せず、同じmsの重なりを許す。整合は各DB時刻の真正性や一意の因果帰属の証明にはならない。旧版に未記録の境界は補わない。

実世界の完走確認には、右区画を仕上げた後に本人と相手がそれぞれ新しく入った接続で、完成した3区画と自身の石0個を実際に観測した記録が要る。アーカイブ読取は準備時の位置、サーバー照会時に接続していた個体、終端の両ストリーム、復旧プロセスが出力した状態と最終確定frameを突き合わせる。サーバーログに秒単位の時計がある区間では、記録時のタイムゾーンを仮定せず、接続中に観測できた時刻の範囲を照合する。DB上で目的が完了していても、物理試験の最後の観測やreceiptが欠落した試行は物理完走を満たさない。

```bash
# プロジェクト直下から、実験者専用の空のPostgreSQL DBと空いているポートを使用する。
CARGO_TARGET_DIR="$PROBE_BUILD" cargo +nightly-2026-12-09 build --locked \
  --manifest-path crates/minecraft-probe/Cargo.toml --bins
export EMO_DATABASE_URL='host=/private/socket port=55433 dbname=private_home'
"$PROBE_BUILD/debug/gateway-trial" home-build "$PUMPKIN" "$NEW_OUTPUT" "$PORT"
# 出力されたscopeとreceipt_sha256を別に保持する。以下は読取専用DBでも実行できる。
"$PROBE_BUILD/debug/gateway-trial" home-build-read "$SCOPE"
"$PROBE_BUILD/debug/gateway-trial" home-build-check "$NEW_OUTPUT" "$RECEIPT"
```

`home-build-read` は11件の確定状態と双方の原観測・3操作を照合する。`home-build-check` は元ファイルのdigest、本人に渡さなかったサーバー側のブロック・在庫照会、その行が出力されたログ位置まで照合する。途中の記録や結果不明の操作を含む実験は未完として返す。目的の自発的な形成や、実際の人と継続して暮らせるかは別の試験で調べる。

G01の接続監視を共有する新しいG03試行は、本人の全観測でloginのentity・座標同期・packet列の末尾・接続エラー数を照合する。共同作業の視認中と設置直前は、通常パケットによる末尾の進行を許し、補正の追加・欠落・接続の取り替えを拒否する。保存形式 `g03.home.v2` の旧試行には当時の検査を適用する。新規の `g03.home.v3` ではこの接続監視も受入条件になる。
## 同一ログインでの連続予測・選択・本人の後続観測

`continuous-decision` は930周期の私有2世界を事前に登録する。本人の栄養と新しい搬送記録から1パスの状態を更新し、605・655周期でその状態から合法候補を比較する。参照方策の決定後、空腹群の初回に選ばれた普通の食事だけが操作候補になる。満腹群では通常使用の権限を渡さない。610周期で数値workerを終了し、PostgreSQLの確定状態から別プロセスへ復元する。同じ接続で30秒後に採取した栄養と、その時点のpacketの由来を別々に保存する。

```bash
cargo build --release --locked -p emo-training-model --bin continuous-decision
CARGO_TARGET_DIR="$PROBE_BUILD" cargo +nightly-2026-12-09 build --locked --manifest-path crates/minecraft-probe/Cargo.toml --bins
# 専用の空DBの EMO_DATABASE_URL と、保存済み11更新版 CHECKPOINT を指定する。
GATEWAY=$PROBE_BUILD/debug/gateway-trial
"$GATEWAY" continuous-decision "$PUMPKIN" "$NEW_DIRECTORY" "$PORT" "$NUMERIC_WORKER" "$CHECKPOINT"
"$GATEWAY" decision-read "$SCOPE"
"$GATEWAY" decision-recompute "$NUMERIC_WORKER" "$CHECKPOINT" "$SCOPE" 604 "$NEW_REEXPERIMENT_DIRECTORY"
```

決定・未解決のclaim・後続の本人観測は同じ個体scopeに属する。数値workerにDB資格情報や行為権限は渡さない。`decision-read` は確定済みの範囲、候補予測のビット列、実際の選択、送出、欠測を含む観測結果を表示する。`decision-recompute` は指定した周期の全状態から別の試行IDへ復元し、以降の原入力・全数値・選択・観測を照合する。どちらも読取専用DBで使える。実sendを観測した場合も、食事が状態変化の原因という結果信用は付与しない。学習モデルの資格は未認定で、この2群は既存の620周期の試行や別ログインでの食後測定と独立に扱う。

T07cの新しい実行条件は通常クライアントのBevyタスクプールを両群でIO・非同期処理・計算各1スレッドに固定する。参加者が実測した各プールのスレッド数を保存し、数値モデルの入力と選択には使わない。既定プールの先行試行は別の実行条件として読み出せる。両方の条件で途中終了した個体も記録に含める。
