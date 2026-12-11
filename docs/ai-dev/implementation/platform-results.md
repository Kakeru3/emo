# 開発機での部分検証

対象日は2026-12-11。ローカルの実行記録とfixtureは `~/.local/state/emo-development/` に保存している。

| 対象 | 条件と結果 | 残る検証 |
|---|---|---|
| PostgreSQL | 17.12。専用のデータ領域とUnix socketで起動しSQL接続と停止を確認。ログは initdb.log と pg-server.log | 単一writer、故障注入、全状態復元、durable commitの遅延 |
| GPU学習 | GTX 1650、Burn 0.22.1、Rust 1.100.1、wgpuのDiscreteGpu(0)、f32。3つの2次元GRUが12/6/2回更新。maskの勾配は0.49999988と0、最初の重みの最大変化0.0049999207。新プロセスにモデルとAdamWを戻すと次の更新で108個の重みがbit一致。optimizerを初期化した対照では最大差0.0012788326 | 6時間系列中の再開、全損失、CPU/GPUの全出力の校正、性能、モデルの資格 |

GPU試験の固定Cargo.lockとソースは `experiments/gpu/`、チェック出力は `gpu-vulkan.log`。この環境ではVulkan loaderの検索パスが必要だった。GPU試験の作業ディレクトリで、loaderとNVIDIAドライバのライブラリをLD_LIBRARY_PATHに含め、同じ入力で以下を順に実行する。

```sh
cargo +1.100.1 run --locked -- write
cargo +1.100.1 run --locked -- resume
cargo +1.100.1 run --locked -- omit
```

## Minecraft実接続

2026-12-11、Pumpkin 78a398a077bf4dbc74e42f718a9b042478a47a65、Azalea d9735f79bb9837503eb4e72af2090d8c1ed2aee7 の上流ソースを固定した。前者をRust 1.100.1、後者をnightly-2026-12-09でビルドした。専用世界のローカルオフライン接続を使い、Java status応答で26.3/protocol 777を読み取った。上流testbotのログインをserver/client両端で観測した。続いて専用のRust試験で別個体EmoWalkがspawn後1秒前進し、水平zが−101.5から−97.18657400971405に変化した。切断後、新プロセスで同じ個体が再接続した位置はx/y/zすべて移動後と一致した。配置、譲渡、遮蔽、再出現、連続生活、外部操作のUNKNOWN照合、G01〜G06、TRAINED_COREは未検証。

試験ログは minecraft-server.log、minecraft-status.json、minecraft-client.log、minecraft-walk.log、minecraft-relogin.log。専用server設定と世界データは minecraft-test/、Rust試験は experiments/emo_walk.rs と experiments/minecraft-status.rs。
さらにserverを正常停止して同じ世界を再起動し、新しいAzaleaプロセスで同じ位置を読み取った。minecraft-cold-relogin.log に観測値を保存した。

## PostgreSQL再起動の確認

別の使い捨てクラスタでfsyncとdata_checksumsを有効にして入力・状態・操作を確定した。操作をclaimした後にpg_ctlで即時停止し、再起動ログでWALのredo完了を確認した。元の入力と状態をバイト比較し、未確定の送信結果がUNKNOWNのままで再claimが拒否されることを確認した。試したのはDBプロセスの停止で、ホストの停電やレプリカへの切り替えは未実施。[PostgreSQL 17のWAL設定](https://www.postgresql.org/docs/17/runtime-config-wal.html)・[pg_ctlの停止モード](https://www.postgresql.org/docs/17/app-pg-ctl.html)
