# Survival の転送前確認（mc-grounded-survival-setup v1）

開発用の新規ワールドで、普通の Survival アカウントを安全に配置できるかを調べる。配置と記録の検査が終わったら停止する。プレイヤーにコンソールを渡さず、行動指示、持ち物・効果の付与、回復、再出現、計測、DB 接続を行わない。

## 環境と呼び出し

Linux の同一ホストで、信頼できる私有の作業ディレクトリと実行ファイルを使う。他の利用者やサービスが接続しない環境に限る。外部通信を許可する必要はない。Java 26.3、protocol 777、Azalea d9735f79bb9837503eb4e72af2090d8c1ed2aee7、Pumpkin 78a398a077bf4dbc74e42f718a9b042478a47a65 を使用する。Pumpkin 実行ファイルの SHA-256 は `220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9`。親ワークスペースは Rust 1.100.1、この独立クレートは nightly-2026-12-09 と同梱のロックを使う。

このクレートで `cargo +nightly-2026-12-09 build --locked --offline --bins` を実行し、同じ出力先の `emo-minecraft-probe` と `grounded-survival` を一組として保存する。実機統合検査は `EMO_GROUNDED_PUMPKIN` に固定実行物、`EMO_GROUNDED_OUTPUT` にリポジトリ外の既存の私有親ディレクトリを指定し、`cargo +nightly-2026-12-09 test --locked --offline --test grounded_survival -- --ignored --nocapture --test-threads=1` で起動する。検査用のビルドにはそのビルドの読み取りコマンドを使う。

```text
grounded-survival prepare PUMPKIN NEW_DIRECTORY PORT solo
grounded-survival prepare PUMPKIN NEW_DIRECTORY PORT pair
grounded-survival obstruct PUMPKIN NEW_DIRECTORY PORT
grounded-survival read DIRECTORY SHA256
```

毎回別の新規ディレクトリを 0700 で作成する。ポートは 127.0.0.1 の未使用 TCP ポートに限る。起動ログと Linux の /proc でサーバーが待受ソケットを所有することを確認してから接続する。子の環境を消去し、HOME は試行内に閉じる。固定の fixture/pumpkin.toml（seed 1798626643491924375）の Java ポートだけを変更する。入力、起動用の設定、サーバーが既定値を補った設定を保存する。

新規の利用側バイナリは src/bin から `#[path = "../grounded_survival/mod.rs"] mod grounded_survival;` で取り込む。`Server::start(pumpkin, root, port, plan)?` に二つのパス、NonZeroU16 と Plan::Solo または Plan::Pair を渡す。呼び出し側が所有する稼働中の Server に対し、`let ready = server.prepare()?;` で入場前の確認を完結する。Ready は同じプロセス・世界・座席計画を独占する。直ちに `ready.place_and_close()?` で消費し、結果と外部保存用のダイジェストを受け取る。別の転送先の指定、複製、再起動後の再利用、記録からの復元はできない。陰性対照の Plan::Obstructed は専用の `server.obstruction_control()?` だけを使う。別用途へ採用する際は利用側で契約の版と互換性を確認する。

## 手順と時間制限

1. 起動は25秒、既存の status は6秒以内とし、正確な版を要求する。Overworld の forceload add 0 0 の肯定応答を待つ。読み込みは最長15秒、250ミリ秒ごとに最大60回。各照会は起動ごとに異なる識別子と連番を付ける。肯定応答後に `if loaded 8 199 3 run time query gametime` で確認する。
2. x と z が1から15までの y199 を一括で埋め、225ブロックの応答を要求する。solo は stone、pair は glowstone。GroundOne の (8,5)、pair ではさらに GroundTwo の (6,5) で y199 の素材、y200 と y201 の air を個別の if block と一意の say で照会する。全員の確認を終え、サーバー時刻を再取得するまで誰も起動しない。
3. obstruct は単独の床を設けた後に (8,201,5) へ oak_log を置き、設置応答を要求する。頭上の air が3秒以内に確認できず、さらに同じ位置で oak_log の肯定応答が得られた場合だけ、障害物による拒否として停止する。入場も転送も行わない。
4. 成功時は同じチャンクの初参加地点 (8,200,8) でも床と空気2段を確認し、サーバー時刻を測り、setworldspawn 8 200 8 を1回だけ実行する。肯定応答と時刻を確認し、保存エラーは拒否する。各人につき既存の fixture-hold を1回起動する。10秒以内に本人の join とクライアントの spawn を確認し、初期位置 (8.5,200,8.5) と offline UUID を照合する。1.25秒以上とサーバー tick の進行を確認して接地と位置を再検査し、GroundOne を (8.5,200,5.5)、GroundTwo を (6.5,200,5.5) に直接1回だけ移す。移動直後の位置と、同じ間隔を置いた後の位置・接地を確認してから次の人を入れる。全員の配置後も同じ間隔を置き、各人の Pos、OnGround、Health 20、空の Inventory、offline UUID をサーバー時刻に挟んで照合する。クライアントはスポーン後16秒待機し、起動から26秒以内に正常終了する。stderr では gateway spawned の後に、試験ビルドで出る理由なしの Azalea disconnect INFO を最大1行だけ許す。各人の正常終了、fixture_setup_session と離脱を照合し、15秒以内にサーバーを正常停止する。
5. 停止後の usercache と各 UUID の gzip NBT を再検査する。圧縮時・展開時ともに上限1 MiB。欠損・余分な末尾を拒否する。Overworld、同じ位置、接地、Survival、体力20、空の持ち物、死亡タイマー0、死亡地点なしを要求する。記録に残らない一瞬の負傷まで否定することはできない。

通常の単発照会は3秒以内。ホストの単調時計（開始からのマイクロ秒）、サーバーの tick、送出前のログ末尾、完全な応答行のバイト位置と観測時の末尾を区別する。要求間隔の空白は2秒以内、サーバー起動から停止まで120秒以内。欠落を検査する時間窓の終了には最大100ミリ秒のスケジューリング余裕を設ける。遅れた応答を次の照会へ繰り越さない。失敗時は以降の配置を止め、子を回収して理由・残存記録を保存する。同じ世界で再試行しない。強制終了による途中記録を完了扱いしない。

## 保管と読み取り

子プロセスには TZ=UTC0 を指定する。起動時の UTC と単調時計の対応を記録し、秒単位のサーバー時刻が観測区間と重なることを日付境界を含めて確認する。時刻取得とログ出力の差には5ミリ秒を見込む。クライアントごとに、スポーンの通知、サーバーでの離脱、プロセス終了を約10ミリ秒ごとに検査し、各事象の直前と確認時の幅が250ミリ秒を超えたら失敗とする。各人のスポーン後16秒と起動後26秒の制限を個別に検査する。stderr は本人の完了記録に SHA-256 を付け、INFO がある場合は UTC の年月日を含めて本人の待機終了から終了確認までに収まることを要求する。

停止時の全サーバーファイルと起動情報をまとめた SHA-256 を履歴にも記録する。サーバーの起動版、INFO と WARN の原本同士、level.dat の LastPlayed と停止時間帯を照合する。時刻だけでは試行を一意に識別できない。保存領域 r.0.0.pump は署名、座標、セクタの範囲と重複、圧縮フレーム先頭、対象チャンクの有無を検査する。圧縮したチャンク内部の全ブロックは復号せず、座席の材質は配置前にサーバーへ直接照会した結果に基づく。

起動ごとの原本は非公開とし、実行物・世界・記録を公開しない。終了コード0の成功時だけ receipt.json と receipt_sha256 を発行する。検証できた陰性対照は終了コード2、rejection.json と rejection_sha256 を使う。それ以外のエラーは終了コード1。SHA-256 はディレクトリ外に保管する。read は同じ実行物と外部ダイジェストで、ゲームや通信を起動せずに原本と手順を再検査し、同じ結果と終了コードを返す。未完了資料の修復はしない。ダイジェストは外部で保管後の変更を検出する。原本と外部ダイジェスト双方の管理者による全記録の捏造を排除する機構はない。

## 未移行の経路

gateway-trial の既定経路、actions、g02、hud-meal、hud-transfer の初回、continuous-hud、continuous-decision は、床を設置する前に y205 へ転送する手順が残る。地形や処理時間によっては準備中に落下、負傷、死亡、切断が起こり得る。G01 movement と G03 home-build は入場前に読み込みと床の応答を待つが、準備中に高所へ一度移す。resources は別手順を使う。これらの実装と判定は変更していない。従来の証拠、欠測、G06 の状態・資格・検査回数はそのままであり、再取得・再登録の根拠には使えない。
