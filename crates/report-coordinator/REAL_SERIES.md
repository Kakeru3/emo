# 同じ生活の版3・5から私有受領までを検査する

`reference-report-series-trial` 1 は D-T10f-01 と初可用範囲の明確化に従う Rust の専用実行器。emotion-ai-2026-12-08-v2、schema_version 2、GR-D01〜08、REFERENCE_ONLY、NOT_QUALIFIED。C08 と正式 C17 は NOT_RUN、主観的経験は not_determined。1台の Linux 上の合成世界・OnePass で、言語処理による身体、世界、信用、学習の追加更新を認めない。独立に資格を確認する出生・LIVE 用の1パス、研究分岐の2パス、Minecraft への送話は範囲外。

**T10f で実行するのは静的対照と専用の setup-check まで。** 後段の F10series は未実施。旧測定と承認や試行枠を共有しない。旧 `real-report` の2生活、未発行 setup、2件目の配送中の前進をこの実行器では使わない。

## 固定点と再利用

- T10c R3 の独立固定7件と T10d の採用13件を保持。T10e は commit `8134341757cbe100506f4840e72fb55a4992db6a` の採用版。取消通知済みで採否前の保持理由は `cancelled_awaiting_decision`。この列は取消を発行しない。
- `examples/real_report/` の system、ledger、runner、sampling は同じファイルを参照する。監督、排他開始、計測、回収、保存、検算を共用。`examples/real_series/` の inventory、db、life、source、audit、measure は T10d から専用の規則・列・検査に適合させ、slot と records が現枠・処分・個別受領・履歴を照合する。life 番号は両版とも1、実子標本中の step は禁止。
- 旧固定51件と T10e の21件に REAL_REPORT.md、旧対照、lab-pki とその PKI 生成ソース、新しい例・全ソース・対照・本書を加えた87件のコンパイル時 bytes を実体と照合する。PG の4実体、通常5実行物、lab-pki と X を加え setup 98件。実測だけ固定 decoder と GGUF を加え100件。実行前後に全量、各起動時に対象識別と SQL 読込先を再確認。親は採用 tree、変更、両 lock、toolchain、実行環境、外部固定を別に確認する。

## ソフトウェア検査

Rust 1.100.1、locked offline、jobs 5、専用 SSD、umask 077。リポジトリのルートで登録検査列の一部として下記を使う。先に root と独立 manifest の fmt、clippy、通常テスト、verbal の回帰を行う。各 shell で最初に専用環境を読み、モデルと DB 接続指定を外す。ビルド先は共通の専用 CARGO_TARGET_DIR を使う。追加試行の許可を与える手順ではない。

~~~sh
source "$HOME/.local/state/emo-development/ssd-env"
unset DATABASE_URL EMO_DATABASE_URL EMO_TEST_DATABASE_URL EMO_TEST_ANCHORED_DATABASE_URL EMO_BODY_DATABASE_URL EMO_VERBAL_MODEL EMO_LLAMA_COMPLETION
cargo test --manifest-path crates/report-coordinator/Cargo.toml --locked --offline --example real-report -- --nocapture --test-threads=1
cargo test --manifest-path crates/report-coordinator/Cargo.toml --locked --offline --example real-series -- --nocapture --test-threads=1
cargo build --release --locked --offline -p reference-run -p emo-workspace-core -p episode-memory -p worker-rpc --bins
cargo build --release --locked --offline -p worker-rpc --example lab-pki
cargo build --manifest-path crates/report-coordinator/Cargo.toml --release --locked --offline --bin report-coordinator
cargo build --manifest-path crates/report-coordinator/Cargo.toml --release --locked --offline --example real-series
EMO_PG17_BIN=/home/kakeru/.local/state/emo-development/postgres17/bin EMO_REPORT_ROOT=/run/media/kakeru/94cde630-4e6a-4414-9e7a-4bb9406fbada/emo-development/trials cargo run --manifest-path crates/report-coordinator/Cargo.toml --release --locked --offline --example real-series -- setup-check
~~~

旧対照32件のうち ledger の3件と runner の2件を新側でも実行する。これら5件は新規対照の数に含めない。静的な値、時刻境界、私有ファイルの反例と、通常 CLI で実際に作る PG の各行を区別する。

setup は専用先 D を新設し、本人は `seriescheck` に D の正規絶対パス UTF-8 の SHA-256 の先頭12桁を加える。PG17.12、raw、Unix socket、port 56533、SCRAM、同期書込。所有者は初期化・登録・step・derive・capture と読取検算を担当する。actor1、publisher1、receiver1、speaker1 と各版登録時に加える worker3、worker5 を分離。業務行への管理者による書込みは行わない。

| 地点 | 期待する通常経路 |
| --- | --- |
| S1〜4 | visit.1、版3準備と発行。未消費のまま visit.2 で元枝だけ前進し recover・inspect。両 head と writer、論理期限を照合し advanced。閉鎖後に never_consumed で退役 |
| S5〜7 | 版5の派生・捕捉から準備し発行。visit.3 で元枝7、派生5。未消費で advanced |
| S8〜11 | 閉鎖後に PG を同じ data で正常再起動。全31表、7 sequence、権限の一致を確認。両 inspect と旧処分の再読でも枠5を保ち、5の退役だけで解放 |
| S12〜14 | 版7の派生・捕捉、版5の再捕捉、一覧、history 6・7、再捕捉、history 7、版3の inspect・retire、版5の inspect・retire。履歴4・6・6、受領0、信用3、比重更新0 |

直下52、ACK 32、issue と decide の4行と退役2行で別取引6。worker、decoder、実推論、送出、消費、提案、受領は0。setup-only.json、start.json、proof/、end.json、外側の出力・終了値を私有保全する。setup の出力には P と E を発行しない。

## 別の実測でのみ使用する入口

X は採用した `release/examples/real-series`。親の準備承認後に初めて `X prepare D C R G L Q` を1回。C は清浄な採用 commit、R は専用 checkout、G は上記 PG、L は指定配布の llama-completion、Q は指定 Qwen2.5-0.5B GGUF。D は trials 直下で未使用の ASCII 1〜12 bytes の子名。親は L の隣接15件や信頼する依存、専用資産、機器、取得前後の照合を別に固定する。X が隣接ライブラリの全ロードを証明することはない。

外部 P と全量固定、別の取得承認、正式登録を経た場合だけ `X measure D P` を直接1回使用する。本人 seriesreal1。版3を提案、一覧、退役まで終えて版5へ進む。それぞれの guarded と実子を単独で動かし、issue から初回 decide ACK まで同じ元の8秒未満。実応答の Unicode 区間、元の行為結果、材料、候補、履歴を再構成する。標本は各2〜1100、目標約10 ms、隣接の開始から終了まで100 ms 以下、CPU tick の実増を要求する。標本で観測しなかった瞬間や decoder 生 stdout を取得したとは扱わない。

17地点、直下75と実子2、ACK 48、events 8と退役2で別取引10。版5で旧文だけ receiver1 が個別受領したまま PG を再起動。現枠を保持した旧処分と既読を確かめ、5の退役と個別受領に進む。版7の通常6記録を作り、版5を再捕捉して受領由来2件だけを追加。history 6 は4件、history 7 は8件。版3・5それぞれの対応を read で照合。既存の dispatch は終了、閉鎖、確定と両件の受領を検算済みの最終地点にだけ同じ引数で再読し、新しい消費や通信を認めない。

**初可用7は、本人の履歴で受領由来の episode を history/read の対象にできる版を示す。** この列で版7の時点に版5を再捕捉した結果であり、固定の遅延規則ではない。actor1 と publisher1 は my_reports で提示済みの候補と文、受領後の heard も読める。receiver1 は一覧で先に文を確認できる。業務上の受領、本人の初認知、理解、情動を区別する。

外部 P、E を使う `X verify COPY P E` は親と独立テスターが別々に1回ずつ、各300秒以内。本人所有0700の私有複製に plan.json、start.json、proof/、end.json だけを置き、通常ファイルは0600、nlink=1。業務 DB、認証、生成を使わず、固定した原本から同じ列と判断を再構成する。親も複製と原本の一致、検算前後不変、出力、外側の時限と終了値を照合する。

## 停止と保全

- 各版の閉鎖時に子・実子・待受・他接続の消滅と配布を照合し、W/keys 全体を同じ W 内の未作成の retained へ上書きなしで移し、親を同期。公開証明と dev・inode、元名不在を確認する。以後旧 worker の新規使用を止める。DB の LOGIN、OID、binding、ACL はそのまま維持し、過去の権限照合に使う。漏えい後の失効や将来の再使用不能は証明しない。
- 非提案、消費後不明、取消、遅着、監督・時刻・原本の不一致で後続を止める。可能なら所有者の partial-before-stop も保存。確認できた子だけを回収し、commands の後始末、孤児、terminal の cleanup、外側の終了を個別に確認する。退役、再送、再取得で補わず、既存の決定と残件を保存。結果不明も取得予約を消費する。
- 入口から作業480秒未満、回収・終端まで600秒未満。外側は setup 1800秒、別実測900秒。専用先は setup 2 GiB、実測4 GiB。可視量は各項目の長さと割当量の大きい側を合算し、作業中1536 MiB 未満、終端1984 MiB 未満。空きは各枠以上。実測での匿名モデルは同時491400032 bytes、累計982800064 bytes。標本は約500 ms 間隔、1〜1200件。瞬間最大は未確認。proof は512件まで、各64 MiB 以内、計512 MiB 未満。標準出力・標準エラー各8 MiB 以内。
- 試行物、鍵、ログ、モデルを Git に入れない。親の登録列は初回込み4列まで、同因2回で再分類。旧試行や機能測定でデバッグしない。主観性、生活継続、受領が将来の決定に及ぼす影響は今回の判定範囲に含めない。
