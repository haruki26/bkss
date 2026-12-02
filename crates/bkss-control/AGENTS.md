# bkss-control

## 構成と責務

- `src/lib.rs` は公開モジュールの宣言と公開 API の再公開を担う。設定の出力・登録は crate root、IPC の送信は `command_ipc::CommandIpcClient` を利用者向けの入口とする。
- `src/hyprland_export/` は明示された引数・パスに従う設定出力と読み込み登録を担う。`command.rs` は呼び出しと引数処理、`include_file.rs` はファイル更新・バックアップ・一時ファイル、`lua.rs` は読み込み行の生成・判定と構文検査を所有する。
- `src/command_ipc.rs` は同期クライアントと送受信で共有するフレーム・ソケット検査を担う。`command_ipc::internal` は `bkss-integration` との連携用で、一般利用者向け API に含めない。
- 標準ライブラリのみに依存する。Surface 宣言に基づく Lua 生成は `bkss-ui`、受信側の Source とその寿命は `bkss-integration`、プロセス終了 IPC は `bkss-core` が所有する。同梱シェル固有の既定パスやコマンドの意味は `shell` に置く。

## モジュール設計

- 別ファイルの子モジュールがなければ `name.rs`、あれば `name/mod.rs` と配下の実装ファイルにまとめる。公開・非公開で配置を分けない。
- 別々に変更される責務だけを分ける。一箇所からしか使わない実装は利用元のモジュールに置き、短さや再利用の可能性だけを理由に共通モジュールを追加しない。
- 非公開の単体テストは実装ファイル内、公開 API の統合テストは `tests/` に置く。テストの都合だけで内部実装を公開しない。

## ファイルと IPC

- 出力だけのコマンドと既存設定への読み込み登録を区別する。ライブラリは設定パスを推測せず、プラグイン管理や明示的な reload を行わない。Lua は `luac -p` で構文を検査するだけで実行しない。
- 既存ファイルを保護する条件と、許可された置換経路を維持する。バックアップを上書きせず、登録先を置き換える前に生成物を完成させる。エラーに設定ファイルの中身を含めない。
- IPC のフレーム形式、上限、応答の意味、ソケットの所有者・権限制約を送信側と受信側で揃える。同期クライアントを UI thread で呼ばない。

## 検証

workspace root で `mise x -- cargo test -p bkss-control` と `mise x -- cargo clippy -p bkss-control --all-targets --all-features -- -D warnings` を実行する。IPC の共有仕様を変更する場合は `mise x -- cargo test -p bkss-integration --test command_ipc` も実行する。

検証には一時ファイルと専用のソケットを使い、現用設定・コンポジター・稼働中の IPC には触れない。Lua 構文検査を含む試験には、対象の Lua と互換性のある `luac` を使う。
