# Pumpkin と Azalea の実接続試験

同じ offline account で専用の Java 世界に 2 回接続する。最初のプロセスが spawn 後に自身の XYZ を測定し、1 秒前進して停止後の XYZ を記録する。次のプロセスが新しい接続から同じ account の XYZ を読み取り、3 軸を照合する。

| 項目 | 固定値 |
|---|---|
| Pumpkin | `78a398a077bf4dbc74e42f718a9b042478a47a65`、Rust 1.100.1 |
| Azalea | `d9735f79bb9837503eb4e72af2090d8c1ed2aee7`、nightly-2026-12-09 |
| Minecraft Java | 26.3、protocol 777 |
| 接続 | `127.0.0.1:25579`、IPv4 loopback、offline login |
| 判定 | 水平移動距離が 0.1 block 以上、再接続時の各座標の絶対差が 0.000001 block 以下 |

## ビルド

プロジェクト直下から端末 A で以下を実行する。この crate は独立した Cargo workspace と lockfile を持つ。Pumpkin のビルドには C リンカー等の上流ソースのビルド環境が必要。

```sh
set -eu
probe=$(realpath crates/minecraft-probe)
fixture=$(mktemp -d)
printf '%s\n' "$fixture"
git clone https://github.com/Pumpkin-MC/Pumpkin.git "$fixture/source"
git -C "$fixture/source" checkout --detach 78a398a077bf4dbc74e42f718a9b042478a47a65
CARGO_TARGET_DIR="$fixture/build" cargo +1.100.1 build --locked \
    --manifest-path "$fixture/source/Cargo.toml" --package pumpkin --no-default-features
mkdir "$fixture/server"
cp "$probe/fixture/pumpkin.toml" "$fixture/server/pumpkin.toml"
cd "$fixture/server"
"$fixture/build/debug/pumpkin"
```

コンソールに Java Edition が 127.0.0.1:25579 で起動したことを確認する。専用世界は `$fixture/server/world` に保存される。既存の同一世界を再開する際は同じ `$fixture/server` で同じ binary を起動する。

## 実行と保存確認

プロジェクト直下から端末 B で実行する。run_report.json はこの実行専用の場所に保存する。

```sh
set -eu
cd crates/minecraft-probe
cargo test --locked
cargo run --locked -- status 25579
run_dir=$(mktemp -d)
cargo run --locked -- run 25579 EmoWalk > "$run_dir/run_report.json"
cat "$run_dir/run_report.json"
```

`run` の JSON は Java status の protocol と版名、port、account、移動前後と再接続後の XYZ を含む。初回接続後は明示的に切断してプロセスの終了を待つ。spawn 待ち 30 秒、status 5 秒、client プロセス全体 50 秒が上限。接続失敗・再接続時の座標差・移動量不足・timeout は非ゼロで終了する。地形などで歩行できなかった試行も失敗として残す。再試行、テレポート、世界のリセットは行わない。

端末 A のサーバーコンソールに `stop` を入力して正常終了を待つ。そのまま端末 A で以下を実行して同じ保存世界を起動する。

```sh
"$fixture/build/debug/pumpkin"
```

端末 B で前回の報告と新プロセスからの再観測を照合する。verify は移動を指示せず、一致した XYZ を JSON で返す。終わったら端末 A で再度 `stop` を実行する。

```sh
cargo run --locked -- verify 25579 EmoWalk "$run_dir/run_report.json"
```

この probe の観測対象は本人の位置である。WorldBridge の知覚フィルター、inventory、技能、死亡・再出現、操作台帳の UNKNOWN 照合、TRAINED_CORE の生活は後続試験に残る。
