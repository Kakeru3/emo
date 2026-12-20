# 目的再評価の起動と同一ホストの言語処理

`goal-review-load 1` は Linux 上の局所診断である。主対象は [goal-review-reference 1](../interests/GOAL_CLOCK.md) の合成個体で、同じホストで別個体の [通常の言語 CLI](../language-worker/README.md) を動かす場合の時刻と CPU 標本を照合する。状態は **REFERENCE_ONLY / NOT_QUALIFIED / P02 NOT_RUN**。今回の T13b で行うのは次節の無推論検査まで。実モデルを使う試行には、採用後の別の計画と許可が必要になる。

## 今回の検査

リポジトリ直下から、同じ所有者専用の `CARGO_TARGET_DIR` と `TMPDIR` を指定して実行する。登録環境の `EMO_REGISTERED_CARGO_TARGET` は同じ出力先を指す。Rust 1.100.1、Linux の procfs、subreaper、pidfd、close_range を使う。root の検査と独立側の検査は両方必要。推論・外部資産用の ignored 試験を有効にしない。

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
cargo test --locked --offline -p emo-interests --test goal_clock -- --nocapture
cargo run --locked --offline -p emo-interests --example goal_clock
cargo fmt --manifest-path crates/goal-load/Cargo.toml --all -- --check
cargo clippy --manifest-path crates/goal-load/Cargo.toml --workspace --all-targets --locked --offline -- -D warnings
cargo test --manifest-path crates/goal-load/Cargo.toml --workspace --locked --offline -- --nocapture
cargo build --release --locked --offline -p language-worker --bin language-worker
cargo run --manifest-path crates/goal-load/Cargo.toml --release --locked --offline --bin goal-load -- preflight
```

[独立 manifest](Cargo.toml) の workspace は resolver 3。root の members、manifest と lock を維持し、同じ checkout の 3 パッケージを path 依存にする。独立 lock の初期値は root lock の複製で、Linux 向けにオフライン解決済み。`exact_dependency_headers_and_root_digests` は root 2 ファイルの SHA-256 と推移分を含む全外部 package の name、version、source、checksum を照合する。既往試行が要求する特定の旧ビルドや原本は引き続きその版のものを使う。

`preflight` は隣接する release の `language-worker` を 1 回使う。PATH 探索は行わない。正規の要求・固定 control と、私有の 13 bytes の未登録ファイル、存在しない decoder を渡し、長さの拒否、failed、出力 0、候補なし、推論開始なし、回収、固定結果検算を確認する。モデル指定もビルド時の固定版変数も不要。端末の JSON の `ok`、`result.profile=SELF_TEST`、`stages`、`synthetic_timing`、`synthetic_responses`、`cli` を確認する。実際に読み取った起動時刻と仮想予定を引き算しない。

| 独立試験 | 確認すること |
|---|---|
| `complete_profiles_and_ordinary_markers` | 3 段の全 Frame、単調時刻の前後、非起動・拒否、保存原文と復元、状態遷移 |
| `timing_fractions_follow_up_and_missingness` | 199999999、200000000、200000001 ns、120 件中 1 件と 2 件、追随・逆行・重複・未完 |
| `authorized_requests_and_results` | 18 要求、固定 control、限定 prompt、認可外出力・重複キー・異なる要求の排除 |
| `identity_and_intervals_reject_false_positives` と `correlation_requires_actual_overlapping_cpu` | 合成した身元・標本と 100 ms の境界、並行区間、期限切れ、裏付けのない成功、前件未解決 |
| `isolated_subreaper` | 無害な専用 Rust 子で実際の procfs、終了・停止、孤児の引取り、SIGINT/TERM、別の兄弟への非干渉 |
| `separate_read_only_replay_and_resealed_substitutions` と `aborted_trial_retains_untouched_levels_and_caps` | 別プロセスで原本不変の再読、再封印した取り違え、外部 digest、二重使用、停止と容量 |
| [journal の回帰試験](src/tests/journal.rs) | 適用中の 2 秒境界、同時予定の途中の中断と直列化、短い提案の開始行、引き取った子の重複と取り違え、直系と引取りの wait 終端 |
| [周期・投入・応答の照合](src/tests/correlation.rs) | 再封印した中断記録、2 秒境界の投入・見送り、停止時に進行中の周期、内部経過の上下限、起動前後の失敗理由 |
| [プロセスの生成順の照合](src/tests/births.rs) | 全段にわたる開始 ticks、同じ tick、並行する decoder、切捨て境界、初めて引取時に確認した子、PID の再利用 |

## 時計と原簿

[設定](../../docs/06_reference_config.json) と [evening](../interests/fixtures/evening.json) をビルドに含め、[原簿](src/plan.rs) の生成時に読む。各段に新系列の 600 周期を先に用意する。世界・AI は 100t ms、Q は plot 0.30 と river 0.28。記憶・予算・約束・以前の選択結果は与えない。操作・step・実行報告もあらかじめ固定する。

- t1 の初回採用と t2 の Start に続き、10 周期ごとの定期 60 回、t5 から 10 周期ごとの所持品変化 60 回がある。
- k を 0、100、…、500 として、k+5 に現 Q 未着、k+15 に実行不能で停止待ち、k+20 に Unknown、k+25 に遅れ未測定の End、k+30 に新計画を採用、k+31 に Start。k+15 から k+29 までは予測を渡さない。
- 1 段に 121 起動、延べ 139 理由、479 非起動、採用 7、維持 90、保留 6、待機 18、Start 7、End 6 が対応する。一周期の複数理由を一起動にまとめる。

[計時付き入口](../interests/src/goal_clock/review.rs) は通常の `Clock::apply` と処理を共有し、全条件と理由を確認してから `compare` に入る直前だけ `Instant::now()` を記録する。判定・履歴・保存に時計の値を渡さない。周期スレッドと監督親は単一プロセス内の同じ原点から整数 ns を記録する。B は前段の回収後に決める。予定は常に B＋100000000t。起床時点までの周期を最大 4 件ずつ処理し、時刻を読み直す。実時間が確定済み論理時刻を 2 秒超先行した場合は打ち切る。周期処理中に worker の投入・結果・検算・回収を同期で待つ処理はない。計測中の記録コストも結果に含まれる。

起床・公開・適用入口・再評価起動の比較基準は直前の確定周期 t−1 で、適用成功後の終了時刻だけ当期 t と比較する。適用入口ですでに超過していれば適用を見送る。再評価起動で超過した場合はその起動を A に含め、後続の投入を止めて未完とする。

監督親は予定到来後、各投入・見送りの前にも 2 秒の遅れを検査する。検算では中断列も含め、予定と監督の直前の記録の両方を過ぎ、投入・見送りを記録するまでにこの検査が可能だったかを確認する。検査時刻そのものは記録しないため、この区間内で利用できた最も進んだ確定周期を使う。適用失敗や遅れ超過で停止した最終周期は新しい投入の根拠にしない。停止指示を出した後の新規起床や複数周期の進行を拒否し、事前検査を通っていた 1 周期の遅い終了と、その後の子の回収を許す。

## 後続の承認済み試行だけに使う手順

採用した同一 commit の無変更のソース、機器、モデル・実行物の解決先、試行 ID、専用の新規出力先と上限を外で固定する。ソースと commit の対応は実施者が照合する。プログラムは Git を起動しない。別試行のビルドが混ざらないように、空の私有 `CARGO_TARGET_DIR` と私有 `TMPDIR` をこのビルド用に指定する。先に worker をビルドする。承認した 40 桁の commit を `COMMIT` に与え、worker の SHA-256 とともに診断器のコンパイル時に埋め込む。

```sh
cargo build --release --locked --offline -p language-worker --bin language-worker
WORKER_SHA=$(sha256sum "$CARGO_TARGET_DIR/release/language-worker")
GOAL_LOAD_COMMIT="$COMMIT" GOAL_LOAD_WORKER_SHA256="${WORKER_SHA%% *}" \
  cargo build --manifest-path crates/goal-load/Cargo.toml --release --locked --offline --bin goal-load
TOOL="$CARGO_TARGET_DIR/release/goal-load"
"$TOOL" preflight
```

実行時の環境変数だけで実測を有効にできない。無引数や不正な引数はエラーになる。通常 worker の隣の同じ `TOOL` を保持し、以降は Cargo を起動しない。登録する decoder は llama-completion（SHA-256 `b1d24dcab32f1e1fcdf4f76b74c12554d98d942f95041f5e7bb2dba8a99f3fb0`）、モデルは [worker 登録済み Qwen 0.5B Q4_K_M](../language-worker/README.md)（491400032 bytes、`language_worker::MODEL_SHA256`）。パスは UTF-8。保管先 DIR は所有者の 0700 ディレクトリ直下の未作成の絶対パスを使い、シンボリックリンクを経由しない。

1. `"$TOOL" prepare "$DIR" "$TRIAL_ID" "$COMMIT" "$DECODER" "$MODEL" 900 4294967296 12884901888` で新規領域を作る。末尾 3 値は例で、順に全体秒数、保持と同時利用の bytes、累計生成 bytes。英数字と `._-` からなる試行 ID は 1〜96 文字。計画、ホスト、入力、ビルドと固定資産の全量ハッシュを記録し、worker を起動せず `result.prepared` を返す。この値を DIR の外で保管する。
2. `"$TOOL" measure "$DIR" "$PREPARED"` を一度だけ実行する。PREPARED は外部保管した `sha256:` 付きの値。実体・機器・予定・空きと未使用を再確認してから開始印を排他的に作る。各段 60 秒分、0→1→2 件の指定順で一組だけ試す。`result.sealed` が得られたら DIR の外で保管する。中止時にも封印できれば値が返り、`ran_to_end=false`、終了コード非 0 となる。再投入・再試行・同じ領域での再開は行わない。
3. `"$TOOL" verify "$DIR" "$PREPARED" "$SEALED"` で保管した両方の値を渡す。同じ固定版の診断器を使う。通常の `apply`、全保存 bytes、`restore`、各 worker との対応、時刻と負荷を再計算する。試行領域へ書き込まず、worker の起動もモデルの読込みも行わない。封印がない場合や原文に破損・過不足・矛盾がある場合は拒否する。有効な中止記録では検算自体の `ok` が true でも `result.complete` は false になる。

### 上限と回収

全体は 241〜86400 秒を指定でき、開始前の照合も含む。60 秒を停止・回収・封印に残す。例の 900 秒では 840 秒で新規投入を打ち切る。各 CLI は投入から終了確認まで 12 秒を監督上の上限とし、回収ループに最大 15 秒を割り当てる。外部からの打切り・停止後の状態確認は別に用意する。ホスト停止、割込み不能な I/O、監督親の強制消滅後の回収や封印は保証できない。

- 開始前に保持上限分の空きを確認する。親の記録群は合計 128 MiB、1 ファイル 32 MiB 以内。監視時に空きと稼働中のログ量を調べ、周期ログ 4 MiB、worker ログ 30 MiB で停止に移る。CLI の stdout と stderr は個別に 64 KiB で打ち切る。標準入力は閉じ、環境は専用 TMPDIR と LC_ALL に絞る。core dump を禁止し、子の通常ファイル 1 件の上限はモデル長にする。
- 保持上限は記録 128 MiB と同時 2 件それぞれのモデル一時複写・一時出力に各モデル長を確保する。累計上限は記録 128 MiB、18 回分のモデルと各 1 MiB の作業用見積りを含めて設定する。投入ごとに予約と空きを確認し、モデルは早期終了も起動ごとに 1 件分を数える。2 件同時は 982800064 bytes、全 18 件の累計は 8845200576 bytes。unlink 済みの複写も含む。これは指定 worker と通常出力を前提にした論理量の管理であり、物理 SSD の書込み総量や媒体クォータの測定ではない。ビルド容量は別枠である。
- 監督親を専用の subreaper にする。通常の decoder の停止と wait は worker が行う。異常・上限・SIGINT/TERM では投入を止め、未回収の専用 Child を停止・回収する。引き取った子は親と起動したグループを確認し pidfd を使って個別に扱う。他のプロセス群に信号を送らない。強制停止や未回収は完走に含めない。

## 保存内容と読み方

| DIR 内の原本 | 内容 |
|---|---|
| `prepared.json`、`plan.json` | 版、モード、試行、制限、CPU と許可 CPU、boot、clock、ticks/秒、実行物、設定と fixture の digest、相対予定と全入力 |
| `load.段.個体.回/` | 18 組の task、view、intent、control の原文と専用 tmp。モデル本体や実行環境全体は保存しない |
| `start.json` | 一度だけ作る準備 digest と監督 PID の対応 |
| `0.cycles`、`0.workers`、`0.save`、`0.terminal` 等 | 着手した段ごとの周期と worker の追記 JSON 行、T13a の確定した履歴と段の回収記録。周期行の frame は原文の JSON 文字列。worker の両出力は byte 配列 |
| `sealed.json` | 原本の一覧・長さ・digest、各段の開始と終端、件数、回収・停止記録。自身の digest を試行の外で保持する |

検算結果の `stages` は段ごとに `events`、`behavior`、`timing`、`workers` を持つ。全段の集計は `result.timing` にある。

- `primary` は定期と所持品変化の予定周期で各段 N=120、全体 360。`including_initial` は各段 121、全体 363。初回、定期、所持品変化、複数理由の内訳も示す。起動は A、うち元の予定から 200000000 ns 以上の遅れは L、確かな未起動は U、不明は M。A＋U＋M=N。到達しない後段も残す。起動後の失敗は A に残り、該当行の `finished` が false になる。入力公開からの差は `from_publication_ns` で追える。
- A=0 の最大差は null。完全列の局所値は `100 × L ≤ N` で、未完の `at_most_one_percent` は null。`bounds_numerator` は参考範囲の分子 L と L＋U＋M を表す。タイミングと行動の完全性、回収、負荷成立は別項目で読む。
- 各段 B から 10 秒ごとに 6 回、個体ごと同時 1 件まで。未到達は `unreached`、前件未解決は `busy`、無応答は `no_response`、破損は `invalid` で区別する。2 件の段では相手の完了を待たず投入する。前件の検算が予定時点で未完なら `busy_with` を残し、その回を延期しない。worker 内の `elapsed_ms` と親が投入から wait・出力受領まで測る `outer_ns` は区別する。固定 control で再検算できた提案のうち外側も 8000 ms 未満のものが `timely_proposal`。非提案では出力 0、期限切れは cancelled の `wall_budget_exceeded`。候補を採用・送信しない。
- 同時予定の組は全件の投入か見送りを決めてから子を観測・回収する。途中で打ち切って回収した場合は未完として読む。CLI の提案、`llama_cpp_failed` や生成出力の拒否には推論開始行が必須。モデル長・digest の拒否は推論開始前に限る。期限切れや一般の入出力エラーは開始の前後で起こり得る。
- worker の内部時計は decoder の起動前に始まり、終了を待つ処理を含む。親の時計で識別読取の終了から同じ decoder の最終生存読取の開始までを下限、投入から CLI の wait 記録までを上限とし、各時間差を整数 ms に切り捨てて有効応答の `elapsed_ms` と照合する。識別後の生存標本がなければ下限は 0。欠測や終了確認の時刻を下限に使わない。
- 直系と引き取った子の回収は Linux の wait が終了コード又は終了シグナルを返した場合に限る。一時停止や再開は回収に含めない。停止指示と自然終了の競合はあり得る。引き取った子の PID と所属グループはそれぞれ重複を許さず、識別済みの子では開始 ticks と CPU カウンターも最終標本に照合する。
- 収集と再検算の両方で、中断した段も含めて全段のプロセスの生成順を照合する。生成時刻の下限は親 CLI の実際の投入時刻。上限は CLI では起動の記録時刻、decoder では初回の識別読取の終了時刻、引取りで初めて確認した子では元の親の wait 記録時刻とする。既に識別した子の引取りでは同じ履歴を使う。段内は PID の重複を拒否し、別段で回収済みの番号が異なる開始 ticks で再利用される場合は許す。
- ある生成の上限から別の生成の下限までの差 d が 0 ns 以上となる全組で、開始 ticks の逆行を拒否する。採取時の `_SC_CLK_TCK` を h とし、Linux で 10⁹ を h で割り切れる場合は `floor(d / (10⁹ / h))` を開始 ticks の差の下限とする。h=100 のとき、9,999,999 ns 差では同じ tick が許され、10,000,000 ns 差では 1 tick 以上が必要になる。割り切れない場合は順序だけを確認する。サスペンドで差が大きくなり得るため上限は設けない。生成可能な区間が重なる別の親の decoder 同士では識別順を生成順とみなさない。
- PID、親、開始 ticks、実行物、通常引数、モデル fd と長さ、限定 prompt を照合してから約 20 ms ごとに decoder の procfs を読む。連続した同じ生存個体で前の読取前から次の読取後まで 100 ms 以内なら、前の読取後から次の読取前までを左閉右開区間とする。`present_peak` は確認できた最大同時数。`cpu_full_ns` は user と system の合計増分が正の区間が指定数重なる長さで、そこに入る定期と所持品変化の起動を数える。欠測や終了をまたいで補間しない。
- 段の完走と回収を確認し、0 段は負荷用子なし、1・2 段は全予定の子に身元と CPU 増分の証拠がそろい、標本の欠測がなく、指定数の増分区間内で定期と所持品変化が各 1 回以上ある場合に `load_confirmed` を確認する。期限切れでも計算の証拠は保持する。投入数や応答の成功だけでは負荷を証明できず、未確認は無負荷を意味しない。CPU 増分から、まさに起動した瞬間の CPU 割当やトークン生成までは分からない。

記録の再読は信頼する OS・実行物と外部 digest を前提にする。全原本と外部 digest の同時差替えや採取時の真実性は再読だけでは判定できない。固定した段順、温度、キャッシュ、他の作業の影響がある。指定数による因果関係、本人の遠隔処理、全 Core、実世界、資格、出生・LIVE、[P02 の正式受入](../../docs/11_acceptance_matrix.csv) には別の検証が必要である。
