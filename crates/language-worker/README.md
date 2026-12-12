# 限定言語報告からの発話候補

Linux の `language-worker` は、v2 の verbalize タスク、VerbalReportView、CommunicationIntent を検証し、ローカル llama.cpp の推論で 1 件の発話案を作る。入力に含まれる参照からファイルや URL を解決する処理は持たない。Core・世界・送信 API への接続はなく、候補の意味と根拠を評価して採用するのは Coordinator の責務である。

## ローカル手順

信頼する `llama-completion` のパスと、下記の GGUF を指す `EMO_LLAMA_COMPLETION` と `EMO_VERBAL_MODEL` を設定する。同梱入力は実在の個体から採取した記録を含まない合成例である。

```sh
f=crates/language-worker/fixtures
cargo run --locked -p language-worker -- \
  --task "$f/task.json" --view "$f/view.json" --intent "$f/intent.json" \
  --control "$f/control.json" --llama-completion "$EMO_LLAMA_COMPLETION" --model "$EMO_VERBAL_MODEL"
cargo test --locked -p language-worker
cargo test --locked -p language-worker --test inference -- --ignored --test-threads=1
```

モデルは Qwen/Qwen2.5-0.5B-Instruct-GGUF、repo revision `9217f5db79a29953eb74d5343926648285ec7e67`、ファイル `qwen2.5-0.5b-instruct-q4_k_m.gguf`（491400032 bytes、SHA-256 `74a4da8c9fdbcd15bd1f6d01d621410d31c6fc00986f5eb687824e7b93d7a9db`）。モデルはリポジトリ外に置く。推論前にバイト列を非公開・unlink 済みの一時ファイルへコピーしながら照合し、その同じファイルを /proc の descriptor 経由で llama.cpp に渡す。作業用の領域にモデル 1 個分の空きが必要。デコーダーは CPU、greedy、最大 64 トークン、seed は予約値を除く 32 ビット範囲への剰余で実行する。ネットワーク取得は無効で、子プロセスの環境変数と作業場所は分ける。

## 発話ごとの記憶選択

この `REFERENCE_ONLY` worker では、発話で開示する記憶を次のローカル方針で絞る。v2 の schema と受入条件は維持する。

1. 除外する項目も含め、元の依頼全体を検証する。view の上限は状態推定 8 件、記憶根拠 2 件で、view 外の記憶を指す推定や intent は拒否する。
2. `view.selected_memory_evidence_ids` のうち `intent.selected_memory_ids` にある ID を view の順で一度ずつ採る。プロンプトの `selected_memory_ids` と結果の `lineage.allowed_memory_ids` は同じ一覧になる。task・view・intent の digest は元の入力バイト列に対応する。
3. 推定に未選択の記憶根拠が一つでもあれば、その推定全体をプロンプトから除く。残す推定とその根拠は元の順で渡す。記憶の選択が空なら、記憶根拠を持たない推定だけが残る。

汎用 worker は未選択の記憶を含む有効な依頼も受け付ける。発行側は登録した内容との一致を別途確認する。主張の `evidence_event_ids` と `belief_ids` は記憶選択の対象外である。`selected_claims` と `style_constraints` は発行側の選択をそのまま使う。推定・主張・表現条件の自由文に開示対象外の情報が含まれないことは、信頼する発行側が確認する。

`cargo test --locked --offline -p language-worker --lib --test verbal_subset` は合成入力でプロンプトのバイト列、結果の由来、入力の検証を確認する。実モデルの発話、非言語 Workspace の共有経路、全 Core を対象とする C08 の判定、学習済みモデルの資格確認はこの検査の範囲外である。

## 入出力と採用判定

依頼に記載した二つの BlobRef の型・schema 文書 digest・byte_length・値の SHA-256 を照合する。言語 worker は選別済みの二つの内部型を受ける。全 CoreStructuredState を入力にしてから抽出する操作は用意しない。項目由来・時刻・同一 source_state と branch・報告 view の対応を検査する。監査アクセス・全体ログアクセス・主観への真値アクセスはすべて false。`estimate` の自由文の出所や主張の真実性は、選別済み artifact を発行する側が検証する。

プロンプトは選別済みの項目、確信度、由来、意図の選択済み主張と表現条件から作る。source_workspace_id、source_self_model_id と各 blob digest は出力 lineage に保持する。候補は v2 UtteranceOutput、WorkerResult の status は proposed。候補を返す場合、`candidate_utf8_json` の UTF-8 bytes が WorkerResult.outputs[0] の長さと digest に対応する。claim_spans は許可済み claim の文言と逐語一致した箇所を Unicode code point で記録する。生成文全体の事実性・適切さの確認は別途必要である。REFERENCE_ONLY・未 qualification として記録し、本モデルを learned Core の checkpoint として登録しない。

control は信頼できる Coordinator が所有し、更新時は同じディレクトリの一時ファイルから atomic rename する。task/attempt、identity、writer・embodiment・goal epoch、取消し世代、依存 revision、宛先、意図、タスクと入力 digest、論理時刻を照合する。無関係な Core revision の進行は許容する。同じモデル ID でも重みが変われば拒否する。上限は `min(task.budget_ms,8000)` の単調壁時計と task/intent の論理期限。モデル照合中・推論中・候補作成後にも照合する。無効化時は子を停止・回収し、出力 blob を持たない cancelled または failed を返す。依頼自体が不正な場合はエラー終了する。受領時には Coordinator が現在の台帳と再度照合する。

このプロファイルはローカルの trusted worker 起動を前提とする。モデルへの入力は 6000 UTF-8 bytes に制限し、超える場合は処理を保留せず失敗として返す。配布者による入力選別、サービス認証、永続タスク台帳、候補の順位付け・配信や学習済み内面の有効性は後続の検証対象である。仕様は [C-070](../../docs/02_affective_core.md)、[R-006/R-011/R-012](../../docs/03_runtime_and_minecraft.md)、[インターフェース契約](../../docs/09_interfaces_and_invariants.md)を参照。

CLI 全体の所要時間にはプロセス起動、schema registry 初期化、task・view・intent の検証が含まれる。WorkerResult.elapsed_ms と内部の単調時計予算は、その後に Backend.run を開始してから計る。呼び出し元の RPC deadline では起動・検証・結果受領までの残り時間を別途照合する。通常ファイルの判定には非ブロッキングで開いた同一 descriptor を使う。モデルや JSON の FIFO は相手の接続を待たず拒否する。受理済み依頼でデコーダ出力が検証に失敗した場合は、候補を持たない failed WorkerResult を返す。

修正版の 25 ms 依頼を単独 CLI で測定した際、通常 GGUF の検証中の取消しは内部 27 ms、起動から終了まで 0.17 秒だった。相手のいないモデル FIFO は内部 0 ms、CLI 全体は 0.11 秒で failed を返した。固定モデルと制御文字を返す検査用デコーダでは内部 1215 ms、全体 1.35 秒で failed、outputs は空だった。これらは同じローカルホストの実測例である。

The coordinator control file uses the v2 field definitions for identity, state references, read dependencies, recipients, clock and epochs. It accepts equivalent exact JSON integer spellings, including decimals and exponents, within the safe transport range. Task and artifact digests still cover the original input bytes. An invalid control after task admission produces a failed result with empty outputs and the last fully validated logical time. Before the first valid control, that time comes from the admitted task.

## 検証したモデルの取得

専用の保存ディレクトリへ取得し、公式配布物のSHA-256を照合する。CPUで確認したllama.cppのcommitは `b1b770d90d94cad9e9ea5b993bdbc383a522fb28`。この開発機ではNixのllama-cppパッケージの `bin/llama-completion` を使用した。[Qwenの公式配布](https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/tree/9217f5db79a29953eb74d5343926648285ec7e67)・[llama.cppの検証版](https://github.com/ggml-org/llama.cpp/tree/b1b770d90d94cad9e9ea5b993bdbc383a522fb28)

```sh
model_dir=$(mktemp -d)
model_name=qwen2.5-0.5b-instruct-q4_k_m.gguf
base=https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF
revision=9217f5db79a29953eb74d5343926648285ec7e67
curl --fail --location --output "$model_dir/$model_name" "$base/resolve/$revision/$model_name"
export EMO_VERBAL_MODEL="$model_dir/$model_name"
printf '%s  %s\n' 74a4da8c9fdbcd15bd1f6d01d621410d31c6fc00986f5eb687824e7b93d7a9db "$EMO_VERBAL_MODEL" | sha256sum -c
export EMO_LLAMA_COMPLETION=$(command -v llama-completion)
```
