# 開発者向け構成ガイド

## フォルダ構造

```text
snowkite/
├── crates/                 # Snowkite のブラウザ実装とインターフェース
├── js/
│   └── dom-shim-bundle/    # V8 の起動スナップショット用の JavaScript バンドル
├── tests/
│   ├── runner/             # Playwright・WPT の実行と結果集計
│   └── suites.toml         # 外部テストスイートの取得先と Playwright のタグ
├── xtask/                  # upstream の固定・同期・パッチ管理
├── patches/                # Snowkite が upstream に適用するパッチ
├── vendor/                 # 同期で生成される upstream のコードとテスト設定
└── .github/workflows/      # 通常 CI と WPT の実行設定
```

## Rust クレート

| クレート | 役割 |
| --- | --- |
| [`snowkite-cdp`](../crates/snowkite-cdp/) | Chrome DevTools Protocol のセッションと各ドメインのコマンドを処理します。`server` 機能で WebSocket サーバーと `/json/version` を提供します。`cargo run -p snowkite-cdp --features transport --example stdio` で標準入出力からも操作できます（1 行に 1 件の CDP JSON）。 |
| [`snowkite-transport`](../crates/snowkite-transport/) | 外部操作用の双方向メッセージチャネルと標準入出力の接続を提供します。 |
| [`snowkite-control`](../crates/snowkite-control/) | ページ遷移をまたいで操作対象の ID を維持し、ドキュメントを入れ替えます。 |
| [`snowkite-runtime`](../crates/snowkite-runtime/) | HTTP ナビゲーション、Cookie の適用、ページスクリプトの実行、イベントループを組み立てます。 |
| [`snowkite-v8`](../crates/snowkite-v8/) | V8 の JavaScript 実行環境を管理し、JavaScript から Kitesurf コアの DOM を操作するための橋渡しを提供します。 |
| [`snowkite-io`](../crates/snowkite-io/) | HTTP トランスポートと時計のトレイト、および入出力に使う型を定義します。 |
| [`snowkite-io-std`](../crates/snowkite-io-std/) | `reqwest` による HTTP トランスポートと `tokio` による時計を実装します。 |
| [`snowkite-state`](../crates/snowkite-state/) | `StateProvider` のトレイトと、Cookie・Web Storage の型を定義します。 |
| [`snowkite-state-std`](../crates/snowkite-state-std/) | メモリとローカルファイルシステムを使う `StateProvider` を実装します。 |

ブラウザ実装の主な依存は `snowkite-cdp` → `snowkite-control` → `snowkite-runtime` → `snowkite-v8` → `kitesurf-core` です。ランタイムは HTTP・時計・状態を `snowkite-io` と `snowkite-state` のトレイト経由で扱います。`-std` クレートはそれぞれのトレイトを実装し、テストランナーなどの呼び出し側が組み合わせます。

## 実装の選び方

**Kitesurf に適した実装があれば、そのまま再利用することを最優先にします。**
Snowkite 側で追加が必要な部分は、実装・保守のしやすさ、変更後の品質、実行時のコストで言語を選びます。
V8 上でオブジェクトを扱う方が GC や言語境界をまたぐコストの面で有利なら TypeScript を使います。
Rust の型や所有権で品質が上がるなら、実装に手間がかかっても Rust を選びます。

## JavaScript・テスト・開発ツール

| パッケージ・ツール | 役割 |
| --- | --- |
| [`@snowkite/dom-shim-bundle`](../js/dom-shim-bundle/) | upstream の DOM shim と Snowkite の Web API・初期化コードをまとめ、`dist/dom-shim.bundle.js` を生成します。`snowkite-v8` のビルドスクリプトがこのファイルから V8 の起動スナップショットを生成します。 |
| [`snowkite-test-runner`](../tests/runner/) | `cargo suite` の実体です。Playwright は Snowkite の CDP サーバーを経由し、WPT はランタイムを直接使って実行します。シャード分割と JSON・Markdown の結果集計も担当します。 |
| [`xtask`](../xtask/) | `cargo xtask` の実体です。`upstream.toml` の定義と `upstream.lock` の固定リビジョンを使い、upstream の同期、パッチの適用・書き出し、状態の確認を行います。 |

## `vendor/` に入るもの

`vendor/` は `cargo xtask sync --locked` で生成されます。同期対象と出力先は [upstream.toml](../upstream.toml) にあります。

| パス | 内容 |
| --- | --- |
| `vendor/kitesurf-core/` | `native-host` で利用する Kitesurf のネイティブコアです。Snowkite 側の差分は [`patches/kitesurf-core/`](../patches/kitesurf-core/) で管理します。 |
| `vendor/dom-shim/`、`vendor/jsrpc-types/`、`vendor/page-script/` | JavaScript 側で利用する upstream の DOM shim、型定義、内部状態モジュールです。 |
| `vendor/tests/` | upstream から取得する実行対象の一覧、期待値、WPT の固定リビジョン、Playwright 用パッチなどです。Playwright と WPT のチェックアウトやローカルの実行結果は `tests/.cache/` に置かれます。 |
| `vendor/crates/` | upstream のパッチを適用した crates.io クレートです。ルートの [`Cargo.toml`](../Cargo.toml) が `[patch.crates-io]` で参照します。 |
