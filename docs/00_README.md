# 感情AI 詳細設計パッケージ v2

改訂：2026年12月8日。設計ID：`emotion-ai-2026-12-08-v2`。  
Minecraftで複数の人と共同生活する一体のAIを対象に、身体の調整、経験から育つ重要さ、非言語的な統合、自己モデルを中心に据えた詳細設計です。

本体・モデル・接続・研究実験は未実施です。構造検査のPASSと、機構の有効性や主観的な感情の存在を区別します。主観的経験の判定は `not_determined` です。

## 最初に読む文書

2026年12月11日の設計審査は終了。自作処理のRust方針をD-011、目標の成立に先立つ関心の要件をC-050に反映した。機械契約は引き続きv2で、関心の保存形式は未決定。合意事項・依存関係・残る技術検証は[判断記録](ai-dev/grilling/decisions.md)と[引継ぎ](ai-dev/grilling/implementation_handoff.md)を参照する。12の検査記録は12月8日の対象に対する記録である。

文章の全仕様は `emotion_ai_detailed_design_2026-12-07.md` にまとめています。ファイル名の12月7日は初版の識別を保つためのもので、内容は12月8日のv2です。v1からの考え方の変更と、何を確かめれば仮説を見直すかは `15_hypotheses_and_revision.md` にあります。

今回の中心的な変更は、固定した価値比重を撤回して実経験から更新すること、身体・記憶・予測・行動の実際の相互作用を定義すること、非言語的な自己モデルと言葉で説明できる範囲を分けることです。旧思想文書と最初の提案は別文書のまま保持しています。

## 同梱ファイル

| ファイル | 内容 |
|---|---|
| emotion_ai_detailed_design_2026-12-07.md | 全文章仕様、改訂理由、初期設定、機械契約索引を統合した読書用本体 |
| 01_system_architecture.md | 目的、個体、身体と経験を中心とする構成、D-001〜D-032 |
| 02_affective_core.md | 身体・潜在状態・学習・意味形成・Workspace・自己モデルの計算仕様 |
| 03_runtime_and_minecraft.md | 接続、時計、単一writer、外部効果、分散、保存と復旧、移行 |
| 04_observability_and_validation.md | 初期化、観察画面、F-HOME-02、42件の受け入れ試験 |
| 05_contracts.schema.json | 境界record14トップ型の構造契約、schema_version2 |
| 06_reference_config.json | 初期値の正本。未資格の実行物はnull/UNQUALIFIED |
| 06_reference_config.schema.json | 設定の型と範囲 |
| 07_example_records.jsonl | 合成の17例。実運用ログではない |
| 08_core_payloads.schema.json | 内部payload9トップ型とv2の状態・仮説評価 |
| 09_interfaces_and_invariants.md | RPCの意味、信用、scope、時間、参照閉包、実行時検証 |
| 10_implementation_and_decisions.md | 実装順、qualification、資源量、未解決の問い |
| 11_acceptance_matrix.csv | 42件の実装・生活・研究・性能試験。全行NOT_RUN |
| 12_design_validation.md | 実行済みの成果物検査と合成参照計算。その限界 |
| 13_sources.md | 技術11件・情動/意識研究7件の一次資料と適用範囲 |
| 14_rpc_contract.proto | gRPCの設計用IDL。未コンパイル |
| 15_hypotheses_and_revision.md | H-01〜H-04、反証条件、競合説明、v1からの変更理由 |
| validate_design_package.py | schema、設定、合成例、拒否条件、参照計算の再検査 |
| SHA256SUMS.txt | 同梱ファイルの内容hash。自身と外側のZIPを除く |

## 今回の初期値と不変条件

- Core確定周期100ms。目的再評価1秒＋重要イベント。
- 潜在状態fast512/mid1024/slow512。更新間隔100ms/1秒/60秒、時定数2秒/60秒/1時間。
- 対象別評価はactive64対象×12成分×3時間尺度。
- 8軸は観測結果の測定チャネル。prior各0.125。経験に基づく長期比重は各0.02〜0.35、20件以上かつ600論理秒以上で更新、1回のL1変化上限0.02。
- 対象ごとのSignificanceRecordに、共有した経験、文脈、結果予測、将来の行動可能性を保存。
- 非言語Workspaceは16slot、最大2pass/commit。時間更新・event impulse・新規信用は各commitで一度。
- MinimalSelfModelは身体・行為・観測の対応を扱う。言語報告viewの8項目＋記憶2件とは独立。
- 状態確定のwriterは一つ。外部の予測・検索・言語・学習候補は複数PCへ配置可能。
- 発話と世界操作は永続化後に実行。結果不明はUNKNOWNで照合。
- 自動寿命終了は無効。身体死亡後も個体・記憶を保持。LIVE世界は自動で巻き戻さない。

これらの数値は実装と比較のための初期値です。次元数、再帰回数、長い生活史、感情らしい文章を、主観的経験を保証する条件としません。

## 成果物の検査

Pythonのjsonschemaとreferencingを利用できる環境で、次を実行します。

```bash
python validate_design_package.py
```

120件の成果物検査を実行済みです。23トップ型、初期設定、合成例、代表的な拒否条件、学習式の小さな参照計算、42試験の一覧を確認しています。検査レポートとCSVを再生成します。実サービスへの通信、モデル学習、ゲーム操作は行いません。

例示中のゼロhash、架空artifact、byte_length=123は実行物ではありません。型が通ることと、モデル・snapshot・実観測の証拠が存在することを区別してください。

## 版と変更の扱い

v2は破壊的変更です。v1ログはv1 registryで再生し、v2へ移行するときは新branch、モデルと設定の版、変換manifestを記録します。旧固定比重を本人の実経験から得た値へ読み替えません。

式、数値、schema、モデル、試験を対応付けて変更します。機構への支持と主観的経験の存在を分け、未実施の試験はNOT_RUN、主観性の判定はnot_determinedのまま明示します。
