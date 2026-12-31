# terminal-editor

Linux / Windows / macOS に対応した、VS Code / `micro` 風のモードレスなターミナルテキストエディタです。  
日本語全角文字・書記素クラスタの正確な表示幅計算、`tree-sitter` によるインクリメンタルシンタックスハイライト、入力候補補完、対話ターミナル（シェル）切り替え、Markdown 自動整形などを備えています。

---

## 主な機能

- **モードレス編集・マウス完全対応**:
  - `Ctrl+S` / `Ctrl+C` / `Ctrl+V` / `Ctrl+Z` など直感的な操作体系
  - クリックでカーソル移動、ダブルクリックで単語選択、ドラッグ選択、縦/横ホイールスクロール
  - タブバー（クリック切替、`×` または中クリックで閉じる、`[+]` 新規タブ、`[Term]` ターミナル起動）、ファイルツリー、各種ポップアップのマウス操作に対応
- **入力候補（オートコンプリート）**:
  - 識別子文字の入力で自動表示・絞り込み、`Ctrl+Space` / `Alt+/` で手動起動
  - アクティブバッファ・他タブ内の識別子と言語別キーワードを `nucleo-matcher` でファジーランキング（ASCII / 日本語対応）
  - 種別バッジ（`[id]` / `[kw]` / `[sn]`）表示、画面下端付近ではカーソル上側へ自動反転、確定は単一の Undo 単位
- **対話ターミナル（シェル）切り替え**:
  - 編集中のタブ・未保存内容・カーソル位置を保持したまま一時的に通常のシェルへ切り替え、`exit`（Unix では `Ctrl+D` も可）で即座に復帰
  - シェル利用中は親エディタ側で `Ctrl+C`（`SIGINT` / `CTRL_C_EVENT`）を保護し、Windows `cmd.exe` や `/bin/sh` 環境でもエディタが意図せず終了しない設計
  - 復帰時にファイルツリーを自動更新し、終了ステータスをステータスバーに表示
- **シンタックスハイライト（`tree-sitter` インクリメンタル解析）**:
  - 対応言語: Rust (`.rs`), TOML (`.toml`), JSON (`.json`), Markdown (`.md`, `.markdown` ブロック＋インライン二段解析), Python (`.py`, `.pyw`), JavaScript (`.js`, `.mjs`, `.cjs`, `.jsx`), TypeScript (`.ts`, `.mts`, `.cts`), TSX (`.tsx`)
  - Markdown は見出し・太字・斜体・インラインコード・リンク・引用・タスクリスト（`[x]` / `[ ]`）・テーブルヘッダ/区切り記号を強調表示
- **Markdown 自動整形 ＆ チェックリスト設定モーダル**:
  - 日本語全角幅に対応したテーブル列幅・`|` 揃え（`:---` / `:---:` / `---:` の左・中央・右揃え、エスケープ `\|` とインラインコード保護、コードブロック除外）
  - 見出し・リストのスペース正規化と行末空白の削除（単一の Undo で一括復元）
  - `Ctrl+,` / `Alt+,` から開くチェックリスト設定モーダルで保存時自動整形・Enter 時自動整形などを切り替え、`settings.toml` に永続化
- **検索・置換 / ナビゲーション**:
  - インクリメンタル検索（`Ctrl+F`）＆置換（`Ctrl+H`）、大文字小文字区別切替、件数表示、全置換（単一 Undo）
  - ファジー検索付きクイックファイルオープン（`Ctrl+P`、`.gitignore` 考慮）
  - コマンドパレット（`F1` / `Ctrl+Shift+P`、全 29 コマンド）
  - 開閉可能なファイルツリー（`Ctrl+B`、`.git` 除外、展開状態保持）
- **Git ソース管理・コミットグラフ（`Ctrl+G`）**:
  - `Changes` タブで変更ファイル一覧（Staged / Unstaged / Untracked）、個別・一括の Stage / Unstage、コミットメッセージ入力・Commit、非同期 Push を実行可能
  - `Graph` タブでブランチ分岐・マージ線・短縮ハッシュ・参照・コミットメッセージ・日付を色分け表示し、スクロール操作に対応
  - ステータスバーにブランチ名と ahead/behind を表示（Git リポジトリ内のみ）、タブバーの `[Git]` ボタンやコマンドパレットからも操作可能
- **言語別コメントトグル（`Ctrl+/`）**:
  - 言語・拡張子に応じたコメント記号（`//`, `#`, `--`, `<!-- ... -->`, `/* ... */` 等）で現在行・選択範囲を一括コメントアウト／解除（単一 Undo）
- **表示・クロスプラットフォーム対応**:
  - ソフトラップ切替（`Alt+Z`、全角文字を分断せず表示行単位で移動・クリック）
  - 空白文字の可視化切替（`Alt+W`、半角スペース `·` / 全角スペース `□` / タブ `→`）
  - LF / CRLF 自動検出・保持・切替、未保存変更の視覚表示（`●` / `*`）と確認ダイアログ
  - `arboard` ＋ OSC 52 統合クリップボード（SSH / tmux 環境対応、内部フォールバック付き）
  - 自動インデント・括弧自動補完＆対応ハイライト・`Tab` / `Shift+Tab` 複数行インデント
  - `KeyEventKind::Press | Repeat` 判定による Windows 二重入力防止、RAII＋パニックフックによる端末状態の確実な復元

---

## インストール

### Linux / macOS（`install.sh`）

対応アーキテクチャ: Linux `x86_64` / `aarch64`、macOS `aarch64` (Apple Silicon)

```bash
# 最新版をインストール（デフォルト: ~/.local/bin/terminal-editor）
curl -fsSL https://raw.githubusercontent.com/neko-0406/terminal-editor/main/install.sh | bash

# バージョンを指定してインストール
curl -fsSL https://raw.githubusercontent.com/neko-0406/terminal-editor/main/install.sh | bash -s -- v0.1.2

# インストール先を変更する場合
INSTALL_DIR=/usr/local/bin curl -fsSL https://raw.githubusercontent.com/neko-0406/terminal-editor/main/install.sh | bash
```

> 再実行時は同じパス（`${INSTALL_DIR}/terminal-editor`）を上書き更新するため、2 重インストールされません。

### Windows

[GitHub Releases](https://github.com/neko-0406/terminal-editor/releases) から `terminal-editor-<version>-x86_64-pc-windows-msvc.zip` をダウンロードして展開し、`terminal-editor.exe` を `PATH` の通ったディレクトリに配置してください。

### ソースからビルド

Rust edition 2024 対応の安定版 Rust ツールチェーンが必要です（`tree-sitter` コンパイルのため C コンパイラ環境が必要）。

```bash
cargo build --release --locked
# または
cargo install --path .
```

---

## 使い方

```bash
terminal-editor                        # カレントディレクトリをルートに空タブで起動
terminal-editor <dir>                  # 指定ディレクトリをワークスペースルートにして起動
terminal-editor <file1> [file2 ...]    # 指定ファイルをタブで開く（先頭ファイルの親ディレクトリがルート）
terminal-editor <dir> <file1> [...]    # ワークスペースルートと開くファイルを両方指定
```

---

## 主なキーバインド

### カーソル移動・選択

| 操作 | ショートカット | 選択拡張付き |
| :--- | :--- | :--- |
| 文字・行移動 | `←` / `→` / `↑` / `↓` | `Shift` + 矢印キー |
| 単語単位で移動 | `Ctrl+←` / `Ctrl+→` | `Ctrl+Shift+←` / `Ctrl+Shift+→` |
| 行の先頭（スマート Home: インデント先頭 ⇄ 0 列目） | `Home` | `Shift+Home` |
| 行の末尾 | `End` | `Shift+End` |
| ファイルの先頭（一番上） | `Ctrl+Home` | `Ctrl+Shift+Home` |
| ファイルの末尾（一番下） | `Ctrl+End` | `Ctrl+Shift+End` |
| 1 ページ上 / 下へ移動 | `PageUp` / `PageDown` | `Shift+PageUp` / `Shift+PageDown` |
| 全選択 | `Ctrl+A` | — |
| 選択解除（検索バー表示中は閉じる） | `Esc` | — |

### エディタ操作

| 操作 | 標準端末キー | Kitty 拡張（対応端末） |
| :--- | :--- | :--- |
| 保存 | `Ctrl+S` | `Ctrl+S` |
| 新規タブ / タブを閉じる | `Ctrl+N` / `Ctrl+W` | 同左 |
| 次 / 前のタブ | `Ctrl+PageDown` / `Ctrl+PageUp` | `Ctrl+Tab` / `Ctrl+Shift+Tab` |
| 終了 | `Ctrl+Q` | `Ctrl+Q` |
| Undo / Redo | `Ctrl+Z` / `Ctrl+Y` | `Ctrl+Z` / `Ctrl+Shift+Z` / `Ctrl+Y` |
| コピー / カット / ペースト | `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | 同左 |
| 全選択 | `Ctrl+A` | `Ctrl+A` |
| インデント / 逆インデント | `Tab` / `Shift+Tab` | 同左 |
| コメントアウト / 解除 | `Ctrl+/` / `Ctrl+_` | `Ctrl+/` |
| Git パネル（Stage/Commit/Push/Graph） | `Ctrl+G` | `Ctrl+G` |
| 入力候補を表示 | `Ctrl+Space` / `Alt+/` | 同左 |
| クイックファイルオープン | `Ctrl+P` | `Ctrl+P` |
| コマンドパレット | `F1` | `Ctrl+Shift+P` / `F1` |
| ファイルツリー開閉 | `Ctrl+B` | `Ctrl+B` |
| 検索 / 置換 | `Ctrl+F` / `Ctrl+H` | 同左 |
| ソフトラップ切替 | `Alt+Z` | `Alt+Z` |
| 空白可視化切替 | `Alt+W` | `Alt+W` |
| Markdown 整形 | `Alt+Shift+F` | `Alt+Shift+F` |
| Markdown 整形設定 | `Alt+,` | `Ctrl+,` / `Alt+,` |
| ターミナルを開く（シェル起動） | `Ctrl+T` / `Alt+T` | `Ctrl+T` / `` Ctrl+` `` / `Alt+T` |

### モーダル・ポップアップ操作

| 画面 | 操作 |
| :--- | :--- |
| 入力候補ポップアップ | `↑`/`↓` 移動、`PageUp`/`PageDown` スクロール、`Tab`/`Enter` 確定、`Esc` 閉じる |
| 検索・置換バー | `Enter`/`F3` 次、`Shift+Enter`/`Shift+F3` 前、`Tab` 欄切替、`Alt+C` 大小区別、`Alt+R` 単一置換、`Alt+A` 全置換、`Esc` 閉じる |
| パレット / クイックオープン | `↑`/`↓` 移動、`Enter` 実行/開く、`Ctrl+V` 貼り付け、`Esc` 閉じる |
| ファイルツリー | `↑`/`↓` 移動、`→` 展開、`←` 折りたたむ/親、`Enter` 開閉/開く、`Esc` エディタへ戻る |
| Markdown 整形設定 | `↑`/`k`・`↓`/`j` 移動、`Space`/`Enter`/クリックで切替、`Esc`/`q` 閉じる |
| Git パネル | `1`/`2`/`g` タブ切替、`↑`/`↓` 移動、`Space`/`Enter` Stage/Unstage、`a`/`u` 全 Stage/Unstage、`c`/`Tab` メッセージ入力（`Enter` コミット）、`p` Push、`o` 開く、`r` 更新、`Esc`/`q` 閉じる |
| 未保存確認ダイアログ | `←`/`→`・`Tab` 移動、`Enter` 実行、`S` 保存、`D`/`N` 破棄、`Esc`/`C` キャンセル |

---

## 設定ファイル・環境変数

### 設定ファイル（`settings.toml`）

- **Linux**: `$XDG_CONFIG_HOME/terminal-editor/settings.toml`（通常 `~/.config/terminal-editor/settings.toml`）
- **macOS**: `~/Library/Application Support/dev.terminal-editor.terminal-editor/settings.toml`
- **Windows**: `%APPDATA%\terminal-editor\terminal-editor\config\settings.toml`

デフォルト設定:

```toml
[markdown]
format_tables = true
format_all_tables = true
align_table_cells = true
normalize_headings_lists_and_ws = true
format_on_save = false
format_on_enter = false
```

### 環境変数

| 変数 | 用途 |
| :--- | :--- |
| `TERMINAL_EDITOR_SHELL` | ターミナル機能で起動するシェルを明示指定（最優先、全 OS 共通） |
| `SHELL` | Unix 環境のデフォルトシェル（未設定時は `/bin/sh`） |
| `COMSPEC` | Windows 環境のデフォルトシェル（未設定時は `cmd.exe`） |
| `TERMINAL_EDITOR_NESTED` | エディタから起動された子シェルに自動で `1` を設定 |
| `INSTALL_DIR` / `REPO` | `install.sh` のインストール先 / 取得元リポジトリの上書き用 |

---

## 開発・テスト

```bash
cargo check --all-targets --locked
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

アーキテクチャや設計の詳細は [docs/DESIGN.md](docs/DESIGN.md) を参照してください。
