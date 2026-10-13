import { ErrorEntry } from "../utils/errorLog";

interface Props {
  entries: ErrorEntry[];
  onClear: () => void;
  onClose: () => void;
}

function formatTime(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getMonth() + 1}/${d.getDate()} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

/** エラー履歴の一覧（新しい順）。サイドバーの「エラー詳細…」から開く。 */
export function ErrorLogDialog({ entries, onClear, onClose }: Props) {
  return (
    <div className="dialog-overlay" onClick={onClose}>
      <div
        className="dialog error-log-dialog"
        onClick={(e) => e.stopPropagation()}
        onKeyDown={(e) => { if (e.key === "Escape") onClose(); }}
        tabIndex={-1}
      >
        <div className="dialog-header">
          <span className="dialog-title">エラー詳細</span>
        </div>
        <div className="error-log-body">
          {entries.length === 0 ? (
            <div className="error-log-empty">エラーはありません</div>
          ) : (
            <ul className="error-log-list">
              {entries.map((e) => (
                <li key={e.id} className="error-log-item">
                  <div className="error-log-meta">
                    {formatTime(e.at)}
                    {e.count > 1 && <span className="error-log-count">×{e.count}</span>}
                  </div>
                  <div className="error-log-message">{e.message}</div>
                </li>
              ))}
            </ul>
          )}
        </div>
        <div className="settings-footer">
          <button className="btn-cancel" onClick={onClear} disabled={entries.length === 0}>
            クリア
          </button>
          <button className="btn-primary" onClick={onClose} autoFocus>
            閉じる
          </button>
        </div>
      </div>
    </div>
  );
}
