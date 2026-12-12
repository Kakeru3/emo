# 512入力のresidentをGPUで学習再開する

研究用の単一パスモデルに、既存のCPU訓練から連続する2回のAdamW更新を加える。最初の `start` は、長い訓練履歴7（seed 713）のtick 200にいた個体を復元し、同じ過程でtick 400と600まで進める。次の `resume` は、新しい過程が同じGPUの400から600まで学習する。使う区間は201～400と401～600。重みをCPUから持ち込む前後でAdamWの22パラメータ・44個のmomentと更新時刻を照合する。6つの学習目標、欠測mask、200tick勾配窓、512/1024/512次元、既存の拡張入力512成分と凍結したイベント射影を使う。

必要なものは固定したCargo.lock・Burn 0.22.1、GTX 1650のVulkan環境、PATH上の `nvidia-smi`、および元のCPU fast checkpointである。元の `manifest.json` のSHA-256は `f8b1b9917215b8aa504965446e43c66c05482987dc78d16a29314738303c1ee3`。旧CPU手順で得た別artifactの数値が近くても、元データの指定には使えない。Nix環境ではVulkan loaderとドライバのライブラリを検索可能にする。

```sh
cargo build --locked -p emo-training-model --features wgpu --bin resident-gpu-study
exe="${CARGO_TARGET_DIR:-target}/debug/resident-gpu-study"
out=$(mktemp -d)
"$exe" start "$CPU_FAST_CHECKPOINT" "$out/continuous"
"$exe" resume "$out/continuous/t400" "$out/restarted"
"$exe" compare "$out/continuous" "$out/restarted" > "$out/comparison.json"
```

新規ディレクトリで実行する。400を保存し終えた後は、元の600がまだ無くても別の新規出力先で400から再開できる。各版は公開前にファイルを同期し、`manifest.json` は直前の版のdigest、GPUとドライバ、過程ID、入力履歴、損失、観測数、変化前後の状態を保持する。元のCPU checkpointと同じ `resident resume` に新しいGPU版を渡すと形式の違いを検知する。

`comparison.json` は全GPU学習パラメータ、AdamWの2つのmomentとtime/rank、3つのhidden、両pool、生成器の残り状態、損失のf32 bitを、二つの600について比較した記録である。GPU演算には実装置と同期を用いる。入力準備、poolの集計、ファイルI/O、保存値の比較にはホストも用いる。AdamWの再読時にはBurnがmomentsを復元し、次の更新でgradientの装置へ移す。GPU実行の時間・ドライバ・VRAM競合は測定ごとに別に記録する。研究用で資格は `NOT_QUALIFIED`。今回のfast訓練に含まれる600のslow forward更新から、slow段階のGPU学習やLIVEの性能を判定することはできない。

D-T09u-01 により、保存前と再開・比較の読取時に各200行の窓で6群の観測数と更新の実行を照合し、有限かつ非負の損失を要求する。負の非ゼロ値は JSON の仮数から判定するため、例えば `-1e-999` も拒否する。符号付きゼロは許容し、比較では符号を区別する。値域内の改変の検証には、訓練時に別途記録した各 manifest の SHA-256 が必要になる。
