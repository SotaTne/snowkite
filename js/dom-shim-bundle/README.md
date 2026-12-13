# DOM shim bundle

Kitesurf の DOM shim と Snowkite の Web API 実装を、V8 の起動スナップショット用にバンドルします。

## 型定義

Kitesurf が提供または参照している型を優先して再利用します。
主な参照先は [tsconfig.json](./tsconfig.json) で確認できます。

- DOM の型は `@kitesurf/dom-shim/*`
- RPC の型は `@kitesurf/jsrpc-types/*`
- workerd の Web API の型は `@cloudflare/workers-types`

上流の実装クラスの型を直接使うと、内部フィールドの変更による不整合も
型チェックで検出できます。`import type` でも Snowkite が持たない Wasm 用の
型定義まで必要になる場合は、生成済みの Web IDL 型に必要なフィールドだけを補います。
補った部分は上流の型と照合されないため、Kitesurf の更新時に確認します。

Snowkite 固有の契約はこのパッケージで定義します。
