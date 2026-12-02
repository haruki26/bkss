# Hyprglass 連携

## 責務と前提

BKSS は Hyprland を対象とする。背景の取得、ぼかし、屈折、色収差、光沢は [Hyprglass](https://github.com/hyprnux/hyprglass) が描画し、GPUI は形状、薄い tint、子 content、入力を担当する。他 compositor 向けの代替ガラス backend は用意しない。

設定の基準は **Hyprglass v1.1.1 / Hyprland 0.57 系**。プラグインは Hyprland の内部描画 API に依存するため、Hyprland と関連ライブラリに対応する版を使用する。更新時には互換性と描画を再確認する。版チェックの強制回避はしない。

library は Hyprglass のインストール、ロード、検出、reload を実行しない。設定 Lua への登録は、同梱の `bkss export-hyprland` を引数なしで実行するか、SDK 利用アプリが登録を明示した場合に行う。導入済みでも無効・停止状態では背景効果は出ない。通常の GPUI 描画だけを液体ガラスとして扱わない。

## 導入と設定

1. [公式の導入案内](https://github.com/hyprnux/hyprglass/tree/v1.1.1#installation)に従って、実行中の Hyprland に対応するプラグインを導入する。
2. Hyprland の Lua 設定でプラグインをロードする。
3. [独自 Surface](#独自-surface-の設定生成) または [同梱シェル](../crates/shell/README.md) の手順で設定を生成し、ロード行の後で読み込む。

次のパスは配置例であり、実際の導入先と checkout の絶対パスに置き換える。

```lua
hl.plugin.load(os.getenv("HOME") .. "/.local/lib/hyprglass/v1.1.1/hyprglass.so")
local hg = assert(hl.plugin.hyprglass, "Hyprglass plugin failed to load")
hg.config({ enabled = false, subsurfaces = { enabled = false } })
dofile("/absolute/path/to/generated-bkss.lua")
```

上の例は通常ウィンドウと subsurface の効果を無効にする場合のもの。生成した設定に Glass があり、プラグインが未ロードなら評価時にエラーになる。設定の評価成功は shader の生成成功・実際の描画成功の証拠ではない。

### 独自 Surface の設定生成

`Bar`、`Overlay`、`ShellSurface` の背景効果は `.glass()` で宣言する。アプリの Surface 宣言一式を `hyprland_config` に渡すと、マウントや描画が一度も行われていないパネルを含めて一括生成できる。生成にはマウントにも使う同じ宣言を渡し、namespace や対象を別途列挙しない。

```rust
use bkss_ui::{Overlay, ShellSurface, shell::hyprland_config};

let panel = Overlay::new().namespace("my-tools").glass();
let status = ShellSurface::new().namespace("my-status");
let lua = hyprland_config([panel.as_ref(), &status])?;
assert!(lua.contains("hg.layer(\"my-tools\""));
assert!(!lua.contains("my-status"));
# Ok::<(), bkss_ui::shell::HyprlandConfigError>(())
```

`.glass()` は `pomme` / `contour` のレイヤー設定を登録する。`.no_native_animation()` は独立した指定で、同じ namespace の Hyprland 標準アニメーションだけを無効にする。BKSS の Transition には影響しない。どちらも指定しない Surface にルールは出力されない。専用の namespace を使うこと。同じ名前を使うレイヤーを compositor は区別できず、入力内で指定が矛盾すれば生成はエラーになる。

`hyprland_config` は Lua テキストを返すだけで、ファイルに書き込まない。互換プラグインを先にロードし、内容を確認した生成物を Lua 設定から `dofile` で読み込む。Glass 対象があれば、登録に続けて `layers.enabled` を有効にする行も出力される。通常ウィンドウや subsurface の効果設定は変えない。これらに効果が不要な初回導入では利用者側で `hg.config({ enabled = false, subsurfaces = { enabled = false } })` を維持する。レイヤー機能の有効化は既存の `hg.layer` 登録にも及ぶため、同名や `hg.layer("*")` などの広域指定が残っていないか点検する。

更新は別ファイルに再生成し、差分を確認して `dofile` の参照を切り替え、下記の方法で反映を確認する。戻すには参照を旧ファイルに戻すか読み込みを外し、この導入のために変えたプラグイン設定があれば元に戻して reload する。最後の namespace 登録を取り除くときは、レイヤー効果も無効にする。登録なしのまま有効にすると、全レイヤーに効果が及ぶ。

### SDK 利用シェルに出力コマンドを追加する

アプリの起動処理より前に `bkss_control::export_hyprland_command` に引数と生成関数を渡すと、独自に引数解析やファイル書き込みをせずに `export-hyprland --output /absolute/path.lua` を提供できる。生成関数はこのコマンドの引数が有効なときだけ呼ばれる。

```rust
use bkss_control::export_hyprland_command;
use bkss_ui::{Overlay, shell::hyprland_config};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let panel = Overlay::new().namespace("my-tools").glass();
    if export_hyprland_command(&args, || Ok(hyprland_config([&panel])?))? {
        return Ok(());
    }

    // 通常起動: 同じ panel 宣言をマウントする。
    Ok(())
}
```

通常起動では書き込まない。SDK の `export_hyprland_command` で出力先だけを指定した場合は既存のファイルやリンクを上書きせず、現用設定にも触れない。同梱の `bkss` の既定パスと登録方法は [同梱シェルの手順](../crates/shell/README.md#glass-とレイヤーブラーの設定)を参照。

### SDK で出力先と読み込み先を指定する

SDK の `export_hyprland_command` を組み込んだ自作シェルは、`--include-in` で読み込みを追加する既存の Lua ファイルを絶対パスで指定できる。Hyprglass をロードする処理は、その Lua 設定内で追加位置より先に実行される必要がある。

```sh
my-shell export-hyprland \
    --output /absolute/path/my-shell.lua \
    --include-in /absolute/path/hyprland.lua
```

- 同じ絶対パスを引用符付きの文字列で渡す、最上位の独立した `dofile("…")` があれば追記しない。同じパスの呼び出しが条件分岐や式の中にあり、登録済みと判定できない場合は編集せずにエラーを返す。コメント、計算で得たパス、別ファイルの設定は調べない。
- 変更前の設定は、元のパスに `.bkss.bak` を付けたファイルへ保存する。このコマンドは出力とバックアップを上書きしない。読み込み先がシンボリックリンクなら、変更したい実体を明示する。固定パスの出力を更新する必要があるアプリは、アプリ固有の絶対パスを決めて `bkss_control::install_hyprland_config` を呼べる。
- テキストの Lua 設定と、使用する Hyprland の Lua と互換性のある `luac` が必要。`luac -p` は Lua を実行せず構文だけを検査する。末尾の `return` などで追記できない場合は、フラグなしで生成して、プラグインのロード後かつ `return` の前に手動で追加する。
- 実行中は対象設定を別のエディターから変更しない。書き込みの途中でエラーになった場合は、設定・出力・バックアップを確認してから再実行する。再生成して既存の読み込みを切り替える場合は、通常の export で別ファイルを生成し、古い `dofile` の参照を置き換える。
- BKSS は reload を呼ばないが、設定を監視中の Hyprland は変更を自動で拾うことがある。適用前に内容を確認したい場合は、通常の export を使うか、監視されていない設定のコピーを指定する。

### 独自 namespace の実行例

[設定生成の実行例](../crates/bkss-ui/examples/hyprland_config.rs) は、`bkss-probe.exact` を生成と表示に共用し、同じ形状の `bkss-probe.exact-control` を対照として表示する。以下は隔離した Hyprland 0.57.2 / Hyprglass 1.2.0 で確認した手順。生成時には compositor に接続しない。

```sh
mise x -- cargo run -q -p bkss-ui --example hyprland_config -- \
    export-hyprland --output /absolute/path/bkss-probe-r1.lua
```

隔離セッションで互換プラグインをロードし、通常ウィンドウ効果を無効にしてから生成物を `dofile` で読み込む。レイヤー効果は生成物が有効にする。両レイヤーの下に模様のある通常ウィンドウを置き、reload 後に設定エラーがないことを確認してから実行する。

```sh
mise x -- cargo run -p bkss-ui --example hyprland_config -- --mount both --hold-seconds 12
```

上側の対象だけで背景がぼけ、下側の対照は半透明のままになる。Hyprland 側でレイヤーの標準スライドを有効にした場合、対照にはそのスライドが残り、対象では BKSS の 8 秒の Transition が見える。`CLOSE_REQUEST` の後は両レイヤーが同じ条件で閉じ始める。`--mount control` と `--mount target` を別々に実行すると、`hyprctl hyprglass stats` で効果の描画を比較できる。カウンターは累積なので、各実行時の増分を比較する。

### 反映と状態確認

Lua 設定を保存し、Hyprland の設定を reload する。

```sh
hyprctl reload
hyprctl configerrors
hyprctl plugin list
hyprctl -j hyprglass status
```

v1.1.1 の `hg.layer()` は reload の完了時に対象 namespace と個別設定を確定する。`hyprctl eval` が `ok` を返しただけでは適用済みと判断しない。

`status` の `versionCheck`、`features.layers.active` と `reason` を確認する。shader は最初の描画まで `pending` の場合がある。対象を表示した後に `shaders = "ready"` と実描画数を確認する。

```sh
hyprctl layers
hyprctl hyprglass stats
```

`hyprctl layers` で宣言した namespace が表示されることを確認する。無効化や切り戻しは読み込み元で行う。ロード行だけ残すと Hyprglass の既定値で通常ウィンドウの効果が有効になる可能性があり、完全に止める場合はロード設定も外す。

## Glass の描画

- 標準 tint は黒の alpha 0.15、opacity は 1.0、radius は 12 logical px。標準で GPUI の border / rim / inner effect を付けない。
- `tint.alpha × opacity` は GPUI 装飾の alpha であり、Hyprglass の効果量ではない。子 content の opacity は変えない。
- `contour` は surface の画素の alpha から輪郭を推定する。合成後の alpha が threshold 以下の背景はガラス領域にならず、影や不透明な子要素も輪郭に影響する。
- 明示的な border / rim / inner effect は引き続き GPUI 装飾として描画する。Hyprglass の光沢と重ねる場合は縁が二重にならないよう調整する。
- 同一 surface 内の widget 間屈折は保証しない。`glass_surface` などの複数カード例は GPUI 装飾の確認用であり、個別カードの背景屈折を保証する例ではない。

## Overlay の制約

Overlay でも専用 namespace と `.glass()` を指定できる。`dismiss_on_backdrop()` は画面全体を contour の対象にしかねないため、組み合わせは設定生成エラーになる。opacity animation では背景が threshold を跨ぎ、輪郭が途中で変化しうる。領域と遷移は対象ごとに実画面で確認する。入力領域・外側クリック・animation は Surface の契約に従う。

この設定は常用時の可読性、GPU 時間、消費電力、複数 display / mixed scaling の性能保証ではない。背景の屈折と文字の読みやすさは実際の背景で調整する。

## 参照

- [Hyprglass v1.1.1 README](https://github.com/hyprnux/hyprglass/blob/v1.1.1/README.md)
- [v1.1.1 の設定処理](https://github.com/hyprnux/hyprglass/blob/v1.1.1/src/PluginConfig.cpp)
