# emo

Minecraftの共有世界で生活史を持つ個体を研究するためのRust実装。合成世界の参照個体、契約検査、PostgreSQLの保存・再生、予測モデルの訓練、記憶を使った発話、専用のMinecraft世界での実接続試験を扱う。

[実装状況と正式判定](docs/ai-dev/implementation/implementation-status.md)で、参照試験の範囲と保存資料の再読条件を確認できる。作業を引き継ぐときは[開発環境と再開](docs/ai-dev/implementation/development.md)を参照する。

## 実行

Rust 1.100.1 と C リンカーを使用する。例は一様な初期比重から始め、身体の履歴だけを 1 とする。引数は順に、新規確定件数、前回更新時刻と現在時刻（AI 論理ミリ秒）、八つの履歴値（各 0〜1）。

```sh
cargo run --locked -p value-formation -- 20 0 600000 1 0 0 0 0 0 0 0
cargo test --workspace --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

軸順は body_balance、safety、mastery、learning_progress、relationship、commitment、agency、project。例では body_balance の target が 0.35、保存比重が約 0.135 になる。件数を 19 または現在時刻を 599999 にすると `deferred` を返す。不正値・時刻逆行は終了コード 1 になる。

## 数値契約と範囲

`value_formation::update_weights` は前回の保存比重を受け取り、一様 prior、履歴利得 2、八軸の固定順で f64 参照値を計算する。射影は各軸を [0.02, 0.35] に制限し、総和が 1 になる共通の lambda を二分法で求める。L1 変化の上限は 0.02。各軸の参照値を挟む f32 の組を最大 256 通り比較する。制約を満たす候補のうち、同じ開始値・参照値を持つ軸の対称性、総和誤差、丸め二乗誤差の順で選ぶ。同点は固定軸順のビットマスクで決める。保存値を f64 に戻して有限性、上下限、総和誤差（絶対値で最大 2 × f32::EPSILON）、L1 を検査する。上下限と L1 は許容誤差を加えずに比較する。

`Ok(None)` は条件待ち。`Ok(Some(update))` は比重変化がゼロでも成立した更新試行であり、呼び出し元で待ち件数をゼロにし、前回更新時刻を進める。CLI は合成履歴と件数を直接入力する一回分の計算である。軸別の履歴 EMA は `update_axis_salience` が計算する。欠測と確信度 0 は履歴を維持し、観測済みの 0 は既存の履歴を減衰させる。呼び出し元が帰属・新規信用・適格軸を判定する。別ID・訂正・後着を含むインメモリ上の入力検証と計数は[信用台帳](crates/value-formation/README.md)で実行できる。この計算を状態保存・再開・次の行動選択と組み合わせて試す手順は下記の合成世界の例に示す。

## v2 契約の検査

基準設定と例示17行を検査し、実際のProtobuf Envelopeを往復させる。

```sh
cargo run --locked -p emo-contracts -- smoke
cargo run --locked -p emo-contracts -- validate-package docs
```

`validate-package` は指定した設計パッケージを読み取り、旧検査器の120項目と追加5項目を検査する。受け入れ試験42件の実行状態は別に記録する。

単一のrecord、設定ファイル、受信バイト列を検査する手順は[契約検査CLI](crates/contracts/README.md)に記載した。

## 経験から選択までを追う

```sh
cargo run --locked -p value-formation --example history-choice
```

同じ候補・予測・費用で、八軸の履歴から変わった長期比重がどのcommitの選択に作用するかを表示する。引数に `0` を渡すと、観測結果がゼロの対照を実行する。入力と解釈の範囲は[参照選択の手順](crates/value-formation/README.md#固定候補の参照選択)を参照。

## 状態を保存・再生する

PostgreSQL 17 の専用データベースを `EMO_DATABASE_URL` に設定してから、次を実行する。

```sh
cargo run --locked -p persistence --bin emo-store -- init
cargo run --locked -p persistence --bin emo-store -- --help
```

[保存CLIの操作例](crates/persistence/README.md)では、入力の受領、状態と操作意図の同時確定、過去revisionの読出し、結果不明の操作の照合までを別々のプロセスで実行する。フレームの内容はこの段階では呼び出し元が指定する。

[`c03-g02-replay` の手順](crates/reference-run/C03_REPLAY.md)で、専用のPostgreSQL 17を新規に起動し、G02の本人記録を繰り返し配送したときの確定状態を比較できる。

合成個体を100 ms周期で動かし、書き込み停止後に全版を復旧するには[時計と保存履歴の検査手順](crates/workspace-core/STORAGE_CLOCK.md)を使う。Linux、専用のSSD領域、PostgreSQL 17、DuckDB CLI、指定のslow16保存点を用意する。`storage-clock` の引数は、待機なしの短期試行が `prove --ticks 1201`、別の実時間1時間の試行が `prove --ticks 36000 --paced`。終了コード0と `report.json` の `complete` が真であることを確認する。

同じ手順の `diagnose-commit-waits` では、入力と状態を確定する2回のCOMMITについて、クライアントが応答を待った時間を調べる。追加計時なし・ありの順に各6分間動かす。終了コード0、両試行の `report.json` と全体の `pair.json` で `complete` が真、失敗記録なしを確認する。

同じ合成入力で1パスと2パスを比較し、遅れた予測と再起動後の状態を追うには、[再帰と時間進行の検査](crates/workspace-core/RECURRENCE.md)を使う。`storage-clock prove-recurrence` はLinuxの私有SSD領域、PostgreSQL 17、slow16の保存点とreleaseビルドが必要な新規試行。

[受信者の予約と退役](crates/receiver-reservation/README.md)の `verify-reservation` は、新規の専用PostgreSQL 17と固定した旧版の保存CLIを使う。局所信号を扱う子プロセスが権限を持つ間、同じ分岐の書き手を交代できないことを調べる。

## Minecraft で移動と再接続を確認する

[実サーバーの起動手順](crates/minecraft-probe/README.md)に従って専用の Pumpkin ワールドを起動し、別の端末で次を実行する。クライアントが自身の座標を読み取り、移動後に再ログインする。

```sh
cd crates/minecraft-probe
cargo run --locked -- run 25579 EmoWalk
```

計画停止の前後で世界が進んだ時間を確かめるには、[世界時計の読取手順](crates/minecraft-probe/fixture/world-clock-v1.md)に従う。`world-clock read RUN SAVED_DIGEST` には当時の実行物、私有の試行原本と取得時に別保管したSHA-256を使う。ゲームの再起動は不要。

## 合成世界の住人を一歩進める

PostgreSQL の専用DBを `EMO_DATABASE_URL` に設定する。各コマンドは別プロセスから実行できる。

```sh
cargo run --locked -p reference-run -- init example main
cargo run --locked -p reference-run -- step example main sample-01
cargo run --locked -p reference-run -- inspect example main 2
cargo run --locked -p reference-run -- recompute example main 3
```

[参照ループの操作手順](crates/reference-run/README.md)に、操作IDの照合、故障注入、未解決操作の復旧条件を示す。この経路では合成世界の実行結果から信用台帳を更新する。

## ブラウザで個体の履歴を読む

```sh
cargo run --locked -p observer --bin emo-observer -- --agent example --branch main --port 8741
```

保存先の `EMO_DATABASE_URL` を設定し、ブラウザで `http://127.0.0.1:8741` を開く。[観察画面の操作手順](crates/observer/README.md)から、現在と過去の状態、二つの版の比較、入力の原文、未確認・確認済みの操作と根拠を調べられる。

合成資料の[対象評価と配達の約束](crates/observer/README.md#対象評価と配達の約束をたどる)は、DBを使わず専用画面 `emo-appraisal-observer` で読める。「本人の約束」で評価版7のFとXを比べると、変更への同意が届いたFでは期限が世界1400 msに延び、未着のXでは1000 msのままで履行の確認を保留している。

[Workspace の共有・想起と行為の結果をたどる](crates/observer/README.md#workspace-の共有想起と行為の結果をたどる)には、専用 DB の書込みを止めて読取役が取得した合成資料を使う。次はローカル管理者が DB 接続情報のない端末で閲覧する例。所有者専用の資料の実絶対パスを `WORKSPACE_SOURCE` に、取得時に別保管した SHA-256 を `WORKSPACE_SHA256` に設定する。

```sh
cargo run --locked --offline -p observer --bin emo-workspace-observer -- \
  --source "$WORKSPACE_SOURCE" --source-sha256 "$WORKSPACE_SHA256" --port 0
```

端末に出る URL は共有せず、専用の Firefox で開く。校正ありの例で版4の「比較実験」を見ると、3条件とも同じ記憶を検索し、TwoPass の2回目だけが想起を予測と行動案に使ったことを確認できる。再考の推薦は未送信。実際の行為と結果は元の生活史でたどる。

[停止後の再観測](crates/minecraft-probe/fixture/planned-pause-v1.md)と[再出現後の記憶の検索](crates/episode-memory/RESPAWN_RECALL.md)には当時の私有資料を使う。

## 関心が選択に与える作用を比較する

```sh
cargo run --locked -p emo-interests -- compare crates/interests/fixtures/evening.json
```

[目標成立前の関心の参照試験](crates/interests/README.md)で、過去の自発的な訪問と現在知覚した手がかりから候補が生じる過程を調べられる。候補と予測を揃えた対照では、寄り道に見込んだ時間と元の約束への影響も比較できる。

寄り道を選んでから作業が切り替わるまでを追うには、[目的の再評価と実行報告の照合](crates/interests/GOAL_CLOCK.md)を参照する。合成例 `goal_clock` は、上の `compare` と同じ `evening.json` から新しい系列を作り、選択、元の作業の終了、新しい作業の開始を別々に記録する。

[言語処理と目的再評価の起動時刻を調べる手順](crates/goal-load/README.md)では、独立した Cargo ワークスペースで推論を伴わずに事前確認できる。別途、版を固定して一度実測した局所診断では、同じホストで別個体の言語処理が重なった区間と、再評価の予定から起動までの遅れを照合した。正式な P02 は未実施。

## 合成生活史から学習データを生成する

```sh
cargo run --release --locked -p emo-training-data -- generate long 7 713
```

[データ生成の手順](crates/training-data/README.md)で100msごとの観測と1秒〜1時間先の教師を取得する。履歴単位の分割、欠測の扱い、連続した6時間の途中保存と再開に対応する。

## 以前の参照個体の保存データを再計算する

参照ループの保存対象には数値のJSON表現も含まれる。旧版の履歴と新しい確定形式の扱い、再計算と記録閲覧の違いは [reference-run の手順](crates/reference-run/README.md#保存済み-v1-と継続時の符号化) を参照する。

## Minecraftで本人の知覚範囲を確認する

専用世界で遮蔽物の前後と向きを変え、視界、所持品、被弾の本人記録を研究者側の配置と照合できる。[Rust試験runnerと固定したサーバーの起動方法](crates/minecraft-probe/README.md#r-007-の局所観測試験)

## 食事・作業・休息と次の選択を再生する

実験用PostgreSQLに、合成環境での身体・行動予測・受け取った結果を別々に保存する。疲労、食料、相手の過去の応答が変わったときの選択を参照個体で比較できる。[実行と再開の手順](crates/body-life/README.md)

[食料点を比較するRustの読取API](crates/contracts/NUTRITION_PAIR.md)を合成資料で試せる。栄養だけの変化は食料点6→10で +0.15、10→6で −0.15、16→20で既知の +0。片端が欠測なら値はなく、疲労の補完や合算もしない。同じ +0.15 でも、資源だけの成功記録では食事への帰属を保留する。

Minecraftの専用世界でリンゴの使用を調べる手順は二つある。どちらも固定した指示を使い、操作の成功を認定せず、学習や信用の加算も行わない。

- [使用開始から完了・途中解除まで](crates/minecraft-probe/fixture/use-route-v1.md)で、本人の操作がサーバーのどの処理まで進んだかを追う。
- [食料と主手の所持数の書き込み](crates/minecraft-probe/fixture/use-effects-v1.md)で、サーバーが変更した値と本人が受け取った値を照合する。別の原因による変更や、食料の更新より後に所持数の更新が届く例も確認できる。

[食事の選択と未投入の意図の保存](crates/minecraft-probe/fixture/own-preflight-v1.md)は、ゲームに接続せず合成入力で調べた。食料点20では観察を選び、6では食事を選んでリンゴ1個を消費する意図を保存した。専用 PostgreSQL 17.12 を新設し、即時停止・復旧まで行う試験は承認済みの登録に限る。ルートで `own-deadline` をビルドし、別の workspace にある probe で nightly を使う。専用試験の引数は `--test own_preflight private_pg17_own_preflight -- --exact --ignored`（抜粋）。

## 三つの時間尺度のモデルを訓練する

[学習・再開・評価の手順](crates/training-model/README.md)から、合成生活史を使ったBurnのCPU学習を実行できる。標準形状は512/1024/512次元。小規模profileでは三つの段階と復元後の更新を短時間で試せる。保留した生活史での予測と対照の評価結果、重み・optimizerの保存先を記録する。

[複数履歴での訓練と復元](crates/training-model/profiles/training-campaign.md)では、保存した重みとAdamWの状態を訓練位置に照合し、既に観測した同じ検証履歴の先頭1時間と全6時間の予測を比較できる。生活用のモデル資格は未取得。

[食事か休息を一度だけ要求する合成実験](docs/ai-dev/implementation/single-request-study.md)では、同じ履歴から分岐し、1秒後に両条件で生じる差を栄養・疲労の軸ごとに予測する。登録済みの親モデルの訓練記録と既知の検証履歴8の原本が必要になる。両軸とも観測した現在値を維持する予測の方が誤差は小さかった。

親の読取実装は T09s R6（`09b1187f`）で固定した。実験の原本を照合する際は、実施版 T09t（`f766a4870f069ac3d4d50c511cb511833a13744a`）のコミット全体を隔離して使う。原本入力と登録済みの訓練器・評価器の実行物を揃え、登録・保存境界・封印を呼出し元が別に保管した各SHA-256と照合する。再ビルドで同一の実行物になる保証はない。

開発版でルートの `Cargo.toml` か `Cargo.lock` が変わると、読取実装の照合で拒否される。両方が一致しても、試験を編集した `single_request.rs` は自身のハッシュが変わるため旧登録を継続できない。開発版では次の単体試験で受理・拒否の両方を確認する。

```sh
cargo test --locked --offline -p emo-training-model --lib single_request::reader -- --nocapture
```

研究用の `gate` は出力先を作成し、`prefix` から登録・訓練・評価まで進む。点検のために起動せず、実施済みのvalidationを繰り返さない。出生資格は `NOT_QUALIFIED`、LIVEの実行権限はなく、testは未開封のまま維持する。

ここでの「未開封」は T09t の研究範囲を指す。test 族の生成・読込・訓練・選択・採点は同研究で行っていない。[過去の系列生成](docs/ai-dev/implementation/verification.md)や通常のソフトウェア試験では test 族も扱う。

**親と身体予測を別々に検査した時点（T09b・T09f）**

食事と休息を要求した後の[栄養・疲労の変化量を学ぶ検査](crates/training-model/profiles/body-delta-v1.md)では、未学習の親モデルを固定する。[1パス親モデルの学習と再開](crates/training-model/profiles/parent-training-v1.md)は新しい保存先で連続学習と別プロセスからの再開を比べる。両者の接続と予測精度の評価はこれから行う。

**接続後（T09k・F09parent）**　[学習した親と身体予測の復元手順](crates/training-model/profiles/parent-delta-v1.md)では、1パスの親を新たに訓練・封印し、親の重みを固定して身体予測だけを更新した。別プロセスで同じ親と更新前後の身体予測を復元すると、訓練用の履歴（Train）で予測が一致した。未知の履歴での精度は未判定。採用版の試行枠は使用済みで、保存物を再訓練や採点に使わない。

**新しい合成生活で本人の観測から学ぶ**　次の二つは既知の Train を使うソフトウェア検査。括弧内は `cargo run` の引数の抜粋。実行には各手順の許可と予算の確認、Linux での CPU 専用 release ビルド、空の専用 `TMPDIR` が必要で、検査ごとに新しい記録を作る。

- [食事か休息を一度だけ要求した場合の予測](crates/training-model/profiles/cohort-train-v1.md)（`--example verify-cohort -- verify-v1`）では、Long 0 の先頭200行で1回学習し、別の生活 Long 5 で1秒先の栄養と疲労が予測式の表現範囲に収まるかを調べる。
- [学習の再開と凍結後の復元](crates/training-model/profiles/cohort-stages-v1.md)（`--bin cohort-stages -- verify-v1`）では、Long 0 で新たに学習を始め、fast の再開と連続学習を比べる。fast と mid の各段階で、保存後に復元した予測も照合する。

固定したMinecraftで、実プレイヤーによるブロック設置とアイテムの受け渡し、応答喪失時の保存・再接続を試せる。[専用世界の実行と証拠の読み方](crates/minecraft-probe/WORLD_ACTIONS.md)

[リンゴを一度だけ譲渡した後の在庫と結果応答](crates/minecraft-probe/fixture/inventory-loss-v1.md)では、応答の通過・破棄と結果の帰属を分けて調べる。「後日の実機取得案」は T07p の合成検査時点の区分。別途実施した実機の一組でも、再接続後の個数は整い、操作の結果は両方とも `UNKNOWN` に留まった。

実験者は特定の確定版について注釈を追加し、訂正を含む来歴をFirefoxで確認できる。記録者、権限の設定、テスト用DBの起動方法は[注釈UIの手順](crates/observer/annotation/README.md)に記載した。

## 選別済みの自己報告から発話候補を生成する

[言語workerの手順](crates/language-worker/README.md)に従って、固定したGGUFとローカルのllama.cppを指定する。CLI は合成の発話意図と限定された自己報告を受け取り、提案文と根拠を返す。期限切れや取消しは別の結果として確認できる。

[発話ごとの記憶選択](crates/language-worker/README.md#発話ごとの記憶選択)では、選ばなかった記憶を根拠に含む推定を入力から除く。[自己説明と非言語共有の検査](crates/episode-memory/README.md#c08-の通常の自己説明と非言語共有を対にして検査する)には、指定のQwenとデコーダー、専用クラスタを作れるPostgreSQL 17環境を用意する。`c08-proof` で合成履歴ごとに私有宛先が受け取った文を、DBの再起動後に照合できる。

## 同じ生活史で非言語の想起と自己予測を調べる

実験用PostgreSQLの記録から、1パス、2パス、想起の共有を遮断した2パスを別branchで再生できる。決定論的な参照系で、行為前の予測・後着した観測・処理が読んだslotをたどる。[校正と再生の手順](crates/workspace-core/README.md)

## 別プロセスの言語workerを使う

[Worker RPCの実行手順](crates/worker-rpc/README.md)から、ローカルのCoordinatorとworkerを別プロセスで起動し、相互TLSによる認証、発話候補の取得、期限切れ、取消しを試せる。

[1パスの確定済み自己説明を私有宛先へ届ける手順](crates/report-coordinator/README.md)は独立した Cargo ワークスペースを使う。専用の PostgreSQL 17.12 で1生活につき1版を登録し、発行側による worker 応答原文の保存、根拠のある区間の提示、宛先の相手による受領、復旧を追う。T10c の通信試験ではモデルファイルがなく失敗応答を受けた。提示・受領の確認には合成提案を使った。

[2生活の準備と実モデルの提案を調べる手順](crates/report-coordinator/REAL_REPORT.md)で `setup-check` が行うのは依頼発行前の確認まで。別途登録した実測では、発話を依頼した個体が推論中に次の行動を終え、旧版の提案が相手に提示されなかった例を確認した。実測の再取得はしない。

[同じ生活で複数の自己説明を依頼する手順](crates/report-coordinator/SERIES.md)（T10e）では、1件用と別の専用 DB を用意し、確定版を毎回指定する。次版の発行には、前の依頼が条件を満たしたことを確かめて発行枠を閉じる操作（退役）が必要になる。相手による提示文の個別受領は、退役の前でも後でもよい。

T10d の2生活の準備検査では発行0件。[同じ生活の版3・5を調べる手順](crates/report-coordinator/REAL_SERIES.md)の `setup-check` は両版で依頼を発行し、配送権を消費せずに終える。手順中の「未実施」はこの準備検査（T10f）時点。その後、別に承認した F10series の1組で実モデルが2件を生成し、同じ相手が両方を受領した。再取得・追加検算の枠は残っていない。

単一プロセスで合成の計画を受領時と利用直前に再審査するには、[`review-plan` の手順](crates/worker-rpc/README.md#local-plan-review)を使う。

[操作の継続と入力解除](crates/worker-rpc/GATEWAY_LEASE.md)の合成例 `gateway_lease` では、更新の応答を失ったときの再送、失効と解除の期限を追える。通信やゲームの操作は行わない。

合成例 [`game_tick`](crates/worker-rpc/GAME_TICK.md) では、本人の同期値と起動前の時計から操作の期限を求める。直前の検査に通っても、終了時刻が期限に達すると期限内に終えたことを証明できない。

合成の統合検査 [`bound_lease`](crates/worker-rpc/BOUND_LEASE.md) では、本人の全受信をGatewayの判断に結び付け、継続が失効した後も入力の解除を判断できる時間を調べる。実際の操作や解除は行わない。

## 一周期の入力と学習済み予測の寄与を調べる

イベント・身体・目標・想起・行為の512成分について、観測元と欠測をたどり、イベントや想起を外した場合の予測を比較できる。保留系列の誤差、現在値を維持する対照、保存モデルの再実行方法を[入力encoderの実験手順](crates/cycle-encoder/README.md)に示す。

[死亡と通常の再出現を試す](crates/minecraft-probe/RESPAWN.md)。専用世界で本人の死亡観測を保存し、通常クライアントによる再出現要求と、次の身体世代の位置・体力・所持品の再同期を追跡できる。

[通常の採掘・取得・クラフトを試す](crates/minecraft-probe/RESOURCES.md)。専用世界のプレイヤーが視認した原木から板材4個を得る過程と、途中で切断したときの所持品・未解決の操作を再読取りできる。

学習窓の終端で保存した再帰状態は[潜在状態の観察画面](crates/observer/README.md#保存した-2048-座標を開く)で閲覧できる。Fast・Mid・Slowの全2,048座標を選択して検証済みの元データを取り出し、2つの記録の対応が確認できる範囲を比較する。

[保存した本人 HUD の履歴で潜在次元をたどる](crates/observer/README.md#保存した本人-hud-の履歴で潜在次元をたどる)手順から、各版の値と更新入力を確認できる。

合成世界の同一個体を継続運転するには[ローカル生活runnerの起動・停止・復旧手順](crates/local-runner/README.md)を使う。状態と操作結果をPostgreSQLに確定し、観察用のブラウザ画面を開く。対象は `REFERENCE_ONLY`。

長期比重の影響を参照試験するには [bias-study のpilot・事前登録・確認手順](crates/bias-study/README.md) を使う。合成世界1,497対の持続効果は+13.03ポイント、95%同時区間は+5.03〜+21.02ポイント。登録した10ポイントの許容幅について未決着で、初回LIVEの資格は未検証。

## 稼働中の予測headを更新する

受け取った行為結果を使い、固定した特徴から次の身体変化を予測する局所headを訓練できる。入力の根拠・保留評価・採用したrevisionを記録する。[オンラインheadの学習と再開](crates/online-head/README.md)

判断時に本人が受領済みだった各当事者の意思表示と、成立時刻の候補を読み直すには、[署名済み判断と過去記録の照会手順](crates/decision-witness/README.md)を使う。異なる発生順で答えが変わる場合は、根拠の組合せを個別に確認できる。

合成世界の参照個体が後で自分の行為を振り返った記録を、当時の限定報告・実際の結果・後日の実験者注釈と照合できる。[反省記録の作成と閲覧](crates/post-reflection/README.md)

## 共同作業の履歴で選択が変わるかを調べる

[home-studyの実行手順](crates/home-study/README.md)から、共有・並行作業を経験する24組の参照個体を比較できる。選択に使えた記憶・費用・候補と、選択後の実測を記録する。予備試験の2条件で、共同整備を選んだのは各24組中2組と7組だった。正式なR09には別途資格確認した比較個体が必要である。

同一分岐へ配送された署名付き観測を周期ごとに採用し、元の受領順・正規化した適用順・場所と身体の記録を再起動後に照合できる。[参照個体の観測受領と再計算](crates/cycle-intake/README.md)

本人が実際に観測した結果、他者から聞いた発言、想像、想起、後日の反省を、元の生活記録に結び付けて確認できる。本人がその時点で読めた記憶と、実験者が後から加えた注釈は別々に閲覧できる。[個人記憶の手順](crates/episode-memory/README.md)では、保存した自己説明を再利用するときに発行時の依頼、候補の原文、提示文を照合する方法も扱う。

## 確定済み Core 履歴を Parquet で読む

`trace-export export` は個体・枝・revision 範囲を指定し、PostgreSQL の読み取り専用スナップショットからフレーム原本と由来を Parquet に書き出す。返された manifest の SHA-256 で `trace-export verify` をオフライン実行できる。[操作手順と収録範囲](crates/trace-export/README.md)

同じ生活史を読んだローカル言語モデルが、記憶を参照できる場合とできない場合の選択を、192件の事前登録済み条件で比較できる。実行結果には時間切れと、参照個体との計算量の差も記録する。[言語・記憶の比較実験](crates/home-language-baseline/README.md)・[試行ごとの再読](crates/home-language-baseline/ARCHIVE-AUDIT.md)

## 約束の引受と変更合意を再生する

リポジトリ直下で、依存パッケージをローカルに用意して実行する。合成の配達記録を使うため、DBやゲームは不要。

```sh
cargo run --locked --offline -p commitments -- replay crates/commitments/examples/delivery.json 7
```

末尾の `7` は受領履歴の版を指定する。7件目でLeeの同意が届き、世界時刻の期限は1000から1400に延びる。出力の `current_terms_revision` は2、本人が寄り道を選んだときの `state.decisions[0].terms_revision` は1で、当時の期限1000が残る。[約束の参照台帳](crates/commitments/README.md)では、6件目までの判断と、8件目で確認する期限内の配達もたどれる。実世界のG04とLIVEは未検証。

この配達例で期限変更が本人の評価にどう反映されるかは、[対象ごとの予測と観測の評価](crates/workspace-core/TARGET_APPRAISAL.md)で確認できる。同じビルド先とプロファイルで `commitments` を先にビルドし、合成例 `target_appraisal` を実行する。

対象が64件を超えたときの記録は、[複数の対象の退避と復帰](crates/workspace-core/ACTIVE_TARGETS.md)で追える。合成例 `active_targets` は単独で動く。遅れて届いた実測で Pat が復帰するとき、前回の評価からの空白をどう扱い、どの対象と入れ替わるかを確認できる。
