# 合成個体の100 ms時計と確定履歴の復旧

`storage-clock prove` は、一つの身体から得た入力と、その周期に実行した処理の全状態を PostgreSQL 17 に残す研究用の検査である。最後の同期確定後に書込プロセスを止め、同じクラスタを再起動し、読取専用の別プロセスで全版を Parquet に出力して照合する。対象は **REFERENCE_ONLY / NOT_QUALIFIED**。モデル採用、訓練、ゲーム操作、外部への送信は行わない。

## 再現手順

リポジトリのルートから一般ユーザーで実行する。Linux の procfs と、無名一時ファイル・ハードリンク・ディレクトリ同期を扱える SSD を使う。既存の私有ディレクトリを `EMO_CLOCK_ROOT` に指定し、空き容量を確認する。PG17 の実行ファイル一式と DuckDB CLI、検証対象の slow16 保存点はローカルに用意する。

```sh
umask 077
unset EMO_DATABASE_URL EMO_TEST_DATABASE_URL DATABASE_URL
export EMO_PG17_BIN=/path/to/postgres17/bin
export EMO_DUCKDB=/path/to/duckdb
export EMO_CLOCK_MODEL=/path/to/slow16
export EMO_CLOCK_ROOT=/path/to/private-ssd/trials

cargo test --locked --offline -p emo-workspace-core --example storage-clock -- --nocapture
cargo run --release --locked --offline -p emo-workspace-core --example storage-clock -- prove --ticks 1201
```

`--ticks` は 1〜36,000。既定は待機なしで順番に全周期を実行する。1,201周期は論理120.1秒に相当する。実時間で測る独立した長期試行には同じコマンドの末尾を `prove --ticks 36000 --paced` とする。前回の履歴は引き継がない。

起動時に試行IDと新規ディレクトリを標準エラーに出す。IDが agent、branch は `clock`。下位の `pgdata` に新しい専用クラスタを置き、接続は `/tmp` の0700の一時ディレクトリ内の Unix ソケットだけに限る。PostgreSQL のローカル認証は trust のため、同じOSユーザーで未信頼のプログラムを動かさない。TCP 接続は無効。fsync・synchronous_commit・full_page_writes は全て on。PGツールと DuckDB の環境は消去する。サーバー停止後も DB、全計測、派生ファイル、破損対照を保存する。容量不足や書込・照合エラーは非ゼロで終了する。**成功には終了コード0と `report.json` の `complete: true` の両方を要する**。失敗した試行の再利用、上書き、間引きはしない。

## 各周期の意味

* 出生は tick 0、時刻0、revision 1、入力なし。以後 tick t の時刻は 100t ms、revision は t+1。エネルギーは千分率の整数で初期500、範囲0〜1,000。世界 `synthetic` の世代1、発行元 `energy`、両 boot ID は試行ID。入力 `input-t` の source seq・ingest seq は t、適用位置は0。観測は同値でも新しい連番を持つ。
* CPU Flex の Full 候補を `Manifest::inference` で検証する。manifest の SHA-256 は `aac54bd926dd952512ddca6d517c800a147d1eeb046670125d3cc95a88cdce47`、重み内容の SHA-256 は `eb0e44987f56ad2082f7380b7f627bf5cf7e0ca4ce0aadf4af7a450ecf1c4da2`。隠れ状態と途中 pool はゼロから開始する。通常周期に1回だけ `Forward::step` を呼ぶ。[入力24項目](../training-model/profiles/input24-v1.json) の nutrition に当該観測を渡す。Recovery と Rest は固定の合成文脈である。その他の未観測値と将来教師は欠測、発生しない共有完了・応答の件数は0。無次元の f32 潜在は fast 512、mid 1,024、slow 512。1、10、600周期ごとに更新し、それ以外はビット単位で保持する。訓練窓の200周期でリセットしない。
* 同じ観測を栄養割合として `ReferenceCore::commit` に渡す。この参照器が毎周期1回、文脈圧・選択と価値台帳を処理する。潜在は保存と照合の対象で、選択器への入力には使わない。1+300k 周期の候補は recover と spend。body_balance の予測は +1、−1、他軸の寄与と費用は0。採用済みの選択を Intent に記録する。2+300k 周期だけ、直前の Intent に従って合成環境が +1 または −1 の変化を返す。事前・事後の観測と Intent を含む受領原本、入力ID、原本の SHA-256 に結んで差分を測る。この決定論的な身体変化に限り、確信度1で C-057 の先頭軸に1件を計上する。効果の予測や他軸の欠測に信用を与えない。長期比重は20件かつ600秒の条件を満たした周期で更新する。
* 出生を含め `advance(TwoPass)` を各版で1回実行する。2つの pass が共有する時刻、入力、結果信用の計上は各版で1回。Workspace の retain は推薦であり、世界への操作を発行しない。自己予測は校正資料がないため1、5、30秒とも unavailable。次の選択時に前の3件を照合する。新しい観測の連番は受領時と異なるため、30秒でエネルギー値が同じでも同一観測として数値誤差を出さない。次の選択までは受領済みでも Pending を保持する。

| 検算項目 | 論理120.1秒 | 論理1時間 |
|---|---:|---:|
| 通常周期と journal 入力 | 1,201 | 36,000 |
| 出生を含む版 | 1,202 | 36,001 |
| 通常周期の潜在 f32 座標数 | 2,459,648 | 73,728,000 |
| fast / mid / slow 更新 | 1,201 / 120 / 2 | 36,000 / 3,600 / 60 |
| 通常周期の pass 数 | 2,402 | 72,000 |
| 選択 / 結果 / 信用 | 5 / 4 / 4 | 120 / 120 / 120 |
| 自己予測の照合 / 行為結果の未着 | 12 / 1 | 357 / 0 |
| 長期比重更新 | 0 | 6 |
| Parquet 各部の行数 | 600、600、2 | 600行が60個と1行 |

表は期待値。出生の潜在2,048座標と2 pass は別集計。短期末尾の未着に対しては、復旧後にコピーした台帳と Workspace で1,202周期目の受領だけを試す。結果は `semantics.in_memory_control` に隔離する。DB、Parquet、上表の件数には加えない。

## 記録と照合

1. `plan.json` が試行条件と実行ファイルの SHA-256 を固定する。入力原本は JSON で `Store::ingest` し、raw の `Store::commit` でその適用と状態を同時に確定する。私有形式 `emo.synthetic-storage-clock.v1` の [Snapshot](examples/storage_clock/state.rs) を postcard 1.1.3 で直列化する。Workspace と選択経緯は内部に JSON バイト列として入る。入力原本、観測、特徴、全潜在と途中 pool、各群の時計、候補、全台帳、両 pass、slot、実使用、blob、自己予測を版と入力IDで引ける。source の SHA はハッシュ欄を空にした source、原入力の SHA、値形成状態、選択記録を束縛する。前の source の SHA、Workspace 親、外側の状態の親 SHA をそれぞれ検査する。
2. `ticks.jsonl` は出生と各通常周期の受領記録で、書込時の状態 SHA を含む。最終同期応答と計測の同期後に `ack.json` を残し、書込プロセスだけが専用コード86でデストラクタを通さず終了する。親が終了理由、PG の最終版と SHA、未出力を照合して `boundary.json` を残す。PG 自体は fast shutdown と再起動を行う。サーバー識別と起動時刻を確認する。電源断の試験は含まない。
3. 別プロセスの読取専用ロールで [trace-export](../trace-export/README.md) の v2、Zstd3、600版単位を使う。外部の `manifest.sha256` と `parquet/manifest.json` を照合する。DuckDB で登録済みファイルを1個ずつ読み、独立した PG の16行ごとの読取と全15列を比較する。原本状態の長さ、両方から再計算した SHA と保存 SHA、参照 JSON、T06b 専用6列の NULL を含む。入力 payload は PG journal にあり、Parquet にはその参照が入る。受領 UTC は Unix マイクロ秒で比較する。
4. 保存値から時計・保持・途中 pool・自己モデル・選択算術・根拠と更新を検査する。モデルの再推論、履歴への追加入力、操作の再送は行わない。負例では保存版の複製に欠番、異なる親・入力・根拠、保持値や slot の改変を与え、拒否の理由まで確認する。別の manifest SHA と実ファイルの破損コピーも拒否する。再起動前と照合後でユーザーテーブル全行の指紋を比較する。

## 測定値の読み方

標準出力と試行の `report.json` に同じ結果を残す。`timing.overall` は出生後の全周期、`timing.intervals` は600周期ごとと末尾の端数。各区間の分母は `ticks`。経過時間は直前の確定応答から最後の確定応答まで。実効 Hz はこの実時間で割る。準備と出生は別計測で、最初の推論も通常周期に含める。

* 時計は単調時刻の ns。出生の確定応答を通常周期の原点とし、`--paced` では t×100 ms に開始する。遅れても全周期を順番どおり実行する。開始遅延、次の予定開始を過ぎた応答、処理自体の100 ms超過、確定応答間隔の100 ms超過を区別する。p50/p99 は昇順の ⌈件数×百分位/100⌉ 番目。ingest、推論・値形成・Workspace・直列化、同期 commit はそれぞれ呼出側の実時間。処理時間は観測準備から応答まで。計測ファイルへの追記や区間集計は後続の応答間隔に影響し得る。
* 量は B、書込プロセスの RSS は KiB。`storage.pg.tables` の合計は通常表の索引・TOAST込み。内訳を再加算しない。journal も含む。WAL はスキーマ初期化後からの挿入位置差で、物理残存量とは異なる。最初の区間の PG・WAL 増分には出生も含む。エピソードと台帳は累積するので、各区間で件数・末尾状態の原寸・増分を記録する。
* `archive` の時間は µs。出力、既存 verify、独立照合を分け、DuckDB の読取は独立照合に含む。OS キャッシュの状態は統制しない。圧縮比は出生を含む全状態原寸の合計を全 Parquet 部のバイト数で割る。Parquet 側には参照列やヘッダも入る。破損コピーは除外する。
* 日換算は実時間指定の36,000周期だけで、測った1時間の平均を24回維持する仮定を置く。履歴の継続成長、WAL 保持、複製、バックアップ、他の同時負荷を予測しない。短期だけでは1時間の連続性・容量を保証できない。遠隔 worker、UI、全 Core の並行負荷や初回 LIVE の1 pass は対象外。C09、P01、P06 の正式判定は変更しない。
