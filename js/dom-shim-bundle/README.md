# DOM shim bundle

Kitesurf の DOM shim と Snowkite の Web API 実装を、V8 の起動スナップショット用にバンドルします。

## 型定義

Kitesurf が提供または参照している型を優先して再利用します。
主な参照先は [tsconfig.json](./tsconfig.json) で確認できます。

- DOM の型は `@kitesurf/dom-shim/*`
- RPC の型は `@kitesurf/jsrpc-types/*`
- workerd の Web API の型は `@cloudflare/workers-types`

必要に応じて既存の型を拡張します。
Snowkite 固有の契約はこのパッケージで定義します。
