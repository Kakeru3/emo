# C-040 合成観測による R/T/P の学習

`emo-training-model` は Burn 0.22.1 で T09d の観測から encoder・3群GRU（R）、行為条件付き1秒予測（T）、観測予測head（P）を訓練する。既定の実行装置は Flex CPU/f32、形状profileは明示する。成果物の `qualification_status` は `candidate`。出生manifestへの自動登録、生活branchへの経験移入は行わない。

| profile | 入力射影幅 | fast / mid / slow | TBPTT窓（各群の更新回数） |
|---|---:|---|---|
| full | 512 | 512 / 1024 / 512 | 200 / 600 / 360 |
| smoke | 8 | 4 / 8 / 4 | 20 / 3 / 2 |

両profileともcommitは100ms、群ごとの更新周期は100ms/1秒/60秒。時定数2/60/3600秒で前回状態と今回のGRU出力のtanhを補間する。他群からの入力には今回の更新前の値を射影して使い、群をまたぐ勾配を切る。mid/slowでは平均・最大・末尾・4小区間の平均を連結し、学習済み線形射影に通す。fast→mid→slowを段階的に訓練し、段階移行では同じ生活史の先頭から現在のモデルで再計算する。段階内の窓境界では他の群、pool、hiddenの値を維持する。encoderへの勾配はfast段階の経路に限定し、mid/slowのpoolへは確定したencoder値を使う。

## 操作

次の例は順に、2窓のfast訓練、保存点からの再開、mid・slow段階、validation履歴8の先頭120秒での評価を行う。各出力先に新しいディレクトリ名を指定する。

```sh
cargo run --locked -p emo-training-model -- train smoke 2 fast
cargo run --locked -p emo-training-model -- resume fast 1 fast-next
cargo run --locked -p emo-training-model -- next-stage fast 1 mid
cargo run --locked -p emo-training-model -- next-stage mid 1 slow
cargo run --locked -p emo-training-model -- evaluate slow 8 1200
cargo run --locked -p emo-training-model -- next-history fast short 31 1 alternate
cargo run --locked -p emo-training-model -- probe full 600
cargo test --locked -p emo-training-model
```

初期の訓練ストリームはT09dのseed 713、長期history 7。`next-history` は指定のtrain履歴へ切り替え、身体・hidden・poolを新たに初期化し、モデルとoptimizerを引き継ぐ。validation/test履歴は指定できない。`evaluate` はvalidation履歴専用で、保存された訓練状態には書き戻さない。optimizerはAdamW、学習率0.001は本試作の設定。T09dの全履歴を網羅する学習スケジュールやオンラインhead更新周期はこのCLIの実行1回では検証できない。

各学習窓の末尾でのチェックポイントはモデル・AdamW・3群のhidden・途中のpool（各区間の件数/合計・最大・末尾）・T09dの全生成cursor・乱数を含む。出力manifestは全ファイルのSHA-256、重みの内容digest、装置、段階、profile、入力仕様と設定のdigestを束縛する。モデルの確率的な処理は初期化のみで、更新時にdropout・無作為batch抽出は行わない。再開は同一backend・optimizer境界に限る。manifest未確定・破損・異なる時計の組合せをロード時に拒否する。

## 特徴・教師と検証範囲

現在観測の24項目だけを入力射影に渡す。receiptは現在の観測で再構成するため入力に含めない。モデル入力へ将来の実際の行為・発話、履歴ID、seed、splitを入れない。八軸目標、イベントtoken、Workspace16slotの実利用、MinimalSelfModelの全特徴を束縛する実運用encoderは未実装。[入力順・正規化・欠測の定義](profiles/input24-v1.json)

Tは現在のlatentと既知の行為から1秒先を予測する。短期の1/5/30秒はこの結果から直接headで予測し、将来の各秒の行為系列は与えない。長期の10/60分は現在のlatentから直接予測する。T訓練では実際に次の観測を受けた1秒後のR出力をstop-gradient教師に使う。同じTBPTT窓に揃った対だけを計上する。各項の観測件数を出し、カテゴリー内の有効要素数で平均してC-040の係数1/1/0.5/0.5/0.5/0.25で合計する。

| 目的 | この試作で実際に使う教師 |
|---|---|
| future_body | 将来観測したnutrition・fatigue、Huber |
| observed_task_outcome | 観測した作業成否と約束の履行/不履行。待機・不明はmask、binary log loss |
| goal_progress | 観測された作業進捗、Huber |
| partner_observed_response | 本人が観測した相手の応答。無応答を負例にせずmask、binary log loss |
| evidence_reconstruction | 入力から除いた本人の行為receipt、binary log loss |
| latent_transition | 行為条件付きTと次の実観測で得たRの状態。Huber、教師側stop-gradient |

完全欠測の窓ではAdamWを呼ばず、減衰による重み更新も起こらないことをテストする。正常な新規データでは全項に観測があるとは限らない。失敗・少数例・学習未完了を `qualified` へ昇格させない。

## 実測

Flex CPU、smoke、train履歴7。fast 2窓40tick、mid 1窓30tick、slow 1窓1200tickを段階順に実行。最終重みのSHA-256は `212d9c661005c138236b110d4fcda8f0bf387aada318bc8e90cea3ed1051619c`。fastの第三窓では新プロセスへ復元した場合と連続実行で次の損失1.1577172、全重みdigestが一致した。

validation履歴8の先頭1200tickでは、全予測horizonを合わせ、両側が観測済みの身体10477要素でMAE約0.4391、現在値を維持する対照は約0.1469。二値結果168件のBrier scoreは約0.2306、全件が0.4〜0.6の一つの予測確率帯に入り、陽性は143件だった。この候補は身体の対照を下回る。固定済み本試験に必要な精度・3群の寄与・ベースライン超過・生活上の汎化は未確認。test履歴は使用していない。

fullを実際に初期化してFlex CPU上で600tickのforwardを行った。17,931,295パラメータ、600/60/1回の更新、群別hidden L2は5.4566572/1.7667102/0.0314694。debug buildで起動・初期化込み12.47秒、最大RSS 115076 KiB。これは学習なしの一試行で、6時間のfull backwardの時間・メモリや100msの全システム期限を示さない。標準のfull窓一つはfast 200tick、mid 6000tick、slow 216000tickを処理する。

対応Vulkan装置では `cargo run --features wgpu --locked -p emo-training-model -- --wgpu train smoke 1 gpu` でDiscreteGpu(0)の実学習を再現できる。NixではVulkan loaderとドライバのライブラリが動的検索パスに必要。GTX 1650の20tick smoke更新は損失1.2699704、重みdigestが変化した。CPUとGPUではseedが同じでも初期重みが異なる。同一重みの数値比較と標準形状の実測は後掲「標準形状のGPU実行」に記す。GR-D06の独立1pass資格は未取得。

### 自動微分の範囲、保存と標準形状の実測

一つの勾配窓につき固定モデルを一度作る。更新対象の群は自群の過去状態への勾配を保持し、他群の前状態は切り離す。非対象の群は通常の tensor device で進める。fast 段階の encoder は学習対象、mid/slow 段階では固定する。検証・初期 forward は自動微分を付けず、検証時には新しい履歴とゼロ状態から開始する。欠測 loss は引き続き該当チャネルの分母に入れない。

チェックポイントは同じ親の隠し一時ディレクトリに作成し、各ファイルとディレクトリを fsync して Linux の renameat2(NOREPLACE) で公開、親を fsync する。公開前の強制停止で残った一時ディレクトリは再開先として選ばない。元の出力名で再試行できる。公開済み保存点は上書きできない。既存形式と digest 検証は維持する。

Flex CPU の標準形状で seed 713、train 履歴 7 の fast 1窓（200 tick）の後の重み SHA-256 は `a2cdfa9cf22b5537e103ba42465852e2f5f38fefb606f669b5f49b61909cdeef`、mid 1窓（6000 tick）の後は `7b4df24b047f0c8431fe044fb208ec42fef5b85fd8f0faa84737163207144246`。この mid 保存点から修正版の release バイナリで slow 1窓（216000 tick、6論理時間、360 slow 更新）を学習し、AdamW の1更新で `25f72cb2d0ca3ea5965fa45fcc11247b725c3944a27f0267952ee7a616ebccb4` になった。損失 1.2316899、有効要素は future body 3250、task outcome 445、goal progress 771、partner response 0、receipt 183、latent transition 737280。実測は 190.86 秒、最大 RSS 292416 KiB。先行診断バイナリの 126.10 秒、292760 KiB と最終 digest が一致した。実行時の同時負荷とビルド条件により時間は変わる。

同じ重みを使う CPU 診断で validation 履歴 8 の全 216000 tick を評価した。身体 1,822,996 対の MAE は 1.4857429840、現在値維持は 0.1025602891。二値 32,030 対の Brier は 0.1692071753。低確率側の最初の 2 区間に標本がなく、残り 3 区間は順に 5059、20337、6634 件。計測は 469.51 秒、109144 KiB。身体の対照を大幅に下回り、相手応答チャネルのこの訓練窓での観測数はゼロだった。回帰出力を事後に丸めたり制限したりせず評価した。候補扱いを維持し、本試験 split、汎化、校正および GR-D06 の運用資格は未検証である。

修正版の GTX 1650 / WGPU smoke では、20 tick の学習を二回続けた場合と、独立プロセスで復元して二回目を学習した場合で重み SHA-256 `8bb7508ee31100d5f5c9a3aa9395413e7a485890900249dd61f8100566562f32` が一致した。GPU の bare-device 検証（40 tick）でも同じ重みを確認した。この測定の範囲は20 tickのsmoke更新とその再開である。

### 標準形状での学習

Flex CPUで `train full 1` を実行し、100ms刻みの200行によるfastの1更新で重みのSHA-256が `918cc5ad5a2cae9f97be9f6624f8adea22c0fe021092ca63e63ae27f2f042981` から `a2cdfa9cf22b5537e103ba42465852e2f5f38fefb606f669b5f49b61909cdeef` に変化した。起動・保存を含めて53.51秒、最大RSS 262896 KiB。validation履歴8の最初の1200 tickで身体MAEは約0.2570（10477組）、現在値維持の対照は約0.1469だった。学習済みの候補はこの指標で対照を上回らなかった。

同じ保存点から別プロセスで `next-stage` を実行し、midの600更新分（6000 tick）を含む1勾配窓でAdamWを1回適用した。385.52秒、最大RSS 790856 KiB、重みのSHA-256は `7b4df24b047f0c8431fe044fb208ec42fef5b85fd8f0faa84737163207144246`。専用保存先は `~/.local/state/emo-development/T09n-full-latest` が示す。これらは合成入力profileの記録である。モデル版と実効設定を束縛した1パスLIVEの資格は引き続き未取得である。

### 複数の生活史を使った学習候補

別の試行では、開始前に `protocol.json`（SHA-256 `d9b0b2ee61e95863b8ab1e053d46bac76dd54d2d1ee99e185f421032ed2ec90c`）で学習順と保留評価を固定した。seed 713、fastは長期7、短期1・72・123・164・185、長期16を各6窓、midは長期16・7を各2窓、slowは長期7・16を各1窓。標準形状で実行し、計48窓の学習後に重みSHA-256 `eb0e44987f56ad2082f7380b7f627bf5cf7e0ca4ce0aadf4af7a450ecf1c4da2` を保存した。コマンド、各窓の教師数と損失、保存点は `~/.local/state/emo-development/T09n-curriculum-latest` が指す試行先にある。

事前に選んだvalidation履歴18の全6時間を新規状態からforwardした。身体1,821,261組でモデルMAE 0.893104、現在値維持0.103549。二値結果30,729件のBrier scoreは0.172451。評価は389.87秒・最大108664 KiB。候補はこの比較で採用基準に届かなかった。test splitは使用していない。履歴8で評価した別候補とは訓練条件と評価履歴が違うので、2数値の差を改善効果の推定には使わない。

### 標準形状のGPU実行

従来のsmoke実行に加え、GTX 1650（Vulkan、4 GiB）で入力24の標準形状512/1024/512を実際に学習した。履歴7の最初のfast窓200tickで六つの損失の観測数は順に1,896・35・416・6・99・389,120。損失1.5588974でAdamWを1回適用し、重みのSHA-256は `565ff044ef4428d7e3dd3baaa855499bf7375c95a42eb13fed457a229995e372` から `3c8c58b848dfb88c9b3be3bfd786c10208a2d05cc9035209ef4367c139efc262` に変化した。この機器の原記録は `~/.local/state/emo-development/T09n-full-gpu-latest` が示す。CPUとGPUの種だけを揃えて開始した場合、初期パラメータが一致しないため、異なる初期点からの損失の差をbackend間誤差には用いない。

このGPUチェックポイントを別プロセスで復元して次の200tickを学習した場合と、新規起動から二窓を連続学習した場合の重みは `ceb381dd70a0e93991e6a026bc8583f5c210c464b4a07807766573f12ccbfc1e` で一致した。一窓後の候補をvalidation履歴8の最初の1,200 tickで測ると、身体10,477組でMAEは0.287230、現在値維持は0.146943、二値168例のBrier scoreは0.145847だった。

512入力のresidentでは、CPUの学習位置200からGPUへ移して保存し、同じGPU上で別過程から学習を再開できる。[512入力のGPU学習と再開の手順](profiles/resident512-gpu-study.md)

同じGPU保存重みを検証してFlex CPUへ読み込み、両装置の実パラメータのdigestが一致してから比較した。validation履歴8の1,200 tick、各tick 30出力、合計36,000組で最大絶対差は9.54×10⁻⁷。これは同じ重み・同じ観測列のforward数値差で、教師に対する精度は直前のMAEで調べた。実行例は `cargo run --locked -p emo-training-model --features wgpu --example compare-devices -- GPU_CHECKPOINT`。比較器はGPU訓練を再開せず、両装置の再帰状態をゼロから独立に進める。

## 512入力の単一pass候補

`resident` はCPU FlexでC-030の512特徴をfast GRUと二つの時間窓へ直接渡す。event表現はcycle-encoderの学習済み32→128射影を使う。語彙、元の512特徴schema、射影の値、元モデルの重みdigestを検査し、射影は全段階で凍結する。入力schemaは、元schemaへの参照、観測時刻、現在のreceiptを隠す規則を固定している。旧input24とresidentのcheckpointはそれぞれ専用のloaderで読む。[入力契約](profiles/resident-input-v1.json)、[モデルと事前固定した評価条件](profiles/resident512-v1.json)

```sh
cargo run --locked --release -p cycle-encoder -- train /tmp/c030-encoder
cargo run --locked --release -p emo-training-model -- resident train /tmp/c030-encoder 1 /tmp/resident-fast
cargo run --locked --release -p emo-training-model -- resident resume /tmp/resident-fast 1 /tmp/resident-fast-window2
cargo run --locked --release -p emo-training-model -- resident next-stage /tmp/resident-fast 1 /tmp/resident-mid
cargo run --locked --release -p emo-training-model -- resident next-stage /tmp/resident-mid 1 /tmp/resident-slow
cargo run --locked --release -p emo-training-model -- resident evaluate /tmp/resident-slow 8 1200
cargo run --locked --release -p emo-training-model -- resident budget /tmp/resident-slow 8 1200
```

各tickで採用された観測、身体、目的、過去8件までの記憶、行為を五つのblockへ変換する。現在のreceipt tokenはpool前に除き、行為blockの受理値とpresenceもともに消す。現在のreceiptが次tick以降の自己推定を更新することは許す。既知の観測だけが入力になり、先読み側の教師は損失・評価に渡す。元のsourceが生成できる観測は1tickあたり32件未満となるため、このC-040試行ではoverflowは発生しない。一般のqueueは上限32と未採用イベントを保持する。C-040ではtickと観測chainに結び付いたIDを一度だけ発行し、消費済みIDを無制限に蓄積しない。

各段階は同じ長履歴の先頭から始まり、前段の重みを継承してAdamWと時系列状態を初期化する。全群の状態は100 ms、1 s、60 sの時計に従って進め、勾配は対象群の履歴と使用するheadへ流す。潜在遷移の1秒後教師は同一TBPTT窓内で照合できた場合に使う。窓境界で勾配を切る。保存対象は三群の状態、未完了のpool、全パラメータ、AdamW、観測・教師のgenerator、過去の想起と行為推定を含む入力cursorである。復元時はシミュレーションの先頭から確定済みprefixを再生し、入力cursorがその履歴に一致することを確認する。保存先は新規ディレクトリに限定し、全ファイルの同期後にpublishする。

### 実測

CPU release、seed 713、長履歴7で各段階を一窓ずつ学習した。有効数は順に身体、task outcome、目的進捗、相手応答、receipt再構成、潜在遷移の要素数である。段階ごとの独立した推論プロセスが固定した長履歴8の先頭1,200 tickを評価した。全30出力の評価に使う未来教師は元の長履歴の指定horizonで採取した。

| TBPTT段階 | 観測tick数 | 対象群更新数 | 有効数 | 身体MAE | 二値Brier |
|---|---:|---:|---|---:|---:|
| fast | 200 | 200 | 1896 / 35 / 416 / 6 / 99 / 389120 | 0.42191 | 0.14837 |
| mid | 6000 | 600 | 5626 / 752 / 1186 / 48 / 288 / 1220608 | 0.48109 | 0.19289 |
| slow | 216000 | 360 | 3250 / 445 / 771 / 0 / 183 / 737280 | 0.91372 | 0.14220 |

身体は同じ10,477組の栄養・疲労と複数horizonで比較し、各段階で現在値維持のMAEは0.14694だった。二値教師168個について5区間の件数・確率和・正例数をJSONで返す。slow窓では相手応答の観測教師が0であった。最終モデルの重みSHA-256は `2853b7b6daa7398303c48e8f18f0f98ae19eab1d644bae0f447c7cd04d9ade8c`、凍結射影は `037915773db379d44852dd7050fff3d2e952f4aec28ea8ff30df66f1a30e3e8d`。別プロセスでfast保存点を復元して二窓目を学習した重みは、連続二窓の `aa98f18143f78abf6abeb835a7974ad73c2b40debd7f1bb4fbfc3ecc62fc47b9` と一致した。旧input24のfull slow保存点も旧entry pointで元の重みdigestを検証して予測できた。

`budget` はsource取得、512特徴、三群再帰、遷移・予測head、同期readbackをtickごとに測る。最終tickの実際のslot参照、5 blockのdigest、群幅、30予測値を出力する。このCPUで1,200 tickのp50は1.878 ms、p95は4.168 ms、p99は5.326 ms、最大は6.176 ms、100 ms超は0回、slow境界2回は4.064 / 4.266 msだった。プロセス全体の最大RSSは109,192 KiB。DBへのcommit、world gateway、通常負荷の1時間試験は測定範囲外である。

身体予測は現在値維持基準に届かなかった。長履歴1本・各段階1回のoptimizer更新という診断条件であり、独立した1pass採用試験、全sceneとhorizonの校正、生活中の運用とLIVE適格性は未達である。

別の事前登録比較では、同じ学習履歴7で、勾配窓をfast/mid/slowの順に1/1/1から32/4/1に増やした。同じfast初回チェックポイントのoptimizer・再帰状態・cursorを復元した。新旧双方を別の保留履歴28の最初の12,000 tickで測定する条件と指標を、先にprotocol SHA-256 `3a549f488253ea27a93a24de467327652c669abc7d332b452af0370caf3469bb` に固定した。身体105,598組のMAEは1/1/1で1.777472、32/4/1で1.680478、現在値維持で0.084316。二値1,773例のBrier scoreはそれぞれ0.196762、0.194767だった。両候補とも体調予測の比較で採用を見送った。32/4/1の重みは `53eb86823772e61c44b511c560ec50867599d60ffca2a36c4179825beef872e7`、この機器の全保存値は `~/.local/state/emo-development/T09j-budget-comparison-latest` が示す。この比較は1訓練履歴・1評価履歴のため、訓練量の一般的な効果の推定には追加の生活史が必要である。

同じ凍結候補（重みSHA-256 `2853b7b6daa7398303c48e8f18f0f98ae19eab1d644bae0f447c7cd04d9ade8c`）を、保留生活8の先頭から6時間すべて再生した。C-030の観測入力を各時点で組み立て、3群の状態を継続して更新した。216,000時点で、現在値維持と共同に採点できた身体観測は1,822,996対。身体の平均絶対誤差は候補1.973308、現在値維持0.102560。観測できた二値結果32,030件のBrier scoreは0.176175。先頭1,200時点は以前にも評価した履歴であり、この結果は同じ履歴での評価範囲を延ばしたもの。生活用モデルの採用は保留する。`resident evaluate /tmp/resident-slow 8 216000` で再生できる。固定条件、保存モデル・実行ファイルのSHA-256、全分母と校正binは開発環境の `~/.local/state/emo-development/full-resident-evaluation-latest` が示す。

## 保存した1パス候補の予測を監査する

`resident-forecast-audit <保存済みslowディレクトリ> <新規出力先>` は、[事前に固定した条件](profiles/long38-audit-plan.md)で履歴38の最初の12,000時点を採点する。`cargo build --release --locked -p emo-training-model --bin resident-forecast-audit` でビルドできる。評価に使うのは実際の保存済み候補で、必要なmanifestと重みのSHAを検査する。結果は `report.json`、訓練側だけから計算した比較用係数は `train-only.json` に出力する。

この候補では5秒先の栄養予測12,000件中11,900件が観測尺度の外に出た。3者共通の10,581組でMAEは4.42608、現在値維持は0.00632、訓練履歴の線形回帰は0.00509だった。約束については各予測時間で観測された正例が1件、負例が0件で校正を判断できない。

この監査は、モデル・optimizerを格納したファイルも含め、登録時のmanifestそのものを照合する。この開発環境の保存資料を次のコマンドで監査できる。別の環境では同じdigestのディレクトリを資料保管先から取得する。再訓練で重みが一致しても、コンテナのバイトが変われば別の保存資料として扱う。

```sh
digest=40db46f14fb84fb481ce4007dbd7875011042bdb9682fd42bbe2457916fccc3b
archive="${EMO_ARTIFACT_ROOT:-$HOME/.local/state/emo-development/artifacts/sha256}/$digest"
printf '%s  %s\n' "$digest" "$archive/manifest.json" | sha256sum -c
cargo run --release --locked -p emo-training-model --bin resident-forecast-audit -- "$archive" "$(mktemp -d)/result"
```

## 身体の値域を学習時から制約する候補

[事前に固定した条件と履歴](profiles/bounded-resident-study.md)で11回のAdamW更新を行った。次のコマンドは保存済みの旧1パス候補から新しい学習を始め、得られた重み・optimizer・再帰状態を再度読み込み、同じ観測を使う比較器と照合する。出力先には新しいディレクトリを使う。

```sh
cargo build --release --locked -p emo-training-model --bin bounded-resident
export RAYON_NUM_THREADS=1
digest=40db46f14fb84fb481ce4007dbd7875011042bdb9682fd42bbe2457916fccc3b
archive="${EMO_ARTIFACT_ROOT:-$HOME/.local/state/emo-development/artifacts/sha256}/$digest"
target/release/bounded-resident train "$archive" /tmp/bounded-final 11
target/release/bounded-resident check /tmp/bounded-final
target/release/bounded-resident evaluate /tmp/bounded-final /tmp/bounded-scores
```

履歴18と28の身体予測240,000件はすべて有限で観測尺度内だった。身体軸×時間×履歴の20組で、現在値維持と訓練履歴の線形回帰の両方より誤差が小さいのは2組だった。この2組では想起を消しても両基準を上回った。1・5・30秒先の12組はすべて現在値維持より誤差が大きく、生活への採用は保留した。

同じ凍結候補のvalidation履歴18を全6時間に延長した。以前に先頭12,000時点を採点した履歴で、独立した追試用の個体ではない。216,000時点・slow更新360回、身体2軸×5時間で比較可能な計1,824,667組のうち、両方の対照より平均絶対誤差が小さいのは「3,600秒先の疲労」1条件だった。該当158,126組のMAEは候補0.16582、現在値維持0.23354、訓練範囲だけで当てた回帰0.18210、想起入力を消した候補0.16161。観測範囲を広げても、この優位を想起の寄与には帰属できなかった。事前の比較条件・原集計は外部記録 `bounded-six-hour-latest` から確認できる。

### 評価に使った生活史のグループ

上記の履歴18と28は、異なる乱数種で同じグループの生活史をもう一度生成したもの。既存の生成器ではグループ番号が履歴番号を40で割った余りで決まり、検証用の4グループはすべて過去の試行で使用した。そこで同じ凍結候補と学習側の回帰を保ち、食料の供給、見える応答の遅れ、協力結果の成立条件が異なる二つの世界を[追加試験の事前登録](profiles/bounded-native-families-v1.md)に従って各12,000時点で評価した。どちらの世界でも、栄養・疲労と5予測時間の10組のうち、現在値維持と回帰の両方より平均絶対誤差が小さかったのは2組。そのうち各1組では想起を除く方がさらに誤差が小さい。保存した予測器の重みと回帰係数は両試験で同一。限られた生活史での比較から独立の資格を得るには至っていない。

追加試験は元の学習済みチェックポイントと、初回の訓練系列だけで得た `train-only.json` を指定して再実行できる。出力先は新しいディレクトリ名を使う。

```sh
RAYON_NUM_THREADS=1 cargo run --locked --release -p emo-training-model --bin bounded-family-assessment -- \
  score "$FROZEN_BOUNDED_CHECKPOINT" "$TRAIN_ONLY_FIT" "$NEW_OUTPUT"
```

### 同一の予測時点で食事と休息を比較する

学習済み bounded 512 候補の保存ディレクトリ（manifest と重みを照合）を `MODEL` に指定する。次の各コマンドは、別プロセスで実行する。保存先は新規ディレクトリを指定する。

```bash
cargo build --release --locked -p emo-training-model --bin bounded-action-branches
tool="${CARGO_TARGET_DIR:-target}/release/bounded-action-branches"
"$tool" register "$RUN"
issued=$("$tool" issue "$MODEL" "$RUN") || exit 1
observed=$("$tool" observe "$RUN" "$issued") || exit 1
"$tool" verify "$MODEL" "$RUN" "$issued" "$observed"
```

`issued/` は実行前の入力、全再帰状態、世界、候補別の予報を保存する。`observed/observed.json` は実行後に読み取れた身体と操作の受領記録を保存する。`verified/report.json` に各予測時間の予報差と観測差、欠測を含む順位、共通の可観測範囲での基準との誤差を記録する。候補間の差の向きは食事から休息を引いた値。実験範囲・時間整合上の制約は[登録書](profiles/bounded-action-branches-v1.md)を参照する。結果の再確認には新規ディレクトリに同じ4段階を実行できる。

### 通常プレイヤー向けの研究用予測プロセス

`observed-hud-forecast CHECKPOINT TRAIN_ONLY_JSON` は T09r の登録済み11更新候補を読み、ready を1行出力する。その後、独立試行の研究者から1行だけ入力を受けて終了する。計画は `profiles/own-hud-transfer-v1.md` に固定。本人HUDのfood points×50をC040 permilleへ写し、C030の現在nutritionと条件付きEat以外の内容は欠測とする。現在値あり・欠測の各条件ごとにゼロのrecurrent/poolから1回進め、512個の入力bitsと30個ずつの生head・bounded readout bitsを保存する。想起証拠が0件のため、想起を除いた条件の入力・出力は現在値あり条件と一致する。現在値維持と凍結train-Eat回帰も同一原点で出す。通常プレイヤー試行・定刻の照合とcold検査の手順は `crates/minecraft-probe/README.md` に記載した。

### T07w 実観測を使う連続再帰

`profiles/continuous-hud-v1.md` の登録で、私有Minecraftの本人UUID・世代・生存を確認した100msの実標本をC030の入力へ変換する。各新SetHealthを1件の `body_observed` として元の凍結済みevent projection・上位32件・mean/max poolへ通す。現在nutritionとcarrierの年齢だけをbody offset 256/257、286/287に入れ、それぞれのpresence maskを立てる。他の身体特徴・目的・想起・行為は欠測。HP/接続・役割は生存と入力許可の検査用で、分母の未取得なHPを身体特徴に変換しない。既知値の再採取は過去イベントの再発行を伴わない。

専用の `ordinary.hud.cycle.v1` 入力に登録した物理clockを使い、既存の `step_encoded` を1回だけ実行する。各100msの実標本から原モデルのfast/mid/slow（512/1024/512、1/10/600周期）を進める。初期状態はゼロ、30秒で自律運用の資格を付与しない。各revisionに全2048個の実f32、両方の途中pool、入力512座標のbits、現在の生観測とsource chain・event backlogと既処理ID、モデル版と登録条件を保持する。実checkpointのmanifestと全ファイルを照合し、同一CPUバックエンドでのみbit単位の比較を報告する。

`continuous-hud inspect SCOPE` は保存時の値を読み、`continuous-hud recompute CHECKPOINT SCOPE 307` は独立プロセスでtick 307の途中pool・時計・body sourceから全ての後続数値を再計算する。`continuous-hud verify CHECKPOINT SCOPE` はこの復元に加えてゼロ起点の全prefix比較とslow最初の更新を検査する。再計算にかかった壁時間・保存した実観測の時間は別の欄に残す。この保存形式は観測状態・再帰・空の学習/操作台帳という限定したclosureである。

R-017の再実験には起動ごとに一意の `reexperiment_id` が付く。`EMO_RECOMPUTE_DIR` で実験記録の親ディレクトリを指定できる。既定は `$XDG_STATE_HOME/emo/continuous-hud/reexperiments`（未設定時は `~/.local/state` 配下）。`request.json` に物理scope・元の確定revisionとdigest・モデルと実行ファイルの識別子・比較範囲を先に保存する。終了時に一致した数値の範囲を `result.json` に、実行エラーを `failed.json` に残す。requestのみの実験は未完了として扱う。元のDBは読取専用でよい。表示される `new_durable_revisions` は元の生活に追加したrevision数。

モデルが途中終了した場合も、`inspect` と `recompute` は読取開始時の最後の確定revisionまでを対象とする。入力journalにだけ届いた標本は除外する。例えば、tick 318が最後なら `recompute CHECKPOINT SCOPE 307` は11周期を照合し、元の未完了状態を記録する。620周期の完走を評価する `verify` では、このprefixを失敗として返す。再接続後の新しい実観測には別scopeを使う。

最後の確定tickそのものを復元すると `checkpoint_roundtrip_equal` は復元した保存値のビット一致を示す。後続周期は0件なので `verified_steps` は0、`all_f32_and_clocks_equal` はfalseを返す。

## 32の訓練familyを使う1パス候補

[訓練日程・停止と再開・比較条件](profiles/training-campaign.md)に従い、fast 64窓・mid 8窓・slow 2窓の実更新を行える。登録済み候補は32の訓練familyから計492,800行を読み、別seedのvalidation履歴8の36,000時点で評価した。1・5・30・600・3,600秒先の栄養と疲労について、各方式を同じ315,971組に照合した。履歴なし回帰と現在値維持の両方より平均絶対誤差が小さいのは10条件中3条件。これらの条件では想起を消しても両方を上回った。学習済み候補の資格確認は保留。

### 32 family campaign の実装と再現

`training-campaign` の訓練・再開・比較器・評価は、登録済みの `training-data/src/registered_v1.rs` の `Stream` と `training-model/registered/bounded.rs` の readout を直接使用する。計画内のソース SHA を起動時に検算する。ポリシーを分岐させる T09a の `ObservedWorld` は独立した `action_fork.rs` に置き、T09o/T07w の部分観測 readout は従来の HUD 経路で動作する。

```sh
export RAYON_NUM_THREADS=1
training-campaign execution
training-campaign verify-implementation "$ARCHIVED_CAMPAIGN" "$ARCHIVED_SCORE"
training-campaign train "$ORIGINAL_PROJECTION" "$NEW_CAMPAIGN" 1
training-campaign train "$ORIGINAL_PROJECTION" "$NEW_CAMPAIGN" 2
training-campaign compare-prefix "$ARCHIVED_CAMPAIGN" "$NEW_CAMPAIGN" 2
training-campaign score-six-hour archived "$ARCHIVED_CAMPAIGN" "$ARCHIVED_SCORE" "$NEW_SCORE_DIR"
```

`verify-implementation` は登録済み74窓の原本と、固定した元の採点・fit を検証する。各訓練履歴では、元の行バイト、既定動作による観測、および同じ動作を明示して実行した観測を比較する。H8 の全216,000ステップについても両経路を比較し、1、600、36,000、216,000ステップで保存形式の出典から特徴を再構築する。モデル予測の再現は通常の `score` および `score-six-hour` で行い、登録済みの全出力と recall 除去時出力を独立に検算する。

新たに発行する chunk v3 の manifest には実行バイナリと登録ソースの SHA、訓練呼出しの ID、開始位置、更新範囲が入る。モデル・AdamW・隠れ状態・未完の集約・入力カーソルと同時に公開される。旧 v1・v2 も検証して再開できる。記録のない訓練の起点は不明のまま扱う。採点先には新しい実行の識別子、歴史的な実行ファイルの参照 SHA と今回の report SHA を持つ `execution-*.json` を併置する。既存の数値報告と凍結記録はその形式で引き続き照合できる。資格は全経路で `NOT_QUALIFIED`。

### 単発要求の1秒先の身体予測

`resident::body_delta` 版1は、凍結した1パスの親と、食事・休息それぞれの栄養・疲労を予測する4行の係数を使う。標準 Train の通常系列から次の要求を発行し、別々の枝で観測した終点だけを用いて4行を更新できる。未学習親でのソフトウェア検査に限定し、資格は `NOT_QUALIFIED`。利用法と限界は[身体予測の契約](profiles/body-delta-v1.md)を参照。
