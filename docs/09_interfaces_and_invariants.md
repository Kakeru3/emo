# 感情AI 詳細設計：インターフェースと不変条件

初版：2026年12月7日。改訂：2026年12月8日、v2。実装用の契約仕様。サービスの実装・接続試験は未実施。

## INT-001 正本と適用順序

構造とフィールド名の正本は `05_contracts.schema.json` と `08_core_payloads.schema.json` とする。初期数値の正本は `06_reference_config.json`、設定の型は同名の `.schema.json` とする。文章では計算式・因果関係・保存順序を定義する。設定変更だけで型を変更したことにはしない。

たとえば潜在次元を512や8192に変える比較実験には、モデル、CoreSnapshot、設定、入力仕様、実験manifestを一緒に版管理する。このv2 profileの2048次元schemaへ別の長さの配列を無理に入れない。

JSON Schemaに通ることと、実行時に採用してよいことは別の判定である。前者は型、必須項目、範囲、特定の組合せを確認する。後者は認証、実在する参照、時刻、因果関係、入力の由来、現在の世界との整合を確認する。

## INT-002 共通識別子と時計

| 正本フィールド | 意味・更新規則 |
|---|---|
| `Identity.agent_id` | 個体。再接続・技術復旧では変えない |
| `Identity.branch_id` | 生活史の分岐。実験forkで新しくする |
| `Identity.run_id` | 起動系列。再起動で新しくできる |
| `StateRef.state_revision` | 確定した状態更新の番号。候補計算では進めない |
| `StateRef.writer_epoch` | 更新者の権限世代。新操作には最新世代のみ有効 |
| `embodiment_epoch` | 身体接続の世代。死亡・再出現・身体の再束縛で更新 |
| `goal_epoch` | 実行方針の世代。目的の大きな変更や取消しで更新 |
| `Clock.world_id/world_epoch` | 世界とその履歴世代。通常の経過ではepochを増やさない |
| `Clock.world_boot_id` | 世界プロセスの起動識別。世界の巻戻しと区別する |
| `Clock.game_tick` | サーバーの進行位置。秒換算の尺度はadapter profileで固定 |
| `Clock.world_sim_time_ms` | 連続したゲーム経過時間。昼夜を表示する時計とは別 |
| `Clock.core_step/sim_time_ms` | AIの確定周期と論理時間。初期値では `sim_time_ms=core_step*100` |
| `Clock.received_at` | UTCの監査時刻。異なるPCの単調時計を比較する用途に使わない |
| `SourceStream.source_id/source_boot_id/source_seq` | 送信元、送信元の起動世代、その中での順番 |

同居人との約束や世界内の行動期限は原則としてworld時間を用いる。人工身体、潜在更新、想起間隔、学習の定期処理はAI論理時間を用いる。期限にはどちらの時間基準かを明記し、AIを停止したからといって他人との約束を自動で延長しない。暦日を使う予定の自動実行は初期v2の対象に含めない。

技術停止ではAI論理時間を止める。世界が進んだ場合はObservationGapと現在の観測を入力する。ゲームの停止や世界の復元を、単なるAIの停止と混同しない。

`core_revision`、`controller_epoch`、`life_branch_id`という説明上の旧名は、それぞれ`state_revision`、`writer_epoch`、`branch_id`に対応する。外部データへ旧名を混在させない。`event_id`はイベントであるrecordの`record_id`を指す。

## INT-003 転送とシリアライズ

gRPC/Protobufは通信の枠に使用し、v2ではEnvelope内のUTF-8 JSONをJSON Schemaで検証する。型の二重管理を避ける初期選択であり、巨大テンソルを毎回JSONで遠隔転送する方針ではない。モデル重み、長い記憶、pooling buffer、数値列は内容ハッシュ付きBlobRefで参照する。

`14_rpc_contract.proto`が設計用IDLである。コード生成・コンパイルはまだ実施していない。schema IDは固定レジストリから解決し、受信したURLへ任意にアクセスしてschemaを取得しない。Draft 2020-12を使用し、date-timeのformat検査も有効にする。[S4]

Envelopeはschema ID、そのschemaファイルのSHA-256、payloadのSHA-256、実際のJSON bytesを持つ。payload hashは送ったbytesそのものから計算する。送信journalは元bytesを保持し、再送時に並べ替えや再シリアライズをしない。同じ重複キーでbytesが変われば整合性エラーにする。

数値は有限値のみを許す。NaN、Infinity、JSONの重複key、整数精度範囲を超えるID代用数値を拒否する。識別子は文字列であり、Python/Rustの連番の表現差に依存しない。Coreの数値はfloat32を基本とし、binary blobはdtype、shape、byte order、正規化仕様、モデル版をmanifestに持つ。

監査日時のv2 profileはUTCの`YYYY-MM-DDTHH:MM:SS[.fraction]Z`とし、小数は1〜9桁、秒は0〜59とする。format検査が検証ライブラリの任意依存の有無によって無効にならないよう、同梱検査器はこのprofileの実日付検査も明示的に登録する。

初期転送上限はEnvelope 8MiBとする。大きい状態はblobへ退避し、予告なく一部を切り捨てない。可視セルの上限に達したframeは部分観測として扱い、列挙されなかった場所を空気・不在と推定しない。閉じた世界の完全な列挙が必要な操作には専用の完全性証拠を要求する。

## INT-004 RPCと所有者

| RPC | 入力→出力 | 応答が意味すること |
|---|---|---|
| ObservationIngress.Ingest | 観測Envelope列→IngestAck列 | inboxへ永続化済み。Coreが経験へ適用済みとは限らない |
| Worker.Execute | WorkerTask→WorkerResult | 計算提案。正本への採用や世界操作は行っていない |
| Worker.Cancel | task・attempt・取消し世代→取消し応答 | 以後の結果を採用しない世代を共有する。計算停止済みかは別に示す |
| Gateway.SubmitAction | ActionIntent→ActionReceipt | receiptのstatusに従う。RPC成功だけで身体操作成功とはしない |
| Gateway.RenewLease | action・身体・writer・goal世代→lease応答 | 対象の継続操作に限る期限更新 |
| Gateway.GetActionStatus | actionの照会→ActionReceipt | 実行台帳と照合した現在の状態。UNKNOWNを返せる |
| Gateway.Resync | 身体・世界境界→現在観測列 | 現在の身体、所持品、知覚可能な範囲を取得する |
| Observer.GetSnapshot | 個体・branch・revision→CoreSnapshot | 権限のある観察者へ当時の確定状態を返す |

サービス認証はmTLSのservice identity等に束縛し、payloadが自称するsource_idだけでは書込権限を与えない。必要範囲の数値状態を読めるNumerical Workerと、言語報告用の限定情報を読むLanguage Workerに別の役割を与える。言語化・内省タスク（verbalize/reflect）のinput_scopeは `verbal_report_view`、計画候補タスク（propose_plan）は `selected_beliefs` とする。いずれも非言語WorkspaceやMinimalSelfModel全体の閲覧権限を意味しない。タスクに渡したblobへの参照を辿って、全世界監査ログや別branchへ到達できないようアクセス範囲を制限する。

すべてのRPCへ残り時間に基づくdeadlineを設定する。初期予算は記憶検索300ms、未来予測1500ms、言語8000ms、背景処理60000ms。gRPCの既定動作に任せて無期限に待たない。呼出し取消し時の内部計算の停止もアプリケーションで扱う。[S1]

## INT-005 観測の受け入れ

1. 認証された送信元と、許可された個体・世界の組を確認する。
2. Envelopeとpayloadの型・hash・schema版を検証する。
3. 重複キー `(world_id, world_epoch, world_boot_id, source_id, source_boot_id, source_seq)` を照合する。
4. 同一キー・同一bytesは既存ACKを返す。異なるbytesは隔離する。
5. 永続inboxへ記録した後に受領ACKを返す。Coreの適用記録は別の列で管理する。
6. 採用cycleと正規化順序を確定する。遅れて来たイベントは当時の時刻を保ち、現在のcycleで処理する。

離散的な損傷・発言・所持品差分を、最新frameへの置換で捨てない。継続frameの合流は許可されたpolicyに限り、元入力と採用規則を記録する。1cycleの上限32イベントを超えた入力はqueueへ保持する。処理不能な蓄積を隠すために、過去の経験を削らない。

`PerceptionFrame.sensor_sequence`は互換用のframe順序欄であり、v2ではそのframeの`source.source_seq`と一致させる。新しい独立した連番として運用しない。

他者の発言を聞いたことは観測である。発言内容が真実であることとは別なので、SpeechClaimの`verification_status`は未確認から始める。本人が知り得ない相手には安定した匿名track IDを使い、全知のプレイヤーUUIDから自動同定しない。

音と近傍発話の位置にはPerceivedLocationを使用する。位置不明ならnull、推定位置なら誤差半径と推定であることを持たせる。音を受け取れたことだけで正確なサーバー座標を渡さない。EntityObservationのknown_attributesはpolicyが許した属性だけに限定し、汎用欄を全知情報の抜け道にしない。

## INT-006 所持品と実行結果

own_inventoryは自分が観測できる所持品の絶対状態を含む。InventorySnapshotは接続復旧や照合にも使用する。slot IDの重複、未知のslot layout、itemがnullなのにquantityが正、同一revisionで異なる内容を拒否する。完全観測を名乗る場合はlayout内の全slotが存在する必要がある。

現在パンが1個になっていることだけで、「あの消費actionが成功した」とは断定しない。他の操作によって数が変わった可能性がある。action ledger、対応する観測、前後の所持品、時間順序を合わせて帰属できた時にだけ成功receiptを確定する。帰属できなければ、現在の所持品beliefを更新してもactionはUNKNOWNに残せる。

古いwriterが発行したactionのreceiptは、登録済みの過去actionとの照合資料として受け入れられる。そこから古いwriterへ新しい操作権限を復活させない。世界世代や身体世代が異なるreceiptを、現在の身体に対する新規操作結果として適用しない。

死亡後の再出現は、Coordinatorのライフサイクル処理が作るrespawn ActionIntentをGateway.SubmitActionへ渡す。death_event_idとdead_embodiment_epochを照合し、通常のゲーム規則に従って再出現する。一般の行動と同様にcommit後だけ送信し、UNKNOWNの照合も省略しない。再出現操作のreceiptは要求時の死亡身体世代に束縛し、新身体の世代と現在状態はbody_respawn観測から別途確定する。

## INT-007 Worker結果の採用条件

結果は登録済みのtask/attemptへ照合する。以下をすべて満たす場合にのみCoreへ提案可能とする。

- 個体・branch・task・attemptが一致し、取り消されたgenerationでない。
- taskで許したモデルartifact、output schema ID/digest、入力scopeを使用した。
- 結果のread_setがtaskの依存関係を省略・変更していない。参照した版が追跡できる。
- world、body、goal、関連資源が現在の採用条件を満たす。
- 残り計算予算とAI論理時刻上の有効期限を超えていない。
- 出力blobが実在し、bytes数・hash・schema・アクセス範囲が一致する。
- 結果の由来がtask種別に一致する。予測や内省を観測済み結果として返していない。

10Hzで状態revisionが増えるだけの理由で、すべての1秒予測を棄却しない。全体revisionは由来を示し、採用可否は関連read_setと現在状態の再評価で決める。食料を消費した、相手が離れた、目的が取り消されたなど、意味のある変化は必ず検出する。

数値予測のQはCore predictorか明示的身体kernelに由来する。LLMが出した「この案は0.9点」を、そのまま価値軸の予測値にしない。言語案は候補の構造として受け取り、Coreを通して評価する。

## INT-008 状態確定と外部効果

Coordinatorは次の順序で一つのrevisionを確定する。

1. 必要な新規blobを永続化し、内容hashと閉じた参照集合を確認する。
2. DB取引を開始し、対象個体・branchのhead行をlockする。
3. writer_epochと期待する前revisionを比較する。不一致なら候補を採用しない。
4. 全数値を再構成できる状態差分、使用した入力、採用worker結果、学習更新、outboxを記録する。
5. 新revisionと状態参照を同じ取引で確定する。
6. commitが成功してからdispatcherがoutboxを読む。
7. Gatewayは操作の世代・期限・前提条件を再確認し、action ledgerへ記録して実行する。

DBはREAD COMMITTEDと個体headの行lock・revision比較を初期採用とする。この方式の正しさにはアプリケーション側の条件確認が必要であり、分離レベルだけでMinecraftの世界変更まで原子的になるとは扱わない。[S3]

DB commitが成功したか不明な場合は、transaction IDとoutbox IDを照会する。新しいIDで同じ外部操作を作り直さない。計算taskの再試行と、消費・取得・譲渡等の外部効果の再実行を同じretry設定にしない。[S2]

## INT-009 経験と学習への信用

confirmedのOutcomeRecordは、実観測由来、根拠event、測定証拠blob、少なくとも一つの観測済み測定軸を必要とする。replayで`new_evidence_credit=false`でもこの条件は変わらない。

v2の `learning_credit` は、その結果から価値形成へ新規信用を与えられるかを別に記録する。観測できた結果でも、対象との因果的な帰属が不明なら、SignificanceRecordや長期比重の新規信用にしない。`eligible_axis_mask` は `observed_axis_mask` の部分集合であり、原因の根拠、確信度、除外理由を照合する。数値的な改善が存在することと、特定の相手が改善を生んだことを同一視しない。

unknown/censoredには学習可能な軸を立てない。一部の結果だけ確定した場合は、観測済み軸だけを持つconfirmed結果を記録し、残りは未解決台帳へ保持する。同じ結果の訂正版、再解釈、追加軸を記録しても、同じ `(根拠event集合, milestone, 価値軸, 測定方法)` の新規達成信用を二度与えない。record_idは追補ごとに変わり得るが、同じ結果のcanonical outcome_idは保持する。異なるIDによる重複も根拠の対応表で検出する。

各軸の信用は `(outcome_id, axis)` 単位で一度だけ適用する。20件以上という重み更新gateの件数は、新しい適格軸を持つoutcome_idごとに一度だけ増やす。同じoutcomeへの後日の軸追補でその軸の推定を更新しても、結果件数を再度増やさない。訂正の取消しはjournalへ記録し、再加算を繰り返して重要さを増幅しない。

測定証拠には、測定方法ID、正規化版、before/after、参照状態・event、観測できた軸を持たせる。LLMの評価文や観察者の感情ラベルだけでは測定証拠にならない。本人が実施した学習の評価結果も、何を保留データで測ったかまで追跡する。

過去経験をSGD batchで再利用することは許す。これは学習計算の再利用であり、同じ相手がもう一度約束を守った、という新規証拠を作ることではない。

GR-D04の約束では、選択時点までに確認できた条項を用いる。自分が変更依頼を送信したreceiptは依頼送信の証拠である。期限の変更・合意取消しには、当該約束と版、変更内容、相手の同意を対応付けられるイベントを必要とする。元の期限前で履行結果も未確定なら、返事待ちの約束はactiveのまま扱う。履行期限を過ぎても証拠不足ならunknown等として保留し、元の条件で不履行が確認できたときにmissed_confirmedを記録する。遅れて届いた証拠は元の世界時刻・受領時点・対象版を保持して追記し、選択時に知っていた情報を上書きしない。遅配の確認だけで相手の気持ちを確定したり、相手側の不履行に帰属させたりしない。

## INT-010 Snapshotの閉包と再現

CoreSnapshotはzだけの保存ではない。身体、structured state、記憶索引、パラメータ、乱数状態、RuntimeStateを参照する。structured stateには各latent群の最終更新時刻、pooling窓の途中状態、欠測mask、前cycleの予測と重みを含める。v2では `value_formation`、`significance_records` とarchive、`workspace`、`minimal_self_model`、`verbal_report_view` も復旧対象とする。

特に価値形成の信用台帳、history salience、更新時計、確定結果件数、対象との共有履歴と自己モデルの照合待ち予測をまとめて復元する。learned_weightsだけを保存して信用cursorを失うと、再開後に同じ経験を二度適用するため不適合とする。Workspaceの利用traceを復元しても、復元処理自体を新しい非言語passや新しい経験と数えない。

RuntimeStateはsource cursor、未適用inbox、task台帳、action台帳、受領result、既知地図、参照blobの閉包を固定する。外部blobを示すIDがあるだけで、その内容が保存されていないcheckpointは不適合である。

完全な世界復元を主張するcoherent checkpointには、世界保存境界、行動台帳、Core、世界の乱数・関連entity状態が必要である。UNKNOWNが残る状態を、完全一致復元可能として表示しない。LIVEの人間の共同生活世界は、AIの復旧のために自動で巻き戻さない。

保存済みの数値・外部応答をそのまま再生する記録再生と、モデルを再実行する再計算を区別する。seedが同じであっても異なる機器・版でのbit一致を自動で保証しない。[S5]

## INT-011 構造検証の先に残る実行時確認

| 確認 | 構造検証だけでは決められない理由 |
|---|---|
| 本当に本人が観測できたか | schemaは見通し、遮蔽物、他者の秘密を知らない |
| artifactが存在して正しいか | hashの書式が正しくても実データの存在は別 |
| workerが許可された入力だけを読んだか | 認証・blob権限・実行の監査が必要 |
| taskとresultが同じ条件か | 登録済みtask台帳との照合が必要 |
| actionが本当に成功したか | 世界側の因果・台帳・観測が必要 |
| 新しい経験か | 過去の適用・milestone信用台帳との照合が必要 |
| 完全復旧できるか | snapshotの参照閉包と世界境界が必要 |
| 研究仮説が成立するか | 実験と比較結果が必要 |

型に通っただけのrecordを実行へ直結しない。失敗した確認は理由code、対象record、採用しなかったrevisionとともに記録し、黙って別の型へ補正しない。

## INT-012 例示データの読み方

`07_example_records.jsonl`の17件は、接続された実AIから得たログではない。前半8件は依頼を受け、予測候補を受け取り、発話操作の結果が不明になった場面を説明する合成fixtureである。後半9件は内部payload各型の独立した構造例であり、前半のartifactを実際に解決するデータではない。

例の`sha256:000...`、架空artifact、byte_length=123、モデル名、1slotの所持品layoutは説明用の値である。これらは構造の検査に使えても、実行時のhash検証やモデル資格を満たさない。実環境への投入は禁止し、実在するartifactと資格レポートへ束縛して初めて稼働候補になる。

`validate_design_package.py`はschema自体、設定の整合、例の形、代表的な拒否条件を検査する補助コードである。ネットワーク、Minecraft、DB故障、学習の効果、42受け入れ試験を実行するコードではない。

## INT-013 v2固有の意味不変条件

構造のトップ型は境界14型＋内部9型の23型である。新しい内部トップ型はHypothesisAssessment。状態の内部定義としてValueFormationState、SignificanceRecord、WorkspaceState、MinimalSelfModel、VerbalReportViewを持つ。schema URNは `urn:emotion-ai:contracts:2026-12-08-v2` と `urn:emotion-ai:payloads:2026-12-08-v2`、payloadのschema_versionは2とする。正確なURNは同梱schemaの `$id` を使用する。

| 対象 | 実行時に追加で検証する条件 |
|---|---|
| ValueFormationState | prior各0.125、learned_weights総和1・各0.02〜0.35、20件と600秒のAND gate、L1上限0.02、信用台帳との一致 |
| SignificanceRecord | 観測済みmaskと根拠の対応、対象/contextへの帰属、未観測軸のplaceholderを中立観測と扱わない、同じ結果の二重加算なし |
| WorkspaceState | 同じcommitと論理時刻、最大16slot/2pass、slotと利用先・数値traceの実在、時間/impulse/信用の適用は一度 |
| MinimalSelfModel | 正しい身体世代、発行済みactionと対応観測、欠測/外力との区別、校正状態とmodel artifactの一致 |
| VerbalReportView | 最大8項目＋記憶2件、根拠の範囲、観察者注釈の非混入、非言語状態全体を読める権限を与えない |
| HypothesisAssessment | 評価対象の実験と比較branch、実在する証拠、事前の反証条件、代替説明と推論限界 |

主観性についてのverdictは `not_determined` 固定とする。機構の `supported` を主観経験の証明へ変換するフィールドを追加しない。これは「主観経験がない」と判定した意味でもない。

共通の `current_value_weights` は状況補正後の行動選択用、`value_formation.learned_weights` は長期に学習した比重である。意味とフィールドを分けて保持する。状況補正が中立の場合には数値が一致し得る。OutcomeRecordの測定値、候補のutility、信用、言語報告も別に扱う。

## INT-014 破壊的変更と移行

v1の `base_value_weights` / `object_value_index_ref` / `self_view` と `partial_self_view` scopeを、v2データへそのまま通さない。v1ログはv1 schemaで再生する。v2への移行は新branchと変換manifestで行い、初期prior、未形成の重要さ、未校正の自己モデルを明示する。

v1固定比重を、v2の実経験から学習した結果と偽装しない。旧モデルの能力が新しいWorkspace利用や自己モデルの採用条件を満たすかは別のqualificationで確認する。schemaを通ったことで未学習の器官が利用可能になるわけではない。

転送用RPCのサービス構造は維持し、Envelopeが示すpayload schemaの版で意味を区別する。旧URNの内容を新版へ差し替えず、schema registryは版ごとの不変bytesとdigestを保持する。

参照番号[S1]〜[S5]は `13_sources.md` に対応する。
