# 開発環境と再開

開始時のmasterにはコミットもremoteもなく、既存の設計一式は未追跡だった。SHA256SUMSを照合し、その対象とマニフェスト自身だけを基準コミット 76edc879 に保存した。実装の完了点はローカルコミット。

台帳、チェックログ、担当報告、ビルド用の一時作業ツリーはこの開発機の `~/.local/state/emo-development/` に置く。再開時は次を照合する。

```sh
git status --short --branch
git log -5 --oneline
~/.local/state/emo-development/project board
```

`dev-env` はこの機器のNixのCリンカと外部Cargo targetディレクトリを選択する。再現時はリポジトリ直下で次を実行する。

```sh
source ~/.local/state/emo-development/dev-env
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```

各タスクは初回を含め必須チェック最大4回。同一原因が2回なら分類し直す。設計基準はv2とGR-D01〜08。タスク別の範囲と業務試験IDはplan.md、可変の実行状態と対象digestは外部台帳を見る。CLIの入力例はルートREADMEに記載する。

## 実機候補の調査

2026-12-11、この機器でNVIDIA GeForce GTX 1650とVulkanのdiscrete GPUを検出した。GPUの列挙だけで学習済みモデルを資格認定しない。

Pumpkinの候補commit 78a398a077bf4dbc74e42f718a9b042478a47a65 の生成器が指定するJava版は26.3で、version.rsのprotocolは777。Azaleaの候補commit d9735f79bb9837503eb4e72af2090d8c1ed2aee7 は同じ26.3/777を宣言する。前者はstable、後者はnightlyを指定する。これらは結合試験候補であり、設定のqualification_reportは未束縛。R-020の実参加者やG01〜06の行動・復旧をここでは検証していない。
## T01・T02aの到達点

T01 は 031b3f1 で保存した。八軸の参照値とf32保存後の制約、件数・論理時刻のgateを検証した。独立レビューで見つかった既存Burn試作のworkspace衝突は、両方のロックファイルを保つ形で修正した。

T02はa（インメモリ信用台帳・更新journal）とb（対象別の符号付き予測と候補選択）に分けた。T02a の根拠と反例は同じディレクトリの credit-ledger.md に記録する。T02a単体ではC18の永続化・復旧と実観測の帰属は未検証である。
