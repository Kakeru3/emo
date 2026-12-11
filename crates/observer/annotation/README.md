# 実験者の注釈

`emo-annotations` で、保存済みの一つのフレームに解釈、説明、任意の確信度を追記できる。画面では、その版の SHA-256、コミット ID、先頭 4096 バイトと注釈履歴を照合できる。訂正時は古い注釈 ID を入力する。元の注釈も読め、訂正から根拠と原文にたどれる。同じ記録を複数人が訂正した場合は各人の主張を履歴に表示する。

## PostgreSQL の準備

専用の研究 DB に persistence の migration 1 と対象フレームがあることを確認する。以下はその DB の管理者用の例。環境変数 `PGHOST`、`PGPORT`、`PGDATABASE`、`PGUSER` は明示的に研究 DB の値に設定する。作成するログインには利用環境の PostgreSQL 認証を設定する。

```sh
dir=crates/observer/annotation
psql -X -v ON_ERROR_STOP=1 -f "$dir/install.sql"
psql -X -v ON_ERROR_STOP=1 -c 'CREATE ROLE field_writer LOGIN; CREATE ROLE field_reader LOGIN'
psql -X -v ON_ERROR_STOP=1 -f "$dir/grant.sql" -v login=field_writer -v author=experimenter.1 -v agent=example -v branch=main -v run=trial.1 -v writer=true
psql -X -v ON_ERROR_STOP=1 -f "$dir/grant.sql" -v login=field_reader -v author=reader.1 -v agent=example -v branch=main -v run=trial.1 -v writer=false
```

既知の実験履歴から run と対象フレームを選ぶ。次の例は revision 3 を、別途保持した当時の `frame-3.bin` の SHA-256 と照合する。専用の `emo_annotation.targets` にこの対応と登録者を一度記録する。persistence の汎用フレームが run を持たない時は、この登録が実験者による run の出典になる。ルートに v2 の `identity` を持つ JSON は、その三つの ID も照合する。各対象は単一版で、複数 revision をまたぐ区間注釈は今後の対象となる。

```sh
digest=$(sha256sum frame-3.bin | cut -d' ' -f1)
psql -X -v ON_ERROR_STOP=1 -f "$dir/register.sql" -v agent=example -v branch=main -v run=trial.1 -v rev=3 -v digest="$digest"
```

## 画面と原文

```sh
export EMO_ANNOTATION_URL="host=$PGHOST port=$PGPORT dbname=$PGDATABASE user=field_writer"
cargo run --locked -p observer --bin emo-annotations -- --write --port 8742
```

起動端末に出力されたアドレスをその端末の Firefox で開く。ランダムなパスを含む URL は、ログインの権限を使うためのローカルの秘密として扱う。記録者と閲覧範囲は PostgreSQL ログインに対応している。閲覧者は `user=field_reader` を指定して `--write` を外す。画面の「出典と v2 記録を開く」は JSON を返す。同じ URL を `curl` で開いて保存できる。従来の `emo-observer` の起動方法と読取専用の API は既存の README に記載している。

`observer_annotation` は `05_contracts.schema.json#/$defs/Annotation` の v2 契約で、保存トランザクション内と読出し時に検証する。SHA-256 とコミット ID が `evidence_refs`、DB の UTC 時刻が `created_at` になる。source には注釈アプリの起動 UUID と 対象の個体・branch・run 内で DB が付けた一意な連番を保持する。確信度は空欄か 0〜1 の十進表記（小数点以下最大 62 桁）。同じ送信 ID と内容の再送は元の記録を返す。別内容は競合、対象外のフレームや訂正元はエラーになる。付与する根拠はこの版の確定記録に限定している。

### 権限と保存先

DB の二つのスコープ付き view から許可された版を読み、追記用ログインだけが `append` 関数を呼ぶ。アプリへの接続は IPv4 loopback に限定し、POST の Origin と送信時点の DB 側の対象範囲を検証する。本機能は一つの起動 URL を一人の実験者が管理する運用向けで、外部公開・共同ログインの認証や因果介入を扱う機能は含まない。

注釈の保存先は `emo_annotation.notes`。Core の入力、報告、学習キュー、経験信用、世界側の操作に書き込む経路はない。`used_as_training_target_by_default` は false。本文、出典、訂正元を保持し、更新・削除をトリガーで拒否する。管理者による DDL とスーパーユーザー権限は運用の信頼境界になる。

## 実試験

次の試験は Rust の検証プログラムを使う。PostgreSQL 17 の initdb、pg_ctl、psql と Firefox、geckodriver を PATH に追加する。出力先は新規ディレクトリ。専用のクラスタを作り、Unix socket のみで起動し、終了時に停止する。

```sh
cargo build --locked -p observer -p reference-run --bins
export PATH="${CARGO_TARGET_DIR:-target}/debug:$PATH"
cargo run --locked -p observer --example verify_annotations -- /tmp/emo-annotation-evidence
```

別 branch を持つ二つの合成履歴を作る。Firefox で最初の解釈とその訂正を保存し、閲覧者で履歴を読み直す。再起動、再送時の一致・競合、異なる branch・revision への参照、権限、従来の閲覧画面も検査する。試験前後で Core・世界スキーマ全テーブルの全行ダイジェストを照合し、最後に参照モデルの元の revision を独立に再計算する。`proof.json` に検査結果、`notes.json` に v2 記録、`annotations-firefox.png` に画面を保存する。
