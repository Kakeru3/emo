# 参照個体の観測受領、周期採用、再計算

`emo-cycle-intake` は PostgreSQL の既存の入力ジャーナルと Core frame を使い、同じ生活分岐で実際に受領した複数観測を100論理msごとに採用する。専用の `REFERENCE_ONLY` プロファイル `emo.reference.observation-cycle.v1` を使う。C-080の観測採用・統合と、INT-005の受領、VAL-007のC05を検査できる。[確定順序](../../docs/02_affective_core.md)・[受け入れ条件](../../docs/04_observability_and_validation.md)

## 実行する

Rust 1.100.1と専用のローカルPostgreSQL 17を使う。接続先のDBはあらかじめ用意し、所有者から実行する。次の例はテスト用の二つの署名元、同じ座標の変化を測る制御環境、本人への二度の損傷報告を新規ディレクトリへ作る。秘密鍵はそのディレクトリにのみ生成する。

```sh
cargo build --release --locked -p emo-cycle-intake --all-targets
cargo test --locked -p emo-cycle-intake
bin="${CARGO_TARGET_DIR:-target}/release"
work=$(mktemp -d)
"$bin/examples/c05_trial" prepare "$work/packets"
r="$work/packets"
export EMO_DATABASE_URL="host=/run/postgresql dbname=cycle_lab"
op() { "$bin/emo-cycle-intake" --registry "$r/registry.json" "$@"; }
op init
op register-evidence "$r/cell.01.capture" "$r/cell.02.capture" "$r/impact.1.capture" "$r/late.capture"
op evidence raw.impact.1 --output "$work/impact-original.capture"
op deliver "$r/cell.02.obs" "$r/impact.1.obs" "$r/cell.01.obs"
op deliver "$r/cell.02.obs"
op tick 1 --stop-after-seal
op deliver "$r/late.obs"
op resume
op tick 2
op history
op replay 1
```

`tick N` は直前の周期までの保存内容を再計算し、次の採用を確定する。通常はそのまま適用する。採用だけが保存された状態で停止したら、`resume` がその集合を適用する。確定済みの `N` を再指定すると、その版の結果を読み直す。未確定の周期を飛ばす要求は拒否する。保存時の実際の受領順、各入力の採用版と位置、採用境界は `history` から取得できる。公開登録は初版のframeにも保存する。復旧には元の公開登録とDBを使用する。署名済み入力の再読に秘密鍵は不要。

## 署名元の登録と観測

`keygen NEW_PRIVATE_KEY` は新しいEd25519鍵をモード0600で作成し、標準出力に公開鍵の16進表記を返す。`pack PRIVATE_KEY RECORD.json NEW.obs` は公式v2 `DiscreteObservation` schemaに照合し、元のJSONバイト、schema・payload digestを含むProtobuf Envelopeを署名する。保存形式は64バイトの署名に続く元のEnvelope。署名対象はASCII `emo.reference.observation-cycle/sign-envelope/v1`、NUL、Envelopeのバイトを順に連結したもの。この署名方式は本プロファイルのファイル配送に適用する。リモートRPCの資格はINT-010に従う。

参照付き観測では、署名元が計測した公式v2の原本を先に受領する。`pack-evidence PRIVATE_KEY EVIDENCE_ID PRIMARY.json NEW.capture` は参照配列が空の一次観測を検査し、証拠IDと元のJSONバイトを専用domainで署名する。先頭は64バイトのEd25519署名、その後は証拠IDのUTF-8長（2バイトbig endian）、証拠ID、原本JSON。署名はASCII `emo.reference.observation-cycle/signed-primary-capture/v1`、NUL、署名を除く全バイトを対象とする。`register-evidence FILE...` は各原本を追記専用テーブルに保存する。`evidence ID [--output NEW_FILE]` は保存済み原本の署名を再確認し、観測とdigestを返す。オプションで署名を含む元のバイトを取得できる。

このプロファイルの各参照は、報告と同じ対象record ID、個体・分岐・run、source・boot・sequence、世界・epoch・boot、観測clock、policy、payloadを持つ一次観測を指す。リンクの根拠は署名と照合した内容で決まり、IDの文字列やファイル名の規約に依存しない。登録のみではCoreの入力件数や受領順は進まない。同じIDと元のバイトは再登録できる。未解決参照、未来の観測、他者の計測、想像の記録、IDの内容差し替えは受理しない。v2の空配列は署名済みの直接観測として扱える。参照つきの受領と再計算はPostgreSQL内の原本を解決し、各証拠IDと署名原本のSHA-256を確定frameにも保存する。以前の開発版のDBに原本のない参照が残る場合は、その参照を検証待ちとし、既受領の報告に新しい原本を事後登録することはできない。

公開登録には個体・branch・run、世界・epoch・起動ID、知覚policyのdigest、各送信元の起動ID・公開鍵を指定する。使用例で作られる `packets/registry.json` が登録形式の実例である。同じ公開鍵の複数送信元への登録を拒否する。署名・業務契約・登録範囲の検査後に元の署名済みバイトを永続化し、その後で受領ACKを返す。送信元の物理的な観測能力をこの署名だけで実証することはできない。対応する直接観測は、本人の損傷量と、整数格子で観測したブロックの変更である。他の記録は対象外として拒否する。

## 採用と統合

同じ個体・branchの操作はPostgreSQLのセッションロックで直列化する。入力の重複、異なるバイトと同じ識別子との衝突、単一writer、適用の原子性は既存のStoreで検査する。受領済みの同じ入力は同じACK番号を返す。送信元の連番とrecord IDは独立した制約であり、同一IDに異なる署名バイトが届けば隔離する。

周期の採用時に、その時点で永続化された同一分岐の受領連番の上限を保存する。前周期までに適用済みの観測、または元のAI時刻が今回の論理時刻より未来の観測を除き、全候補の元バイト・署名・出所を照合する。本人の損傷が先、次に元のAI時刻の昇順、同時なら不変のrecord ID順という既存の参照規則で最大32件を選ぶ。同じIDの別入力は採用に到達しない。上位32件から漏れた入力と後着分はジャーナルに残る。受領番号をCoreの状態値に混ぜず、保存した採用境界から、後の再起動でも同じ集合を計算できる。[encoderの採用規則](../cycle-encoder/README.md)

確定する状態には、元の時計と署名バイトのdigestを含む適用列、当時の場所ごとの直近素材、直近の本人損傷、親frame digestが入る。ブロックの前状態が直前の観測の後状態と連結したときは、その場所の連続して照合できた観測数を1増やす。前状態が欠測、または食い違えば新しく1から数える。これは受領した観測間の照合数である。各観測の間のすべての実世界の変化を知ることはできない。以前の世界時点の入力が遅着した場合は今回の採用列に残り、その後に観測した素材や損傷は保持する。各周期の元時刻と採用時刻は個別に検査できる。価値学習の結果信用や外部操作は発行しない。

`replay N` は全先行周期について当時の採用境界で元の署名を検査し、実際の状態遷移を再実行する。SQLの適用順、commit ID、保存bytes、digestに一致した版を返す。参照実装は正確な照合のため対象ジャーナルを再走査する。長時間運用時のコストや10Hzの期限、学習済みCoreとMinecraftでの動作は別の受け入れ対象である。

## C05試行

制御環境の最初の周期では37個の署名済み観測のうち、到達済みの36個から、個体の第3ステップ（300論理ms）の1個を除いて選ぶ。損傷2件とブロック30件を採用し、残り3件と境界後に受領した初期の観測1件を次周期へ送る。第3周期で未来時刻だった1件を採用する。第4周期は新しい観測がない。比較には同じ公開登録と**同じ署名済みファイル**を持つ独立したDBを用いる。順配送・逆配送の同じ採用集合について初版を含む5版を照合する。別の対照では2件目の損傷だけを最初の境界後に届け、最初の身体記録とframeが変わることを確認する。再計算用の `examples/c05_trial check RUN_DIRECTORY` はこれらの保存出力を独立に検査する。観測元の格子操作と署名を分けて保存し、生成した公開登録と署名原本を再現の基準にする。


## 固定刻みの個体時計

この参照実装は個体の `clock.sim_time_ms = clock.core_step × 100` を、原JSONの正確な整数値で照合する。どちらも非負のJSON安全整数であり、最大の表現可能な組は `90071992547409 / 9007199254740900`。第0ステップは0ms。署名生成、元観測の登録、直接・参照付き報告の受領、および保存した入力・元観測からの再計算で同じ制約を用いる。世界の `game_tick`、`world_sim_time_ms`、受領UTCと受領順はそれぞれ別の情報として保持する。[R-004・R-005](../../docs/03_runtime_and_minecraft.md)・[INT-002](../../docs/09_interfaces_and_invariants.md)

試行の初期観測とセル01〜15は個体の0/0、セル16〜33と損傷2件は1/100、未来観測は3/300で採取する。同じ個体時刻でも各セルのゲーム内の変化は別の世界tickで起こる。初期観測は第1周期の採用境界を保存した後に届ける。第2周期に採用列へ入っても、以前の世界時点の素材で現在の素材を書き換えない。別の2/200の観測は、第1周期より前に到着しても第2周期まで保留される。

旧試行の元署名バイトと確定内容はそのまま保存する。旧版で作った個体時計が不整合であれば、その入力を含む採用境界の再計算は失敗する。過去の受領記録と確定順は `history`、署名済み入力原本は既存Storeの `emo-store input`、保存済み元観測は同じ個体・branchに限定した読み取り専用SQLで取得できる。元のバイトおよび保管digestの一致は、当時の不整合な時計についての再検証結果とは別に記録する。
