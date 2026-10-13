import { Fragment, useMemo, useState } from "react";
import {
  DndContext,
  DragEndEvent,
  PointerSensor,
  closestCenter,
  useSensor,
  useSensors,
} from "@dnd-kit/core";
import {
  SortableContext,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import { InstanceInfo, InstanceId, PromptOption } from "../types";
import { statusLabel } from "../utils/instanceStatus";
import { splitConnectionName } from "../utils/connectionName";
import { StatusIndicator } from "./StatusIndicator";
import { useStatusTransitions } from "../hooks/useStatusTransitions";
import { TypewriterText, useChangeSeq } from "./TypewriterText";
import {
  useGpgForwardStatus,
  GpgForwardStatusEntry,
} from "../hooks/useGpgForwardStatus";

interface Props {
  instances: InstanceInfo[];
  activeId: InstanceId | null;
  onSelect: (id: InstanceId) => void;
  onClose: (id: InstanceId) => void;
  onReconnect: (id: InstanceId) => void;
  onRecreate: (id: InstanceId) => void;
  onNew: () => void;
  onOpenSettings: () => void;
  /** エラー履歴の件数（0 ならボタンを出さない） */
  errorCount: number;
  /** 最後にエラー詳細を開いた後に起きた件数 */
  unreadErrorCount: number;
  onOpenErrors: () => void;
  onReorder: (fromId: InstanceId, toId: InstanceId) => void;
  onPromptResponse: (id: InstanceId, key: string) => void;
  width: number;
  onStartResize: (e: React.MouseEvent) => void;
  onResetWidth: () => void;
}

export function Sidebar({
  instances,
  activeId,
  onSelect,
  onClose,
  onReconnect,
  onRecreate,
  onNew,
  onOpenSettings,
  errorCount,
  unreadErrorCount,
  onOpenErrors,
  onReorder,
  onPromptResponse,
  width,
  onStartResize,
  onResetWidth,
}: Props) {
  const [showHelp, setShowHelp] = useState(false);

  // 状態変化の未読マーカー
  const { unread } = useStatusTransitions(instances, activeId);

  // relay forward の疎通状態バッジ（60 秒監視ループがバックエンドで更新）
  const remoteHosts = useMemo(() => {
    const set = new Set<string>();
    for (const inst of instances) {
      if (inst.kind === "remote" && inst.host_alias) {
        set.add(inst.host_alias);
      }
    }
    return Array.from(set).sort();
  }, [instances]);
  const forwardStatuses = useGpgForwardStatus(remoteHosts);

  // クリックとドラッグを区別するため 4px の移動でアクティブ化する
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 4 } })
  );

  const handleDragEnd = (e: DragEndEvent) => {
    const { active, over } = e;
    if (!over || active.id === over.id) return;
    onReorder(active.id as InstanceId, over.id as InstanceId);
  };

  return (
    <aside className="sidebar" style={{ width, minWidth: width }}>
      <div className="sidebar-header">
        <span className="sidebar-title">Instances</span>
        <div className="sidebar-actions">
          <button className="btn-new" onClick={onNew} title="新規インスタンス (⌘T)">
            New +
          </button>
        </div>
      </div>

      <DndContext
        sensors={sensors}
        collisionDetection={closestCenter}
        onDragEnd={handleDragEnd}
      >
        <SortableContext
          items={instances.map((s) => s.id)}
          strategy={verticalListSortingStrategy}
        >
          <ul className="instance-list">
            {instances.length === 0 && (
              <li className="instance-empty">インスタンスなし</li>
            )}
            {instances.map((s) => (
              <SortableInstanceItem
                key={s.id}
                instance={s}
                isActive={s.id === activeId}
                unreadColor={unread.get(s.id)}
                forwardStatus={
                  s.host_alias ? forwardStatuses[s.host_alias] : undefined
                }
                onSelect={onSelect}
                onClose={onClose}
                onReconnect={onReconnect}
                onRecreate={onRecreate}
                onPromptResponse={onPromptResponse}
              />
            ))}
          </ul>
        </SortableContext>
      </DndContext>

      <div className="sidebar-footer">
        {errorCount > 0 && (
          <button
            className={`btn-error-log${unreadErrorCount > 0 ? " unread" : ""}`}
            onClick={onOpenErrors}
            title="接続失敗などのエラーの詳細を見る"
          >
            エラー詳細…{unreadErrorCount > 0 && ` (${unreadErrorCount})`}
          </button>
        )}
        <button className="btn-settings" onClick={onOpenSettings} title="設定">⚙</button>
        <div className="help-wrap">
          <button
            className="btn-help"
            onClick={() => setShowHelp((v) => !v)}
            title="ショートカット一覧"
          >?</button>
          {showHelp && (
            <div className="help-popover" onClick={(e) => e.stopPropagation()}>
              <div className="help-popover-title">ショートカット</div>
              <ul className="help-popover-list">
                <li><kbd>⌘T</kbd> 新規インスタンス</li>
                <li><kbd>⌘[ / ⌘]</kbd> 前後に切替</li>
                <li><kbd>⌘1</kbd>〜<kbd>⌘9</kbd> N番目を選択</li>
              </ul>
              <button className="btn-cancel btn-sm" onClick={() => setShowHelp(false)}>閉じる</button>
            </div>
          )}
        </div>
      </div>

      <div
        className="sidebar-resize-handle"
        onMouseDown={onStartResize}
        onDoubleClick={onResetWidth}
        role="separator"
        aria-orientation="vertical"
        aria-label="サイドバー幅を調整（ダブルクリックでリセット）"
        title="ドラッグで幅調整 / ダブルクリックでリセット"
      />
    </aside>
  );
}

interface SortableInstanceItemProps {
  instance: InstanceInfo;
  isActive: boolean;
  /** 未読変化マーカーの表示色（undefined = 未読なし） */
  unreadColor?: string;
  /** gpg agent forward の疎通状態（undefined = 監視対象外 / 未判定） */
  forwardStatus?: GpgForwardStatusEntry;
  onSelect: (id: InstanceId) => void;
  onClose: (id: InstanceId) => void;
  onReconnect: (id: InstanceId) => void;
  onRecreate: (id: InstanceId) => void;
  onPromptResponse: (id: InstanceId, key: string) => void;
}

function SortableInstanceItem({
  instance,
  isActive,
  unreadColor,
  forwardStatus,
  onSelect,
  onClose,
  onReconnect,
  onRecreate,
  onPromptResponse,
}: SortableInstanceItemProps) {
  const {
    attributes,
    listeners,
    setNodeRef,
    transform,
    transition,
    isDragging,
  } = useSortable({ id: instance.id });

  const style: React.CSSProperties = {
    transform: CSS.Transform.toString(transform),
    transition,
    opacity: isDragging ? 0.4 : 1,
  };

  const cls = [
    "instance-item",
    isActive ? "active" : "",
    instance.status === "disconnected" ? "disconnected" : "",
    isDragging ? "dragging" : "",
    instance.status === "agent_waiting_input" ? "waiting-input" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <li
      ref={setNodeRef}
      style={style}
      className={cls}
      onClick={() => onSelect(instance.id)}
    >
      {unreadColor && (
        <span
          className="instance-unread-dot"
          style={{ "--unread-color": unreadColor } as React.CSSProperties}
          title="未読の状態変化"
        />
      )}
      <span
        className="instance-drag-handle"
        {...attributes}
        {...listeners}
        onClick={(e) => e.stopPropagation()}
        title="ドラッグして並び替え"
      >
        ≡
      </span>
      <div className="instance-content">
        <div className="instance-row">
          <StatusIndicator status={instance.status} />
          <span
            className={`instance-kind-chip kind-${instance.kind}`}
            title={instance.kind === "remote" ? "Remote (SSH)" : "Local"}
          >
            {instance.kind === "remote" ? "R" : "L"}
          </span>
          {forwardStatus && <GpgForwardBadge entry={forwardStatus} />}
          <span
            className={`instance-name kind-${instance.kind}`}
            title={instance.name}
          >
            <InstanceName name={instance.name} />
          </span>
          <button
            className="btn-close"
            title="インスタンスを閉じる"
            onClick={(e) => { e.stopPropagation(); onClose(instance.id); }}
          >
            ×
          </button>
        </div>

        {instance.session_title && (
          <div className="instance-session-title" title={instance.session_title}>
            {instance.session_title}
          </div>
        )}
        <div className="instance-status">{statusLabel(instance.status)}</div>

        <StatusMessage instance={instance} onPromptResponse={onPromptResponse} />

        {(instance.status === "disconnected" || instance.status === "terminated") && (
          <div className="instance-recovery-actions">
            {instance.status === "disconnected" && (
              <button
                className="btn-reconnect"
                onClick={(e) => { e.stopPropagation(); onReconnect(instance.id); }}
                title="同じ tmux セッションへ再接続を試みる"
              >
                再接続
              </button>
            )}
            <button
              className="btn-recreate"
              onClick={(e) => { e.stopPropagation(); onRecreate(instance.id); }}
              title="同じ設定で新しいインスタンスを作り直す（古い側は閉じる）"
            >
              再作成
            </button>
          </div>
        )}
      </div>
    </li>
  );
}

/**
 * relay（gpg agent 等の unix socket forward）の疎通状態バッジ（v0.14）。healthy 時は非表示（クリーン UI）、
 * broken / unreachable のときだけ小さなドットで注意を引く。復旧は uplink
 * デーモンが自動で行うため、バッジは「今どうなっているか」を伝えるだけ。
 */
function GpgForwardBadge({ entry }: { entry: GpgForwardStatusEntry }) {
  if (entry.status === "healthy") {
    return null;
  }
  const { kind, label, title } = describeForwardStatus(entry);
  return (
    <span
      className={`gpg-forward-badge gpg-forward-badge--${kind}`}
      title={title}
      aria-label={label}
    >
      {label}
    </span>
  );
}

function describeForwardStatus(entry: GpgForwardStatusEntry): {
  kind: "broken" | "warn";
  label: string;
  title: string;
} {
  const checkedAgo = Math.max(
    0,
    Math.floor(Date.now() / 1000) - entry.checked_at
  );
  const agoStr = checkedAgo < 90 ? `${checkedAgo}秒前` : `${Math.floor(checkedAgo / 60)}分前`;
  switch (entry.status) {
    case "broken":
      return {
        kind: "broken",
        label: "fwd⚠",
        title: entry.auto_heal_triggered
          ? `relay 断を検知 (${agoStr})。自動で再接続を試みています`
          : `relay は繋がっていますが使えない forward があります (${agoStr})。ローカルの gpg-agent などの接続先が停止している可能性があります（ccc-ssh relay doctor <host>）`,
      };
    case "unreachable":
      return {
        kind: "warn",
        label: "fwd?",
        title: `relay に接続していません (${agoStr})。再接続待ちか、uplink が停止しています（ccc-ssh relay status <host>）`,
      };
    case "no_gpg":
      return {
        kind: "warn",
        label: "fwd−",
        title: `relay の状態を判定できません (${agoStr})`,
      };
    // TypeScript の exhaustiveness には union で healthy が残るため fallback を返す
    default:
      return { kind: "warn", label: "fwd?", title: "unknown state" };
  }
}

function StatusMessage({
  instance,
  onPromptResponse,
}: {
  instance: InstanceInfo;
  onPromptResponse: (id: InstanceId, key: string) => void;
}) {
  // メッセージ更新時もタイプライター演出（hook は早期 return より前に呼ぶ）
  const message = instance.status_message ?? "";
  const messageSeq = useChangeSeq(message);

  const status = instance.status;
  if (status === "disconnected" || status === "terminated") return null;

  // 指示待ち（permission）はボタン群、plan は1行表示
  if (status === "agent_waiting_input" && instance.pending_prompt) {
    if (instance.pending_prompt.kind === "permission") {
      return (
        <div className="instance-prompt">
          <div className="instance-message" title={instance.pending_prompt.description}>
            {instance.pending_prompt.description || "確認待ち"}
          </div>
          <div className="prompt-buttons">
            {instance.pending_prompt.options.map((opt: PromptOption) => (
              <button
                key={opt.key}
                className={`prompt-btn prompt-btn-${classifyOption(opt.label)}`}
                onClick={(e) => { e.stopPropagation(); onPromptResponse(instance.id, opt.key); }}
                title={opt.label}
              >
                {opt.label}
              </button>
            ))}
          </div>
        </div>
      );
    }
    if (instance.pending_prompt.kind === "plan") {
      return <div className="instance-message instance-message-prompt">plan 選択待ち</div>;
    }
  }

  if (instance.status_message) {
    return (
      <div className="instance-message" title={instance.status_message}>
        <TypewriterText text={instance.status_message} trigger={messageSeq} durationMs={320} />
      </div>
    );
  }

  return null;
}

/// ラベルから permission ボタンの色分けを推定する。
function classifyOption(label: string): "yes" | "no" | "neutral" {
  const lower = label.toLowerCase();
  if (lower.startsWith("no") || lower.includes("don't run") || lower.includes("keep planning")) {
    return "no";
  }
  if (lower.startsWith("yes")) {
    return "yes";
  }
  return "neutral";
}

/// 接続先の連結名（"ホスト/ディレクトリ/claude 設定"）を階層ごとに色分けし、
/// 区切りを「▸」で表示する。区切りの無い名前（手動接続など）はそのまま出す。
function InstanceName({ name }: { name: string }) {
  const parts = splitConnectionName(name);
  return (
    <>
      {parts.map((p, i) => (
        <Fragment key={i}>
          {i > 0 && <span className="instance-name-sep">▸</span>}
          <span className={`instance-name-part level-${Math.min(i + 1, 3)}`}>{p}</span>
        </Fragment>
      ))}
    </>
  );
}
