# 感情AI 詳細設計：実行基盤・Minecraft接続・分散整合性

初版：2026年12月7日。改訂：2026年12月8日、v2。  
設計状態：詳細設計。初期設定は仮決定であり、実装・結合試験・性能測定は未実施。

機械契約の正本は05_contracts.schema.jsonとする。本書の識別子・外部メッセージ名はそのJSON名に合わせる。型付き計算結果や構造化状態blobの内容、RPCのmethod詳細は、対応する内部schema・インターフェース仕様を参照する。DBの内部列名や内部処理の戻り値は、外部JSONに未定義のfieldを追加する許可を意味しない。

## R-001 目的と保証範囲

一体の持続的な制御系を、複数PC上の計算器官が支える。個体ID・生活史・状態確定の系列は一つに保つ。計算の並列化と状態の確定を分離する。これは工学的な個体境界であり、Core単独に主観があるとする判定ではない。

| 項目 | 今回設計で求める保証 |
|---|---|
| Coreの更新 | 同じ入力・結果IDを重複して適用しない。状態変更の確定者は一つ |
| 計算ワーカー | 再実行可能な候補計算。Coreや世界を直接変更しない |
| Minecraftの操作 | 実行状態を追跡し、不明な副作用を無条件再送しない |
| 時間 | 心理モデルの時刻と、処理遅延・機器時刻を区別する |
| 知覚 | 本人の知覚経路を通った情報と、管理・実験用の世界情報を分ける |
| 再現 | 記録した状態の閲覧、記録済み結果による再生、新規計算による再実験を分ける |
| 制限 | 通常のMinecraftパケットと別DBを使うだけで、世界の副作用までexactly-onceとは主張しない |

以下の周期・容量・時間制限は工学的な初期設定であり、人間の生理的な値や測定済み性能ではない。

## R-002 採用する論理構成

| コンポーネント | 初期の実装候補 | 所有する状態・責務 |
|---|---|---|
| GameServer | Rust製サーバー候補Pumpkin | 世界、実身体、アイテム、ゲームルールの正本 |
| WorldBridge | サーバー内の専用拡張 | 観測・監査イベント、ゲーム時刻、実験用checkpoint障壁 |
| EmbodimentGateway | Rust、bot候補Azalea | 接続、身体操作、実行中action、操作lease、既知地図 |
| AgentCoordinator | Rust | 入力受領、状態版、writer所有権、仕事配布、確定・永続化 |
| CoreEngine | Rust、数値基盤は資格確認待ち | 一つのcycle内の内部計算。ネットワーク越しにmutable状態を共有しない |
| CognitiveWorkers | Rust、役割別 | 記憶検索、予測分岐、言語化、整理、学習候補作成 |
| StateStore | PostgreSQL | 個体ヘッド、入力journal、状態frame、仕事・action台帳、索引 |
| BlobStore | 内容digestで識別するローカルimmutableファイルを初期採用 | 重み、checkpoint、長い入力・出力、数値ログのchunk |
| TraceExporter | 別プロセスでも可 | 確定済み数値をParquetへ転記。元記録の削除は別の保持方針に従う |
| ObserverAPI | 読取専用 | 実験者の数値閲覧、時間比較、注釈。非言語的な統合・本人の言語報告viewとは別 |

これは責務の区分であり、全項目を独立したマイクロサービスにする要求ではない。初期はCoordinatorとCoreEngineを同一ホストへ置く。CoreEngineは独立プロセスまたは同一プロセスの呼び出し境界とし、他の計算ワーカーと同じモデル入出力schemaを使う。

複数PCに分配する最初の仕事は、独立した予測分岐、記憶の処理、言語推論である。Coreの高頻度状態を複数ホストへ全複製して毎cycle合意する構成にはしない。

## R-003 初期の技術選定と固定方法

- プロセス間通信はgRPC + Protocol Buffers。Rustの送受信を同じIDLから生成して適合を確認する。
- 開発時から単一ホストと複数ホストで同一のschemaを使用する。local adapterは同じ検証・期限・version規則を適用する。
- 別ホスト間はmTLSでservice identityを識別する。Coordinator、worker、WorldBridge、Observerのroleを分け、workerは結果提出、Observerは読取り、世界操作の確定はCoordinatorとGatewayだけに限定する。同一ホストの接続も同じrole契約に従う。
- PostgreSQLを状態確定と台帳の正本にする。別のメッセージブローカーを初期必須にはしない。
- 小さな状態・journalはDB内でトランザクション確定する。大きな不変データはdigest付きblobを参照する。
- 長期の数値分析形式はParquet。Parquetは分析用の列形式ファイルであり、ライブ状態のトランザクション正本にはしない。[S8]
- 初期の実行はホストプロセスまたはコンテナ。Kubernetesは配置基盤として後から追加できる。追加しても状態統合の契約は変えない。
- 各実験のmanifestへOS、CPU/GPU、rustc、依存lock、数値backendとドライバ、dtype、乱数アルゴリズムと状態、モデルdigest、Minecraft protocol、サーバーとbotのcommitを保存する。
- 具体的なバージョン番号とcommitは、結合試験を通した組合せから固定する。本書の作成時点で、動作確認済みの組合せはない。

## R-004 個体・実行・世界の識別子

| 識別子 | 意味と変わる条件 |
|---|---|
| agent_id | 個体の恒久識別子。通常の再起動で変えない |
| branch_id | 生活史の分岐。介入実験や明示的な分岐で新しくする |
| run_id | 実行プロセスの一回の起動。再起動ごとに変える |
| writer_epoch | 操作権限の世代。Coordinatorの再取得時に単調増加 |
| embodiment_epoch | botの接続世代。再接続で変える |
| state_revision | Coreの確定状態の版。状態・学習昇格・制御変更の確定ごとに増える |
| core_step | 論理時間の100ms更新回数。技術停止中は進めない |
| sim_time_ms | ClockのAI論理時間。core_step × 100ms |
| world_sim_time_ms | Clockの世界の進行時間。AI停止中も世界が進めば差が開く |
| world_id | 世界の識別子 |
| world_epoch | 世界の巻戻し・初期化で変える。通常の現在状態への復帰とは区別 |
| world_boot_id | ゲームサーバーの起動世代 |
| game_tick | 同じworld_boot_id内のゲームtick番号 |
| source_id / source_boot_id / source_seq | SourceStreamの観測源・起動世代・その世代内の単調増加連番 |
| ingest_seq | Coordinatorが受領して永続化した順序 |

同じagent_idでもbranch_idが違えば、別の経験系列として扱う。worker_idやPC名は人格を識別しない。

## R-005 時間モデル

1. **ゲーム時間**：WorldBridgeのgame_tickとworld_sim_time_ms。ゲームの一歩の長さはサーバー設定から受け取り、固定20Hzを暗黙に仮定しない。
2. **AI論理時間**：Clock.sim_time_ms = Clock.core_step × 100ms。実際に進めたCoreの時間を表し、Clock.world_sim_time_msとは別に保持する。
3. **機器時間**：各プロセスのmonotonic時刻。RPC期限、lease、所要時間の計測にだけ使う。
4. **壁時計**：Clock.received_atのUTC時刻。人の閲覧とログ照合に使い、状態更新の積分変数にはしない。各processのmonotonic値はローカルの実行journalへ保持し、別ホストの値と直接比較しない。

LIVEでは世界とAIを概ね実時間で進める。サーバーが一時停止した場合や技術停止中は、AIだけを加速して進めない。人がログインしていないことだけを理由に、仮想的な時間を高速化しない。

動作中の短い遅れは100msの固定刻みで追随する。1回の起動機会で最大4cycleまでを初期の追随上限とする。論理的な遅れが2秒を超えた場合は、背景計算を停止し、操作leaseを終了して再同期に移る。この閾値も試験で調整する。

停止中に共有世界が進んだ場合、復帰時にはObservationGapを作る。停止中に見ていない出来事や会話を経験したことにはしない。現時点で知覚可能な身体と世界から再開する。過去のAI状態に合わせて、人のいる共有世界を自動で巻き戻さない。

CPU負荷・ネットワーク遅延・GPU待ちを、そのまま疲労・ストレスへ加算しない。機器の指標は実験者向けログである。遅延の結果として本人が実際に知覚した出来事は、通常の観測経路から内部に影響し得る。

## R-006 更新周期と初期の処理予算

| 処理 | 初期設定 | 期限・制限 |
|---|---|---|
| 身体制御 | ゲームtickに追随、通常50ms級を目標 | Core・LLMの応答待ちをしない |
| 観測frame | 100ms | 損傷、発言、inventory変化等の離散イベントは別送 |
| Core commit | 100ms | 計算＋durable確定のp99 80ms以下、deadline 100ms、deadline超過率0.1%以下を目標 |
| latent fast | 512次元、100msごと | 時定数2秒。各Core commitで更新 |
| latent mid | 1,024次元、1,000msごと | 時定数60秒。更新しないcommitでは値を保持 |
| latent slow | 512次元、60,000msごと | 時定数3,600秒。更新しないcommitでは値を保持 |
| 目的再評価 | 1秒＋重要イベント | 実行中actionを毎cycle取り消さない |
| 非言語Workspace | 毎commit、最大16slot、最大2pass | 同一AI論理時点の局所計算。遠隔応答を同期で待たない |
| 言語報告view | 1秒 | 最大8項目＋記憶根拠2件。非言語統合の範囲を制限しない |
| 長期比重の更新 | 新規確定結果20件以上かつ600 AI論理秒以上 | 各軸0.02〜0.35、1回のL1変化上限0.02。経験信用を再利用しない |
| 記憶検索 | 必要時 | 300msの計算予算を初期値 |
| 予測分岐 | 必要時 | 1.5秒を初期予算。再試行で期限を延長しない |
| 発話案生成 | 発話意図が選ばれた時 | 8秒を初期予算。意図が変わった案は送らない |
| 記憶整理・学習候補 | 低負荷時 | 60秒を初期予算、active modelを直接変更しない |
| Core checkpoint | 60秒ごと＋計画停止前 | cycle境界で作る |

latentの更新境界はAI論理時間で決め、壁時計やworker完了時刻で決めない。複数群の更新時刻が重なった場合、各群の時間発展は前commit時点の状態と同じ経過時間を基点にする。Workspaceの第二passで候補入力が変わった場合も時間発展を二度積分しない。正確な適用順序はC-080に従う。各群の最終更新AI時刻と、そこからの経過時間をCoreSnapshot.structured_stateが参照する型付き状態blobに保存する。非更新の群も保持値を含めて各commitの数値状態へ記録する。

これらの期限内に処理できるモデルや機器は未選定であり、達成済み性能とはしない。重いLLMが間に合わない場合、Coreを止めて待つことはせず、現在の行動を維持・再評価する。発話なしを、悲しみや無視の表現として自動解釈しない。

Workspaceのpass回数は記録し、二度目のpassを実行できなかったcycleも明示する。1passと2passの差を時間の進行や学習信用の差にしない。身体調整、イベントimpulse、信用計上、latentの経過時間は各commitで一度だけ適用する。性能のために制限を変える場合は設定と実験条件を版管理する。

Coreの性能不足と、外部ワーカーの遅延を別に計測する。メモリ検索の基盤障害を「記憶を忘れた」として学習させない。検索不能は計算上の欠落として記録し、利用可能な局所記憶で判断を継続するか、判断を保留する。

## R-007 知覚の境界

WorldBridgeは、本人用のObservationと、実験者用のWorldAuditを別schema・別RPC・別access roleに分ける。

### 本人用Observationの初期設定

- 視覚は向きに沿った水平100度・垂直70度、最大32ブロックを探索開始値とする。人間の視野の再現値ではない。
- 対象のbbox上の複数点へ遮蔽判定を行い、光量などの可視条件も同じserver revisionで評価する。対象を一部見たことと全体の詳細が分かることを分ける。
- 身体・所持品は本人の状態として渡す。PerceptionFrame.own_inventoryはInventoryStateによる本人の絶対所持品状態とし、差分欠測時にも再取得できる。他人のinventoryや内部資源は、その人の外見・行動・発言などから分かる範囲を超えて渡さない。
- 収納内容は開いた時にInventorySnapshotとして観測し、閉じてからの他者による変更を自動同期しない。visibility=open_containerの状態を本人のown_inventoryへ混ぜない。以前見た内容にはlast_seenを付ける。
- PUBLIC_CHATは、人間参加者にも公開された同じチャンネルを入力にする。LOCAL_SPEECHを独自実装するなら別種とし、距離や遮蔽の規則を定義する。個人宛ての情報は宛先が本人のものだけを渡す。
- 音は位置の確定度・種類・聞こえた時刻を持つ。soundとlocal_speechのperceived_locationにはPerceivedLocationを用い、位置不明を正解座標で埋めない。音だけで発生源の全属性や意図を知った扱いにしない。
- 未観測はUNKNOWNとして保持する。空間が空であることや、相手がそこにいないことと同一視しない。
- 実際の接触・衝突・身体の速度などの自己感覚は渡せる。全方向の遠距離探索を身体感覚という名前で迂回提供しない。

物理的に得られる観測集合を確定した後、Coreのattention条件に従って処理する対象や詳細を選ぶ。注意によって見落とした項目も、本人の記憶へ自動で全文保存する仕様にはしない。実験者側では、何が知覚可能で何が選択されたかを比較できるようにする。

### 経路探索からの情報漏れを防ぐ

Coreの入力を絞っても、botの経路探索が受信済みchunkの全量を利用すると、未観測地形の知識が行動に現れる。したがって、経路計画も本人が観測して作ったKnownMapと現在の観測のみを読む。Azaleaの既存pathfinderをそのまま利用してこの条件を満たすとは仮定しない。

KnownMapは観測時刻と根拠を持ち、古い地形は変わっている可能性を許す。未観測の近道は候補に入れない。実行時の接触による停止は可能だが、その情報で見えない遠方の地形まで更新しない。

## R-008 イベント契約

外部JSONの時刻は整数msまたは整数tick、counterは0〜9,007,199,254,740,991の整数とする。内部実装でuint64を用いても、JSON境界ではschemaの範囲を超えない。IDはschemaに定義されたpatternに従う一意な識別文字列、digestはsha256:に64桁hexを続ける形式とする。

### 共通の構造

| JSON定義 | 正本field | 意味 |
|---|---|---|
| Identity | agent_id、branch_id、run_id | 個体、生活史の分岐、今回の起動 |
| SourceStream | source_id、source_boot_id、source_seq | 送信元、送信元の起動世代、連番 |
| Clock | world_id、world_epoch、world_boot_id、game_tick、world_sim_time_ms、core_step、sim_time_ms、received_at | 世界の識別・時間とAIの論理時間 |
| StateRef | agent_id、branch_id、state_revision、writer_epoch、model_bundle_id、config_digest | 計算の基になった確定状態 |
| BlobRef | artifact_id、digest、byte_length、media_type、schema_id、schema_digest | 不変artifactへの検証可能な参照 |

外部recordにはschema_version、kind、record_idを持たせる。sourceのSourceStreamとclockの世界識別子は、受領元の実際の接続情報と照合する。record_idを重複排除と因果参照のキーにも使い、独立したevent_idという外部fieldは作らない。

Provenance.kindはobserved / asserted / inferred / simulated / recalled / reflected / operator_interventionを用いる。本人の言語報告に用いる自己推定はVerbalReportViewの型で区別し、管理用WorldAuditを通常のobservedへ自動変換しない。

### PerceptionFrame

    schema_version, kind, record_id
    identity, source, clock
    sensor_sequence
    body
    own_inventory
    entities
    visible_cells
    audible_event_refs
    perception_policy_digest

sensor_sequenceはsensor frame内の連番であり、配送ストリームの正本cursorはsource.source_seqとする。再送・重複排除にsensor_sequence単独を使わない。

EntityObservationの位置はposition、location_quality、position_error_radius_blocksで表す。音の発生源を特定できない場合はlocation_quality=unknown、position=nullとし、実験用の正解座標で埋めない。推定位置にはestimatedと誤差範囲を付ける。

### InventoryStateとInventorySnapshot

InventoryStateの正本fieldはinventory_id、owner_ref、revision、visibility、observed_complete、slots、slot_layout_idである。各InventorySlotはslot_id、item_ref、quantity、component_digestを持つ。空slotはitem_ref=null、quantity=0、component_digest=nullと明示する。observed_complete=trueを発行する場合はslot_layout_idが定める全slotを一意に含め、欠けたslotを空と推測して補わない。

本人の所持品はPerceptionFrame.own_inventoryで届ける。差分の取り逃し後、再接続時、UNKNOWN操作の照合時には、独立したInventorySnapshotを取得できる。InventorySnapshotの正本fieldはschema_version、kind、record_id、identity、source、clock、inventory、perception_policy_digestである。inventoryはInventoryStateを参照する。本人用はvisibility=own_body、開いて実際に観測した収納用はopen_containerとし、観測したclockとrevisionを保持する。

絶対状態は観測時点の資源残量を再同期するために用いる。差分が欠けていた期間の出来事や、どの相手が何をしたかを復元した体験には変換しない。observed_complete=falseの部分状態では未記載slotを未観測として保持する。

### DiscreteObservation

発言、損傷、inventory変更、観測したblock変更、身体の死亡・再出現、音などは、frameに付属する文章配列ではなく、独立したrecord_idとSourceStreamを持つDiscreteObservationとして保存する。payload.typeは05_contracts.schema.jsonで定義された型だけを用いる。

他者の発言はSpeechClaimとして保持し、verification_status=unverifiedを維持する。「その発言を聞いた」という観測と、発言内容が外部事実として確認されたことは分ける。PerceptionFrame.audible_event_refsは、該当する離散recordを参照する。

payload.typeがsoundまたはlocal_speechの場合、payload.perceived_locationはPerceivedLocationで表す。location_quality=unknownならpositionとposition_error_radius_blocksはnullとする。observedまたはestimatedなら位置と非負の誤差範囲を持たせる。位置の推定精度と、音の内容を聞き取れたconfidenceは別に扱う。

### ObservationGap

    schema_version, kind, record_id
    identity, source, clock
    last_observed_game_tick, last_observed_sim_time_ms
    last_observed_clock
    last_confirmed_source, first_available_source
    reason
    unobserved_events_imported_as_experience = false

last_observed_sim_time_msは、直前のClock.sim_time_ms、すなわちAI論理時間を指す。世界側の前後差はlast_observed_clock.world_sim_time_msと現在のclock.world_sim_time_msから分かる。送信元が再起動していれば、前後のsource_boot_idが異なることも保存する。

欠落区間はそれ自体を記録する。推測で補う場合もinferred/simulatedを維持し、過去に観測済みだったことにしない。

## R-009 受領順序・重複・遅延イベント

離散イベントは送信側journalへ保存し、Coordinatorの永続化ACKを得るまで保持する。受領ACKはDB確定後に返す。再接続時は最後に確定したSourceStream cursorと世界識別の組から再送する。再起動後のsource_seqだけを以前のcursorと比較しない。

重複排除キーは(world_id, world_epoch, world_boot_id, source_id, source_boot_id, source_seq)の完全な組とする。外部record_idと受領時に計算したpayload digestも保存し、同じキーで異なるpayloadが来た場合は整合性エラーとして隔離する。

視覚の連続frameは再送可能な期間を設けるが、同じ時刻の細かな動きをいつまでもキューに積まない。圧縮や最新frameへの置換をする場合は、欠落範囲を明示する。損傷、発言、物の譲渡、作業結果などの離散イベントを、frameの間引きで捨てない。

LIVEのCoreは受領済みイベントにingest_seqを付け、各cycleの入力一覧を確定する。過去の時刻を持つイベントが遅れて来ても、確定済みの内面を遡って書き換えない。次cycleで「過去の出来事について今得た情報」として処理し、発生時刻と取得時刻を両方保持する。

研究用再生では、記録済みのcycle-input一覧を用いる。ネットワークの到着タイミングを変えて同じ実験を名乗らない。

## R-010 Coreの単一更新者と確定手順

Coordinatorはagent_id/branch_idごとの状態確定権を持つ。StateStoreのagent_heads行を所有し、writer_epochで古い実行者を識別する。

cycle開始時に前回のstate_revision Rと、今回処理する入力・worker結果の一覧を固定する。CoreEngineは読み取り可能なスナップショットから次状態を計算し、次を返す。

    next_state
    state_delta_or_full_frame
    generated_memory_updates
    proposed_actions
    proposed_worker_tasks
    numeric_trace
    consumed_input_ids
    applied_model_digests

Coordinatorは一つのDB transactionで以下を確定する。

1. 現在のwriter_epochとstate_revision=Rを確認する。
2. next_stateとstate frameまたは完全な復元可能deltaを記録する。2,048次元latentは毎commitの値を保存し、それ以外の個体固有状態は完全値または復元可能deltaと不変参照を保存する。Workspaceのslot・pass・実際の利用経路、MinimalSelfModelの予測/照合、learned_weights/history salience、SignificanceRecord、言語報告viewも含む。記憶・重み・schema等の参照先は版とdigestで固定する。
3. consumed_input_idsとworker結果の適用済み印を付ける。
4. 記憶・学習状態と経験信用台帳の更新を記録する。新規信用の適用と、対応する重要さ・長期比重の更新を同じ取引へ束縛する。再起動や再計算で二重学習しない。
5. 新しいaction/taskを送信待ちoutboxへ書く。
6. state_revisionをR+1へ進める。

DB確定後にだけoutboxを配送する。操作leaseの延長も、直近の正常なdurable commitに基づく。計算後・確定前に停止した場合、外部への新しい操作は発生していない。確定後・配送前に停止した場合、outboxから同じIDを再配送できる。

CoreEngineは再計算時に外部RPCを直接呼ばない。外部結果は記録された入力として受け取る。Coreの副作用はCoordinatorを経由する。

初期は単一writerを運用し、自動で複数leaderを立てるHA構成を必須にしない。再起動時はDBロックとwriter_epochを再取得し、Gatewayが新epochを認めてから操作する。Gatewayは旧epochの操作を拒否する。単にプロセスが一つのつもりという運用だけに依存しない。

## R-011 ワーカー契約と役割別の参照範囲

### WorkerTask

    schema_version, kind, record_id
    identity, source, state, clock
    task_id, attempt_id
    embodiment_epoch, goal_epoch, cancellation_generation
    expected_output_schema_id, expected_output_schema_digest
    task_type, input_scope
    inputs: BlobRef[]
    read_set: ReadDependency[]
    budget_ms, valid_until_sim_time_ms
    model_artifact_id
    max_candidates, rng_seed

### WorkerResult

    schema_version, kind, record_id
    identity, source
    task_id, attempt_id
    based_on: StateRef
    embodiment_epoch, goal_epoch, cancellation_generation
    read_set: ReadDependency[]
    status
    outputs: BlobRef[]
    provenance
    model_artifact_id
    elapsed_ms, error_code

task_idは論理的な仕事、attempt_idは一度の実行を指す。attempt_idは依頼前にCoordinatorが発行・保存し、結果が同じ値を返す。結果statusはproposed / cancelled / failedの3種類とし、期限超過の扱いは台帳の取消し/失敗理由に記録する。proposedは採用済みという意味ではない。

state.state_revisionとbased_on.state_revisionは「どの状態を基に計算したか」を示し、現在版との完全一致を常に要求しない。10Hzで更新しているため、仕事ごとのread_set、goal_epoch、embodiment_epoch、cancellation_generation、期限で適用可能性を判定する。

結果のread_setを元taskと照合する。workerの自己申告で依存条件を減らせない。model_artifact_idは不変のモデルartifactとdigestへ解決できる登録情報であり、同じIDのまま重みを差し替えない。

CoordinatorはoutputsのBlobRef.digestを確認し、内容を元taskのexpected_output_schema_idとexpected_output_schema_digestで検証する。workerが書いたBlobRef.schema_idだけでは形式を承認しない。型付き結果blobの内部定義は、対応する計算結果schemaを正本とする。

| worker / task_type | 渡すもの | 戻すもの | 持たせない権限 |
|---|---|---|---|
| MemorySearch / memory_search | 検索条件、検索に作用するCoreの限定表現、許された記憶範囲 | 記憶ID、関連度、根拠 | 記憶の事実を書き換える |
| Rollout / forecast | 必要なlatent・身体・価値・対象状態の不変snapshot | 未来の候補、結果分布、確信度 | 世界操作、実体験への登録 |
| PlanProposer / propose_plan | 選択されたbeliefと行動可能性 | 計画候補と依存する根拠 | 計画の直接実行 |
| Language / verbalize | 発話意図、verbal_report_view、選択された記憶と知覚 | 文章候補と参照した根拠 | 全Core状態の自由な閲覧、発話の直接送信 |
| Reflection / reflect | 対象の経験ID、当時と現在の限定された言語報告view | 再解釈候補と由来 | 過去ログの上書き、推測の実経験化 |
| Learner / learn_head | 指定した学習bufferとbase model | 新しい不変重み、更新指標、評価結果 | active重みを直接入れ替える |

workerは自分の入力に含まれる部分だけを読む。ObserverAPI用の完全な監査状態は渡さない。

## R-012 古い計算結果の扱い

| 結果種別 | 採用判定 |
|---|---|
| 記憶検索 | 記憶が削除・修正されていないか確認し、現在の状態で順位と利用を再評価 |
| 予測分岐 | goal_epoch、対象、モデル版、期限を確認。直接行動にはせず現在の判断へ候補として投入 |
| 発話案 | 発話意図のIDと世代、宛先、根拠の状態、期限が有効な場合だけ再評価して送信 |
| Reflection | 対象経験が存在するか確認し、新しい解釈として追加。古い状態を変更しない |
| 学習済み重み | base_parameter_bundle_ref.digestが一致すること、事前評価が通ったことを確認しcycle境界で昇格 |

結果の受領・採用・不採用は別イベントにする。期限超過や意図変更の結果は保存できるが、無言で現在の状態へ反映しない。

結果の到着順に状態を任意変更しない。同じcycleに採用する結果を固定し、仕事の種類・依存関係・task_idで決まる順序で評価する。再生時にはその一覧と順序を再利用する。

gRPCの期限だけではアプリケーション側の処理が必ず直ちに終了するわけではないため、workerは取消しを確認し、生成やbatchの切れ目で止める。止まりきらず返った結果も、Coordinator側の世代と期限で無効化する。[S1]

## R-013 仕事の割当と計算予算

初期の優先順位は、身体操作、Core cycle、現在の対話/行動判断、探索分岐、記憶整理/学習の順に置く。

初期の同時実行上限は、1個体あたり言語生成1件、予測分岐4件、背景整理1件とする。機器性能に対する最適値ではなく、無制限の仕事生成を防ぎ、計測可能にする開始値である。

同じGPUを使う場合はworkerが空き資源を広告し、dispatcherがadmissionを行う。締切が来たからといってGPU kernelを必ず即座に中断できるとは約束しない。身体操作とCoreの重要な進行を、巨大なLLM生成の終了待ちへ直結しない配置を要求する。

タスクのDB取得にFOR UPDATE SKIP LOCKEDを使う候補を置く。これはqueue用途での競合回避に限定する。PostgreSQL公式資料も、SKIP LOCKEDによる読み取りは一般用途の一貫したsnapshotには適さず、queue-like tableでの利用を例示している。[S11]

各RPCには残余budgetを指定する。別PCの絶対monotonic時刻をそのまま比較しない。gRPC公式資料に従い、期限を明示し、再試行で元の総予算を延ばさない。[S1]

計算タスクの再試行は同じtask_idでattempt_idを増やし、期限内で最大2回を初期値とする。最初に採用可能な結果を確定し、重複結果は記録だけにする。計算の再試行と、世界の副作用の再試行は別の規則で扱う。[S2]

## R-014 身体操作の契約

### ActionIntent

    schema_version, kind, record_id
    identity, source, state, clock
    action_id, parent_intent_id, step_id
    embodiment_epoch, goal_epoch
    lease_duration_ms, not_before_game_tick
    command: ActionCommand
    preconditions: ReadDependency[]
    expires_game_tick, command_ttl_ms
    goal_ref
    retry_policy = reconcile_before_retry

writerの世代はstate.writer_epoch、世界履歴はclock.world_epoch、ゲームサーバー起動世代はclock.world_boot_idを読む。同名の別トップレベルfieldを追加しない。

ActionCommand.typeはmove_to、look_at、interact、place_block、break_block、consume、transfer_item、take_item、craft、say、wait、rest、respawn、cancelとする。引数の型と必須項目は05_contracts.schema.jsonに従う。高水準の生活計画は複数stepへ分解し、各stepをaction_id/step_idと実際の結果で追跡する。

任意のサーバーコマンド、teleport、inventory強制設定を、通常の生活操作に含めない。サーバー内部hookを使う場合も、通常の距離、衝突、所持品、消費、クールダウン等のゲームルールを通す。

### Gatewayの実行前確認

- 現在のstate.writer_epoch、embodiment_epoch、goal_epochが一致する。
- action_idが新規か、同じpayloadの再配送である。
- 期限と操作leaseが有効である。
- 期待した世界の履歴世代と一致する。
- 実際の現在位置、対象、所持品等から前提条件が成立する。
- 同時に競合する別actionがない。

Gatewayは同じaction_idを受けても新しい副作用を作らず、既知の状態を返す。継続する操作のleaseは300msを初期値とし、Coordinatorが100msごとに更新する。leaseの失効時は、次の可能な操作境界で移動入力・使用入力を解除する。

身体操作は、事前に認めた短い操作を実行できる。Coreとの接続を失ったまま、長い新規の採掘・建築・会話を自律的に開始しない。既に始まった世界の物理現象まで取消せるとは保証しない。

### 死亡後の通常再出現

初期profileのbody_respawn_modeはnormal_client_requestとする。死亡観測をCoreが確定した時点で旧操作・leaseを無効化し、embodiment_epochを進める。Coordinatorのライフサイクル処理が、death_event_idと現在のdead_embodiment_epochを持つrespawn ActionIntentを同じ保存・outbox経路へ発行する。LLMの提案を待たない。Gatewayは本人の死亡が確認済みで、対応する死亡eventへの要求が未実行である場合だけ、通常クライアントと同じ再出現要求を送る。

生存中はrespawnを拒否し、死亡中は通常の移動・消費・建築等を拒否する。再出現結果が不明なら現在の身体を照合してから扱い、同じ死亡に対する要求を新IDで繰り返さない。body_respawn観測後、Coordinatorは新しい身体世代を確定し、位置・体力・所持品を絶対観測で再同期してから通常の行動を再開する。再出現できないサーバー条件ではpaused/recoveringとして理由を示す。Coreの個体ID、学習、記憶、人工身体の履歴は保持する。

## R-015 Actionの状態遷移と結果不明への対応

PROPOSEDとCOMMITTEDはCoordinator内部の台帳状態であり、ActionReceiptとして外部へ送らない。GatewayからのActionReceipt.statusはaccepted / running / succeeded / failed / cancelled / not_executed / unknownを使う。以下の表の大文字表記は状態の説明名であり、wire enumには変換して送る。

ActionReceiptはaction_id、step_id、writer_epoch、embodiment_epochを元のActionIntentと照合できる形で返す。再接続前のreceiptを現在の身体操作の結果として扱わない。

| 状態 | 意味 |
|---|---|
| PROPOSED | Coreが候補として作成した |
| COMMITTED | Coreの選択とoutboxが永続化された |
| ACCEPTED | Gatewayが台帳へ受領を保存した |
| RUNNING | 一つ以上の操作stepを開始した |
| SUCCEEDED | 実際の達成条件を確認した |
| FAILED | 未達成の理由が確認できた |
| CANCELLED | まだ未実行の部分を取消した |
| NOT_EXECUTED | 副作用を実行していないことを確認した |
| UNKNOWN | 副作用が生じたか確定できない |

Gatewayは離散的な副作用を送る前に、action_id/step_idと送信予定を記録する。送信直後・応答前に落ちた場合はUNKNOWNにする。通信の失敗だけでFAILEDと断定しない。

UNKNOWNの処理は以下を固定する。

1. 同じ副作用を自動で再送しない。
2. WorldBridgeのauditイベント、現在の本人の状態、操作台帳を照合する。
3. 自分の操作に帰属できる証拠があれば結果を確定する。
4. 他者の同時操作などで帰属不能なら、UNKNOWNを残し、その状態を前提として次の判断をする。
5. 結果不明を、無条件に成功・失敗・相手の裏切りとして学習しない。

消費・譲渡・取得のUNKNOWN照合では、InventorySnapshotまたは最新PerceptionFrame.own_inventoryを取得し、inventory_id、revision、slot_layout_id、各slotのitem_ref・quantity・component_digestを照合する。差分が欠けていても現在の本人の所持品を確定し直せる。ただし、残量が期待値と一致するだけではそのactionの成功を証明しない。他者の同時操作や別の消費を区別できなければstatus=unknownを維持する。

ActionReceipt.status=succeededには、当該actionへ帰属できるevidence_event_idsとresources_reconciled=trueを必要とする。status=unknownのresources_reconciledはfalseとする。監査用の全世界情報を使った実行基盤側の照合と、本人へ返せる知覚・操作結果は権限境界で分け、監査を通して得た他者の非公開所持品をCoreへ渡さない。

move_toやlook_atのように目標状態を更新する操作と、アイテムの譲渡・発話・消費・ブロック配置のような副作用を分ける。前者でも新しい接続世代で継続してよいか確認する。後者は結果不明のまま再送しない。

### 世界側のexactly-onceについての限界

CoreのDBとMinecraftの世界変更は、別の確定境界にある。副作用の実行とserver側のaction台帳への永続化が一体でなければ、両者の間の停止を完全には除去できない。

WorldBridgeへaction_idを伝える拡張と、同じゲームtickでの検証・変更・結果記録を追加することは有力な改善案である。ただし、それだけでディスク障害やworld保存をまたぐ原子的な確定が完成したとは扱わない。通常のMinecraft packetだけの実装では、この保証を宣言しない。

初期の受入条件は、障害注入で同じ副作用が重複しないことと、不明な結果がUNKNOWNとして明示されることである。結果の完全な一意確定を必要とする実験では、そのためのserver側journalとcheckpoint整合性を追加の必須条件にする。

## R-016 StateStoreの最小テーブル

| テーブル | 主キー・制約 | 主な内容 |
|---|---|---|
| agent_heads | agent_id + branch_id | state_revision、writer_epoch、current_state参照、status |
| input_journal | record_id、世界とSourceStreamの一意tuple | payload、由来、発生・受領時刻、処理済みcycle |
| core_frames | agent_id + branch + state_revision | full stateまたは復元可能delta、input一覧、数値、model digest |
| domain_revisions | object_id | 対人期待、目的、記憶、SignificanceRecord、価値形成等の個別revision |
| experience_credit_ledger | agent/branch + canonical evidence key + axis | Outcomeの信用済み軸、訂正と追補、根拠の重複照合。件数はoutcome ID単位で一度だけ計上 |
| hypothesis_assessments | assessment ID | 介入条件、比較結果、代替説明、限界。主観的経験の判定はnot_determined |
| task_ledger | task_id | kind、依存、期限、status、attempt、result参照 |
| result_journal | record_id（WorkerResult） | 内容、受領時刻、採用/不採用理由 |
| action_ledger | action_id + step_id | 意図、payload digest、実行状態、結果、UNKNOWN照合記録 |
| outbound_messages | message_id | task/action/ACK等の永続outbox |
| checkpoint_manifest | checkpoint_id | world/Core/blobの対応、整合性水準、COMMITTED状態 |
| blob_index | digest | size、format、schema、場所、検証状態 |
| trace_annotations | annotation_id | 対象frame、実験者の解釈。原データを変更しない |

状態版の比較と一意制約をDBで実施する。PostgreSQLのtransaction isolationを利用するが、Serializableと指定しただけで外部のMinecraft操作まで同じtransactionに入るわけではない。[S3]

初期の個体状態transactionはREAD COMMITTEDを用い、agent_headsの行ロックとrevision/epochの比較更新で直列化する。読み出した記憶・モデルは不変revisionに固定する。別writerが同じ個体を更新することを、偶然の処理順序で防ぐ設計にはしない。複数個体間のDB制約を後から追加するときは、その範囲のisolationを改めて設計する。

blobは一時名に書き、fsync相当の永続化、digest確認、名前の確定を終えてからDBに参照を確定する。参照されない中間blobは後で回収できる。DBが存在しないblobを指す状態を完成checkpointにしない。

## R-017 数値記録と再生

Coreの初期latent 2,048個を、非更新群の保持値も含めfloat32で10Hz記録すると、latentだけで約7.08GB/日になる（2,048×4×10×86,400＝7,077,888,000バイト、十進表記）。その他の状態、対象、記憶、候補、重みは別に加算する。v2のWorkspaceは既存内容への参照を共有し、巨大な独立テンソルを自動増設しないが、slot・利用trace・自己モデル・重要さの記録容量は別途必要である。圧縮率を根拠なく見込まない。

初期の2,048次元では、全latent frameを毎cycle残す方針にする。Parquetへ移す前の直近データはDBのcore_framesなどの永続journalへ残し、転記失敗で抜けないようにする。Parquetの60秒chunkを初期候補とし、時間とrevision範囲・schema・digestで索引する。

値の閲覧だけなら当時の保存値を表示する。因果の再生では記録した入力とworker結果を同じ順序で再投入する。モデルを新たに実行する場合は、別の再実験IDを付ける。

同じseedだけで異なるGPU・ライブラリ版の完全一致は要求しない。保存値の一致と、新規実行での許容誤差・行動統計を別の合格条件にする。機器条件とモデル版は必ず記録する。

## R-018 Core checkpointと世界を含むcheckpoint

### Core checkpoint

60秒ごと、計画停止前、学習済み重みの昇格前後を初期の作成機会とする。含めるものは、Core状態、active target、記憶索引のsnapshot参照、価値・予測器、active model digest、乱数状態、適用済み入力watermark、未処理入力、実行中action、タスク状態、KnownMap、時刻情報、およびlatent各群の最終更新AI時刻と経過時間である。v2ではWorkspaceの内容とpass利用trace、MinimalSelfModelの照合待ち予測、value_formationのprior/learned_weights/history salienceと更新時計、信用済み根拠、SignificanceRecord、verbal_report_viewをCoreStructuredStateと参照閉包に含める。

CoreSnapshot.runtime_stateは05_contracts.schema.jsonのRuntimeStateを満たす不変blobを指す。その中にsource_cursors、input_journal_ref、task_ledger_ref、action_ledger_ref、result_journal_ref、known_map_ref、未処理ingest sequence、pending result、writer/embodiment/goal epoch、blob_closure_refsを保持する。pending_tasks/pending_actionsのID配列だけを保存して復元可能としない。

CoreSnapshot.applied_event_sequenceはCoordinator内の単一ingest_seqを指す。送信元ごとの再受領cursorはRuntimeState.source_cursorsに保持し、対応するworld_id/world_epoch/world_boot_idとの組を入力journalで照合する。Snapshotが参照する記憶索引の対象record、モデル、台帳、入力、結果、KnownMapまで参照閉包が永続化されていることを確認する。

Checkpoint作成中に新しい学習モデルを昇格させない。大きなデータは不変blobとして準備し、最後にmanifestをDBでCOMMITTEDにする。COMMITTEDはDB内部の保存完了状態であり、05のCheckpointManifest recordはこの状態になった後だけ公開する。

### 実験世界のcoherent checkpoint

世界とAIの同じ時点へ戻す必要がある比較実験では、専用の実験worldで以下を実施する。

1. 新しいaction発行を止め、実行中actionを完了・取消し・UNKNOWNのいずれかに整理する。
2. WorldBridgeが指定tick境界Tで世界変更を停止する。参加者の入力は停止中に世界へ適用しない。
3. Tまでの観測journalを確定し、Coreが対応する入力を消費する。
4. 世界、entity、player inventory、ゲーム時間、server乱数、WorldBridge journal/台帳を保存する。
5. 同じ境界のCore checkpointを保存する。
6. すべてのdigestとwatermarkを対応づけ、未解決のUNKNOWNが0件であることを確認してmanifestをCOMMITTEDにする。
7. 世界の進行を再開する。

この機能が候補サーバーの既存機能だけで成立するとは仮定しない。必要な拡張として設計・検証する。保存時間が短いという性能保証もまだない。

照合後もUNKNOWNが残る場合は、完全復元可能なcoherent checkpointの確定を中止する。Core状態は非coherentの観測境界として保存できるが、restores_world_and_core_exactly=falseを必須とし、完全な世界巻戻しに使用しない。DB上の保存完了と、世界を含む完全復元可能性を別の条件として扱う。

### 人が生活しているLIVE世界

共有worldを止めたり過去へ戻したりする操作は、全参加者に影響する。通常のAI停止では世界を止めず、AIの操作を終了してCoreを保存・切断する。復帰時は今の世界と再同期し、欠落区間を記録する。

LIVE中のCore checkpointを、世界も含む完全再現checkpointと表示しない。世界を含む厳密保存をLIVEで実行する場合は、運用者の明示した実施枠とserver側機能が必要である。今回の設計作成では実行しない。

## R-019 故障時の動作

| 故障 | 動作 |
|---|---|
| 予測・言語workerの停止 | taskを失敗/期限切れにし、Coreは利用可能な入力で継続。人格のリセットなし |
| Coordinatorの停止 | lease失効でGatewayが新規操作を止める。再起動後にDBと台帳から再開 |
| DB切断 | 新しい状態・副作用を確定しない。操作leaseを終了し、記録不能区間を明示 |
| Gateway切断 | pending actionをUNKNOWN/未送信に区分。再接続で旧embodiment_epochの命令を拒否 |
| ゲームサーバー停止 | 論理時間を停止。再開後にworld historyと現在の身体を照合 |
| model blob不足・破損 | そのモデルをactiveにしない。既存の検証済みactiveモデルを維持するか停止 |
| 数値ログ領域不足 | 黙って記録を省略せず、背景処理抑制・計画停止。記録欠落を完全観測と扱わない |
| Core計算が継続的に遅い | 背景処理を抑制、プロファイル記録、必要なら同期再開。遅さを感情として加算しない |

低水準の回避や入力解除は、本人の高次判断を代行して新しい長期目標を立てる機能ではない。実際にどの身体操作が行われたかは、再開後もaction結果として残す。

## R-020 Minecraft基盤の採用条件

PumpkinとAzaleaは仮選定である。公式資料ではPumpkinは開発中であり、Azaleaにも未完成部分や変更の可能性が記載されている。[S6][S7]

対象版・commitを揃えた上で、以下を結合試験の受入条件にする。

1. Java版の人間参加者2名とbot1体が同じworldへ接続する。
2. 移動、衝突、視線、inventory、食事、物の譲渡、建築、クラフト、身体変化が実行・観測できる。
3. 本人用観測と管理auditが分離している。
4. pathfinderが未観測chunkを参照しない。
5. actionのcancel、接続断、UNKNOWN、再照合を試験できる。
6. 世界とCoreのcheckpointを実験worldで対応づけられる。
7. 再接続、保存、server再起動でも、個体の記憶と世界のhistory epochが照合できる。

候補基盤が満たさない項目は、必要な拡張とその工数として記録する。ライブラリ名だけで実装済みとは扱わない。

## R-021 分散構成の受入試験

| 試験 | 入力条件 | 合格条件 |
|---|---|---|
| 重複観測 | 同じsource_seqを複数回配送 | 一度だけCoreへ適用、重複の記録あり |
| 順序逆転 | 古いgame_tickのイベントを遅延配送 | 過去frameを上書きせず、取得時刻付きで後から処理 |
| 古い発話案 | 依頼中に意図と宛先を変更 | 旧意図の発話が送信されない |
| ワーカー再実行 | 同じtaskを2workerが計算 | 一度だけ結果採用、重複で二重学習しない |
| Core再起動 | DB確定の前後で強制停止 | 未確定actionが送られず、確定outboxは同じIDで配送 |
| action送信中断 | 副作用送信直前/直後で停止 | UNKNOWNを含め状態が明示され、無条件再送なし |
| writer重複 | 旧controllerを残して新epoch起動 | 旧epochからの状態・操作確定が拒否される |
| 未観測地形 | 見えない地形だけを変更 | 取得前の経路・行動に影響しない |
| 共有world復帰 | AI停止中に他者がworldを変更 | 世界を巻戻さず、現在の観測と欠落区間から再開 |
| 1台/複数台再生 | 同じcycle-inputと保存結果 | 保存結果再生でCoreの同一状態列。新規推論比較は別判定 |
| 並列性能 | 同じ計算量/期限/モデル | 遅延短縮と、期限内の探索増を別々に報告 |

受入試験は設計された項目であり、今回まだ実行していない。

## R-022 将来のCore分割条件

単一Coreホストが性能・memoryの限界に達したとき、状態依存グラフを測定し、結合の少ない群へ分割する。分割の判断は、計算時間の短縮が通信と同期待ちを上回り、同じ入力に対するモデルの意味を保てる場合に行う。

分割後も各状態領域に一つのwrite ownerを置く。高頻度のやり取りが必要な部分は同じGPU/hostへ寄せ、低頻度の更新は境界時刻付きmessageにする。MPI等の密な数値計算方式や、モデル並列を採るかは、その時点の依存関係と機器で判断する。

この仕様は「Coreは永久に一台」と固定しない。一方、初期から全内部stateをRPCへ細分化する義務も置かない。

## R-023 v1からv2への移行

v1ログの記録再生はv1のschema registry、設定、モデルで行う。v2の意味へ読み替えて同じrevisionの続きを装わない。移行する場合は新しいbranchを作り、元checkpoint、schema/model/config digest、変換規則、未初期化の項目をmigration manifestに保存する。

旧固定比重を「本人が学習した重要さ」として取り込まない。新しいpriorは一様、history salienceと信用件数は未形成の初期値から始める。旧経験を再学習資料へ使う場合は明示した移行処理として由来・測定互換性・重複を検証し、実時間の新しい出来事として数えない。WorkspaceとMinimalSelfModelの校正状態は未資格から開始し、変換できない状態を架空の値で埋めない。

LIVE世界は移行のために巻き戻さない。操作leaseと未確定actionを照合し、通常の停止・再同期の境界で新branchへ束縛する。移行による行動差は、新しいモデル・規則の効果として記録する。

## 参考一次資料

本書の[S1]等は、同梱の13_sources.mdの共通参照番号を使う。gRPC、PostgreSQL、Parquet、Minecraft基盤の機能に関する資料であり、本システムの実装・互換性・性能を検証した証拠ではない。
