/** エラー履歴の 1 件。同じメッセージが続いた場合は `count` を増やして 1 件にまとめる。 */
export interface ErrorEntry {
  id: number;
  /** 最後に発生した時刻（unix ms） */
  at: number;
  message: string;
  count: number;
}

/** 保持する件数の上限。古いものから捨てる。 */
export const ERROR_LOG_LIMIT = 50;

/**
 * エラー履歴（新しい順）に 1 件追加する。
 *
 * 直前と同じメッセージなら新しい行を作らず、回数と時刻だけ更新する
 * （切断中のキー入力のように、同じエラーが連続して起きる場合に履歴が埋まらないように）。
 */
export function appendError(
  entries: ErrorEntry[],
  message: string,
  now: number,
  nextId: number
): ErrorEntry[] {
  const [latest, ...rest] = entries;
  if (latest && latest.message === message) {
    return [{ ...latest, at: now, count: latest.count + 1 }, ...rest];
  }
  return [{ id: nextId, at: now, message, count: 1 }, ...entries].slice(0, ERROR_LOG_LIMIT);
}
