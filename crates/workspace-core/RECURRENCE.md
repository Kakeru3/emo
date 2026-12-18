# 同一観測で調べる Workspace の再帰と時間進行

`storage-clock prove-recurrence` は D-T08y-01 の研究用検査である。**REFERENCE_ONLY / NOT_QUALIFIED** として、1 パスと 2 パスの履歴を別の branch に作る。正式な C17 の判定は NOT_RUN のまま。既存の [単独の時計と所要時間の診断](STORAGE_CLOCK.md) には専用の入口・保存形式がある。

## 再現

Linux の procfs が見える一般ユーザーで実行する。既存の私有 SSD ディレクトリを指定し、PostgreSQL 17 の一式と slow16 の保存点を用意する。Cargo のビルド先は試行出力と分ける。専用の試行ディレクトリは毎回新規に作成する。

```sh
umask 077
unset EMO_DATABASE_URL EMO_TEST_DATABASE_URL EMO_BODY_DATABASE_URL DATABASE_URL
export EMO_PG17_BIN=/path/to/postgres17/bin
export EMO_CLOCK_MODEL=/path/to/slow16
export EMO_CLOCK_ROOT=/path/to/private-ssd/trials
export CARGO_TARGET_DIR=/path/to/private-ssd/build

cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
cargo test --locked --offline -p emo-workspace-core --lib tests::capacity_preserves_original_contents_and_uses_stable_ties -- --exact --nocapture
cargo test --locked --offline -p emo-workspace-core --example storage-clock -- --nocapture
cargo build --release --locked --offline -p emo-workspace-core --example storage-clock
cargo run --release --locked --offline -p emo-workspace-core --example storage-clock -- prove-recurrence
```

最後の一行が実試行である。既存の DB や試行の ID、短縮・再試行の指定は受け付けない。成功には終了コード 0、出力先の `report.json` の `complete` が真、失敗記録なしのすべてを要する。部分記録も保存し、成績を理由にやり直さない。

- 実行開始時に 4 GiB 以上の空きを確認する。事前ビルドを除き、PGDATA・保持 WAL・ログ・対照・読取りと子プロセスの回収まで合計 4 GiB、1,800 秒が上限。専用親が約 250 ms ごとに SSD の空きを、約 1 秒ごとと工程の境界で試行下のファイルごとに見かけと割当の大きい方の合計を取る。初期空きからの最大減少量と試行下の最大量の大きい方にソケット用 128 KiB を足す。3 GiB、1,680 秒、残り空き 1 GiB 未満で停止に入り、切り離された PG も含めて当該試行の子孫だけを回収する。共有 SSD への他の書込みでも早期停止し得る。監視間の一時的なピークは測れない。
- PG は試行直下の `pgdata` に初期化し、0700 の私有ディレクトリ内の Unix ソケットだけを使う。fsync、synchronous_commit、full_page_writes はすべて on。Store は raw。ローカル認証は trust であり、同じ OS ユーザー内のプログラムは信頼している。worker への情報制限は引数・環境・パイプの設計による。OS の権限分離は行わない。
- 標準エラーに出る `recurrence-*` が出力先と試行 ID、同じ名前が agent。出生前に `plan.json` へ版、実行物、実効設定、モデル、単位、初期条件、乱数利用、対照 ID、予算を記録する。課題の生成・選択と本推論には乱数抽選がない。時刻ログは同一ホストの CLOCK_MONOTONIC の ns。論理周期には実時間待機を入れない。

## 公開する数値処理

[appraisal](src/appraisal.rs) の `Relevance` は agent・branch・対象ごとに使う。版は `emo.relevance-trace.v1`。初期値は三群とも 0。`advance` に前回より後の論理時刻 ms、その時点の持続項、イベント列を渡す。持続項、強度、重要度、確信度は有限な 0〜1。ID は英数字で始まる ASCII 1〜128 文字で、以降は英数字と `_.:-` を使える。

- 時刻は 0〜2⁵³−1 ms。呼出側が上位の適用対象を選び、未採用分を次周期へ持ち越す。1 回 32 件までで、重複も入力件数に含める。超過や時刻・値・キーの違反は、その回の全更新を拒否する。
- fast / mid / slow の順に時定数は 2 / 120 / 7,200 秒、gain は 0.20 / 0.05 / 0.01。`rho = exp(-dt秒 / 時定数)` として、`rho × 前値 + (1 − rho) × 持続項 + 初回加算の和` を最後に 0〜1 に収める。各加算は強度 × 重要度 × 確信度 × gain。想起だけさらに 0.2 倍する。
- 観測は event ID、想起は専用キーを使う。想起には以前の論理時刻に適用済みの観測と episode の対応を要する。同一キー・同一内容は加算 0、同一キーで内容が異なるときは拒否する。観測と想起は別の名前空間。Update は前後値、減衰、入力と初回時刻、重複、各加算を持つ。この API に外部信用を作る経路はない。
- `snapshot` の内容は serde で保存できる。`restore` は指定 scope、版、値域、時計、重複キー、想起の根拠などを検査する。過去の履歴との照合と原本の認証は呼出側が行う。全適用履歴を保持し、イベントごとに線形探索するため、保存量は適用数に比例し、想起を多数含む復元は最悪二次時間となる。長期の索引・退避、inactive 対象、一般の記憶検索、残り 11 成分は未実装。

## 合成条件と同じ入力の確認

`one` は OnePass、`two` は TwoPass。両方とも時刻 0 の rev 1 に外部入力なしで出生する。身体は Body::default、energy は 500、hidden と途中 pool は 0。Workspace だけ出生時にも初期化する。以後、t=1〜602 の時刻は 100t ms、rev=t+1。互いの決定や数値を流用しない。

1. 各 branch で観測 `input-t`、立位休息の実行履歴、直前の行為から生じた結果、再配送の参照を JSON で作る。world は synthetic、epoch は 1、boot は agent、source は energy、source_seq は t。共通原本には選択内容、時刻、版、要求・行為 ID、前後の測定値を残す。branch を含む Intent とその SHA、branch 固有の scope と各派生 SHA はそれぞれの履歴内で検証する。入力の原本 bytes は分岐間で直接比較する。
2. 受領は Store::ingest の ACK、適用は後続の Store::commit による入力参照・全状態・該当 outbox の同一取引。ingest_seq は全 branch 共通で重複試行でも欠番を生じ得る。連番を仮定せず ACK の値と順序を照合する。
3. Body::advance に静止、作業なし、脅威なし、立位休息、回復目的 1 件を渡す。直前 10 周期内の二択 1 組を比較 1 件、当該周期を含む直近 10 周期の新規結果を関連イベントとして 0.1 秒積分する。loss・error・conflict は欠測。待ち時間、パス数、再配送による追加負荷は 0。
4. CPU Flex の凍結済み Full 候補を読み込むたびに Manifest::inference を通す。manifest SHA-256 は `aac54bd926dd952512ddca6d517c800a147d1eeb046670125d3cc95a88cdce47`、パラメータは `eb0e44987f56ad2082f7380b7f627bf5cf7e0ca4ce0aadf4af7a450ecf1c4da2`、model.bpk は `1d84dfb4f6e95f108f983d8e30817e5a0a981e9bbf937a8a853d93451e1798e9`。Recovery / Rest の [入力 24 項目](../training-model/profiles/input24-v1.json) に当該 energy と fatigue の千分率を入れる。疲労は 1,000 倍して四捨五入。各周期 Forward::step 1 回。無次元 f32 の 512 / 1,024 / 512 座標、途中 pool、更新・保持、最後の更新時刻と更新後経過 ms を毎版記録する。
5. ReferenceCore::commit 1 回で、t=1、301、601 に recover / spend を比較する。費用 0、先頭軸の予測は +1 / −1。選択どおりの合成変化を次周期に観測する。変化の測定方法を unit-energy に固定し、本人の結果・測定根拠と結んで先頭軸だけに信用を計上する。栄養・疲労の総合 body_balance への一般化は未検証。
6. 同じ候補状態で Workspace の advance を 1 回呼ぶ。t=301、601 は確定済みの input-2、input-302 に対応する episode を pass 1 の memory 出力から読む。2 パス構成ではその同じ内容を pass 2 の prediction と action が使用する。想起に基づく予測、未校正の 1 / 5 / 30 秒自己予測、推薦 retain、実選択は別々に記録する。
7. energy の relevance の持続項は max(0, (800 − energy) / 800)。新規の単位変化は強度・重要度・確信度すべて 1。想起は各群で 0.04 / 0.01 / 0.002 を加算する。t=303 には t=2 の同じ Outcome と Binding を元の測定根拠付きで台帳に再投入し、観測 ID と t=301 の想起キーも再提示する。再提示による新規 receipt・episode・impulse・信用は 0。

## worker と冷復旧

出生の outbox に分岐ごとに初期 energy と仮の単位回復による予測要求を 1 件入れる。両出生の ACK 後に一度ずつ claim し、監督側へ渡す。監督側が環境を消去した専用 Rust 子を各 1 プロセス起動する。DB 情報、全状態、行為の権限は渡さない。各 worker は受領時刻を記録して予測を計算し、要求の受領だけを先に返す。解放通知まで結果の返却を保留する。受領を待つ準備は t=1 の前に限る。

t=301 の両 ACK 後、書込プロセスだけが専用コード 87 でデストラクタを通さず終了する。rev 302、energy 501、action-301 と自己予測の未決状態、途中 pool の 1 / 301 件、信用 1 件と想起、未返却の claim を照合する。PG を fast shutdown して同じ PGDATA で再起動し、system_id の維持、postmaster 起動変更、表指紋の不変を検査する。電源断の試験は含まない。

監督側は書込停止直後と PG 再起動後に子 PID の生存と出力パイプ・読取りバッファの未返却を確認する。両方の確認後に解放し、両候補を受領して子を回収してから新しい writer を起動する。各周期の書込経路は worker のパイプを持たず、待機・join・再試行を行わない。要求の SHA と PID、受領・開始・確定・停止・解放・返信時刻を実際の通信と PG 原本に結ぶ。

新しい writer は世代を 1 から 2 に進め、前の世代の commit 拒否と再 claim 不能を確認する。PG の正本から全状態を読み、Forward::restore を経て t=302 から追記する。t=302 は本人観測、worker 結果の順で受領・適用する。依存 energy の変化と有効期限 1,000 ms 超過を記録し、候補は不採用。結果の受領確認は別途記録する。t=303 の同じ ID・出所・bytes での再配送は既存の ACK を返し、再適用しない。

## 証拠と限界

- 私有形式 `emo.reference-recurrence-clock.v1` の [State](examples/storage_clock/recurrence/cycle.rs) は postcard で保存する。Workspace と選択経緯は JSON bytes として内包する。読取専用の clock_reader で全版、世代、親 SHA、journal、適用順、outbox と配送の全行を照合する。身体と relevance は同じ丸め順の独立式で再計算する。保存値は分岐間でも比較する。共通原本から復元した行で別 ID の連続数値対照を 1 本だけゼロから実行し、全版の hidden と pool の保存 bytes が両分岐とも一致することを求める。対照を本体に加算しない。
- `writer-1.jsonl` と `writer-2.jsonl` は各受領と確定の ACK。`ready.json`、`boundary.json`、`protocol.json`、`resume.json` は停止・再開をまたぐ通信と復元の記録。`readback.json` と `report.json` に集計、改変例と検出理由を保存する。失敗時は `incomplete.json` と `runner.log` から追う。強制停止時は書込途中のファイルが残り得る。
- `report.json` の `readback.verification` に分岐別集計 `branches`、worker の保留と確定の重なり `worker_overlap`、連続数値対照 `control`、専用検査 `controls` を置く。専用検査は状態の改変 16 件と通信・採用条件の 8 件。単体試験で使うゼロテンソルは推論を伴わない遷移の検査に限る。PG 試行での数値対照には同じ slow16 を使う。
- 分岐ごとの期待値は出生込み 603 版、journal と適用は各 603 件、通常更新 602 / 60 / 1、通常潜在 1,232,896 座標、通常パス 602 / 1,204。選択・新規結果・信用・episode は各 3 件、想起は 2 件、自己予測照合 6 件、長期比重更新 0。t=301、601 の最終予測は 1 パスで null、2 パスで 502、503。通常使用は最大 2 枠 / 3 枠。20 候補からの 16 枠選択と全内容保持は別途、実 selector の単体試験で調べる。
- 学習済み 512 入力との統合、潜在による選択効果、一般の worker 契約と採用経路、全 Core の処理順序、モデル資格、LIVE、H-02 と主観の判定は対象外である。
