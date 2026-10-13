import { useCallback, useRef, useState } from "react";
import { appendError, ErrorEntry } from "../utils/errorLog";

/**
 * 接続失敗などのエラーを履歴として溜める。
 *
 * 画面右下のバルーンで都度出す代わりに、サイドバーの「エラー詳細…」から
 * まとめて見せる。未読数は最後にダイアログを開いた後に起きた件数。
 */
export function useErrorLog() {
  const [entries, setEntries] = useState<ErrorEntry[]>([]);
  const [unread, setUnread] = useState(0);
  const nextIdRef = useRef(1);

  const reportError = useCallback((message: string) => {
    const id = nextIdRef.current++;
    setEntries((prev) => appendError(prev, message, Date.now(), id));
    setUnread((n) => n + 1);
  }, []);

  const markRead = useCallback(() => setUnread(0), []);

  const clear = useCallback(() => {
    setEntries([]);
    setUnread(0);
  }, []);

  return { entries, unread, reportError, markRead, clear };
}
