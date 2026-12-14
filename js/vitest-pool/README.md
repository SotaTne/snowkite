# @snowkite/vitest-pool

Vitest のテストファイルを Snowkite の V8 で実行する実験用の Custom Pool です。
各ファイルは新しいプロセスと空のページ（既定は `https://snowkite.test/`）で実行します。
同じファイル内のテストは DOM とグローバル変数を共有します。
`url` に絶対 URL を指定すると、初期ページの URL と相対 URL の解決先が変わります。
初期化時にその URL への通信は発生しません。

```js
snowkitePool({ binary: "../../target/ci/snowkite-test-runner", url: "https://example.test/app/" });
```

## 実行

リポジトリのルートで、上流コードの同期後に実行します。Node.js 24 と pnpm 11 で確認しています。

```sh
pnpm --dir js/dom-shim-bundle install --frozen-lockfile
pnpm --dir js/dom-shim-bundle run build
cargo build --locked --profile ci -p snowkite-test-runner
pnpm --dir js/vitest-pool install --frozen-lockfile
pnpm --dir js/vitest-pool test
```

テストだけを変更した場合は最後のコマンドで再実行できます。
DOM shim の変更後はバンドルとランナーを再ビルドしてください。
[設定例](./vitest.config.js) のように、`binary` に実行ファイルのパスまたはコマンド名を指定してください。

```ts
import { expect, test } from "vitest";

test("子要素のテキストを取得する", () => {
  document.body.innerHTML = "<p>Ready</p>";
  expect(document.querySelector("p")?.textContent).toBe("Ready");
});
```

## 実行範囲

Node.js が Rolldown で TypeScript と依存モジュールをまとめ、ランナーの
`vitest` サブコマンドに標準入力で渡します。ページ内の `vitest/internal/browser` が
テストを収集・実行し、ファイル完了後に Node.js が結果を Vitest に返します。
`timeout` はファイルごとのプロセス実行上限で、既定は 30 秒です。

- Vitest のワーカープロトコルに依存するため、対応版は 5.1.2 に固定しています。
- ブラウザ向けにバンドルできるコードが対象です。型検査、Vite プラグイン、
  モジュールモック、スナップショット、カバレッジ、ソース位置の復元は対象外です。
- `test` や `expect` は明示的に import してください。`globals` と `setupFiles` は未対応です。
- ページ内の通信には Snowkite の HTTP 実装を使います。ファイル間の分離は
  外部通信を制限しません。信頼できるテストを実行してください。
