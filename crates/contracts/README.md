# v2 の契約検査

`emo-contracts` は v2 の境界 14 型、内部 payload 9 型、基準設定を検査する。起動時に同梱した 05・06・08 の schema 原本の SHA-256 と Draft 2020-12 適合を確認する。record に指定できる ID は 05・08 の `oneOf` にあるトップ型の完全な URN と fragment の組。参照はローカル registry 内で解決する。監査日時には実在する UTC 日時と最大 9 桁の小数秒を要求する。

リポジトリのルートから実行する。

```sh
cargo run --locked -p emo-contracts -- smoke
cargo run --locked -p emo-contracts -- config docs/06_reference_config.json
head -n 1 docs/07_example_records.jsonl > /tmp/emo-frame.json
cargo run --locked -p emo-contracts -- record 'urn:emotion-ai:contracts:2026-12-08-v2#/$defs/PerceptionFrame' /tmp/emo-frame.json
cargo test --locked -p emo-contracts
```

`smoke` は 06 の基準設定を検査し、07 の合成例 17 行を各トップ型で検査する。次に各行の JSON bytes を `14_rpc_contract.proto` から生成した Envelope に詰め、protobuf の符号化と復号を通して再検査する。`config` は schema 上の値域に加え、実行周期、比重、記憶枠、学習 split、未資格の binding 等のフィールド間条件を照合する。`record` は指定した単一 record を検査する。`CoreStructuredState` では比重総和・未観測軸の履歴・信用件数・Workspace の時刻と使用先も照合する。検査に失敗すると標準エラーに理由を出し、終了コード 1 を返す。

受信した protobuf ファイルには `emo-contracts verify EXPECTED_SCHEMA_ID ENVELOPE_FILE` を使用する。`EXPECTED_SCHEMA_ID` は受信先が期待する完全なトップ型の ID。wire 全体の上限は 8 MiB。検査では期待 ID、schema 原本の digest、受信 JSON bytes そのものの digest、重複キー・非有限値、型とフィールド間条件を順に照合する。Rust の受信入口 `Contracts::decode_envelope` は検査済み Envelope と解析値を返し、再送用の元 JSON bytes を保持する。`Contracts::verify_envelope` に復号済みの値を渡す場合、未知 protobuf フィールドを含む受信サイズの制限は復号元で適用する。

07 の架空の BlobRef は構造試験用であり、実体の存在・権限・資格は未検証。既存 Python 検査の全 120 項目の Rust 再現、v1 の不変原本と移行、RPC サービス間の通信・認証・永続化、Minecraft・モデル・研究受け入れは後続の検証対象。[型境界](../../docs/09_interfaces_and_invariants.md)・[既存の検査記録](../../docs/12_design_validation.md)・[Draft 2020-12・オフライン設定の Rust API](https://docs.rs/jsonschema/0.65.0/jsonschema/)

初期 prior、期限・周期の大小、未観測軸の salience がゼロであることなど、厳密な条件は JSON の数値表現を保って照合する。八軸の保存済み `value_formation.learned_weights` に限り、各 f32 を f64 へ昇格して計算する T01 の和の許容誤差 `2 × f32::EPSILON` を用いる。従来の Python 検査ではこの和に相対許容誤差 `1e-9` を適用していた。初期 prior と状況補正後の `current_value_weights` の和には従来の許容誤差を適用する。
