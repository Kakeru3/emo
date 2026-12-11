# C-055 確定操作のエネルギー変化予測

Rust の独立した研究用 outcome head。T06c の PostgreSQL fixture で選択を確定した時点の操作種別を入力とし、実行後の fixture の energy と操作前の energy の差を予測する。各予測には選択フレームの SHA-256、操作・要求・個体・branch、当時の特徴量・出力・head digest・読取り revision が残る。Core の重みや八軸の価値台帳は更新しない。

## 観測と学習

- 初期化で新規経験・過去経験・評価に異なる3個体の履歴と一つの provider 実行ファイルの SHA-256 を固定する。`import` はその実行ファイルの `recompute` と `inspect` が同じ保存フレームを指すことを照合する。選択時の scene と accepted intent からだけ予測を作る。結果は後の settled frame、親 digest、input ID、操作 ID、scope、world sequence、要求、元の論理時刻が一致した場合に取り込む。新規系列での予測は元の選択時刻に発行する。結果の受領は後の時刻でもよい。
- この head の教師は実測のエネルギー差1個。`gap` は unknown/censored として pending 予測を保存し、教師件数を増やさない。実測後に同じ receipt が再送されても revision・clock・件数は変わらない。別 ID で同じ操作を二重に登録すること、結果が未照合の時点でその教師を取り込むことはできない。想像・回想・Observerの注釈からラベルを登録する CLI は設けていない。
- 初期値は0の出力係数2個。凍結した2×2の one-hot 特徴量行列と入力順を独立artifactとして digest に束縛する。更新は半二乗誤差の平均、勾配の L2 norm 上限1、Adam（β₁=0.9、β₂=0.999、ε=1e-8）、学習率0.0001。件数・時刻の条件は、新規32件以上または前回の候補作成から60,000 AI論理msの経過で満たす。初回の起点は初期化で与えた論理時刻。C-057の20件かつ600秒のゲートと独立している。
- 1 batch=64 は新規32 draw と過去32 draw。足りない側は手元の確定結果を決定論的に循環して再利用する。過去経験が0件なら候補を作らない。各drawの元selection digestを記録し、過去経験の巡回cursorを保存する。1回で最大32件の新規結果を過去経験に移し、残りは次回へ繰り越す。学習用の2集合に留保系列を入れない。
- `train` は独立した候補artifactとoptimizerを保存し、現用headを変えない。古い予測は発行時のバージョンで評価できる。後の `decide` commit は指定した基底digest・候補digest・期待revisionを照合する。研究用の受入れ条件は留保した両操作の資料が各1件以上あり、どちらの平均絶対誤差も悪化せず全体の誤差が減ること。条件成立と明示の `--allow-research` が揃えば、その境界より後の入力から研究用headを使う。棄却時は現用headとoptimizerを維持する。現用・過去・未採用の実パラメータは `artifact DIGEST` で読み出せる。

`inspect` の `ready` は、表示された revision と sim_ms で `train` が候補を作成できることを示す。確定した新規結果と過去結果が各1件以上、未決の候補がなく、`count_or_time_due`（件数・時刻の条件）が成立しているときに有効となる。`training_blocker` は未充足の条件を `pending_candidate`、`no_fresh_results`、`count_or_time_gate`、`no_replay_results` の優先順で1件示し、準備完了時は null になる。たとえば初回60,000 msに新規1件・過去0件なら、過去系列の照合済み結果を1件取り込むと、同じ論理時刻・同じ新規件数で準備が整う。後の論理時刻を指定した `train` はその時点で条件を再検査する。

## 実行

`cargo build --locked` の後、T06cの reference-run が読めるUnix socketの `EMO_DATABASE_URL` を設定する。以下の3個体は事前に fixture world で実行された別々の履歴とする。各CLI呼出しは独立プロセスである。

```sh
headctl=target/debug/emo-online-head
provider=/absolute/path/to/reference-run
"$headctl" ledger init "$provider" current life archive life evaluation life
"$headctl" ledger import "$provider" replay 2 0
"$headctl" ledger import "$provider" replay 3 0
"$headctl" ledger import "$provider" fresh 2 30000
"$headctl" ledger import "$provider" fresh 3 30000
"$headctl" ledger train 60000 4
"$headctl" ledger inspect
"$headctl" ledger verify --provider "$provider"
```

この短い例では留保例が0件で候補を棄却する。出力した候補digest・基底digest・revisionは `decide CANDIDATE BASE TIME_MS EXPECTED_REVISION [--allow-research]` に渡す。新規経験には実行時の所定の時刻を、別の過去・留保系列には研究台帳へ取り込んだ時刻を用いる。

新しいディレクトリに genesis を作り、revisionごとの immutable JSON に入力・状態・前commit digestを保存する。保存した状態には未解決の予測、全観測、全候補、Adamの両モーメント・step、draw列・cursor、採否を含む。writer lock 内で用途を検査して一時ファイルを同期し、上書きせず公開して親ディレクトリを同期する。再起動時と `verify` は genesis から各遷移を再実行し、保存状態と比較する。`verify --provider` はさらに全選択・実測を元のDBから再照合する。同期失敗の返却後は、直前の操作が保存済みかを再読取りできる。

```sh
cargo test --locked
EMO_REFERENCE_BIN="$provider" cargo test --locked --test provider_cli -- --ignored --nocapture
```

後者は指定DBに新しいfixture個体を3つ作り、別々のCLIプロセスで結果遅延、再送、誤った基底digest、古いrevision、留保資料不足の棄却、留保誤差による研究用適用、操作選択と実測receiptの独立再計算を検証する。提供元のbinとDBは信頼済みのローカル研究環境で用いる。

## 適用範囲

この試験は決定論的なfixture simulatorの実行を再生する。固定特徴量は操作種別のみで、学習済みR/T/P encoder、Minecraftの実参加者、1/5/30秒の複数horizon、八軸の部分マスク、登録モデルの資格判定は後続作業。研究用の留保評価はこのproviderの2種類の操作に限られ、同じ固定評価資料での反復比較も可能である。LIVEへの書込み、モデルレジストリの昇格、実験個体への学習済み基盤の自動採用は実装していない。全履歴と毎回の完全状態を保持するため、この形式の記録量と復元時間は長期運用向けに未評価。

設計根拠は本体の `docs/02_affective_core.md` C-055/C-080、`docs/06_reference_config.json` の learning、`docs/09_interfaces_and_invariants.md` の入力由来・保存境界である。特徴量・単一head・留保許容条件は研究fixtureの選択として版を固定した。
