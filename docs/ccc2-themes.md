# ccc2 の配色（テーマ）

ccc2 の画面の配色は 7 つから選べる。見出しの右の「テーマ: …▾」を押すとメニューが開き、選ぶとすぐ全部のウィンドウが切り替わる。
選んだものは `~/.ccc2/ui-theme` に保存され、起動し直した後も保たれる（すべてのアカウントで共通）。

| メニューの名前 | 保存する名前 | 内容 |
|:--|:--|:--|
| ライト | `light` | 白い背景（既定） |
| ダーク | `dark` | 暗い背景 |
| ソフト | `soft` | ライトとほとんど同じ白さで、ほんのり暖色（紙のような背景・黒すぎない墨色の文字） |
| Catppuccin Latte | `catppuccin-latte` | Catppuccin の明るい配色 |
| Catppuccin Frappé | `catppuccin-frappe` | Catppuccin の暗い配色（いちばん明るい） |
| Catppuccin Macchiato | `catppuccin-macchiato` | Catppuccin の暗い配色（中間） |
| Catppuccin Mocha | `catppuccin-mocha` | Catppuccin の暗い配色（いちばん暗い） |

色の値はすべて `crates/ccc2/src/ui/mod.rs` の `theme` にある。部品の中に色を直接書かず、`theme::` の関数だけを使う。

## 1. ccc2 の 3 つ（ライト・ダーク・ソフト）

文字と状態の色の読みやすさは、テスト（`text_is_readable_in_all_themes`）で次の基準を確かめている。

- 本文の文字: 背景・横の欄・カード・入力欄・注意の枠・Diff の行の背景のどれに対しても 7:1 以上
- 補足の文字（dim）: 同じ面で 4.5:1 以上
- 補足の文字（muted）・リンク・状態の色（済み・注意・失敗など）: 背景で 4.5:1 以上、横の欄で 4:1 以上
- コードの色分け: 背景・コードの枠・Diff の行の背景で 4.5:1 以上

### ソフトの色

人間が候補を 4 回見比べて選んだもの（Epic #86。暖色を濃くした案は「色が濃い・白くない」で見送り、
画面の大部分がライトと同じくらい白く見える 3 案から「地もわずかに暖色」の案を選んだ）。

| 面 | 色 | 面 | 色 |
|:--|:--|:--|:--|
| 背景 bg | `#fffdfb` | 本文 text | `#33302c`（背景と 12.9:1） |
| 横の欄 panel | `#f8f6f2` | 補足 dim / muted | `#57524b` / `#69635b` |
| カード card | `#f4f1ec` | リンク accent | `#2b62a3` |
| カード（上に乗せたとき） | `#ebe7e0` | 済み ok | `#2f6d3a` |
| 選んだもの | `#ece5d8` | 注意 warn | `#8a5600` |
| 入力欄 | `#fffffe` | 失敗 danger | `#b03a2e` |
| 枠線 border | `#ddd9d0` | 紫 violet / 青緑 teal | `#6e47a6` / `#1f6d73` |

## 2. Catppuccin の 4 つ

### 出典とライセンス

- 色の値: Catppuccin の公式の配色（<https://github.com/catppuccin/catppuccin>・<https://github.com/catppuccin/palette>）の
  Latte・Frappé・Macchiato・Mocha の 26 色。値は公式の表のとおりに写した（ネットワークを使わない作業のため、
  写した後に公式の `palette.json` と突き合わせてはいない。食い違いを見つけたら公式に合わせて直す）
- 割り当て: Catppuccin の公式のスタイルの指針（<https://github.com/catppuccin/catppuccin/blob/main/docs/style-guide.md>）に沿って決めた
- ライセンス: Catppuccin は MIT ライセンス。ccc2 は色の値だけを使い、ソースは含めない。表記は次のとおり

```
MIT License

Copyright (c) 2021 Catppuccin

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### 割り当て

| ccc2 の面・色 | Catppuccin の色 | 指針での役割 |
|:--|:--|:--|
| 背景 bg | Base | 背景 |
| 横の欄 panel | Mantle | 一段下がった面（サイドバーなど） |
| 入力欄 | Crust | 一段下がった面 |
| カード card | Surface 0 | 面の要素 |
| カード（上に乗せたとき） | Surface 0 と Surface 1 の中間 | 面の要素 |
| 枠線 border | Surface 1 | 面の要素 |
| 選んだもの | Overlay 2 を Base に 25% 重ねた色 | 選択の背景（Overlay 2 の 20〜30%） |
| 文字を選んだ範囲 | Overlay 2 の 30% | 選択の背景 |
| 本文 text | Text | 本文 |
| 補足 dim / muted | Subtext 1 / Subtext 0 | 副見出し・ラベル |
| リンク accent | Blue | リンク |
| 済み ok / 注意 warn / 失敗 danger | Green / Yellow / Red | 成功 / 警告 / エラー |
| 紫 violet / 青緑 teal | Mauve / Teal | （ccc2 の状態の色: 確認待ち / バックグラウンド処理待ち） |
| 注意の枠の背景 | Yellow を Base に 18% 重ねた色 | 警告 |
| Diff の足した行 / 消した行 | Green / Red を Base に 18% 重ねた色 | Diff |
| コード | キーワード Mauve・文字列 Green・コメント Overlay 2・数 Peach・型 Yellow・キー Blue・属性など Pink | コードの指針 |

### 使った色の値

| 名前 | Latte | Frappé | Macchiato | Mocha |
|:--|:--|:--|:--|:--|
| Base | `#eff1f5` | `#303446` | `#24273a` | `#1e1e2e` |
| Mantle | `#e6e9ef` | `#292c3c` | `#1e2030` | `#181825` |
| Crust | `#dce0e8` | `#232634` | `#181926` | `#11111b` |
| Surface 0 | `#ccd0da` | `#414559` | `#363a4f` | `#313244` |
| Surface 1 | `#bcc0cc` | `#51576d` | `#494d64` | `#45475a` |
| Overlay 2 | `#7c7f93` | `#949cbb` | `#939ab7` | `#9399b2` |
| Subtext 0 | `#6c6f85` | `#a5adce` | `#a5adcb` | `#a6adc8` |
| Subtext 1 | `#5c5f77` | `#b5bfe2` | `#b8c0e0` | `#bac2de` |
| Text | `#4c4f69` | `#c6d0f5` | `#cad3f5` | `#cdd6f4` |
| Blue | `#1e66f5` | `#8caaee` | `#8aadf4` | `#89b4fa` |
| Green | `#40a02b` | `#a6d189` | `#a6da95` | `#a6e3a1` |
| Yellow | `#df8e1d` | `#e5c890` | `#eed49f` | `#f9e2af` |
| Red | `#d20f39` | `#e78284` | `#ed8796` | `#f38ba8` |
| Mauve | `#8839ef` | `#ca9ee6` | `#c6a0f6` | `#cba6f7` |
| Teal | `#179299` | `#81c8be` | `#8bd5ca` | `#94e2d5` |
| Peach | `#fe640b` | `#ef9f76` | `#f5a97f` | `#fab387` |
| Pink | `#ea76cb` | `#f4b8e4` | `#f5bde6` | `#f5c2e7` |

### 読みやすさ（コントラスト）

公式の色の値をそのまま使うため、ccc2 の 3 つの基準（1 章）に届かない所がある。テスト（`catppuccin_text_is_readable`）では、
本文が背景で 7:1 以上・どの面でも 4.5:1 以上、補足の文字（dim）が背景で 4.5:1 以上・どの面でも 3:1 以上であることだけを確かめている。
ccc2 の基準に届かない所（数字は明暗の比）:

| テーマ | 届かない所 |
|:--|:--|
| Latte | 本文: 横の欄 6.6・カード 5.2・カード（上に乗せたとき）4.8・入力欄 6.0・注意の枠 6.1・Diff 5.9 / 5.2。補足 dim: カード 4.1・3.7。背景に対して muted 4.4・リンク 4.3・済み 3.0・注意 2.3・青緑 3.3。注意の枠の中の注意の色 2.0。コードの色分けは 1.7〜3.5 |
| Frappé | 本文: カード 6.2・カード（上に乗せたとき）5.4・注意の枠 5.3・Diff 5.4 / 6.1。コード: キーワード 3.8・コメント 3.1・数 3.9・キー 3.6 |
| Macchiato | 本文: カード（上に乗せたとき）6.5・注意の枠 6.3・Diff の足した行 6.5。コード: キーワード 4.5（境目）・コメント 3.5・キー 4.3 |
| Mocha | 本文: 注意の枠 6.9。コード: コメント 3.7 |

Latte は明るい背景に彩度の高い色を置く配色のため、「注意」（Yellow）・「済み」（Green）の文字と、コードの色分けが特に薄く見える。
読みにくいときは ライト・ソフト・ダーク か、暗い 3 つの Catppuccin を使う。
