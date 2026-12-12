# C02 の権限確認付きローカル言語 worker

emotion-ai-2026-12-08-v2、GR-D02、T10b、D-T10b-01。単一ホストの REFERENCE_ONLY 構成で、Core の確定権限を持たない言語 worker に候補作成だけを許す。既存の `serve` は DB なしの試験用で、以下の権限検査を行わない。両方の起動経路が同じ Worker.Execute と Cancel を使う。

## 登録と通常起動

管理者が専用 PostgreSQL 17 を用意する。信頼できる管理者だけが作成と設定変更を行い、Unix ソケットの親ディレクトリを保護する。全 LOGIN に SCRAM-SHA-256 を要求し、trust や peer、別の管理接続経路を残さない。以下では管理者用の psql が専用クラスタの postgres DB に接続でき、Store 初期化と対象 branch 作成を終えているとする。既存の共有 DB では実行しない。初回のみ管理者が psql で次を実行する。

```sql
REVOKE TEMPORARY ON DATABASE postgres FROM PUBLIC;
CREATE ROLE verbal_worker LOGIN NOINHERIT;
\password verbal_worker
\i crates/worker-rpc/sql/install.sql
```

`bin` は実行物ディレクトリ、`keys` は [試験用 PKI](README.md) と同じ形式の鍵ルート、`inputs` は Coordinator が配布する検証済みの task、view、intent、control の JSON だけを含むディレクトリ。登録は管理者が行う。agent と branch はこの control の identity から取得し、配布予定の scope と突き合わせる。

```bash
agent=$(jq -er .identity.agent_id "$inputs/control.json")
branch=$(jq -er .identity.branch_id "$inputs/control.json")
leaf=$("$bin/examples/ownership" leaf "$keys/worker/worker.pem")
psql -X -v ON_ERROR_STOP=1 -v agent="$agent" -v branch="$branch" \
  -v login=verbal_worker -v leaf="$leaf" -f crates/worker-rpc/sql/enroll.sql
```

worker 専用 OS アカウントでは worker の鍵ディレクトリだけを `worker_keys` に置く。CA と Coordinator の公開証明書、worker 本人の証明書と秘密鍵が必要。入力と推論用モデルは読取専用にし、一時領域 `work` と候補領域 `blobs` だけに書込を許す。Coordinator は候補を読めるようにする。管理者や Coordinator の秘密鍵、DB データ領域、試験記録、原本、パスワードファイルへのアクセスを与えない。起動元は余分な FD を継承させず、本人用の一行のパスワードを標準入力で渡す。例えば保護した起動元から専用パイプを読み取る場合、絶対パスを使って次を実行する。

```bash
cd "$work"
exec env -i HOME="$work" TMPDIR="$work" "$bin/worker-rpc" guarded \
  --listen 127.0.0.1:53718 --keys "$worker_keys" --inputs "$inputs" --blobs "$blobs" \
  --llama-completion "$EMO_LLAMA_COMPLETION" --model "$EMO_VERBAL_MODEL" \
  --socket "$socket" --port 56533 --database postgres --login verbal_worker < "$secret_pipe"
```

起動時に LOGIN と DER 証明書の SHA-256、agent、branch、DB 名、認証方式を照合する。本人の登録だけを view で読む。DB と業務オブジェクトの所有、他 role への所属、列単位や PUBLIC を含む業務データへのアクセス、SECURITY DEFINER 関数の実行権限などを調べる。違反時は待受け前に終了する。成功時も DB 接続を閉じてから待受け、推論子へ DB の情報を引き継がない。起動後の権限変更や鍵交換の際は停止し、管理者が登録を更新した上で再起動する。常時の ACL 監視は行わない。Coordinator は README の submit と cancel を同じ入力と接続先で使う。

## 隔離した試験の再現

以下は Linux の Bash でリポジトリのルートから実行する。PostgreSQL 17.12 の bin と jq を PATH に入れ、[T08v のモデルと実行物](../language-worker/README.md) の絶対パスを `EMO_VERBAL_MODEL` と `EMO_LLAMA_COMPLETION` に設定する。試験用 worker は検証用モデルの一時コピーを /dev/shm 内の専用ディレクトリに作る。空き容量を確認し、推論中の CPU 競合を避ける。8000 ms の上限は変えない。

この試験は信頼した同一 OS 利用者のプロセスで実行する。worker 子は環境を消去して起動し、専用 LOGIN の秘密だけをパイプで受ける。同一 OS 利用者からのファイル閲覧や別プロセスの検査を防ぐ能力は測らない。権限誤付与の検査で一時的に列権限を明示付与するため、必ず新規で使い捨てるクラスタを各形式に使う。失敗時のクラスタや秘密を再利用しない。出力ルートには試験鍵と原本も含まれるので公開しない。

```bash
set -euo pipefail
umask 077
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
bin=$CARGO_TARGET_DIR/debug
cargo build --locked -p worker-rpc --bins --example lab-pki --example ownership \
  -p body-life -p reference-run -p persistence -p episode-memory -p emo-workspace-core
cargo test --locked -p worker-rpc --example ownership
root=$(mktemp -d /tmp/emo-ownership.XXXXXX)
printf '%s\n' "$root"
sha256sum "$EMO_VERBAL_MODEL" "$EMO_LLAMA_COMPLETION" "$bin"/{worker-rpc,body-life,reference-run,episode-memory,emo-store,emo-workspace-core,examples/ownership,examples/lab-pki} > "$root/binaries.sha256"

for mode in raw anchored-v1
do
  (
    out=$root/$mode
    export PGHOST=$out/s PGPORT=56533 PGUSER=emo_admin PGDATABASE=postgres
    mkdir -m700 "$out" "$PGHOST"
    admin=$(cat /proc/sys/kernel/random/uuid)
    worker=$(cat /proc/sys/kernel/random/uuid)
    publisher=$(cat /proc/sys/kernel/random/uuid)
    printf '%s\n' "$admin" > "$out/pw"
    initdb -D "$out/store" --pwfile="$out/pw" -U emo_admin --no-locale -E UTF8 -A scram-sha-256
    rm "$out/pw"
    options="-p $PGPORT -k $PGHOST -h '' -c log_min_error_statement=panic"
    pg_ctl -D "$out/store" -o "$options" -l "$out/pg.log" -w start
    trap 'pg_ctl -D "$out/store" -m fast -w stop' EXIT
    export PGPASSWORD=$admin
    psql -Xq -v ON_ERROR_STOP=1 <<SQL
REVOKE TEMPORARY ON DATABASE postgres FROM PUBLIC;
CREATE ROLE actor LOGIN;
CREATE ROLE publisher LOGIN PASSWORD '$publisher';
CREATE ROLE speaker LOGIN;
CREATE ROLE receiver LOGIN;
CREATE ROLE verbal_worker LOGIN NOINHERIT PASSWORD '$worker';
SQL
    url="host=$PGHOST port=$PGPORT dbname=postgres"
    export EMO_DATABASE_URL="$url user=emo_admin password=$admin"
    export EMO_BODY_DATABASE_URL="$EMO_DATABASE_URL"
    "$bin/emo-store" init --frame-storage "$mode" > "$out/profile"
    "$bin/reference-run" init resident life > "$out/init.json"
    for path in observer/annotation post-reflection/sql episode-memory/sql worker-rpc/sql
    do
      psql -Xq -v ON_ERROR_STOP=1 -f "crates/$path/install.sql"
    done
    psql -Xq -v ON_ERROR_STOP=1 -v agent=resident -v branch=life -v run=episode-study \
      -v actor=actor -v publisher=publisher -v speaker=speaker -v receiver=receiver \
      -f crates/episode-memory/sql/enroll.sql
    for rev in 1 2 3
    do
      if test "$rev" = 2
      then
        "$bin/reference-run" step resident life visit.1 --stop-after effect > "$out/effect.json"
      fi
      if test "$rev" = 3
      then
        "$bin/reference-run" resume resident life > "$out/applied.json"
      fi
      "$bin/emo-workspace-core" derive resident life one-pass "$rev" > "$out/workspace$rev.json"
      "$bin/episode-memory" capture resident life episode-study "$rev" > "$out/episode$rev.json"
    done
    for event in 01-spawn 02-meal 03-work
    do
      "$bin/body-life" learner workshop apply "crates/body-life/fixtures/$event.json" > "$out/$event.json"
    done
    EMO_DATABASE_URL="$url user=publisher password=$publisher" \
      "$bin/episode-memory" material 3 > "$out/material.json"
    "$bin/examples/lab-pki" "$out/keys"
    "$bin/examples/lab-pki" "$out/other"
    leaf=$("$bin/examples/ownership" leaf "$out/keys/worker/worker.pem")
    branch=$(jq -er .derived_branch "$out/workspace3.json")
    psql -Xq -v ON_ERROR_STOP=1 -v agent=resident -v branch="$branch" \
      -v login=verbal_worker -v leaf="$leaf" -f crates/worker-rpc/sql/enroll.sql
    unset PGPASSWORD
    printf '%s\n' "$worker" | "$bin/examples/ownership" trial "$out" "$bin" \
      "$EMO_VERBAL_MODEL" "$EMO_LLAMA_COMPLETION"
    pg_ctl -D "$out/store" -m fast -w stop
    pg_ctl -D "$out/store" -o "$options" -l "$out/pg.log" -w start
    "$bin/examples/ownership" reopen "$out"
    cmp "$out/tables-before.json" "$out/tables-restart.json"
    sha256sum "$out"/{inputs/*.json,blobs/*.json,events.jsonl,worker.log,proposal.json,tables-*.json} > "$out/audit.sha256"
    tail -1 "$out/events.jsonl"
  )
done
sha256sum -c "$root/binaries.sha256"
```

## 読み方

通常の `guarded` バイナリで誤パスワード、DB 設定の流入、別の leaf、別 branch、業務表への列単位の書込権限を待受け前に拒否し、適切な登録では待受けることを検査する。続く `ownership probe` は通常と同じ Rust 起動処理に試験専用の固定診断を入れる。SQL を外部から受け取る RPC はない。

所有者は `resident/life` の版 3 とその one-pass 派生版を固定する。Core の head、writer epoch、追記、原観測の記憶、energy、Workspace の slot、Postcard 内の長期比重を対象にする。独立した `learner/workshop` の fatigue も確認する。差分保存では追記は view、変更は再構成した値を全件形式で格納する物理行を対象にする。長期比重は 8 個の f32 を復元し、先頭 2 軸だけを変えて再度デコードし、要約と内部 digest の整合も検査する。

- `events.jsonl` の事前検査は所有者が SQL を prepare し、同じ選択条件と変更式で 1 件かつ変更効果があることを照合した記録。8 件の拒否では SQL の SHA-256、worker PID、同一 DB バックエンド、SCRAM 本人認証、read-write 接続での SQLSTATE 42501 を照合する。schema 権限で拒否されるため、権限を付与した場合の更新成功を主張しない。
- `worker.log` と `events.jsonl` で拒否から候補生成まで同じ worker PID、登録、入力を追える。guest の mTLS 呼出しは拒否される。Coordinator による実 Qwen の `received_for_review` を `proposal.json` と候補原本の digest で照合する。送信、書込、経験信用のフラグは全て false。発話の採用や世界操作は実行しない。
- `tables-*.json` は各要求後、候補生成後、PG 再起動後の全業務表と sequence のバイナリ COPY の長さと SHA-256。静止した専用 DB で ctid 順に比較し、物理 frame、台帳、履歴、記憶、outbox 等の差を検出する。業務表以外の PG 内部統計やログは比較対象に含めない。

対象はこの worker と限定試験だけである。別 OS 利用者の権限分離、分散、他の worker、Minecraft、LIVE、学習済み Core の資格確認は別途検証を要する。
