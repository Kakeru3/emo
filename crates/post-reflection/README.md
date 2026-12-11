# T11r　過去の行為を振り返る参照実装

`emo-post-reflection` は、本人の確定済み行為結果を後日時点から読み、v2の `ReflectionOutput` を PostgreSQL に追記する。対象は `reference-run` の合成生活と、同じ生活を追跡する `emo-workspace-core` の one-pass 分岐。仕様の参照先は C-055、C-070、C-110、VAL-007 の C07、および 08 の `VerbalReportView` と `ReflectionOutput`。

## 実行

リポジトリのルートで Rust と PostgreSQL 17 を使う。

```sh
cargo build --release --locked -p reference-run -p emo-workspace-core -p emo-post-reflection --all-targets
cargo test --release --locked -p emo-post-reflection
```

1. 専用のローカルDBで、所有者が `reference-run init AGENT LIFE_BRANCH`、個別リクエストごとの `reference-run step AGENT LIFE_BRANCH REQUEST` を実行する。例では `resident life` で `visit.1` ～ `visit.101` の101往復。元の入力、送信意図、受領結果、当時のstateを保存する。
2. `emo-workspace-core derive resident life one-pass 203` で非言語の自己処理を永続化する。既に対象の分岐がある場合はその確定済みの履歴を使う。
3. 所有者が未導入の各スキーマを一度だけ準備する。先に `crates/observer/annotation/install.sql`、続いて `crates/post-reflection/sql/install.sql` を `psql -X -v ON_ERROR_STOP=1 -f` で適用する。下表の各行に対し独立した権限のない LOGIN を作成し、記載の SQL を所有者が実行する。接続はローカルソケットで認証する。

| 接続主体 | SQL と psql 変数（例） | 能力 |
|---|---|---|
| 原資料の登録者 | `sql/curator.sql`、`-v login=curator -v agent=resident -v branch=life -v run=c07` | 元の二つのスキーマを読んで検証し、登録された分岐とrunに限って作業を追記 |
| 反省生成器 | `sql/register.sql`、前行と同じ範囲、`-v login=reflector -v producer=true` | 作業キー、run、振り返り時刻、限定viewを読み、検証済みの出力を追記 |
| 観測者 | 同じ登録SQL、`-v login=observer -v producer=false`。既存の `observer/annotation/grant.sql` で同じ範囲の `login=observer author=observer writer=false` | 本人の過去の結果と後日の解釈、対象にひも付く注釈を閲覧 |
| 実験者 | 既存の `observer/annotation/grant.sql` に同じ範囲の `login=annotator author=annotator writer=true` | 登録された不変の対象に実験者注釈と訂正を追記 |

4. 次の各行を、表の対応する LOGIN の接続情報を `EMO_DATABASE_URL` に設定して実行する。

```sh
# curator: 最終参照元201、後日の確定済み時点203
emo-post-reflection prepare resident life c07 201 203
# reflector: 中断後も同一コマンドで続行
emo-post-reflection produce
# observer: 各解釈に対して当時の観測、限定viewと後日の解釈をJSON Linesで表示
emo-post-reflection history > history.jsonl
```

5. 既存の `observer/annotation/register.sql` で元の `resident/life` の対象リビジョンを正しい SHA-256 と run に関連付ける。実験者用画面または同じ `emo_annotation.append` API から当時の記録にメモを書き、その UUID を `supersedes` に指定して訂正する。再度 `history` を開くと、元の記録と二つの注釈が残る。注釈はすべての反省記録の後に追記順で出力し、それぞれに対象範囲と時刻がある。

## 記録と権限の境界

登録者は元の committed revision を再計算し、選択、保存済みの受領証、実際に採用された同一バイトの入力、体力の前後差、Workspace の自己モデルが使った receipt slot を照合する。一つの入力イベントの前後状態、選択時点・結果時点・後日の元フレーム、対応する Workspace フレームをダイジェストで参照する。登録者は信頼する研究用ロールで、専用DBにある actor の原資料を読める。行レベルの権限は作業登録のスコープに適用する。

生成器の入力は通常の報告と同じ投影器から作る。今回の用途では、自己モデルが採用した receipt slot から行為の種類を追加した限定viewを生成する。最大8項目、記憶根拠2件の制限を保つ。この実験の各結果で使う記憶根拠は1件。元DB・注釈・完全なCoreを返す権限を渡さず、結果の実測差と行為名を再使用できる。元の通常言語viewと保存済みのWorkspaceフレームは既存形式で読める。

生成器はローカルの決定論的な日本語テンプレート `reference.post-reflection-template.v1`。モデル識別には生成ソースの SHA-256 を記録する。結果の再記述、仮説、代替説明、次回の確認事項を返す。仮説の confidence はこのプロファイルでは校正資料がないため0。学習済み言語モデルや1Hzの常駐実行の評価は別途必要。言語報告から主観を判定する手続はない。

`original_observed` には生活分岐の元の出来事とその照合情報、`bounded_view` と `later_interpretation.based_on` には言語へ渡した派生 Workspace 分岐の過去状態が入る。後日の観測時刻は元分岐の実在する新しいrevision、記録時刻はDBのUTC時刻。仮説は `reflected` であり、信用は増えず、実測の学習ラベルも作らない。同じ行為の再試行は同じ仕事と出力に収束する。別の後日時点から同じ原資料を再解釈する場合は別の仕事になる。保存済みv1出力を読む環境には当時のテンプレートを維持する。別バージョンの生成器を追加する場合は履歴を読むためのバージョン分岐が必要になる。

## C07 の再試験

専用DBで実行前に `c07-proof snapshot NEW_BEFORE`、100件の生成と注釈訂正後に `c07-proof snapshot NEW_AFTER` を実行する。binary COPY は actor と world の全テーブル、全列、全行を主キー順で出す。`diff -qr NEW_BEFORE NEW_AFTER` が空かを調べる。DBを完全に停止して再起動し、新規の観測者プロセスで `history` を再読する。`target/release/examples/c07-proof cold history.jsonl` は独立な100件と二つの注釈を検査する。`verify-sources history.jsonl` は監査用接続で全100件について元の行為・観測・各フレームのバイト列に照らす。表のLOGINには監査用接続情報を渡さない。参照環境のC07、不変性、出所、追加信用の検査がこのスライスの範囲であり、研究上の採否には独立試験が必要。
