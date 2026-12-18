# 開発環境と再開

開始時のmasterにはコミットもremoteもなく、既存の設計一式は未追跡だった。SHA256SUMSを照合し、その対象とマニフェスト自身だけを基準コミット 76edc879 に保存した。実装の完了点はローカルコミット。

## 共通の確認手順

リポジトリ直下でブランチ、未保存の変更と履歴を確認する。Rustとリンカーの前提、個別の実行例は[ルートREADME](../../../README.md)にある。次の通常検査はこの機器専用の台帳や追加SSDを使わずに実行できる。この開発機で中断した作業を再開する場合は、ビルドや検査の前に次節で保存先と実行状況を確認する。

```sh
git status --short --branch
git log -5 --oneline
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

## この開発機で追加SSDを使って再開する

2026-12-18の構成では、既存の台帳・担当報告・原本はローカルの状態ディレクトリにある。追加SSDの専用領域にはビルド先、大きな試行と追加の証拠を置く。この機器の既存の `ssd-env` と `project` がある場合に、通常ユーザーのBashで次の順に確認する。他の機器では共通の手順を使う。

**途中で失敗・時間切れ・不一致があれば停止する。** タイムアウト後に処理が完了している場合がある。接続状態を最初から調べ直し、正しい領域を確認できるまで再マウントや書き込みをしない。恒久的なマウント設定は変更しない。

### 1. 接続先を読み取る

状態ディレクトリにある既存の `ssd-env` をテキストとして開き、記録済みのファイルシステムUUIDを `expected_uuid`、マウント先を `mount_dir`、その下の専用ディレクトリを `work_dir` に設定する。この段階では環境ファイルを実行しない。

```bash
state_dir="$HOME/.local/state/emo-development"
timeout -k 2s 10s lsblk -p -o NAME,TYPE,FSTYPE,UUID,MOUNTPOINTS &&
  timeout -k 2s 10s findmnt -rn -o TARGET,UUID,FSTYPE
```

UUIDの一致するext4の領域が一つだけあることを確認する。予定の場所にマウント済みなら手順3へ進む。別の場所で使用中、予定の場所に別の領域がある、デバイスが見えない、識別が曖昧な場合は停止する。

### 2. 未マウントのときだけ一時マウントする

手順1の両方の一覧で未マウントと確認できた場合だけ、UUIDから現在のデバイスを求め、もう一度UUIDを照合してから一時マウントする。

```bash
test -n "$expected_uuid" &&
  device=$(timeout -k 2s 10s readlink -e -- "/dev/disk/by-uuid/$expected_uuid") &&
  test -b "$device" &&
  device_uuid=$(timeout -k 2s 10s lsblk -dn -o UUID "$device") &&
  test "$device_uuid" = "$expected_uuid" &&
  timeout -k 5s 30s udisksctl mount -b "$device"
```

当初の接続では通常ユーザーの `udisksctl mount -b` で一時マウントした。この引き継ぎではマウント済みの状態を読み取り確認した。上記の時間制限を付けた未マウント時の手順は、今回の確認で実行していない。

### 3. 保存先と空き容量を再確認する

```bash
test -n "$expected_uuid" &&
  mounted_uuid=$(timeout -k 2s 10s findmnt -rn -M "$mount_dir" -o UUID) &&
  test "$mounted_uuid" = "$expected_uuid" &&
  test -d "$work_dir" && test ! -L "$work_dir" &&
  test -O "$work_dir" && test -r "$work_dir" && test -w "$work_dir" && test -x "$work_dir" &&
  timeout -k 2s 10s findmnt -rn -T "$work_dir" -o TARGET,UUID,OPTIONS &&
  timeout -k 2s 10s df -h -- "$state_dir" "$work_dir"
```

専用領域は本人所有で、シンボリックリンクを介さず読み書きできることを確認する。表示された領域のマウント先とUUIDが予定どおりで、書き込み可能な `rw` であることを照合する。両方の保存先でビルド・試行・証拠を残す空き容量を確保する。必要量は対象タスクの計画で確認する。

### 4. 環境と担当を復元する

保存先の確認後、既存の `ssd-env` を読み込む。このファイルはUUIDと専用領域を再検査し、Cargoの出力先と一時領域を設定して `dev-env` からNixのCリンカーを選ぶ。

```bash
source "$state_dir/ssd-env"
git status --short --branch
git log -5 --oneline
"$state_dir/project" board
```

`resume.md` の末尾を同じ状態ディレクトリで読み、`board` の担当、作業ツリー、基準コミット、依存成果と停止理由を実際のGit履歴に照合する。この作業ツリーに有効な割当が残っていれば、そのIDを `task_id` に設定して詳細を確認する。

```bash
"$state_dir/project" status --task "$task_id"
```

検査回数、対象の仕様とソースの照合値、最後の実行結果と担当報告を確認する。実行中の処理や保存済みの試行を重複させない。必須検査の上限は通常、初回を含めて4回。同じ原因が2回続けば分類し直す。設計を再審査し、理由と予算を個別に記録したT04p第2版とT09s第3版では、過去の試行を含む累計上限が各6回だった。T07gは4回を使い切った。`READY` 表示だけで再試行を決めない。

保存済みの成果は、状態ディレクトリの計画・台帳と `gate`・`finish` の記録からたどる。基準と成果のコミット、treeをGit履歴で確認する。追加SSDに保存したテストとレビューの両報告は、割当・仕様・ソースの照合値を最終の登録検査と突き合わせる。試行原本は取得時に別保管した照合値で確認する。不足や食い違いがあれば停止し、復元先からの自動再送や再取得はしない。

研究試行の回数と予算は検査回数と別に確認する。T06mとT09tはいずれも上限4回のうち初回の検査で完了した。

- [T06mの時計診断](../../../crates/workspace-core/STORAGE_CLOCK.md)は計時の有無を固定順で比べるため、OFFからONまで1組を1回に限定した。復旧と照合を含む合計上限は1,800秒、4 GiB。
- [T09tの単発要求の比較](single-request-study.md)は予測器と比較条件を固定してから、登録した検証用4族を一度評価した。CPUは1スレッド、登録した研究検査は7,200秒以内、各子プロセスは7,200秒・仮想メモリ12 GiB以内、新規の研究記録は2 GiB以内。再開時は保存境界と外部に記録したSHAを照合し、実施済みの評価を繰り返さない。test分割は未使用。
- [T05wの食料と主手の計測](../../../crates/minecraft-probe/fixture/use-effects-v1.md)では、通常使用と競合を分けて測れるかを調べる事前診断を各1回、計2回で終えた。正式検査は上限4回のうち3回目で採用した。旧経路と新経路の専用実機検査は各3,600秒以内で、試行先・ビルド先・DBを分ける。実施済みの結果は取得時の外部照合値を使って再読し、失敗した回を新しい試行で置き換えない。
- [T08yの再帰と時間進行](../../../crates/workspace-core/RECURRENCE.md)は上限4回のうち2回目の検査で採用した。試行ごとの上限は復旧と照合を含めて1,800秒・4 GiB。`prove-recurrence` は新規の試行先とDBを作る。
- [T05abの世界時計](../../../crates/minecraft-probe/fixture/world-clock-v1.md)は上限の2回目の検査で採用した。追加SSDの増分は累計32 GiBが上限。保存済みの原本には `world-clock read RUN SAVED_DIGEST` を使う。

検査の残り回数は、新たな試行の許可を意味しない。

設計基準はv2とGR-D01〜08。タスク別の範囲と試験IDは[実装計画](plan.md)、保存した実装と試験の対象、モデル資格、継続条件は[実装と資格の引き継ぎ](implementation-status.md)で確認できる。

## 実機候補の調査

2026-12-11、この機器でNVIDIA GeForce GTX 1650とVulkanのdiscrete GPUを検出した。GPUの列挙だけで学習済みモデルを資格認定しない。

Pumpkinの候補commit 78a398a077bf4dbc74e42f718a9b042478a47a65 の生成器が指定するJava版は26.3で、version.rsのprotocolは777。Azaleaの候補commit d9735f79bb9837503eb4e72af2090d8c1ed2aee7 は同じ26.3/777を宣言する。前者はstable、後者はnightlyを指定する。これらは結合試験候補であり、設定のqualification_reportは未束縛。R-020の実参加者やG01〜06の行動・復旧をここでは検証していない。

## T01・T02aの到達点

T01 は 031b3f1 で保存した。八軸の参照値とf32保存後の制約、件数・論理時刻のgateを検証した。独立レビューで見つかった既存Burn試作のworkspace衝突は、両方のロックファイルを保つ形で修正した。

T02はa（インメモリ信用台帳・更新journal）とb（対象別の符号付き予測と候補選択）に分けた。T02a の根拠と反例は同じディレクトリの credit-ledger.md に記録する。T02a当時はC18の永続化・復旧と実観測の帰属は未検証だった。後にT00agで、T02dの合成試行1件に限りC18を参照条件で合格とした。

## 基準ブランチと保存済みの検証

開発の途中でブランチ名が main に変わり、origin/main が設定された。1c9d5ba はその時点で外部から保存された選択実装。以降の変更は同じ履歴上にローカルで保存した。再開時の正確な基準は Git とタスク台帳の両方で照合する。

- 5beb7e7 は実 PostgreSQL 17.12 の状態・入力・配送台帳。入力・状態を確定した後の配送 claim が UNKNOWN になってからサーバーを即時停止し、WAL 復旧後に状態と入力の原バイト、未確定の操作識別子が一致することを確認した。
- e953b52 は C-050 の順位と切替境界を修正した。正負混合の予測と費用差を含む224通りの独立比較で、改善幅0.05ちょうどを含めて切替を判定した。
- f04400d は固定した Pumpkin と Azalea の実接続試験。専用ワールドで水平4.313426ブロック移動し、新規接続・サーバー再起動後とも終了時の3座標が一致した。記録した版名を改変した報告は拒否された。当時はG01〜G06の生活機能を試す前の段階だった。以後の[正式判定](acceptance-status.tsv)ではG01・G02・G03・G05に参照条件での合格がある。
