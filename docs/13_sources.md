# 感情AI 詳細設計：参考資料と適用範囲

技術資料の初回確認：2026年12月7日。意識・情動研究の確認と設計改訂：2026年12月8日。公開資料は技術の機能・制約と、研究仮説の由来を確認するために使用した。最新資料を参照したことは、記載された最新版と本設計を接続・実行したことを意味しない。運用する版はqualification manifestで固定する。

| ID | 一次資料 | 設計へ適用した内容 |
|---|---|---|
| S1 | [gRPC — Deadlines](https://grpc.io/docs/guides/deadlines/) | 期限を明示する。残り時間の伝播と取消し後の処理停止を扱う |
| S2 | [gRPC — Retry](https://grpc.io/docs/guides/retry/) | RPCの再試行と、世界に与える外部効果の重複防止を別に設計する |
| S3 | [PostgreSQL — Transaction Isolation](https://www.postgresql.org/docs/current/transaction-iso.html) | DB内の分離・行更新と、アプリケーション側のrevision/epoch確認の役割を分ける |
| S4 | [JSON Schema — Draft 2020-12](https://json-schema.org/draft/2020-12/) | 型・範囲・条件付き制約の形式を採用。formatの注釈と検査の区別に対応する |
| S5 | [PyTorch — Reproducibility](https://docs.pytorch.org/docs/stable/notes/randomness.html) | 環境・版をまたぐ再計算の一致を無条件で保証しない。記録再生を別に設計する |
| S6 | [Pumpkin公式リポジトリ](https://github.com/Pumpkin-MC/Pumpkin) | RustのMinecraft server候補。開発中であることを踏まえ、必要な生活機能の適合試験を置く |
| S7 | [Azalea公式リポジトリ](https://github.com/azalea-rs/azalea) | RustのMinecraft bot/client候補。対応protocolと操作機能を実際のrevisionで検証する |
| S8 | [Apache Parquet — Overview](https://parquet.apache.org/docs/overview/) | 列指向の派生数値ログとして使用する。DB journalとは別の役割にする |
| S9 | [gRPC Rust公式リポジトリ](https://github.com/grpc/grpc-rust) | Rust側gRPC実装の候補を追跡する。具体的依存版は実装時に固定する |
| S10 | [gRPC — Python basics](https://grpc.io/docs/languages/python/basics/) | Python側のProtocol Buffers契約とclient/server生成の手順を確認する |
| S11 | [PostgreSQL — SELECT](https://www.postgresql.org/docs/current/sql-select.html) | queue取得に使うSKIP LOCKEDの役割と、一貫した一般snapshotとして使わない制約 |

## 情動・主観性に関する一次資料

| ID | 一次資料 | 設計に取り入れた問い | 推論の限界 |
|---|---|---|---|
| S12 | Anil K. Seth, 2013. [Interoceptive inference, emotion, and the embodied self](https://www.sciencedirect.com/science/article/pii/S1364661313002118). DOI: 10.1016/j.tics.2013.09.007 | 身体内部の信号を予測・調整する仕組みと情動・身体的な自己の関係。H-01/H-03の着想 | 理論的な提案。Minecraftの身体や本設計の数式が感じを生むという実証ではない |
| S13 | Mehdi Keramati and Boris Gutkin, 2014. [Homeostatic reinforcement learning for integrating reward collection and physiological stability](https://elifesciences.org/articles/04811). DOI: 10.7554/eLife.04811 | 身体の調整、予測、学習、行動選択を結ぶ計算モデル。身体を実際の制御へ結び付ける根拠 | 調整に適した行動を説明することと、主観的な感じを証明することは異なる |
| S14 | Patrick Butlin et al. [Identifying indicators of consciousness in AI systems](https://www.sciencedirect.com/science/article/pii/S1364661325002864). 2025年11月10日オンライン公開、2026年巻号。DOI: 10.1016/j.tics.2025.10.011 | 意識理論から指標を導き、AIの構造と作用を評価する方法。指標、理論、対象システムの範囲を明示 | 複数の指標を必要十分条件の一覧にできるとはしない。生物学的条件等の代替立場も残る |
| S15 | Anil K. Seth. [Conscious artificial intelligence and biological naturalism](https://doi.org/10.1017/S0140525X25000032). 2025年4月21日オンライン公開、2026年巻号 | 計算だけで意識が成立するという前提を問い、生物としての構成を重視する立場 | 生物学的な基質が絶対に必要と確定した実験結果ではない。本設計に対する競合仮説として保持 |
| S16 | Cogitate Consortium et al., 2025. [Adversarial testing of global neuronal workspace and integrated information theories of consciousness](https://www.nature.com/articles/s41586-025-08888-1). DOI: 10.1038/s41586-025-08888-1 | 理論間で事前に予測を定め、独立したデータで比較する研究設計 | 人間の視覚経験を対象とした研究であり、AIや情動の直接検証ではない。特定理論の採用だけで解決済みとしない |
| S17 | Kent C. Berridge, Terry E. Robinson and J. Wayne Aldridge, 2009. [Dissecting components of reward: ‘liking’, ‘wanting’, and learning](https://pmc.ncbi.nlm.nih.gov/articles/PMC2756052/). DOI: 10.1016/j.coph.2008.12.014 | 快反応、動機づけ、学習を分けて考える。utility、信用、候補状態、報告を分離する着想 | 生物の神経機構についての整理。報酬値や接近行動をそのまま主観的な快さと扱わない |
| S18 | Patrick Butlin et al., 2023. [Consciousness in Artificial Intelligence: Insights from the Science of Consciousness](https://arxiv.org/abs/2308.08708). arXiv:2308.08708 | 再帰処理、global workspace、高次の表象等から指標を整理した先行報告 | 2023年時点の報告。本プロジェクトや現在の全AIの主観性を判定した資料ではない |

これらの資料は同じ理論を主張していない。本設計はH-01〜H-04の着想と競合説明を並記し、採用した機構の具体的な因果的効果を試す。Workspaceという名前を付けただけでGlobal Workspace Theoryの指標を満たしたと認定せず、実際の利用・維持・相互作用を調べる。[S14][S18]

## 本設計自身の仮説

2048次元、3群の更新周期、身体の疲労式、8測定チャネル、一様priorと長期比重の更新式、16slot/2pass、最小自己モデルの実装、記憶検索枠、相手別Beta prior、学習率、42の試験基準は、このプロジェクト向けに置いた初期設計である。上記資料がこれらの心理学的な正しさや感情の成立を実証したとは扱わない。

研究上の主張を行う場合は、機構を具体化したうえで比較実験と介入結果に基づいて評価する。内部状態の大きさ、説明のしにくさ、人間に似た発話、単に状態が持続することだけを、主観的な感情の証明としない。

## プロジェクト内の継承元

- 前回提案 `emotion_ai_design_proposal_2026-12-07.md`：未解決点と初期方針の整理。本詳細版は別文書として具体化した。
- 既存思想文書 `artificial_soul_design_principles_immutable_v0_1_redesigned.md`：持続する個体とLLMの器官化という方向を参照。v2はCoreを制御の中核とし、主観の所在をCore単独に断定する解釈を採用しない。有限寿命等の過去の仕様も本文を上書きせず、今回のprofileとは適用範囲を分けた。

既存文書の内容は変更していない。今回の仮決定はD-001〜D-032、H-01〜H-04と各詳細節に記録した。改訂理由は15_hypotheses_and_revision.mdにまとめた。
