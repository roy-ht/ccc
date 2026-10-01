// 接続先の階層名（ホスト / 作業ディレクトリ / 起動設定）の連結と分解。
// インスタンス名は連結済みの文字列で保持し、表示時に分解して装飾する。

export const CONNECTION_NAME_SEPARATOR = "/";

/** 各階層の名前を "階層1/階層2/階層3" に連結する。空の階層は "(未設定)" で埋める。 */
export function joinConnectionName(parts: string[]): string {
  return parts
    .map((p) => p.trim() || "(未設定)")
    .join(CONNECTION_NAME_SEPARATOR);
}

/** 連結名を階層ごとに分解する。区切りを含まない名前（手動接続など）は 1 要素になる。 */
export function splitConnectionName(name: string): string[] {
  const parts = name.split(CONNECTION_NAME_SEPARATOR);
  return parts.some((p) => p === "") ? [name] : parts;
}
