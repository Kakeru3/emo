# 本人が受け取る鐘の音を検査する（mc-hearing-reference 1）

D-T05ag-01、emotion-ai-2026-12-08-v2、R-007〜009、INT-001〜006、VAL-007 C01、GR-D01〜08 に沿った合成対照。**REFERENCE_ONLY、NOT_QUALIFIED、C01 は NOT_RUN**。検査対象は非接続の本人 App に届く音から v2 観測原文までの区間である。

## 入力と時計

Java 26.3、protocol 777、Azalea d9735f79bb9837503eb4e72af2090d8c1ed2aee7 を使う。Pumpkin 78a398a077bf4dbc74e42f718a9b042478a47a65 の bell.rs に合わせ、固定の BlockBellUse（registry 167、Reference の VarInt 168）、Blocks（4）、音量 2.0、pitch 1.0 を採る。位置を各軸 8 倍しゼロ方向に切り捨て、seed の 64 ビットを保持する。受信対象は play の ClientboundSound（ID 119）。AzBuf の往復、全消費、正規の本体 31 バイトを検査する。実物の鐘や鳴らした人物の存在を仮定しない。

毎回の新しい App で、本人の登録、送受信、宛先、全通番、排他読取時の queue 上端、独立に用意した身体、在庫、姿勢、通常権限を検査する。受信時計は SetTime の game_time 100、102、104。20 Hz、世界時刻は tick の 50 倍の ms、合成 UTC は 2026-12-21T00:00:00.000Z から 100 ms 刻み、core_step は 0、1、2。各音に受信時点の Clock を固定し、104 で frame を閉じる。発音時刻とサーバー共通 revision は未測定。

HearingResident の静止位置は (5.5,64,2.5)、目と耳の高さは 65.6。+Z 方向に 100° × 70°、最大 32 ブロック。本人が受けた地形と光から sight::view で可視面を求める。石の床は y=63、石壁は z=7、x=0〜15、y=64〜66。人物候補域 [4.25,64.1,8.1]〜[6.75,66.25,10.9] を volume_sight::classify で検査する。収納は (9,65,10)。収納へ向かう全線分は壁面で x が 5.5〜10、y が 65〜66 に収まる。収納を空気として扱わない。

## 聴取と公開範囲

受信格子 r/8 を一辺 4 の半開セルに分ける。原点は各軸 4 × floor(r/32)。耳から閉包の最遠隅まで 12 ブロック以内なら採用し、圏外なら正常に除外する。壁による消音は仮定しない。耳と同じセルでは unknown とし位置・半径は両方 null。それ以外は estimated で各軸の原点に 33/16 を加え、半径 4。受信格子との誤差二乗は最大 3267/256。bell の内容の confidence は両方 0.5。この独自規則の実際の可聴性と精度は未確認。

本人に渡すのは Bundle のみ。採用順に DiscreteObservation 各 1 件、最後に PerceptionFrame 1 件。受信した空の本人メニュー 46 枠を全て含む。entities の空配列は未列挙。hearing と vision は別の連番を持ち、frame は音の record_id を各 1 回順に参照する。cue と sight は局所的な根拠 ID。公開原文は生成時にオブジェクトの全キーを辞書順にし、配列順を維持した compact UTF-8 JSON とする。比較、ハッシュ、契約検査へは各原文をそのまま使う。方針の SHA-256 は `sha256:1a1b15f8515d2c278f84708a5be0f08d572db6a358691dbb24e8432313e1163f`。

管理側だけが Capture の原受信、主体照合、採否、公開参照の対応を保持する。verify はその証拠に戻って原文と参照を照合する。管理出力、ケース名、秘密の人物や収納、受信番号、監査値を本人の入力にしない。各窓の ID は独立で、別窓を同じ inbox に合流しない。受信上限 4096、採用音 64、可視面 4096、原文ごとに 1 MiB。未知の入力、欠測、送出、世代や身体の変化、上限超過などは窓全体を失効させる。32 件は後段の周期制限であり、この窓では 33〜64 件も保持する。

## 固定対照と判定

| 窓 | 差と期待 |
|---|---|
| S0〜S3 | 無音。人物のみ、閉じた収納内の個数のみ、両方の変更に対し S0 と全原文・全 hash が一致 |
| E0〜E3 | 同じ変更と同一の基準音 (5.5,65.5,9.5)。推定 1 音で各 E0 と一致 |
| Q1、Q2 | 同じセルの別座標と別 seed。いずれも E0 と一致 |
| U、F、D | 同一セルで位置不明、圏外で S0 と一致、隣のセルで推定 x が E0 より 4 増える |
| V | S0 の手前 (5,65,7) だけ金ブロック。可視材質の差を確認。全面石壁の遮蔽判定からは除外 |
| T、J | T は 100 と 102 に同じ鐘。J は 100 に U と基準音を順に受ける |

人物変更時は別の Player を AddEntity で送り RotateHead も加える。収納の内容は管理側にだけ置く。追加試験で実型の Chest の非公開 NBT だけを変えた混入も比較する。実機で閉じた収納の内容が配送されるとは仮定しない。

管理側では 8 隅の列挙、壁・床との直接交点、固定の主体と時刻から期待原文を独立に組み立てる。成功時の管理 stdout は JSON 1 件。frames 16、sounds 12、estimated 10、unknown 2、matched 9 組、within_radius 10、sent 0 を実測照合する。各窓の record_hashes は音を順に並べ末尾が frame。error_squared_x256 は推定音の窓順・採用順、boundary は耳 x を +1/80、同値、−1/80 とした距離二乗の 6400 倍と採否。contracts の sha256 は今回の実検査器の digest。正例 28、重複キーなどの構文拒否 6、構文は受理される observed・半径 0・架空参照の意味拒否 3 を全て要求する。

## 実行と停止

親の直列管理。Linux の /proc/self/fd と /dev/stdin が必要。リポジトリ直下で固定 Rust 1.100.1 と nightly-2026-12-09 を使う。既存の有効化変数、DB・モデル接続先、余分な継承 FD を除き、オフライン、dev/test の debug=0、incremental=0 とする。以下は登録列のうち専用部分。ROOT_TARGET と PROBE_TARGET は親が確保した別々の私有絶対パス。登録された通常回帰、fmt、clippy も別途必要。

```sh
CARGO_TARGET_DIR="$ROOT_TARGET" EMO_REGISTERED_CARGO_TARGET="$ROOT_TARGET" cargo build --locked --offline -p emo-contracts --bin emo-contracts
CARGO_TARGET_DIR="$PROBE_TARGET" cargo +nightly-2026-12-09 test --manifest-path crates/minecraft-probe/Cargo.toml --locked --offline --lib --bin hearing-reference --test hearing --test volume_sight -- --nocapture --test-threads=1
CARGO_TARGET_DIR="$PROBE_TARGET" EMO_HEARING_CONTRACTS="$ROOT_TARGET/debug/emo-contracts" cargo +nightly-2026-12-09 run --manifest-path crates/minecraft-probe/Cargo.toml --locked --offline --bin hearing-reference -- verify
```

親は今回作成した通常ファイルの実パスと SHA-256 を別途照合する。検査器を信頼できる場合に限って実行する。CLI は開いた実体を保持し、実行前後に照合する。環境を消した子を 1 件ずつ record 用に起動し専用 pipe で渡す。子の応答・診断不一致、入出力異常、期限超過では回収して非 0 で終了する。専用試験は 600 秒、verify は 480 秒以内。中断時は親が処理群の停止と回収を確認し、未完了として対象とログを保存する。失敗を合格や無音に読み替えない。

実機二世界、観測間の未通知変更、WorldAudit の RPC 権限隔離、永続化・ACK・再送、Workspace・LLM・計画への全入力一致は後続。本人操作、ゲーム、通信、PG、学習、旧試行の利用はこの検査に含めない。旧経路、試行上限、資格、出生、LIVE 権限と正式判定は変更しない。
