# 同じ既知生活で三群の更新と保存を検査する

D-T09w-01 の `resident-cohort-stages` 版1。設計 emotion-ai-2026-12-08-v2、schema_version 2、C-030・035・040・055、INT-002・003・009、VAL-001・009・011、GR-D01〜08。機械用の条件は [cohort-stages-v1.json](cohort-stages-v1.json) に固定した。

対象は **既知の人工 Train Long 0 だけ**。最初の窓からこの手順専用に訓練する。以前の1窓と2要求の照合は [cohort-train-v1](cohort-train-v1.md) と `verify-cohort` の担当。この入口で使う入力と5時点の通常教師は同じ世代、許可と計画、実行物、保存形式、試行は別である。旧版の成果や予約分割への変換経路はない。

通常検査は fast 2窓と mid 1窓まで。slow の実寸逆伝播と3候補それぞれの全長再生は採用後の別承認・別検査を要する。**本実装の採用だけでは全長の機能は未判定**。人物応答や身体変化の改善、未見履歴への汎化、校正、因果効果、全履歴訓練、モデル選択の証拠に使わない。橋渡し用の head 接続、研究・採点・比較評価・GPU はこの手順の対象外。経験信用0、NOT_QUALIFIED、subjective_experience_verdict は not_determined。1パスの資格と GR-D07・08 の診断が済むまで出生と初回 LIVE は保留する。

## 手順を実行できる条件

- 先に外部で試行、役割、対象コミット、実装表、実行物、使用履歴と予算を確認する。許可された SSD に専用の空の絶対 TMPDIR を巡ごとに用意し、所有者本人、0700、umask 077、非 root で動かす。コマンドの実行記録、全出力、終了と回収、受領の照合値は原本の外にも保持する。開発時の私有先、登録先、後日の機能検査先は分ける。
- Rust 1.100.1、locked offline、Cargo jobs 5以下、incremental 無効、dev・test debug 0。通常検査の CPU 専用単体と負荷のある例は直列。DB・旧研究・旧モデル・外部サービス用の環境を渡さない。Rust から呼ぶ場合もコマンドと同じ Linux x86_64 LE、release、Burn 0.22.1 の CPU Flex f32、RAYON_NUM_THREADS=1、仮想空間12 GiB、プロセス CPU 1800秒、所有者と umask の条件を使う。各命令は新しいプロセスで行う。
- 手順書と profile を含む埋込みソースをビルド時の作業先と照合する。実装表は T09v の38件と全追加ファイル。計画に実行物の SHA、実効設定、ツールチェーン指定、CPU 型・機能と boot の照合値を含める。再開には同じ機器・起動、同じ実装、同じ実行物を要する。ビルドや操作権限は別途記録する。

### 通常のソフトウェア検査

workspace 直下で実行する。登録順は fmt、全 target の Clippy 警告拒否、workspace 通常試験、旧 single_request::reader の3件、以下の4件。新しい実装の専用単体を含む。各検査で実際の件名・件数・無視・対象外と終了値を調べる。外側の時間上限は全8件の順に900、1800、2400、900、900、1800、1800、1800秒。

```sh
env RAYON_NUM_THREADS=1 prlimit --as=12884901888 --cpu=900 -- cargo test --locked --offline -p emo-training-model --lib resident::cohort::stages:: -- --nocapture --test-threads=1
cargo build --locked --offline --release -p emo-training-model --example verify-cohort --bin cohort-stages
env RAYON_NUM_THREADS=1 prlimit --as=12884901888 --cpu=1800 -- cargo run --locked --offline --release -p emo-training-model --example verify-cohort -- verify-v1
env RAYON_NUM_THREADS=1 prlimit --as=12884901888 --cpu=1800 -- cargo run --locked --offline --release -p emo-training-model --bin cohort-stages -- verify-v1
```

既存 workspace には seed 56 の短期1,000本の先頭、seed 713 の Long 8・9 の先読みを伴う学習拒否等がある。T09v の専用回帰は既知の全832生活の生列7,872,000行、Long 0 の1更新、Long 5 の12対と逆順5対、24枝240観測。これらの接触は各々の履歴に記録する。新しい専用手順で許可するのは世代 emo.c040.cohort.train.v1 の Long 0（族0、データ seed 481027、重み seed 481028）だけ。予約208枠は原簿上で検査し、規則の割当、生成・先読み、学習、評価を行わない。旧研究の評価・消費、別世代への継承はない。

`verify-v1` は同じ TMPDIR の直下に独立した `cohort-stages-*` を作る。監督自身が実行物の写しを保管し、当該実行物で以下の11子を順番に起動する。子同士でデータを渡すのは原本・登録・受領と明記した引数だけ。各子で終了値0、所定の応答、別 PID と回収を確かめて次へ進む。

| 系列 | 起動順 | 到達点 |
| --- | --- | --- |
| A | plan → start → advance fast1 → inspect → advance fast → inspect → advance mid → inspect | 実更新3、訓練6400行。fast の境界をまたいで別過程で継続 |
| B | plan → start → advance fast | 実更新2、訓練400行。同一過程の live 状態を保持したまま両境界を保存検査・受領 |

A と B で各 fast 境界を比較する。計算に使った入力・教師と出所、履歴、時計、Forward、分母・損失、パス別重みと両 moment の値を照合する。異なる run のパラメータ ID はパスに対応付ける。A の fast・mid 更新後に直接凍結した実体と、訓練器が終了した後の別過程の復元実体で、初期状態から最初の1201行を比較。fast の inspect は同じ前進を6000行まで続け、全入力と終点 Forward を mid 窓と照合する。最後に実寸原本を保持したまま拒否理由と前後のファイル一覧・長さ・全バイト SHA を検査する。

### 個別命令を使った予定停止と再開

これは手順の説明である。通常検査の実行回数に追加の手動学習を含めない。実行単位ごとに外部で許可・残量を確認する。release の `cohort-stages` に次の順序で渡す。すべての専用操作に上記と同じプロセス上限を指定する。

| 引数 | 結果と続き |
| --- | --- |
| `plan MODE SERIES RUN` | 世界、教師、学習を初期化せず計画を発行。事前の計画・実行物と照合し原文と PLAN_SHA を外部保存 |
| `start ROOT OUTSIDE MODE SERIES RUN PLAN_SHA` | 空の2専用先に登録を確定。外部で初回 EXPECT を保持して終了 |
| `advance ROOT OUTSIDE EXPECT TARGET` | 最新の受領から全履歴を検査し、予定された停止点まで実更新。新しい EXPECT を保持して終了 |
| `inspect ROOT OUTSIDE EXPECT` | 同じ検証で最新の状態・重み・進行を照会。指定系列の完成候補は短い観測も実行。正常時の書込みなし |
| `replay ROOT OUTSIDE EXPECT CANDIDATE` | 別承認した full の指定系列の完走後だけ。指定した過去の候補を全長観測。最新 EXPECT は変わらない |

MODE は `check` または `full`。SERIES は `A` または check 限定の `B`。RUN は割当済みの一意な小文字16進32桁。ROOT と OUTSIDE は前もって別に作った空の0700ディレクトリ。重複・包含や別名のない絶対パスで指定する。開始後は場所も固定。全 SHA は `sha256:` と小文字16進64桁。

1. A を check で予定停止する例では plan、start の順に操作する。start の応答の `expected` が次の EXPECT。ROOT の登録と OUTSIDE の原文を照合し独立に保持する。
2. 新しいプロセスで TARGET に `fast1` を渡す。監督が保持した外部値で検査し、原本の確定と受領後に終了。この時点は訓練継続用で推論権がない。応答にある新しい EXPECT と発行原文を確認・保存し、後続照会にもこの値を使う。
3. 監督による権限・時刻・使用の再確認後、同じ場所と最新 EXPECT で TARGET を `fast`、次に `mid` とする。各停止点で必ず過程を交代し、EXPECT を更新する。B は登録直後の `fast` だけ。B の中間受領での再開、B の推論はできない。

CLI の個別操作は標準出力の第1行が正規 JSON 応答、以降は `records` の名前順に1行1件の正規 JSON。各行末の LF は原文長・SHA に含めない。`call`、`id`、`plan_sha`、`expected`、`windows`、`measurements` と対象操作の `plan` または `inference` を照合する。数値本体は f32 の u32 ビット表現を使用する。監督の標準出力は結果、証拠先、完了原文の SHA を含む JSON 1件。エラー時は非0で停止する。

### Rust からの利用例

同じ release 実行物を通して操作する。次は Rust 側で個別の操作結果を受け取る例。各呼出しでは指定済みの外部値だけを渡し、出力と終了を監督側で保管する。CLI の代わりに別の Rust 実行物で開始した場合もその実行物の SHA に固定される。

```rust
use emo_training_model::resident::cohort::stages::{self, Mode, Series, Step};
use std::path::Path;

fn one_call(op: &str, root: &Path, outside: &Path, run: &str, external: &str)
    -> Result<stages::Output, String>
{
    match op {
        "plan" => stages::plan(Mode::Check, Series::A, run),
        "start" => stages::start(root, outside, Mode::Check, Series::A, run, external),
        "fast1" => stages::advance(root, outside, external, Step::Fast1),
        "fast" => stages::advance(root, outside, external, Step::Fast),
        "mid" => stages::advance(root, outside, external, Step::Mid),
        "inspect" => stages::inspect(root, outside, external),
        _ => Err("unsupported operation".into()),
    }
}

fn emit(result: &stages::Output) -> std::io::Result<()> {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    out.write_all(result.header())?;
    out.write_all(b"\n")?;
    for (_, raw) in result.samples() {
        out.write_all(raw)?;
        out.write_all(b"\n")?;
    }
    out.flush()
}
```

完走後の専用再生には `stages::replay(root, outside, external, Step::Fast)` 等を使う。`expected()` は呼出し元が保持する照合値。`Output` は読取専用で、重みや未完のグラフ、任意の入力・教師、採点器を受け渡す機能はない。

## 保存と失敗時の扱い

CLI は応答全体を標準出力へ書き出してから、更新・再生の完了を記録する。標本は各行の長さと SHA に加え、凍結比較に使う記録名と SHA も照合する。応答の一部や照合値だけが届いた場合は停止し、子の終了と完了記録を確認できるまで次に進まない。

再生では学習の受領値が変化しない。各候補の開始を OUTSIDE の `started-<候補>.json` にも排他的に記録し、再生先だけが失われても同じ候補を予約できないようにする。監督は各命令の前に原本と受領先の全ファイルを直前の記録と照合する。個別操作でも外部で保持した命令履歴・ファイル一覧・照合値を確認する。開始記録と再生先の両方の消失は学習受領値だけでは検知できない。

登録と各境界は ROOT に独立のディレクトリを持つ。書込み側は ROOT と OUTSIDE の両方を排他ロックする。ディレクトリごとに同一 FS 上の一時先で作成・検査・同期し、置換禁止で公開して親を同期する。OUTSIDE に `plan.json` と `receipt-<64桁>.json` の累積原文を同期する。受領別のファイル名は渡された EXPECT から決まり、探索して推定しない。原本と原本外は別々の確定になる。新しい受領を確認する前には B の次の更新や凍結推論にも進まない。

- `registration/registration.json` は実効計画と出所と場所。境界の `manifest.json` は直前までの全履歴、命令、系列、PID、更新、パスごとの実測、各原文の長さと SHA を束縛する。受領と登録から全境界を照合し、認証したバッファで復元する。各正規 JSON は1 MiB以内、UTF-8、キー昇順、空白・改行なし、型付きの再符号化と一致。
- `model.bpk` と `adam.bpk` は BurnPack v1、上限96・160 MiB。再保存して原文照合する。`forward.json` は**更新前**の重みで進めた h と両 pool、`source.json` と `rows.json` は観測時刻と履歴の照合値、T09v の正規進行記録。継続する重みと AdamW は**更新後**の値。各起点のうち指定した時刻には `train-<tick>.json` の観測・入力・教師も保持する。
- OUTSIDE の命令ごとの `begin.json` で更新・再生を予約し、発行後の所定の処理を含め完了して `done.json` を確定する。正常な inspect は原本・受領を更新しない。監督側で照会を含め全命令を起動前から追跡する。監督の `child-*` で intent、spawn、stdout、stderr、exit、received をたどる。子の stderr には各区間の開始時の予定累計と、各区間完了時の実測を追記する。`checked-*` が各原本と受領の確認記録。受領列の SHA は監督にも保存する。
- 途中失敗、出力・回収不明、欠落、過剰、外部値の紛失、残量不足では**続行禁止**。原本、受領、始動記録、未確定の一時先、出力とエラーを全て保全。完了した範囲と、先読みを含む接触の可能性が残る全範囲を分ける。未完の過程を捨て、停止理由、使用履歴、残量と再開可否を親・設計に返す。残骸の削除、欠落した受領の発行や別 ID による補填をしない。
- SHA、権限ビットと協調的な排他制御を使う。両方の保存先と監督の記録を改変できる者、同権限の悪意ある同時書換え、物理障害に対する真正性や自動回復、発行済みのすべての有限値の生成過程の証明は対象外。上限と使用履歴・役割の承認は別途監督者が管理する。

## 読み方と計算の境界

時計は時点1から100 ms刻みで進む。現在までの観測と直前までの履歴を使って512成分の入力を確定し、その後で同時点の教師付き行を取り出す。直近8件、slot 最大16、イベント上限32、1パス。受付の当期の値と有無を隠す。現在の観測行為に対する教師であり、次期の要求を挿入しない。学習起点の未来教師は10、50、300、6000、36000 tick 後の観測。終端を越える項と実際に観測できなかった欄を区別する。

| 停止点 | 入力範囲 | 当該窓の群更新数 | 未完 mid / slow | AdamW の時刻 |
| --- | --- | --- | --- | --- |
| fast1 | 1〜200 | 200 / 20 / 0 | 0 / 200 | 1 |
| fast | 201〜400 | 200 / 20 / 0 | 0 / 400 | 2 |
| mid | 1〜6000 | 6000 / 600 / 10 | 0 / 0 | 1 |
| slow | 1〜216000 | 216000 / 21600 / 360 | 0 / 0 | 1 |

fast は未完 pool と h、両読取、全学習状態を持ち越す。古い200行には初期射影の寄与が残る。段階を替えるときだけ全重みを継承し、AdamW を作り直し、同じ生活の冒頭から読み直す。長期の場面変更ごとのリセットはない。群512/1024/512、更新周期1/10/600 tick。選択群の自己履歴だけを微分する。共通予測層8経路、セル12経路と他群からの射影2経路、fast の入力射影または mid・slow の各 pool 射影2経路が対象。全56経路のうち32経路は不変。

身体、作業・約束、進捗、相手の応答、受付、潜在の順で各有効要素の平均、係数1、1、0.5、0.5、0.5、0.25。潜在教師は同じ窓で10 tick 前の推定があり、現在が更新の時点で、現在の栄養・疲労・進捗の一つでも既知の場合に joint を切断して2048成分。支持のない項を除く。全欠測時は更新なし。所定の実窓には実更新と両長期時点での身体の支持を要する。

`measurements` で復元、訓練、保存点の読み戻し、凍結観測を区別する。`accounts` は前後差から照合した対の件数・遷移数、独立観測件数、凍結した先頭1201行とその後の件数。0から n 行の対では初期化7、先読み5、通常・教師付き各 n。遷移数は `2n + Σ min(n+H,216000)`。fast の後半は既存対から200行。各訓練ではさらに独立検算のための通常観測を0から `min(216000,窓末+36000)` まで読む。凍結観測中の先読み、教師付き読取、学習、枝、結果照会と採点は0。独立検算と同じ装置上の照合を区別し、連続値の独立 f64 式は絶対差1e−6まで、別式の内積は profile の誤差式まで、再開・復元と連続・直接の比較はビット一致とする。

列の SHA-256 は `emo.c040.cohort.stages.v1/` のバイト、領域名、開始 tick、長さ付き各原文、件数の順。開始 tick、長さ、件数は8バイト LE。領域は `input`、`teacher`、`current-action-T-raw-bounded`、`h-pools-le`。最後は群順の h、mid、slow の順で、pool は幅・周期・件数・4区分件数を u64 LE、和・最大・末尾と4区分の和を各512成分とする。数値列は有限 f32 LE。推論は1200 tick ごとの累積値、先頭1201と終点を照合し、指定時点の観測、入力、状態、行為、遷移2048、生と読取の各30値を保持する。学習中に保持する状態は窓末のもの。

## 採用後に残る機能確認

別の承認・予算・新規試行を得たときだけ、採用コミットの専用 checkout から新規の release を作り、実行物 SHA を先に固定して `full-v1` を使う。A のみで上記と同じ順に mid まで進め、次に slow とその inspect。全4境界の最新 EXPECT を使い、fast、mid、slow の順に各1回、新しい過程で別々に `replay` する。三候補で216000入力の一致、各候補の最初の1201行と直接凍結の一致、fast の6000行と mid 学習、mid の全行と slow 学習の入力・窓末 Forward の一致を調べる。最終候補は slow の更新後の重みを使う。

監督の登録上限は9000秒。mid 照合まで900秒、slow と照合1800秒、全長各1800秒、集計600秒、回収等300秒。余りを別区間に足さない。通常の `verify-v1` は全体1800秒、保持1.5 GiB以内。機能では訓練・照会等2 GiB、全長候補別0.5 GiBを使う計画。監督が締切前に子を停止・回収できるよう余裕を取る。単調時計と UTC epoch からの ns、プロセス CPU 時計、保持ファイルの論理長と割当ブロックを記録する。上限を実測時間や RSS、総書込量の測定値とは扱わない。
