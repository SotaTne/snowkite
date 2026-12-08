---
name: commit
description: >
  一つの論理的な変更を、理由が分かるメッセージでコミットする。
  コミットの作成・分割、コミットメッセージの作成・更新に使う。
---

# Commit

コミットの作成・分割、amend、push はそれぞれ頼まれた範囲で行う。
文面だけの依頼や操作指定のない `/commit` ではメッセージを返す。
push 済みのコミットの修正は新しいコミットにする。

## 単位

- 一つの理由で説明でき、その変更だけを戻せる範囲を一つのコミットにする。
- 振る舞いの変更と整理を分け、
  変更を固定するテストや必要な文書更新は対象の変更と同じコミットに含める。
- 各コミットの時点でビルドと既存テストが通る状態にする。
  失敗するテストだけのコミットは、依頼された場合に限り作る。
  失敗することと、期待値の根拠となる仕様をメッセージに書く。

## メッセージ

件名は命令形の一文にする。
「このコミットを適用すると、〈件名〉」と読んで自然になる形を選ぶ。
日本語は辞書形とし、末尾の句点やピリオドを省く。
50文字を目安に72文字以内に収める。

本文には変更前の問題と、この変更を選んだ理由を書く。
差分から分かる実装手順は省く。件名で理由まで伝わるなら本文は空にする。
本文を書くときは件名との間を一行空け、72文字で折る。

トレーラーや課題参照は、ユーザーの指定やリポジトリの要件に合わせる。

## 実例

件名だけで変更の単位が見える例。

```text
refactor(runtime): extract jar_from_store helper in cookies.rs
```

[Snowkiteのコミット](https://github.com/SotaTne/snowkite/commit/f6f87e0764170d0eb0011a3e8041ba8c08090b68)

本文で再現条件と、変更前に現れていた問題を伝える例。理由の部分を抜粋。

```text
fix: clear trailing backgrounds after colored matches (#3630)

When a background-colored match wraps while the terminal scrolls, the
newly exposed row inherits that background. Resetting SGR leaves the
unused cells colored after the match.
```

[ripgrepのコミット](https://github.com/BurntSushi/ripgrep/commit/3e85c6c148fdce38a99ceeb9d2780dc7b03b4a4f)
