# ccc2.app の署名と macOS の許可

ccc2.app を手元の証明書で署名し、作り直しても macOS の許可（フルディスクアクセス・書類フォルダなど）が残るようにする手順です。

## 1. なぜ証明書で署名するか

macOS の許可（TCC）は、アプリの署名の「指定要件（designated requirement）」に結びついて覚えられます。

| 署名 | 指定要件（`codesign -d -r- <アプリ>`） | 作り直したとき |
|---|---|---|
| ad-hoc（証明書なし） | `cdhash H"…"`（中身のハッシュ） | ハッシュが変わるので別のアプリとみなされる。一覧では入のままでも効かない |
| 手元の証明書 | `identifier "io.github.roy-ht.ccc2" and certificate leaf = H"…"`（identifier と証明書） | 同じ証明書なら同じアプリとみなされ、許可が残る |

`just app`（`scripts/sign-app.sh`）は、次の順に署名の identity を選びます。

1. 環境変数 `CCC2_SIGN_IDENTITY`（Developer ID など。`-` なら ad-hoc）
2. キーチェーンのコード署名の証明書「`ccc2 local signing`」
3. キーチェーンのコード署名の証明書「`vvv local signing`」（手元の vvv と共用する）
4. どれも無ければ ad-hoc にして、警告を出す（「警告: ad-hoc で署名しました…」）

アプリ（`ccc2`）と同梱の `ccc2-runtime`・`ccc2-mcp` を、同じ identity・hardened runtime で、中から順に署名します。
secure timestamp（Apple の時刻サーバーと通信する）は Developer ID のときだけ付けます。

### 証明書を共用するか分けるか

推しは **vvv と共用する（「vvv local signing」をそのまま使う）** です。

- どちらも手元だけで使う自己署名の証明書で、同じログインキーチェーンに入る。分けても、鍵が漏れたときの影響の範囲は変わらない
- 共用なら、すでにある証明書で済み、新しくキーチェーンを操作しなくてよい
- 分けたいときは「ccc2 local signing」を作れば、そちらが優先される。ただし証明書が変わると指定要件も変わるので、
  切り替えたときに一度だけ許可を付け直す（3 章）

## 2. 証明書の作り方（初回だけ・人間がする）

キーチェーンの操作は人間が行います（Agent はキーチェーンや信頼の設定を変えません）。
すでに `security find-identity -p codesigning` に「vvv local signing」が出るなら、この章は要りません。

1. アプリケーション > ユーティリティ > キーチェーンアクセス を開く
2. メニューの キーチェーンアクセス > 証明書アシスタント > 証明書を作成… を選ぶ
3. 次のように入れて「作成」:
   - 名前: `ccc2 local signing`（共用するなら `vvv local signing`）
   - 固有名の種類: 自己署名ルート
   - 証明書のタイプ: コード署名
4. できたか確かめる:

   ```sh
   security find-identity -p codesigning
   ```

   名前が出れば OK です。「`CSSMERR_TP_NOT_TRUSTED`」と出ても、手元で署名するだけなら困りません
   （信頼の設定を「常に信頼」に変える必要はありません）。
5. `just app` を流す。初めて codesign が証明書の鍵を使うときにキーチェーンのパスワードを聞かれたら、「常に許可」を選ぶ。
   最後に「署名: <名前>」と出れば、証明書で署名できています

## 3. 新しい署名のアプリに移るとき（一度だけ許可を付け直す）

ad-hoc のアプリから証明書で署名したアプリに移るとき（または証明書を替えたとき）は、指定要件が変わるので、一度だけ許可を付け直します。
以後、同じ証明書で作り直すかぎり、付け直しは要りません。

1. `just install` で `~/Applications/ccc2.app` に入れる
2. メニューバーの ccc2 のアイコンの「アプリだけ終了（エージェントは動き続ける）」を選ぶ（`docs/ccc2-app-restart.md`）
3. 古い許可を消す。どちらかで:
   - システム設定 > プライバシーとセキュリティ > フルディスクアクセス で ccc2 を選び「−」で消す。
     「ファイルとフォルダ」など、ほかの一覧に ccc2 があれば同じく消す
   - またはターミナルで `tccutil reset All io.github.roy-ht.ccc2`（この ccc2 の許可だけを消す）
4. フルディスクアクセスの一覧で「＋」から `~/Applications/ccc2.app` を足して入にする
5. ccc2 を開き直す。書類フォルダなどを聞かれたら「許可」を押す

一覧に古い ccc2 が残ったままだと、同じ名前が 2 つ並んで、どちらが効いているか分からなくなります。必ず消してから足し直してください。

## 4. 確かめ方

```sh
codesign -d -r- dist/ccc2.app                         # designated => identifier "io.github.roy-ht.ccc2" and certificate leaf = H"…"
codesign -d -r- dist/ccc2.app/Contents/MacOS/ccc2-runtime
codesign --verify --deep --strict dist/ccc2.app       # 何も出なければ通っている
```

2 回組み立てて、指定要件が同じ（`cdhash` が出ない）ことを見ます。`scripts/sign-app.sh` は最後に、3 つの実行ファイルの
Identifier・Authority・指定要件を出します。

実行基盤の入れ替え（`ccc2-rt` のビルドの印）は、実行ファイルの `dev:ino:mtime:size` で決まり、署名とは独立です。
