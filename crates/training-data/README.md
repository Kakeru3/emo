# C-040 合成学習データの生成

`emo-c040-synthetic-v1` は 100ms ごとに一人の生活を進める Rust 生成器。研究用の合成データと学習済みモデルの資格は個別に扱う。JSONLの外側には版、seed、history、短期/長期、splitを置く。モデル入力は `row.input`。tick、診断用更新境界、将来教師 `row.future`、seed・history・splitを分けて読む。

```sh
cargo run --release --locked -p emo-training-data -- generate long 7 713
cargo run --release --locked -p emo-training-data -- generate short 7 713 --ticks 100 --jsonl
cargo run --release --locked -p emo-training-data -- generate long 7 713 --limit 72317 --checkpoint cursor.json --jsonl > first.jsonl
cargo run --release --locked -p emo-training-data -- resume cursor.json --jsonl > rest.jsonl
cat first.jsonl rest.jsonl | sha256sum
cargo test --locked -p emo-training-data
```

既定ではJSONL各行のSHA-256、行数、利用可能な将来時点数をstdoutに出す。`--jsonl` は行をstdout、集計をstderrに出す。上記の前後半は別々のプロセスで実行できる。チェックポイントは新しいファイル名を指定する。出力をflushしてから同ファイルシステム内に完全なチェックポイントを公開する。再試行・途中失敗では新しい出力ファイルに該当範囲を再生成する。既存JSONLへの自動追記・重複排除は実装しない。

| 区分 | 内容 |
|---|---|
| 短期 | 通常120秒、1200 tick。history 0〜999は資源作業350・共同250・情報不足200・自主100・回復100件。 |
| 長期 | 通常6時間、216000 tick。120秒の場面境界で身体・本人の知識・共同経験・計画・時計・乱数を保持する。 |
| 分割 | 生活史を40 familyにまとめ、人物の応答周期・状況の組合せをfamilyに関連付ける。標準長期40本の32/4/4、標準短期1000本の800/100/100。派生cropやseedを変えた同一familyは同じsplit。一般的な行為・場面の語彙は各分割で共通。単一世界の隣接tickを別splitにしない。 |
| 観測 | 身体2変数、作業の進捗と世代、選択行為と受理、実際に観測した返答/履行、聞いた情報・後の直接観測、確認済みの共同経験など。整数身体・進捗は0〜1000。相手の無応答や未観測の操作結果はnull。聞いた主張と直接観測を異なる値で記録する。 |
| 教師 | t＋1/5/30/600/3600秒の本人の観測のみ。時点が存在しなければforecast.observed=null。時点があっても未観測の各フィールドはnull。過去から知っている約束のstatusと、未来のそのtickで実際に観測した新しい約束イベントを分ける。共同経験カウンタはその時点の観測履歴。 |
| 再開と費用 | 入力用の世界と同じseedの5つの先読み世界を独立に進める。未来の状態は入力用世界に書き戻さない。各世界の時計、RNG、身体、本人が最後に知った値、履歴を保存。初回先読みは最大42360回の遷移、継続時は1行あたり最大6回。行数に依存しないメモリで動作する。 |

検証例は長期history 7、seed 713、train。216000行、mid更新境界21600、slow境界360。将来時点が存在する行は1/5/30/600/3600秒の順に215990、215950、215700、210000、180000。JSONLのSHA-256は `ab9aef006e497818c8f51266d2759df974ca6265da38f539bfc55c84755bd3b6`。72317行目の終了時に1543 byteのチェックポイントを保存し、再開後との連結で同じSHA-256を測定した。

この版はMinecraft観測の全v2構造ではなく、一部の観測と由来を含む合成学習profile。短期・長期の公称データ全件を配布していない。観測された身体・作業結果・進捗・相手の返答・行為receiptを教師に利用できる。潜在遷移のstop-gradient教師は後段のencoderが計算する。全六損失の学習、予測校正、SELF/Workspaceの観測、実参加者への一般化、GR-D06の1pass資格確認は別工程である。

チェックポイントの公開時はファイル内容を同期し、既存名を上書きしないhard linkで完成物を置く。仮名の削除後に親ディレクトリもfsyncし、成功を返す。単純な相対名の親は現在のディレクトリ。リンク後の後始末やディレクトリ同期に失敗した場合はエラーを返し、完成名が既に存在することがある。再開時は保存内容のdigest・cursorと出力済み範囲を照合する。
