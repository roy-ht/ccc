# ccc2 で herdr-core に加えた変更

取り込み元: https://github.com/herdrdev/herdr-core @ ec8adcd（0.1.17、Apache-2.0）

- 実行ファイル（`[[bin]]`・`main.rs`・macOS の Info.plist を埋め込む `build.rs`）を外し、ライブラリとしてだけ使う。
  実行ファイルは `crates/ccc2-runtime`
- `machines.rs`: Windows 用インストーラーの埋め込みパスを、このディレクトリの `distribution/` に変更
- `platform/systemd.rs`: リモートの初回起動時に linger を自動で有効にしない（`CCC2_ALLOW_LINGER` があるときだけ試す）
- ghostty-vt: ghostty の場所を `third_party/ghostty` に変更し、xcframework を作らない（Xcode 本体が不要になる）
