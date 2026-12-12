# 計画停止と再観測 v1

D-T10q-01（設計文書の SHA-256 は `fbed6a5bcf2a1c3a96423918d1fe1ce04823232acdec7a426dbdebf8e838cd47`）。この手順を取得前に固定する。対象は一人の REFERENCE_ONLY の技術停止。C12 の限定証拠であり、正式な試験一覧、R-021、G06、P05、LIVE の判定は変えない。人の参加、他の試行のデータ・世界・資格、学習済みモデル、障害中の未解決操作は含めない。主観について判断しない。

## 一回の取得

Linux、nightly-2026-12-09、Azalea d9735f79bb9837503eb4e72af2090d8c1ed2aee7、Pumpkin 26.3/777（SHA-256 `220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9`）、PostgreSQL 17、同じソースの emo-contracts を使う。試験ごとに新規私有ワールド一つ、普通の HomeResident の接続二回。自動再取得・過去の試行からの補完はしない。

リポジトリのルートで実行する。環境変数 `EMO_C12_PUMPKIN` は固定実行物、`EMO_C12_PG_BIN` は initdb と postgres があるディレクトリ、`EMO_C12_OUTPUT` は checkout 外の私有保存先の親を指定する。出力先とビルド先は別にする。

```sh
umask 077
export CARGO_PROFILE_DEV_DEBUG=0
cargo build --locked --offline -p emo-contracts --bin emo-contracts
export EMO_C12_CONTRACTS="${CARGO_TARGET_DIR:-$PWD/target}/debug/emo-contracts"
m=crates/minecraft-probe/Cargo.toml
cargo +nightly-2026-12-09 test --manifest-path "$m" --locked --offline --bin planned-pause -- --nocapture
cargo +nightly-2026-12-09 test --manifest-path "$m" --locked --offline --test planned_pause -- --ignored --exact planned_pause_private_world --nocapture --test-threads=1
```

最後のコマンドだけが取得を開始する。1件実行、失敗0、無視0を確認する。必要な開発用の取得は、区別して同じ条件で事前登録し、最後のコマンドに代えて同じ test の `--no-run` で実行物を用意し、同じ debug ディレクトリの `planned-pause acquire development` を一度だけ実行する。実行条件、ハッシュ、ログ、失敗・中断を残す。試験版は `acquire integration`。同じ利用者の実行環境と親子プロセスを信頼し、所有者の悪意には耐えない。生データを公開しない。

1. 一度だけ作る0700ディレクトリの `evidence/registration.json` に試行区分、世界、世代、branch、二つの run、ポート、実行物、規則、seed 1798626643491924375、コマンド全文、期待する応答と期限を起動前に保存する。fixture/pumpkin.toml の Java 127.0.0.1 ポートだけを差し替える。専用 PG17 は新規 initdb、TCP 無効、0700 の短い Unix ソケット、fsync と同期 commit を有効にする。実効設定、サーバー PID と開始 ticks、ホスト起動 ID、時刻名前空間、listen socket 所有、startup と status の応答を入場前に保存する。実効設定はポートを戻して T05z と同じ SHA-256、tps = 20.0 を要求する。
2. 起動25秒、status 6秒、通常の console 応答3秒、入場10秒、接続ごと55秒、world 全体180秒を上限とする。各命令送信後のログ区間で完全な行、条件付きの一意な token と時刻を照合する。Overworld の 0 0 を forceload、8 199 3 の if loaded を250msごと最大60回、合計15秒以内で検査し、条件付きの gametime 照会で再確認。未応答ポーリングの終了確認は20ms以内の計測余裕を設ける。1 199 1 から 15 199 15 まで stone 225個。中央の足場、足と頭の air を調べ、8 201 11 に glowstone を置き、手前2セルと材質を照合する。時刻照会の間に setworldspawn 8 200 8 を成功させる。転送、権限付与、持ち物配布なし。
3. Core を別プロセスで起動し、`emo-minecraft-probe _home-audit-read PORT HomeResident` を専用の空ディレクトリで起動する。環境は HOME、EMO_HOME_SCOPE、EMO_HOME_WORLD のみ。入場と spawn、UUID と位置を確認し、1.25秒以上経って tick が進んでも位置 8.5/200/8.5、接地、体力20、空の所持品、UUID が一致することを console から独立に確認。本人の SetTime は接続前と受信後の gametime で挟む。本人と Core には console、予定の材質、採点結果を渡さない。接続ごとの標準出力は親が専用パイプから全行保存し、同じ標本の login_scene と read を一度だけ適用する。身体は監視済みの一つの login と絶対位置を要求し、観測終端まで欠落・接続エラー・追加補正を許さない。
4. 100ms 実稼働後の r1 に本人の現在値、可視面のエピソード、入力参照、信用台帳を確定。r2 は未決・新規操作ともゼロの paused。監督が DB の原本を読むまで切断しない。done の後にサーバーの離脱、通常子終了、Core 終了を確認する。両者の終了後に gametime、glowstone の現在確認、同じ位置を sea_lantern にする一回の setblock と材質確認、gametime を順に行う。最初の応答完了から最後の要求開始まで単調時計で2秒以上かつ厳密な tick 増加を要求し、DB の停止版までの全内容を再照合する。世界は停止も加速もしない。
5. 別 scope の合成対照は同じ停止・復帰・100ms 遷移と CreditLedger::commit を使う。合成した由来付きの結果19件と20件で第1軸に非一様な履歴を作る。599,000論理msで停止し、上記の実測停止を挟んで同じ時刻で復帰する。10回の実稼働中に最初の9回は更新0、600,000msで20件側だけ1回更新を要求。本人の履歴には取り込まない。
6. 新しい Core が保存済み原文と r2 までの全版を照合し、同じ個体・branch で writer を再取得する。新規接続で手順3を繰り返す。新しい session、embodiment、絶対在庫、身体、現在の可視面の整合後に復帰する。r3 は gap → raw → 在庫 → 知覚の順で、入力適用と現在値・記憶を同じ取引で確定。停止中の行為者、原因、変更時刻の経験を追加しない。再送の既存 ACK と同じ復帰結果、旧 writer の拒否、同一キーの変更を隔離して無適用であることを検査する。r4 は復帰後別途100msを待って進める。r1〜r3 の論理年齢は100ms、r4 は200ms。本人の信用と比重更新は全版で0。再観測を成果に数えない。

## 投影と再読

`projection.rs` のバイト列で規則を固定。本人の raw は改行込みの read 行。raw・inventory・perception は session ごとに別々の単一発行 stream で各 source_seq=1。gap は新 run の専用 stream。perception の sensor_sequence は source_seq に等しい。接続を越えて packet 番号の大小は比較しない。v2 PerceptionFrame と InventorySnapshot で同じ完全な46枠、同じ clock と identity を使い、見えたセルは raw の record_id を参照する。health、food、saturation は各20点で割る。hurt_recently は同一接続で本人が受けた被弾の記録に限る。空気は不明、未対応の音・他者の空の取得集合から不存在を推定しない。world_sim_time_ms は実効20Hzの確認後に本人の game_tick × 50、論理時刻は core_step × 100、UTC は監査用。ObservationGap は前後の知覚の全時計と source を結び、reason は planned_pause、未観測経験の取り込みは false に限る。

`receipt.json` は evidence 配下のファイル名と SHA-256 を固定する。変動する PG 稼働ファイルは含めず、実際の `pg/` と対象行の全内容・DB 固有 ID を保持する。ゲーム停止と PG17 停止後、外部ログへ出した SHA-256 と共に新規プロセスで再読する。後日の再読も同じビルドと環境を用いる。

```sh
"$bin/planned-pause" read "$root" "$external_sha256"
```

bin は取得時の debug ディレクトリ、root と external_sha256 は取得時の外部ログの値。read はゲームを起動しない。PG17 を読み取り専用設定で起動し、読取取引で原本の全版、journal、適用順、空の送信台帳、隔離を検査して停止する。world 保存と本人 NBT、usercache、commands と history.jsonl の順序、両方の時系列、クライアント原文、DB から再構成した状態を照合する。v2 の5文書は取得時と再読時に `emo-contracts record 'urn:emotion-ai:contracts:2026-12-08-v2#/$defs/ObservationGap' FILE` 等で同じバイトを検査する。外部 pin 不一致、旧接続、世代、入力交換、欠落、時計・在庫・視界・gap・信用・記憶の差替え、二重適用、終了前の変更、世界時刻停止を非公開のメモリ上の複製で検査する。出力は実測時間、tick、件数、変異拒否理由を含む。欠測、曖昧な応答、矛盾、期限超過、保存・検証失敗は非ゼロ終了とし、失敗理由と取得途中の原資料を保持する。ローカル Store 直結の限定実装で、全センサー、RPC、長時間性能、全 CoreSnapshot や世界の完全復元を保証しない。
