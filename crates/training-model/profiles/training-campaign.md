# C-040の複数履歴訓練と復元

Rustの `training-campaign` は登録済みの日程に従い、異なる履歴にまたがって実際のAdamW更新を行う。訓練源は10Hzの合成履歴を決定論的に生成する。CPU参照実装はBurn 0.22.1 Flex/f32、Rayon 1 thread。本プロファイルの名称・seed・family・元射影・訓練コードと入力仕様のdigest・訓練窓・検証内容は同じディレクトリの `campaign-32-v1.json` に記録した。登録SHA-256は 8963418800863aa951da0044e90ef6bcde6ec95e37df3d828c21a1fe43eb32b7。

## 実行と再開

結合済みT09q/T09rのソース上で実行する。元のresident checkpointは環境のオペレーターが供給する。登録済み元manifestのSHA-256は 40db46f14fb84fb481ce4007dbd7875011042bdb9682fd42bbe2457916fccc3b。環境変数は実際のパスに合わせる。

```bash
export ORIGINAL=/path/to/verified/resident/slow
export CARGO_TARGET_DIR="$PWD/target"
export RAYON_NUM_THREADS=1
cargo build --locked --release -p emo-training-model --bin training-campaign
cargo test --locked --release -p emo-training-model --lib --bin training-campaign -p cycle-encoder
operator="$CARGO_TARGET_DIR/release/training-campaign"
mkdir -p experiment/checkpoints experiment/scores
ulimit -v 12582912
"$operator" plan
timeout 7200 "$operator" train "$ORIGINAL" experiment/checkpoints 1
"$operator" progress experiment/checkpoints
timeout 7200 "$operator" train "$ORIGINAL" experiment/checkpoints 74
timeout 7200 "$operator" check experiment/checkpoints
timeout 7200 "$operator" score experiment/checkpoints experiment/scores
```

`plan`は展開した74個の窓を表示する。`train`は最終引数の登録済み境界で止まり、途中の全chunkを残す。長い運転を区分するには、同じディレクトリに対して順に1, 2, 8, 16, 24, 32, 40, 48, 56, 64, 68, 72, 73, 74を指定できる。重み・AdamW・隠れ状態（poolを含む）・観測履歴・教師生成位置・消費tick・更新回数・目的ごとの実マスク数を保存する。同じ履歴の2個目のfast窓は前の経験状態から継続する。履歴の変更では数値状態を初期化し、段階を変えるときだけoptimizerも規定どおり更新前の初期状態にする。

境界では同一ファイルシステムの一時ディレクトリに書き、ファイルとディレクトリをfsyncしてからno-replace renameし、親もfsyncする。確定済みディレクトリと登録をSHA-256で照合し、欠番、過去の更新列の改変、payload不整合をエラーとして返す。同じ入力で再実行すると、確定済みの最新境界以降を再開する。未確定の途中窓は再計算する。終端に既に到達した場合も完全な復元を検査する。訓練履歴の復元時には保存済みsourceを同一seedの標準prefixから再構築する。これには6時間履歴の再読時間がかかる。整合性確認に使うmanifest hashは独立保管できる。署名により第三者改変を認証する機能は対象外。

別々に用意したディレクトリで2窓を連続実行したものと、1窓で停止して別プロセスから2窓目まで再開したものを `compare-prefix DIR1 DIR2 2` で比較できる。Burnの保存ファイルには独立プロセス固有のparameter IDが入り得るため、実際に再開後のAdamW更新を行ったあとの重み、隠れ状態、source、全更新値で同一性を調べる。単にoptimizerのデコードが成功したという確認とは別に記録する。

## データ境界と解釈

訓練seed713。32訓練familyごとにshortの最初の400行、8本のlongで6000行、うち2本のlongで各216000行を用いる。総計492800行、重複を除くと480800起点。短期はfast 200更新、midは600更新、slowは360更新の窓。実段階ごとに更新される部分と勾配切断は既存のtrain_with_readoutを使う。入力量512、三群512/1024/512、行動条件付き遷移と元の六目的を保つ。既存residentから受け継ぐのは凍結したイベント射影だけ。過去候補に追加更新しない。訓練のcountsは観測マスクを通過した対象の個数で、latent transitionは潜在座標数を含む。件数の単位が目的間で異なる。

検証は最終checkpointの凍結と訓練側統計の保存後に始まる。単一の検証seed930829、long family 8、先頭36000起点。現在の栄養・疲労・進捗を残し、想起blockだけをゼロにした別hiddenの比較系も同一観測で進める。連続値の現在値維持は元の整数観測を同じ分母1000で測定する。行動別の通常比較器は、訓練側の重複しない起点だけで当てる。この比較器には、該当履歴の指定範囲にある全起点の観測可能な教師を使う。再帰モデルのmid/slowでは段階の更新時刻に教師を使うため、通常比較器のラベル件数とモデルの勾配件数は異なる。各horizonとチャネルの共通集合、欠測、範囲、MAE、RMSE、バイアス、陽陰、Brier、5 binの母数を保存する。未観測の約束・相手応答は負例にしない。

run専用ディレクトリはLinuxのローカル永続ストレージに作る。登録上限は各実行2時間・12GiB仮想メモリ、checkpoint予算4GiB。通常の一回のcampaignでは登録された14ディレクトリまで。途中でプロセスが強制終了した場合、一時ディレクトリ分の空き容量も確認してから再開する。4GiBは運用予算でありファイルシステムquotaの代替ではない。モデル選択や再調整はこの検証手順に含めない。全データでの学習、独立した6時間結合検証、行動を固定した比較と外因変化との識別、実世界での校正と採用判定は個別に必要になる。

## 同じ検証履歴の6時間再生

`score` は元の登録どおり36,000起点で報告する。独立した `score-six-hour` は、既にこの1時間を測定したseed930829・long family 8を先頭から216,000起点まで進める。以前に凍結したcoverage protocolは `campaign-six-hour-v1.md`。同じ観測・2系のhidden・fit・5 horizon・6チャネルを用いる。既知の同一生涯の測定範囲を5時間延ばす。新規familyや独立した候補選択実験は増えない。

```bash
export RAYON_NUM_THREADS=1
operator="${CARGO_TARGET_DIR:-target}/release/training-campaign"
"$operator" score-six-hour archived "$ARCHIVED_CAMPAIGN" "$ORIGINAL_PREFIX_DIR" /new/output/archived
"$operator" score-six-hour retrained "$SEPARATELY_RETRAINED_CAMPAIGN" "$ORIGINAL_PREFIX_DIR" /new/output/retrained
```

`ORIGINAL_PREFIX_DIR` は元のreport.json（SHA-256 0d6481e6c38a405bb8a3177e93d137e3712fc5dbb984d8eec4d4b810fd52d7af）、freeze.json（7c61a1525a3e06c3411a23447c746402f526c7fbef99a3e9d496deb13fb04969）、train-only.json（2e39d6913d48292352ad3dba5c62cc0ba5c138d3df45d2e34ef7c03daf025ade）の実原本のディレクトリを指定する。入力rootは確定済み14個のchunkを持つ。この両引数を自動で探索・置換する経路はない。`archived` はそのoriginに対応する元の最終manifest（169b487e6608b97fd4c519342ef580456d70fba93f0f73523773e508e0bdf929）を要求する。`retrained` は最初の実更新から来歴を確認でき、登録済みと同じ数値重みを持つ74窓のarchiveを指定する。再訓練後の独自の36,000起点報告を基準の原本に置換することはできない。

新規ディレクトリを作成し、選んだ実modelのbindingを保存する。36,000起点で原本の行とfull/想起除去の両方の生出力digestに一致しなければ終了する。全6時間ではfast/mid/slow更新数216000/21600/360と、各horizonにおける終端の打ち切り数を検査する。全30セル、等しい評価対、欠測や予測範囲をreport.jsonに保存する。成功時のverification.jsonはソースの区別、同じprefix、全時刻、元の6時間報告との照合を示す。失敗した場合、作成済みの資料はそのままにして別の出力先から再開する。

元のarchiveでの6時間報告SHA-256は44d2953e22d87e032d0fee56499f2caf88d13f3a15d329d282c5e71e60e1e65e。別archiveでも実manifestをそのまま保存する。外部記録との数値比較用に限り、検証済みの重みを持つ異なるBurn archiveのmanifest/freeze参照を元のIDで照合する。どちらの実行も学習・test区分の利用・LIVE採用を行わない。元の否定的評価と登録済み36,000起点は変更しない。

### 学習の出発点と、同じ訓練の再読

新しく訓練するたびに、実行したoptimizer更新を保存するcheckpoint（v3）に、訓練呼出しのID・開始更新番号・開始manifestのSHA-256・今回発行した更新範囲を一緒に記録する。たとえば `train ORIGINAL ROOT 1` の後、別過程で `train ORIGINAL ROOT 74` を実行すると、一つの出発点と二つの訓練呼出しが残る。既に74に達したROOTを74まで訓練する要求の追加更新は0で、新たな訓練IDは生じない。元の重みの取得元、実行ファイル、本人の訓練後の経験は別々に扱う。

`progress ROOT` の `training_lineage` で更新に先立つmanifestと更新範囲を追跡できる。ゼロから訓練を始めたv3の `root_training_id` は、その初回の実更新を共有するコピー・移動・途中からの分岐で同じ値になる。集計ではこのIDを一度数え、分岐後の更新範囲を併記する。スコアコマンド自体が行う訓練は0回。実行IDはこの研究用operatorが記録した来歴を照合する値で、第三者が作製した資料の発行元を認証する署名ではない。

以前のv1/v2にはこの訓練呼出しの記録がない。`archived` で既登録の正確な原本を再読できる。`score-six-hour equivalent ROOT ORIGINAL_PREFIX_DIR NEW_DIR` は、意味上の重みが一致する別archiveについて同じ測定を行い、来歴を確認できなかった最初の更新数を `unrecorded_prefix_updates` に示す。元の実験の実行ログは別に保管する。`retrained` では、初回更新から最新更新までの各記録、来歴、登録、実重みを検査する。出力先を変えた複製でも、保存する `binding.json` の出発点は共通になる。

### 各訓練窓で実際に観測できた教師数

`training-campaign check ROOT` は登録済みの訓練系列を再生成し、v1・v2・v3 の更新ごとに、六目的の分母を順番どおり突合する。各段の更新周期、5予測時点の欠測、現在のreceipt、同じ窓内の10 tick前の推定に対応する潜在教師を使う。異なる窓や目的へ件数を移すと、合計が一致していてもその窓で失敗する。74番目の窓の分母は身体3254、作業424、進捗682、相手応答0、証拠176、潜在737280。`progress`、`compare-prefix`、再開・凍結・採点も同じ履歴検査を通る。新しい学習では保存前にも各分母を突合する。

1回の履歴検査で、各chunkに追加された窓を1回ずつ検査する。既検証部分は直前の記録との一致を確認する。全74窓の再読は492,800訓練行と生成器の先読み初期化を必要とし、勾配計算は行わない。これで検証できるのは、保存した分母と所定の訓練観測の対応である。損失値と重み更新の数値まで再現するには、登録した初期重み・optimizer・実装での再訓練とチェックポイントの比較が必要になる。

各窓の総損失は、観測のある目的についてのみ、非負のHuber損失・二値交差エントロピーの平均に正の係数を掛けて足す。登録した各窓には教師があり、更新時と読み込み時の両方で有限かつ非負の損失と実行フラグを要求する。JSON読取りでは負の非ゼロ値をf32に丸める前に検出する。符号付きゼロは認める。分母と損失の符号を検査しても、記録された正の値がその当時の実測値だったことの独立な証明にはならない。

保存時は公開前の一時領域、`check` と再開時は最新の確定位置、`compare-prefix` は左右それぞれの指定位置で、同じ手順で全状態を読み戻す。モデルの実重みと固定射影を照合し、AdamWを読み込み、標準の訓練履歴から入力と教師の位置を再現する。履歴の種別・番号・seed・消費tickを登録窓とmanifestに照合し、全群の隠れ状態と途中の集約を復元する。比較ではその後に両側の重み、全更新列、前方状態、sourceを照合する。凍結・採点と `verify-implementation` も完了位置で同じ復元を要求し、検査に成功してからfreeze・fit・bindingの保存や比較に進む。`progress` は保存済み履歴とpayloadのハッシュを走査する。最新の確定位置を復元できるか確かめるには `check` を使う。

### AdamWと訓練位置の対応

復元時はモデルの全56パラメーターについて、名前・形状・内部IDの対応を同じ訓練系列の先頭から指定位置まで照合する。AdamWの対象は、その段階の再帰群と群間結合、予測・遷移・receiptの各ヘッド、mid・slowでは集約の線形変換も含む。登録された全窓で予測・receipt・潜在遷移に教師があり、勾配値が0でも計算に参加したパラメーターは更新回数に含める。

| 段階 | AdamWの対象数 | 通算更新番号がnのときの各対象の更新時刻 |
|---|---:|---:|
| fast | 22 | n |
| mid | 24 | n − 64 |
| slow | 24 | n − 72 |

保存済みの各対象にモデルの内部IDとパスが対応し、両モーメントがモデルと同じ形状の有限なF32で、第2モーメントが非負であることを確認する。読込前と読込後に更新時刻・形状・各モーメントのバイト列のSHAをパス別に比較する。公開前には訓練中の状態とも照合する。独立した実行の比較では各実行内で内部IDを検証し、実行間ではパス別の値を比較する。比較相手のない単一の記録について、整合する数値が本来の勾配から計算されたかどうかまでは証明できない。
