# 一個体で複数の対象を評価し、退避と復帰を確かめる

`active-target-appraisal-reference` 1（D-T08aa-01）は [C-010](../../docs/02_affective_core.md) の active 64件と解析的減衰を扱う。合成の `REFERENCE_ONLY` / `NOT_QUALIFIED` で、主観の判定は `not_determined`。入力は [一対象版](TARGET_APPRAISAL.md) の `Cycle` を使う。対象ごとの検査、12成分、刺激、Beta、比較の規則は共通。ここでは個体に一つの時計と相対比重を持たせ、退避後も各対象の原本を保持する。

## 再現する

リポジトリのルートで実行する。新しい例と試験は単独で動く。

```sh
cargo test --locked --offline -p emo-workspace-core --test active_targets -- --nocapture
cargo run --locked --offline -p emo-workspace-core --example active_targets
```

[再現例](examples/active_targets.rs) は [合成入力](examples/active_targets/scenario.rs) を組み立て、各照合に失敗すると異常終了する。標準出力は改行込み2 MiB以内の JSON 一つ。`synthetic.timeline` で両時計、件数、対象の出入り、圧力と比重を、`synthetic.pat` で Pat の実評価ごとの原本を読める。途中保存から再開した列との一致を `same_bytes` に残す。

| AI ms | 世界 ms | 入力と照合点 |
|---:|---:|---|
| 100 | 200 | Pat に対して1秒先を予測して発行する。身体変化 0.75 と否定の返答で Beta が (2,2) から (2,3) になる |
| 200 | 400 | 身体変化を想起する。relevance への刺激は 0.15。相手期待は −0.2 |
| 300 | 600 | 別の64対象を評価し、Pat を退避する。最後の実評価は AI 200 ms のまま |
| 1000 | 2000 | t00 の接近予測を変え、次の相対比重に反映させる |
| 1100 | 2200 | 発行時に指定した実測時点。Pat は比較待ちのまま |
| 1200 | 2400 | 遅着した実測を受け取って Pat が復帰し、t63 を退避する。経過1000 ms のうち900 msが空白。fast の元の値に掛かる係数は合計 exp(−0.5)。価値誤差は −(w_prev[0]+w_prev[1])/2、合成校正を仮定した自己誤差は約0.3375 |
| 1300 | 2600 | 同じ実測を再送。初回適用は1200 msのまま、追加の刺激と確信度刺激は全成分0 |

一対象版との互換検査も行う場合は以下を同じ Cargo ビルド先で実行する。従来例だけが直前にビルドした `commitments` を使う。従来の3列各14周期の再開一致と、配達例の受領版5〜8での gap 0.4 → 0.475 → 0.35 → 0 を確認する。

```sh
cargo test --locked --offline -p emo-workspace-core --test target_appraisal -- --nocapture
cargo build --locked --offline -p commitments --bin commitments
cargo run --locked --offline -p emo-workspace-core --example target_appraisal
```

## 入力と読取

[公開 API](src/target_appraisal/active_targets.rs) は `emo_workspace_core::target_appraisal::active_targets` にある。例えば、同じ個体から見た二対象の入力を受け、次の周期で対象を一つも指定せずに進める。

```rust
use emo_workspace_core::target_appraisal::{
    Cycle, Error, SyntheticProfile,
    active_targets::{ActiveTargets, Identity},
};

fn two_steps(a: Cycle, b: Cycle, profile: SyntheticProfile) -> Result<ActiveTargets, Error> {
    let mut person = ActiveTargets::new(Identity::from(&a.scope), profile)?;
    let first = person.state().at.next(a.at.time.world_ms)?;
    person.advance(first, vec![a, b])?;
    let next = first.next(first.time.world_ms)?;
    person.advance(next, vec![])?;
    let (anchor, bytes) = person.save()?;
    ActiveTargets::restore(&anchor, &bytes)
}
```

- `Identity` は agent、branch、run、world の ID・epoch・boot、身体と世代を固定する。`identity.scope(id, kind)` で対象を含む `Scope` を作れる。モデル・仕様、測定、校正仮定は一つの `SyntheticProfile` に固定する。初期化時に検査し、本人 ID と self を対応させ、初回の対象種別を退避後も保持する。文脈と応答種別は各行で指定する。
- 初期 revision は1、step と両時計は0、八軸の比重は各0.125。一束で revision と step が各1、AI 時間が100 ms進む。世界時間は同値を含む非減少。整数の上限は 2^53−1。全行の `at` が束の次の `Stamp` に一致する必要がある。対象 ID ごとに一行だけ受け、ASCII 昇順に保存する。行内の入力順は保持する。
- `state().originals[id]` に最後の実評価の完全な `State` と `at` がある。全対象を実評価の AI ms 降順、同時は ID の ASCII 昇順に並べる。先頭最大64件の今回の投影が `state().active`、残りの ID が `state().archived`。後者も全て原本を引ける。65件同時に入力すれば全件を評価してから所属を決める。この順位は本参照版で選んだ規則。
- `journal()` は0行の周期も含む。各 `Batch` の `rows` が採用した入力、`weights` が前後の比重と圧力、`evaluated` が今回評価した ID ごとの前回アクセス、退避からの復帰、空白 ms、次回用の信号を示す。初見なら `previous_access` が `None`。新たに退避した ID は `newly_archived`。`inputs(id)` はその対象を実評価した周期だけを元の時刻で返す。読取、保存、復元でアクセス時刻は変わらない。
- 一件でも違反した束は `Error` を返す。時刻・原本・履歴・所属・適用済み根拠を含む全体を確定前のまま保つ。呼出側は拒否された入力を保持し、修正後に同じ次の時点で再投入できる。

| 一周期の個体全体での上限 | 対応の規則 |
|---|---|
| 観測と想起の合計32 | 完全な再送も数える。既知の合意根拠の再掲は数えない |
| 候補 ID 12、発行1 | 同じ候補を複数対象に使うときは実行可能性・権限・緊急条件を合わせる。役割と予測は対象別、payload ID は個別。候補 ID は後続周期で再利用できない |
| active 目的8 | ID ごとの条項・対象・優先度・project・所要時間が全行で一致すること。完了予測と原因イベントは対象別 |
| 約束4096 | 各行64件まで。検証済みの関連約束を上流が渡す。投影ごとの予測参照64・根拠イベント256も継続 |

## 比重と時間発展

前周期に実評価した全行の `audit.next` から approach_pull、obligation_gap、commitment_urgency、project_urgency、project_block の有効な最大値を項ごとに取る。評価直後に退避した行も含める。古い信号を持ち越さず、既知の0と全欠測を分ける。初期と直前が0行のときは全欠測。各寄与は前周期の `evaluated[id].next` に残る。

[pressure と choose](../value-formation/src/choice.rs) にこの集約、均等な長期比重と空の候補集合を渡し、今回の相対比重を一回求める。全対象の U・利得・損失・価値誤差には、直前の個体の確定比重を使う。新規・復帰対象も同じ。発行には評価用の前回比重と選択用の今回比重の両方を固定する。今回の信号は次の圧力・比重に、さらに次の評価に作用する。

時刻差は AI ms の整数で求める。各群の τ は fast 2000、mid 120000、slow 7200000 ms、刺激の係数 k は 0.20、0.05、0.01。[06](../../docs/06_reference_config.json) の appraisal を使う。最後の実評価 L から今回 T まで、三群の各値と確信度を次のように扱う。

1. 初見は全て0から始める。再評価では空白 d = T − 100 − L ms だけ、原本に exp(−d/τ) を一度掛けて x を得る。連続なら原本をそのまま使う。
2. 残り100 msを [一対象版の更新](src/target_appraisal/trace.rs) で一回処理する。α = −expm1(−100/τ) として、x + α × (今回の持続 − x) + k × 今回の刺激合計。確信度も同形。末尾2成分の値は −1〜1、その他と全確信度は0〜1に抑える。空白の係数は時刻差と τ を f32 にして計算し、乗算後の f32 を通常更新に渡す。通常更新の α は秒換算した f32 で計算する。
3. 未指定で active の場合、原本から T − L ms 分だけ純減衰した [08](../../docs/08_core_payloads.schema.json) の投影を返す。三群の更新時刻と current の計算時刻は T。current の値と確信度は0、入力欠測は全て true、stale は全て false、今回の出典は空。最後のアクセス、刺激、根拠は維持する。非active の原本は凍結する。どちらも表示用の減衰値を原本に書き戻さない。

明示した空の `Cycle` は実評価となり、予測がなければ uncertainty の持続項に1が入る。対象を省略した期間には持続も刺激も足さない。再呼出しだけで想起を発生させない。

## 一回性と保存

[対象間の検査](src/target_appraisal/active_targets/bindings.rs) は退避分を含む全原本を使う。観測、提案・回答・解消の event_id と結果の record_id は共通の記録 ID。世界と観測源、証拠参照と身体標本、予測 payload、行為、予測 ID、約束、canonical outcome、想起キーの所有先を別々に検査する。同じ根拠を別対象へ複製する入力は拒否する。同じ対象への完全な再送は初回時刻を保ち、刺激・比較・Beta 更新を追加しない。新しい想起は過去の採用済み event と episode の対応を要し、別対象の観測でも同じ episode なら30,000 AI ms以上離す。

発行と実測の対応、確認済み結果の両時計の順序、約束の受領版と過去の各読取は一対象版の検査を使う。予定した AI 実測時刻に一致すれば後着でも今回比較できる。自己・価値ごとに真の0も一度の比較として扱い、保留した成分の追補には新しい根拠を要する。比較待ち、Beta と有効証拠量、合意と読取は減衰させない。期限は指定された世界時計または AI 時計で再評価する。期限超過だけなら未解消は OverdueUnknown で、確率は未知のまま代替値0.5を使う。

`save()` が返す `CheckpointAnchor` は私有 checkpoint の JSON bytes と別に保持する。`restore` は形式、個体、profile の SHA-256、Stamp と全 bytes の SHA-256 を照合する。隔離した個体で全履歴を同じ検査に通し、正規の全 bytes が一致した場合に保存状態を返す。検算中の入力を再開先に再適用しない。全履歴と独立の照合元をともに整合する別履歴へ置換した場合の検出や、実行物・プロセス世代を変更した再現は保証しない。

全対象の原本、根拠、全周期の入力と評価記録をメモリーに残し、自動削除しない。固定 profile のもとでは保存量は累積入力と周期数に比例して増える。各更新で原本を複製し、過去の対象別入力を集め、根拠の所有先を再検査して順位を決める。復元には全周期分の更新と保存の再計算が必要。呼出側がこの時間と記憶を確保できる短い合成列向けで、長期運用時の容量・速度は未測定。

上流が入力の真正性、本人への到達、queue、採用順、候補・目的との関連、worker の有効期限と権限、約束の裁定を担う。全識別子と内容を変えた偽資料の認証はできない。実選択、外界への送出、経験信用、学習、全 Core の永続化と復旧は対象外。既存試行、正式受入、モデルや比重の採用、初回1パス資格、出生・LIVE の判断を変更しない。

## 公開試験の対照

[専用の統合試験](tests/active_targets.rs) は合計26件。式は直前の保存値と合成入力から独立に f64 で検算し、一回の遷移の絶対差は0.000005以内。時計・ID・所属・順序・mask・件数・拒否・同じ実行物での保存 bytes を厳密に比較する。

| 条件 | 件数 | 観測点 |
|---|---:|---|
| AC1 | 1 | 連続14周期で一対象版と全状態・適用履歴・拒否が一致 |
| AC2 | 6 | [入力検査](tests/active_targets/validation.rs) で各予算の等号と超過、末尾の不正、修正再投入、行内順序 |
| AC3 | 2 | [比重](tests/active_targets/weights.rs) で直後に退避する行の接近予測を変え、翌周期の比重とさらに次の U・価値誤差を照合 |
| AC4 | 3 | [所属と投影](tests/active_targets/population.rs) で06・08に照合し、同着65件と複数退避・再退避、最古の再評価を検査 |
| AC5 | 2 | [減衰](tests/active_targets/decay.rs) で空白0・100・500・30000 ms、三群36値と確信度36値、世界停止と急進を比較 |
| AC6 | 10 | [対象間](tests/active_targets/bindings.rs) 3件と [履歴](tests/active_targets/history.rs) 7件。20種類の衝突、想起間隔、実測±1 ms、真の0、追補、身体標本、目的、応答、期限、版5の票の受領時刻の上限 |
| AC7 | 2 | [復元](tests/active_targets/recovery.rs) で退避直前・比較待ち・適用後からの続行と、外側の digest を更新した改変の拒否 |
| AC8 | 上記26件と例 | 新旧例の検算、従来の専用40件。重複実行は加算しない |
