import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  RelayConfig,
  RelayConfigView,
  RelayForwardDef,
  RelayResolveView,
  RelayRule,
  RelayUplinkRow,
  SshHost,
} from "../types";

const HEALTH_LABEL: Record<string, string> = {
  healthy: "疎通中",
  broken: "不調",
  unreachable: "未接続",
  no_forward: "無効",
};

const PHASE_LABEL: Record<string, string> = {
  connecting: "接続中",
  connected: "疎通しています",
  retrying: "再接続待ち",
  auth_failed: "認証に失敗（BatchMode では自動復旧しません）",
  stopped: "停止",
};

/** 状態に応じたドットの色分け（healthy 以外だけ目立たせる）。 */
function healthKind(row: RelayUplinkRow): "ok" | "warn" | "bad" | "off" {
  if (!row.enabled) return "off";
  if (!row.running) return "warn";
  switch (row.health) {
    case "healthy":
      return "ok";
    case "broken":
      return "bad";
    default:
      return "warn";
  }
}

function ago(epoch: number): string {
  const diff = Math.max(0, Math.floor(Date.now() / 1000) - epoch);
  if (diff < 60) return `${diff} 秒前`;
  if (diff < 3600) return `${Math.floor(diff / 60)} 分前`;
  if (diff < 86400) return `${Math.floor(diff / 3600)} 時間前`;
  return `${Math.floor(diff / 86400)} 日前`;
}

function isWildcard(pattern: string): boolean {
  return pattern.includes("*") || pattern.includes("?");
}

const GPG_PRESET: RelayForwardDef = { name: "gpg", kind: "gpg" };

/** 同じルール内で重複しない forward 名を作る。 */
function uniqueName(rule: RelayRule, base: string): string {
  const names = new Set(rule.forwards.map((f) => f.name));
  if (!names.has(base)) return base;
  for (let i = 2; ; i++) {
    if (!names.has(`${base}${i}`)) return `${base}${i}`;
  }
}

/**
 * unix socket forward（relay 方式）の管理（specs/remote-forwards.md）。
 *
 * 上段はホストパターンごとのルール編集（下書きを持ち、「保存」で
 * ~/.ccc/remote-forwards.json に書く）。中段は任意のホストに何が適用されるかの確認、
 * 下段はホスト単位の常駐 uplink の状態と起動停止。操作は `ccc-ssh relay` と
 * 同じバックエンドを叩く（GUI と CLI で挙動が割れない）。
 */
export function RemoteForwardPanel() {
  const [view, setView] = useState<RelayConfigView | null>(null);
  const [draft, setDraft] = useState<RelayConfig | null>(null);
  const [rows, setRows] = useState<RelayUplinkRow[]>([]);
  const [hosts, setHosts] = useState<SshHost[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [busyHost, setBusyHost] = useState<string | null>(null);
  const [newPattern, setNewPattern] = useState("");
  const [previewHost, setPreviewHost] = useState("");
  const [preview, setPreview] = useState<RelayResolveView | null>(null);
  /** ホストごとの移行漏れ診断結果（ssh -G を走らせるので明示操作でのみ実行） */
  const [staleConfig, setStaleConfig] = useState<Record<string, string[]>>({});

  const dirty = useMemo(
    () => view != null && JSON.stringify(view.config) !== JSON.stringify(draft),
    [view, draft]
  );

  const loadConfig = useCallback(async () => {
    try {
      const v = await invoke<RelayConfigView>("relay_config_get");
      setView(v);
      setDraft(structuredClone(v.config));
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const loadRows = useCallback(async () => {
    try {
      setRows(await invoke<RelayUplinkRow[]>("relay_uplinks"));
    } catch (e) {
      setError(String(e));
    }
  }, []);

  useEffect(() => {
    loadConfig();
    loadRows();
    invoke<SshHost[]>("list_ssh_hosts")
      .then(setHosts)
      .catch(() => {});
  }, [loadConfig, loadRows]);

  // uplink の状態は常駐プロセス側で変わるので、開いている間だけ緩く追従する
  useEffect(() => {
    const timer = setInterval(loadRows, 5000);
    return () => clearInterval(timer);
  }, [loadRows]);

  // ─── ルールの編集（下書き） ────────────────────────────────────────────────

  const updateRule = useCallback(
    (index: number, update: (rule: RelayRule) => RelayRule) => {
      setDraft((prev) =>
        prev
          ? { ...prev, rules: prev.rules.map((r, i) => (i === index ? update(r) : r)) }
          : prev
      );
    },
    []
  );

  const updateForward = useCallback(
    (ruleIndex: number, fwdIndex: number, patch: Partial<RelayForwardDef>) => {
      updateRule(ruleIndex, (rule) => ({
        ...rule,
        forwards: rule.forwards.map((f, i) => (i === fwdIndex ? { ...f, ...patch } : f)),
      }));
    },
    [updateRule]
  );

  const moveRule = useCallback((index: number, delta: number) => {
    setDraft((prev) => {
      if (!prev) return prev;
      const target = index + delta;
      if (target < 0 || target >= prev.rules.length) return prev;
      const rules = [...prev.rules];
      [rules[index], rules[target]] = [rules[target], rules[index]];
      return { ...prev, rules };
    });
  }, []);

  const addRule = useCallback(() => {
    const pattern = newPattern.trim();
    if (!pattern || !draft) return;
    if (draft.rules.some((r) => r.host === pattern)) {
      setError(`${pattern} のルールは既にあります`);
      return;
    }
    setDraft({
      ...draft,
      rules: [...draft.rules, { host: pattern, forwards: [{ ...GPG_PRESET }] }],
    });
    setNewPattern("");
    setError(null);
  }, [newPattern, draft]);

  const handleSave = useCallback(async () => {
    if (!draft) return;
    setSaving(true);
    setError(null);
    try {
      await invoke("relay_config_save", { config: draft });
      await loadConfig();
      await loadRows();
      setPreview(null);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }, [draft, loadConfig, loadRows]);

  const handlePreview = useCallback(async () => {
    const host = previewHost.trim();
    if (!host) return;
    try {
      setPreview(await invoke<RelayResolveView>("relay_resolve", { hostAlias: host }));
    } catch (e) {
      setError(String(e));
    }
  }, [previewHost]);

  // ─── uplink の操作 ────────────────────────────────────────────────────────

  /** 1 ホストに対する操作。戻り値の行で該当行だけ差し替える。 */
  const run = useCallback(
    async (host: string, command: string) => {
      setBusyHost(host);
      setError(null);
      try {
        const updated = await invoke<RelayUplinkRow>(command, { hostAlias: host });
        setRows((prev) => prev.map((r) => (r.host_alias === host ? updated : r)));
      } catch (e) {
        setError(String(e));
        loadRows();
      } finally {
        setBusyHost(null);
      }
    },
    [loadRows]
  );

  const handleForget = useCallback(
    async (host: string) => {
      setBusyHost(host);
      setError(null);
      try {
        await invoke("relay_forget", { hostAlias: host });
        await loadRows();
      } catch (e) {
        setError(String(e));
      } finally {
        setBusyHost(null);
      }
    },
    [loadRows]
  );

  const handleDiagnose = useCallback(async (host: string) => {
    setBusyHost(host);
    try {
      const found = await invoke<string[]>("relay_stale_config", { hostAlias: host });
      setStaleConfig((prev) => ({ ...prev, [host]: found }));
    } catch (e) {
      setError(String(e));
    } finally {
      setBusyHost(null);
    }
  }, []);

  if (!draft || !view) {
    return (
      <div className="settings-panel">
        <h3 className="settings-panel-title">リモートフォワード</h3>
        {error && <div className="archive-error">{error}</div>}
      </div>
    );
  }

  return (
    <div className="settings-panel">
      <h3 className="settings-panel-title">リモートフォワード</h3>

      <div className="forwards-header">
        <span className="forwards-note muted" style={{ padding: 0, border: "none" }}>
          リモートの常駐 relay が unix socket を所有し、ローカルの socket へ中継します。
          復旧は自動です。
        </span>
      </div>

      {error && <div className="archive-error">{error}</div>}
      {view.from_legacy && (
        <div className="forwards-conflict-banner">
          旧形式の <code>gpg.json</code> から読み込んだ内容です。保存すると{" "}
          <code>remote-forwards.json</code> に書き出され、以後はそちらを使います。
        </div>
      )}

      {/* ─── ルール ─── */}
      <div className="relay-section-title">ルール</div>
      {draft.rules.length === 0 ? (
        <div className="archive-empty">
          ルールがありません。下の欄からホストパターンを追加してください。
        </div>
      ) : (
        <div className="archive-list">
          {draft.rules.map((rule, ri) => (
            <div key={ri} className="gpg-row">
              <div className="forwards-item-main">
                <input
                  className="forwards-input relay-pattern-input"
                  value={rule.host}
                  onChange={(e) => updateRule(ri, (r) => ({ ...r, host: e.target.value }))}
                  aria-label="ホストパターン"
                />
                <span className="badge">{isWildcard(rule.host) ? "ワイルドカード" : "完全一致"}</span>
                <label className="forwards-scope" style={{ margin: 0 }}>
                  <input
                    type="checkbox"
                    checked={rule.enabled !== false}
                    onChange={(e) =>
                      updateRule(ri, (r) => ({ ...r, enabled: e.target.checked ? null : false }))
                    }
                  />
                  有効
                </label>
                <label className="forwards-scope" style={{ margin: 0 }}>
                  grace
                  <input
                    className="forwards-input forwards-port"
                    style={{ width: 56 }}
                    type="number"
                    min={0}
                    placeholder="5"
                    value={rule.grace_secs ?? ""}
                    onChange={(e) =>
                      updateRule(ri, (r) => ({
                        ...r,
                        grace_secs: e.target.value === "" ? null : Number(e.target.value),
                      }))
                    }
                  />
                  秒
                </label>
                <span className="gpg-actions">
                  <button
                    className="forwards-remove"
                    onClick={() => moveRule(ri, -1)}
                    disabled={ri === 0}
                    title="上へ（ワイルドカード同士は上にある方が優先）"
                  >
                    ↑
                  </button>
                  <button
                    className="forwards-remove"
                    onClick={() => moveRule(ri, 1)}
                    disabled={ri === draft.rules.length - 1}
                    title="下へ"
                  >
                    ↓
                  </button>
                  <button
                    className="forwards-remove"
                    onClick={() =>
                      setDraft({ ...draft, rules: draft.rules.filter((_, i) => i !== ri) })
                    }
                  >
                    削除
                  </button>
                </span>
              </div>

              <div className="relay-fwd-list">
                {rule.forwards.length === 0 && (
                  <div className="gpg-detail muted">
                    forward なし（{rule.enabled === false ? "このホストを無効化するルール" : "他のルールの forward だけが当たります"}）
                  </div>
                )}
                {rule.forwards.map((f, fi) => {
                  const masked = f.enabled === false;
                  const isGpg = f.kind === "gpg";
                  return (
                    <div key={fi} className="relay-fwd-row">
                      <input
                        className="forwards-input relay-fwd-name"
                        value={f.name}
                        onChange={(e) => updateForward(ri, fi, { name: e.target.value })}
                        aria-label="forward 名"
                      />
                      <select
                        className="forwards-input"
                        value={f.kind ?? "socket"}
                        onChange={(e) =>
                          updateForward(ri, fi, {
                            kind: e.target.value as RelayForwardDef["kind"],
                          })
                        }
                        disabled={masked}
                      >
                        <option value="socket">socket</option>
                        <option value="gpg">gpg</option>
                      </select>
                      <input
                        className="forwards-input relay-fwd-path"
                        placeholder={isGpg ? "remote（gpg の既定）" : "remote: ~/.ccc/run/x.sock"}
                        value={f.remote ?? ""}
                        onChange={(e) =>
                          updateForward(ri, fi, { remote: e.target.value || null })
                        }
                        disabled={masked}
                      />
                      <span className="muted">→</span>
                      <input
                        className="forwards-input relay-fwd-path"
                        placeholder={isGpg ? "local（S.gpg-agent.extra）" : "local: /path/to/local.sock"}
                        value={f.local ?? ""}
                        onChange={(e) =>
                          updateForward(ri, fi, { local: e.target.value || null })
                        }
                        disabled={masked}
                      />
                      <label
                        className="forwards-scope"
                        style={{ margin: 0 }}
                        title="他のルールで定義された同名の forward を、このルールが当たるホストでは使わない"
                      >
                        <input
                          type="checkbox"
                          checked={masked}
                          onChange={(e) =>
                            updateForward(ri, fi, { enabled: e.target.checked ? false : null })
                          }
                        />
                        打ち消し
                      </label>
                      <button
                        className="forwards-remove"
                        onClick={() =>
                          updateRule(ri, (r) => ({
                            ...r,
                            forwards: r.forwards.filter((_, i) => i !== fi),
                          }))
                        }
                      >
                        ×
                      </button>
                    </div>
                  );
                })}
                <div className="relay-fwd-row">
                  <button
                    className="forwards-remove"
                    onClick={() =>
                      updateRule(ri, (r) => ({
                        ...r,
                        forwards: [
                          ...r.forwards,
                          { name: uniqueName(r, "sock"), kind: "socket", remote: null, local: null },
                        ],
                      }))
                    }
                  >
                    + socket
                  </button>
                  <button
                    className="forwards-remove"
                    onClick={() =>
                      updateRule(ri, (r) => ({
                        ...r,
                        forwards: [...r.forwards, { ...GPG_PRESET, name: uniqueName(r, "gpg") }],
                      }))
                    }
                  >
                    + gpg
                  </button>
                </div>
              </div>
            </div>
          ))}
        </div>
      )}

      <div className="forwards-add-row">
        <input
          className="forwards-input forwards-host-input"
          list="relay-host-candidates"
          placeholder="ホストパターン（例: mydev-* / ssh の接続先名）"
          value={newPattern}
          onChange={(e) => setNewPattern(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") addRule();
          }}
        />
        <datalist id="relay-host-candidates">
          {hosts.map((h) => (
            <option key={h.alias} value={h.alias} />
          ))}
        </datalist>
        <button className="forwards-add-button" onClick={addRule} disabled={!newPattern.trim()}>
          ルールを追加
        </button>
        <span style={{ flex: 1 }} />
        <button
          className="forwards-reload"
          onClick={() => setDraft(structuredClone(view.config))}
          disabled={!dirty || saving}
        >
          元に戻す
        </button>
        <button className="forwards-add-button" onClick={handleSave} disabled={!dirty || saving}>
          {saving ? "保存中…" : dirty ? "保存" : "保存済み"}
        </button>
      </div>

      {/* ─── 適用内容の確認 ─── */}
      <div className="relay-section-title">ホストごとの適用内容</div>
      <div className="forwards-add-row">
        <input
          className="forwards-input forwards-host-input"
          list="relay-host-candidates"
          placeholder="ホスト（ssh の接続先名）"
          value={previewHost}
          onChange={(e) => setPreviewHost(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") handlePreview();
          }}
        />
        <button
          className="forwards-reload"
          onClick={handlePreview}
          disabled={!previewHost.trim()}
          title="保存済みの設定で判定します"
        >
          確認
        </button>
      </div>
      {preview && (
        <div className="gpg-row">
          <div className="gpg-detail muted">
            {dirty && (
              <>
                ※ 未保存の変更は反映されていません
                <br />
              </>
            )}
            当たるルール（優先順）:{" "}
            {preview.matched_rules.length > 0 ? preview.matched_rules.join(", ") : "なし"}
            <br />
            {preview.resolved ? (
              <>
                grace {preview.resolved.grace_secs} 秒
                {preview.resolved.forwards.map((f) => (
                  <div key={f.name}>
                    {f.name}: {f.remote ?? "(gpg の既定)"} → {f.local}（{f.from_rule}）
                  </div>
                ))}
                {preview.resolved.warnings.map((w) => (
                  <div key={w} className="forwards-item-error">
                    {w}
                  </div>
                ))}
              </>
            ) : (
              "このホストでは relay を使いません"
            )}
          </div>
        </div>
      )}

      {/* ─── uplink ─── */}
      <div className="relay-section-title">
        uplink（ホストごとの常駐プロセス）
        <button className="forwards-reload" onClick={loadRows} style={{ marginLeft: 8 }}>
          更新
        </button>
      </div>
      {rows.length === 0 ? (
        <div className="archive-empty">
          uplink はまだありません。インスタンスの起動や <code>ccc-ssh</code>{" "}
          での接続時に自動で起動します。
        </div>
      ) : (
        <div className="archive-list">
          {rows.map((row) => {
            const kind = healthKind(row);
            const busy = busyHost === row.host_alias;
            const stale = staleConfig[row.host_alias];
            return (
              <div key={row.host_alias} className="gpg-row">
                <div className="forwards-item-main">
                  <span className={`gpg-dot gpg-dot--${kind}`} aria-hidden="true" />
                  <span className="forwards-host">{row.host_alias}</span>
                  <span className="badge">
                    {row.enabled ? HEALTH_LABEL[row.health] ?? row.health : "無効"}
                  </span>
                  {row.last_ok_epoch != null && (
                    <span className="forwards-note muted" style={{ padding: 0, border: "none" }}>
                      最終疎通 {ago(row.last_ok_epoch)}
                    </span>
                  )}
                  <span className="gpg-actions">
                    {row.enabled && !row.running && (
                      <button
                        className="forwards-add-button"
                        onClick={() => run(row.host_alias, "relay_up")}
                        disabled={busy}
                      >
                        起動
                      </button>
                    )}
                    {row.running && (
                      <>
                        <button
                          className="forwards-remove"
                          onClick={() => run(row.host_alias, "relay_restart")}
                          disabled={busy}
                          title="停止してから起動し直します"
                        >
                          張り直す
                        </button>
                        <button
                          className="forwards-remove"
                          onClick={() => run(row.host_alias, "relay_down")}
                          disabled={busy}
                        >
                          停止
                        </button>
                      </>
                    )}
                    <button
                      className="forwards-remove"
                      onClick={() => handleDiagnose(row.host_alias)}
                      disabled={busy}
                      title="ssh config に古い RemoteForward が残っていないか調べます"
                    >
                      診断
                    </button>
                    {!row.running && (
                      <button
                        className="forwards-remove"
                        onClick={() => handleForget(row.host_alias)}
                        disabled={busy}
                        title="停止中の記録を一覧から消します（設定は変わりません）"
                      >
                        記録を消す
                      </button>
                    )}
                  </span>
                </div>

                <div className="gpg-detail muted">
                  {row.running ? (
                    <>
                      {PHASE_LABEL[row.phase ?? ""] ?? "起動直後"}
                      {row.generation > 0 &&
                        ` / 世代 ${row.generation} / 再接続 ${row.reconnects} 回`}
                    </>
                  ) : row.enabled ? (
                    "uplink 停止中"
                  ) : (
                    "このホストでは relay を使いません"
                  )}
                  {row.forwards.map((f) => (
                    <div key={f.name}>
                      {f.name}: {f.remote ?? "(gpg の既定)"} → {f.local} [{f.local_status}]
                    </div>
                  ))}
                </div>

                {row.last_error && <div className="forwards-item-error">{row.last_error}</div>}

                {stale != null &&
                  (stale.length === 0 ? (
                    <div className="gpg-detail muted">
                      ssh config に unix socket の RemoteForward は残っていません。
                    </div>
                  ) : (
                    <div className="forwards-item-error">
                      ssh config に RemoteForward が残っています（{stale.length} 件）。
                      素の ssh で接続した瞬間にリモートの socket が上書きされます。
                      ~/.ssh/config から削除し、`ccc-ssh down` で既存 master を畳んでください。
                      {stale.map((line) => (
                        <div key={line} className="forwards-spec">
                          {line}
                        </div>
                      ))}
                    </div>
                  ))}
              </div>
            );
          })}
        </div>
      )}

      <div className="forwards-note muted">
        同じホストに複数のルールが当たると forward は名前単位で合算され、同じ名前なら
        完全一致のルール &gt; ワイルドカードのルール（同種なら上にある方）が使われます。
        remote の <code>~/</code> はリモートの HOME です。
        <br />
        設定の実体は <code>{view.path}</code>、CLI からは <code>ccc-ssh relay</code>{" "}
        で同じ操作ができます。<strong>ssh config に同じ socket の RemoteForward を残さない</strong>
        でください（「診断」で検出できます）。
      </div>
    </div>
  );
}
