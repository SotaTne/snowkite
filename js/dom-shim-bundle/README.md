# DOM shim bundle

Kitesurf の DOM shim と Snowkite の Web API 実装を、V8 の起動スナップショット用にバンドルします。

## Web API の型

公開 API には、Kitesurf が参照している型を再利用します。たとえば Snowkite の
`TextDecoder` は、Kitesurf と同じ `@cloudflare/workers-types` の型を
`implements` し、公開 API の整合性を型チェックで確認します。

DOM の型は Kitesurf の `idl/types.generated.ts` を使います。
iframe の子文書を保持するフィールドなど、Web IDL に含まれない内部情報が
必要な場合は、既存の型にその部分だけを追加します。

Rust と TypeScript をつなぐ内部コールバックなど、Snowkite 固有の契約は
このパッケージで定義します。
