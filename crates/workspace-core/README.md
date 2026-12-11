# Workspaceと自己予測の参照再生

`emo-workspace-core` は PostgreSQL の既存 `emo.reference-run.v1` 記録を検証し、各revisionでその時までに分かったことを非言語の局所処理へ渡す。入力のT06b正本は更新しない。出力は実験条件と校正資料のdigestから定めた専用branchに、T06aのfencing・revision比較のある取引で `emo.workspace-reference.v1` として保存する。過去のoriginal snapshotとoutboxは同じT06b readerで読める。

```sh
# EMO_DATABASE_URL は専用PostgreSQL DBのローカルUnixソケットを指定する。
for individual in fit hold subject; do
  cargo run --quiet --locked -p reference-run -- init "$individual" life >/dev/null
  cargo run --quiet --locked -p reference-run -- step "$individual" life a >/dev/null
  cargo run --quiet --locked -p reference-run -- step "$individual" life b >/dev/null
done
cargo run --quiet --locked -p emo-workspace-core -- calibrate fit life 2 hold life 2 > calibration.json
for profile in one-pass two-pass block-recall; do
  cargo run --quiet --locked -p emo-workspace-core -- derive subject life "$profile" 2 --calibration calibration.json >/dev/null
  cargo run --quiet --locked -p emo-workspace-core -- derive subject life "$profile" 5 --calibration calibration.json >/dev/null
  cargo run --quiet --locked -p emo-workspace-core -- inspect subject life "$profile" 4 --calibration calibration.json
  cargo run --quiet --locked -p emo-workspace-core -- verify subject life "$profile" 5 --calibration calibration.json
done
cargo test --locked -p emo-workspace-core
# EMO_TEST_DATABASE_URL にはテスト専用DBを指定する。
cargo test --locked -p emo-workspace-core --test database -- --ignored
```

**パス間の作用。** pass 1では選択済み候補をcueに、過去にreceiptで確認できた同じ行為の結果を検索する。現在の身体観測、想起した変化量、意図の由来を別slotで保つ。2pass条件ではpass 1の検索結果を次のpassに共有し、予測処理が次回エネルギーの見積りを更新し、行為処理が見直しの要否を変える。同じ入力からの `block-recall` は2回の局所処理・同じ履歴の検索を保ち、pass 2への想起slot共有だけを遮断する。`one-pass` の上限は常に1回、残りの2つは研究用2回。いずれもREFERENCE_ONLYである。

fixtureで前回のavoid-lossによるエネルギー低下を観測した後、revision 4の返値は1passでretain、2passでreconsider、同じ2passの遮断対照でretainとなる。これは実際に消費したslotから計算した参照器の推薦で、過去に本当に発行した世界操作は元のintentに残る。新しい世界操作の発行は行わない。全passは同じAI時刻をもち、dt、採用した原入力件数、原台帳で増加した信用はsource revisionごとに1回記録する。研究側は経験信用を発行しない。

**監査・復旧。** 各passで最大16slot。根拠revision・時刻・由来・salience・信頼度・公開先・content digest、実使用ごとのconsumer、読んだslotと処理固有のローカル入力・出力のdigestを持つ。traceの各digestをframe内のblobsで引ける。由来がinferred/recalledの値は実観測の扱いにしない。選択からあふれた内容は不変blobに保持する。sourceは再計算して原本hashに突合する。後から得たdispatch statusを過去の入力には渡さない。専用scopeの最新frameから同じ実験条件で再開し、`verify` は読み取りで全revisionを再計算する。worldへの出力やoriginal branchへの書き戻しはない。

**自己モデル。** 1/5/30秒の各予測は行為発行前のsource条件に束縛する。T06bでは身体は一つの合成energy register、embodiment_epochはこのprofileに限り0。既知の身体エネルギー・行為・経過時間を一致させたfitとheldoutの別branchで同じ変化量が再現した場合にだけ、`heldout_fixture_match` として数値を出す。入力の校正資料は両branchの元frame・receiptまで再照合する。小さい決定論的fixtureでの照合であり、学習済みモデルの確率校正とは別。条件に合う根拠のないhorizonは `unavailable` で値はnull。

例ではrevision 2の発行前予測（900から899、30秒後）を保存し、revision 3で同一intentに対応する実receiptを紐付ける。revision 4で30秒後の観測899、誤差0が確定する。1秒と5秒の時刻に実測がなく、その誤差はいずれもnull。受理証拠と観測値が後着してもrevision 2のpending記録はそのまま残る。新規証拠や時刻はpass回数では増えない。

このprofileが実装するのはT06bの単一身体・単一スコープの参照介入と履歴再生。身体の再束縛/外力を含む現実のadapter、学習済みモデル、16slot selectorの採用比較、同計算予算のH-02、実世界での未知の行為対応を使うH-03は別の検証である。初回LIVEの1pass資格・主観的経験は判定しない。

T08x は T06c の保存形式検証に依存する。既存の `emo.reference-run.v1` と、新規の `emo.reference-run.v2` の両方を各 revision の再計算と保存済み SHA-256 の一致で照合する。コピーした v1 履歴を v2 の選択・結果まで継続した検査用 DB で、`EMO_TEST_DATABASE_URL`、`EMO_LEGACY_SOURCE_AGENT`、`EMO_LEGACY_SOURCE_BRANCH`、`EMO_FIRST_V2_REVISION` を指定し、`cargo test --locked -p emo-workspace-core --test database -- --ignored --test-threads=1` を実行する。既存の v1 資料に対する導出と、v2 だけで始めた履歴の研究用比較をそれぞれ新しいプロセスで検証する。

**保存済み接頭列と報告view。** 再開時は最新の保存済みrevisionまで、元の履歴・校正資料から各frameを再構成して照合してからwriter epochを取得する。不一致なら追加commitは作らない。履歴を読む inspect、verify、report-view も指定したrevisionまでを検証する。既存のframe形式と参照用モデルの重みはそのまま読める。履歴長に比例して過去の照合が増える。

```sh
cargo run --quiet --locked -p emo-workspace-core -- report-view subject life two-pass 3 --calibration calibration.json > view.json
```

report-viewの標準出力は08のVerbalReportViewである。実験条件と校正に対応する派生branch、保存時のwriter epoch、revision、実際の論理時刻をsource_stateと時計に結ぶ。モデル名はこの決定的な数値参照器を示す。最終passから、自己モデルが実際に読んだ観測slotだけを選ぶ。本人のenergyと、結果を受領したframeの行為後energy変化を報告できる。後者の根拠IDは元の受領イベントと照合できる。対象外の想起や校正データを渡さない。初期値しかない時刻には項目を省く。出力上限は8特徴・2根拠で、現在の生成器が発行するのは最大2特徴・1根拠である。

workspace IDは元frameのdigest・派生branch・最終passに、self-model IDは元frameのdigestとそのpassの自己モデル利用記録に結び付く。自己モデル利用記録のないframeではself-model IDはnullとなる。同じcommitの読出しを繰り返しても、新しい観測・信用・DB revisionは発生しない。T08vへ渡す際は、出力したファイルの正確なバイト列からWorkerTaskの長さとSHA-256を作り、同じsource_stateとview IDをCommunicationIntentに記す。C-030の以前の訓練素材は当時のバイト列で識別され、新しいviewに自動置換されない。
