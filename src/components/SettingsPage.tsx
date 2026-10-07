import { useState, useCallback, useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  AppSettings,
  ConnectionHost,
  ConnectionDirectory,
  ConnectionLauncher,
  PresetTarget,
  SshHost,
  CliToolStatus,
  InstallResult,
} from "../types";
import { joinConnectionName } from "../utils/connectionName";
import { useClaudeProfiles } from "../hooks/useClaudeProfiles";
import { TERMINAL_THEMES, DEFAULT_TERMINAL_THEME_ID } from "../constants";
import { ConfirmDialog } from "./ConfirmDialog";
import { ForwardsPanel } from "./ForwardsPanel";
import { RemoteForwardPanel } from "./RemoteForwardPanel";

type Category = "display" | "connections" | "forwards" | "relay" | "tools";

interface Props {
  settings: AppSettings;
  onSave: (settings: AppSettings) => Promise<void>;
  onClose: () => void;
}

export function SettingsPage({ settings, onSave, onClose }: Props) {
  const [category, setCategory] = useState<Category>("display");

  const handleKeyDown = useCallback(
    (e: React.KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    },
    [onClose]
  );

  return (
    <div className="settings-page" onKeyDown={handleKeyDown}>
      <div className="settings-page-header">
        <span className="settings-page-title">設定</span>
        <button className="btn-cancel" onClick={onClose}>閉じる</button>
      </div>
      <div className="settings-page-body">
        <nav className="settings-nav">
          <button
            className={`settings-nav-item${category === "display" ? " active" : ""}`}
            onClick={() => setCategory("display")}
          >
            画面設定
          </button>
          <button
            className={`settings-nav-item${category === "connections" ? " active" : ""}`}
            onClick={() => setCategory("connections")}
          >
            接続先設定
          </button>
          <button
            className={`settings-nav-item${category === "forwards" ? " active" : ""}`}
            onClick={() => setCategory("forwards")}
          >
            ポートフォワード
          </button>
          <button
            className={`settings-nav-item${category === "relay" ? " active" : ""}`}
            onClick={() => setCategory("relay")}
          >
            リモートフォワード
          </button>
          <button
            className={`settings-nav-item${category === "tools" ? " active" : ""}`}
            onClick={() => setCategory("tools")}
          >
            ツール
          </button>
        </nav>
        <div className="settings-detail">
          {category === "display" && (
            <DisplaySettingsPanel settings={settings} onSave={onSave} />
          )}
          {category === "connections" && (
            <ConnectionSettingsPanel settings={settings} onSave={onSave} />
          )}
          {category === "forwards" && <ForwardsPanel />}
          {category === "relay" && <RemoteForwardPanel />}
          {category === "tools" && <ToolsSettingsPanel />}
        </div>
      </div>
    </div>
  );
}

// ─── 画面設定パネル ──────────────────────────────────────────────────────────

function DisplaySettingsPanel({
  settings,
  onSave,
}: {
  settings: AppSettings;
  onSave: (s: AppSettings) => Promise<void>;
}) {
  const [fontFamily, setFontFamily] = useState(settings.display.font_family);
  const [fontSize, setFontSize] = useState(String(settings.display.font_size));
  const [colorTheme, setColorTheme] = useState(
    TERMINAL_THEMES[settings.display.color_theme] ? settings.display.color_theme : DEFAULT_TERMINAL_THEME_ID
  );
  const [scrollbackLines, setScrollbackLines] = useState(String(settings.display.scrollback_lines ?? 1000));
  const [statusMessageLines, setStatusMessageLines] = useState(String(settings.display.status_message_lines ?? 2));
  const [useWebgl, setUseWebgl] = useState(settings.display.use_webgl ?? true);
  const [systemFonts, setSystemFonts] = useState<string[]>([]);
  const [showFontList, setShowFontList] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    invoke<string[]>("list_system_fonts").then(setSystemFonts).catch(() => {});
  }, []);

  // settings prop が変わったら同期
  useEffect(() => {
    setFontFamily(settings.display.font_family);
    setFontSize(String(settings.display.font_size));
    setColorTheme(
      TERMINAL_THEMES[settings.display.color_theme] ? settings.display.color_theme : DEFAULT_TERMINAL_THEME_ID
    );
    setScrollbackLines(String(settings.display.scrollback_lines ?? 1000));
    setStatusMessageLines(String(settings.display.status_message_lines ?? 2));
    setUseWebgl(settings.display.use_webgl ?? true);
  }, [settings.display.font_family, settings.display.font_size, settings.display.color_theme, settings.display.scrollback_lines, settings.display.status_message_lines, settings.display.use_webgl]);

  const query = fontFamily.toLowerCase().replace(/['"]/g, "").split(",")[0].trim();
  const filteredFonts = systemFonts.filter((f) =>
    f.toLowerCase().startsWith(query)
  );

  const handleSelectFont = useCallback((name: string) => {
    setFontFamily(`"${name}", monospace`);
    setShowFontList(false);
    inputRef.current?.focus();
  }, []);

  const handleSave = useCallback(async () => {
    const size = parseInt(fontSize, 10);
    const scrollback = parseInt(scrollbackLines, 10);
    const msgLines = parseInt(statusMessageLines, 10);
    const updated: AppSettings = {
      ...settings,
      display: {
        ...settings.display,
        font_family: fontFamily.trim() || settings.display.font_family,
        font_size: Number.isFinite(size) && size > 0 ? size : settings.display.font_size,
        color_theme: TERMINAL_THEMES[colorTheme] ? colorTheme : DEFAULT_TERMINAL_THEME_ID,
        scrollback_lines: Number.isFinite(scrollback) && scrollback >= 0 ? scrollback : settings.display.scrollback_lines,
        status_message_lines:
          Number.isFinite(msgLines) && msgLines >= 1 && msgLines <= 10
            ? msgLines
            : settings.display.status_message_lines,
        use_webgl: useWebgl,
      },
    };
    await onSave(updated);
  }, [fontFamily, fontSize, colorTheme, scrollbackLines, statusMessageLines, useWebgl, settings, onSave]);

  return (
    <div className="settings-panel">
      <h3 className="settings-panel-title">画面設定</h3>

      <label className="settings-label">
        フォントファミリー
        <span className="settings-hint">CSS font-family 形式</span>
      </label>
      <div className="settings-font-wrap">
        <input
          ref={inputRef}
          className="settings-input"
          type="text"
          value={fontFamily}
          onChange={(e) => { setFontFamily(e.target.value); setShowFontList(true); }}
          onFocus={() => setShowFontList(true)}
          onBlur={() => setTimeout(() => setShowFontList(false), 150)}
          placeholder='"Cascadia Code", monospace'
          spellCheck={false}
          autoComplete="off"
        />
        {showFontList && filteredFonts.length > 0 && (
          <ul className="font-dropdown">
            {filteredFonts.map((name) => (
              <li
                key={name}
                className="font-dropdown-item"
                style={{ fontFamily: name }}
                onMouseDown={(e) => { e.preventDefault(); handleSelectFont(name); }}
              >
                {name}
              </li>
            ))}
          </ul>
        )}
      </div>

      <label className="settings-label">フォントサイズ（px）</label>
      <input
        className="settings-input settings-input-narrow"
        type="number"
        min={8}
        max={32}
        value={fontSize}
        onChange={(e) => setFontSize(e.target.value)}
        onFocus={() => setShowFontList(false)}
      />

      <label className="settings-label">
        ターミナルテーマ
        <span className="settings-hint">保存後、再生成されたターミナルから適用されます</span>
      </label>
      <select
        className="settings-input settings-input-narrow"
        value={colorTheme}
        onChange={(e) => setColorTheme(e.target.value)}
        onFocus={() => setShowFontList(false)}
      >
        {Object.values(TERMINAL_THEMES).map((preset) => (
          <option key={preset.id} value={preset.id}>
            {preset.label}
          </option>
        ))}
      </select>

      <label className="settings-label">
        GPU レンダリング（WebGL）
        <span className="settings-hint">
          テキスト選択位置のずれ・描画乱れが出る場合はオフ（DOM レンダラに切替。即時反映）
        </span>
      </label>
      <label className="settings-toggle">
        <input
          type="checkbox"
          checked={useWebgl}
          onChange={(e) => setUseWebgl(e.target.checked)}
          onFocus={() => setShowFontList(false)}
        />
        WebGL レンダラを使用する
      </label>

      <label className="settings-label">
        復帰時スクロールバック復元行数
        <span className="settings-hint">0 で無効</span>
      </label>
      <input
        className="settings-input settings-input-narrow"
        type="number"
        min={0}
        max={10000}
        value={scrollbackLines}
        onChange={(e) => setScrollbackLines(e.target.value)}
        onFocus={() => setShowFontList(false)}
      />

      <label className="settings-label">
        サイドバー状態メッセージ行数
        <span className="settings-hint">高さ固定。はみ出した分は表示されません</span>
      </label>
      <input
        className="settings-input settings-input-narrow"
        type="number"
        min={1}
        max={10}
        value={statusMessageLines}
        onChange={(e) => setStatusMessageLines(e.target.value)}
        onFocus={() => setShowFontList(false)}
      />

      <div className="settings-panel-actions">
        <button className="btn-primary" onClick={handleSave}>保存</button>
      </div>
    </div>
  );
}

// ─── 接続先設定パネル ────────────────────────────────────────────────────────
//
// 接続先は ホスト → 作業ディレクトリ → 起動設定（claude 設定＋コマンド）の 3 階層。
// どの階層の行からも「+」で 1 つ下の階層に子を追加できる。

type ConnSelection =
  | { level: 1; hostId: string }
  | { level: 2; hostId: string; dirId: string }
  | { level: 3; hostId: string; dirId: string; launcherId: string };

/** 区切り文字 "/" は連結名で使うため、各階層の名前からは取り除く */
function sanitizeNodeName(name: string): string {
  return name.replace(/\//g, "-").trim();
}

function basenameOf(directory: string): string {
  const parts = directory.trim().split("/").filter((p) => p !== "");
  return parts[parts.length - 1] || "~";
}

function ConnectionSettingsPanel({
  settings,
  onSave,
}: {
  settings: AppSettings;
  onSave: (s: AppSettings) => Promise<void>;
}) {
  const [selected, setSelected] = useState<ConnSelection | null>(null);
  const [pendingRemove, setPendingRemove] = useState<ConnSelection | null>(null);
  const hosts = settings.connection_hosts;

  const saveHosts = useCallback(
    (next: ConnectionHost[]) => onSave({ ...settings, connection_hosts: next }),
    [settings, onSave]
  );

  const mapHost = useCallback(
    (hostId: string, f: (h: ConnectionHost) => ConnectionHost) =>
      hosts.map((h) => (h.id === hostId ? f(h) : h)),
    [hosts]
  );

  const mapDir = useCallback(
    (hostId: string, dirId: string, f: (d: ConnectionDirectory) => ConnectionDirectory) =>
      mapHost(hostId, (h) => ({
        ...h,
        directories: h.directories.map((d) => (d.id === dirId ? f(d) : d)),
      })),
    [mapHost]
  );

  const handleAddHost = useCallback(() => {
    const host: ConnectionHost = {
      id: crypto.randomUUID(),
      name: "local",
      target: { type: "local" },
      directories: [],
    };
    setSelected({ level: 1, hostId: host.id });
    saveHosts([...hosts, host]);
  }, [hosts, saveHosts]);

  const handleAddDir = useCallback(
    (hostId: string) => {
      const dir: ConnectionDirectory = {
        id: crypto.randomUUID(),
        name: "~",
        directory: "",
        launchers: [],
      };
      setSelected({ level: 2, hostId, dirId: dir.id });
      saveHosts(mapHost(hostId, (h) => ({ ...h, directories: [...h.directories, dir] })));
    },
    [mapHost, saveHosts]
  );

  const handleAddLauncher = useCallback(
    (hostId: string, dirId: string) => {
      const launcher: ConnectionLauncher = {
        id: crypto.randomUUID(),
        name: "default",
        agent_profile: "default",
        command: "claude",
      };
      setSelected({ level: 3, hostId, dirId, launcherId: launcher.id });
      saveHosts(mapDir(hostId, dirId, (d) => ({ ...d, launchers: [...d.launchers, launcher] })));
    },
    [mapDir, saveHosts]
  );

  const handleRemove = useCallback(
    async (sel: ConnSelection) => {
      setSelected(null);
      if (sel.level === 1) {
        await saveHosts(hosts.filter((h) => h.id !== sel.hostId));
      } else if (sel.level === 2) {
        await saveHosts(
          mapHost(sel.hostId, (h) => ({
            ...h,
            directories: h.directories.filter((d) => d.id !== sel.dirId),
          }))
        );
      } else {
        await saveHosts(
          mapDir(sel.hostId, sel.dirId, (d) => ({
            ...d,
            launchers: d.launchers.filter((l) => l.id !== sel.launcherId),
          }))
        );
      }
    },
    [hosts, mapHost, mapDir, saveHosts]
  );

  // 選択中ノードの実体と、ルートからの名前（確認ダイアログ・見出し用）
  const resolve = (sel: ConnSelection | null) => {
    if (!sel) return null;
    const host = hosts.find((h) => h.id === sel.hostId);
    if (!host) return null;
    if (sel.level === 1) return { host, path: [host.name] };
    const dir = host.directories.find((d) => d.id === sel.dirId);
    if (!dir) return null;
    if (sel.level === 2) return { host, dir, path: [host.name, dir.name] };
    const launcher = dir.launchers.find((l) => l.id === sel.launcherId);
    if (!launcher) return null;
    return { host, dir, launcher, path: [host.name, dir.name, launcher.name] };
  };

  const current = resolve(selected);
  const removeTarget = resolve(pendingRemove);

  const isSelected = (sel: ConnSelection) =>
    selected !== null &&
    selected.level === sel.level &&
    selected.hostId === sel.hostId &&
    (sel.level === 1 || (selected.level !== 1 && selected.dirId === sel.dirId)) &&
    (sel.level !== 3 || (selected.level === 3 && selected.launcherId === sel.launcherId));

  const row = (
    sel: ConnSelection,
    name: string,
    detail: string,
    onAddChild?: () => void,
    addChildTitle?: string
  ) => (
    <div
      className={`conn-tree-row level-${sel.level}${isSelected(sel) ? " active" : ""}`}
      onClick={() => setSelected(sel)}
    >
      <span className="conn-tree-name">{name || "(未設定)"}</span>
      <span className="conn-tree-detail">{detail}</span>
      {onAddChild && (
        <button
          className="btn-icon conn-tree-add"
          title={addChildTitle}
          onClick={(e) => { e.stopPropagation(); onAddChild(); }}
        >+</button>
      )}
      <button
        className="btn-close"
        title="削除（配下もすべて削除）"
        onClick={(e) => { e.stopPropagation(); setPendingRemove(sel); }}
      >
        ×
      </button>
    </div>
  );

  return (
    <div className="settings-panel conn-settings-panel">
      <h3 className="settings-panel-title">接続先設定</h3>

      <div className="preset-list-header">
        <span className="preset-list-label">
          ホスト ▸ 作業ディレクトリ ▸ claude 設定（行の + で下の階層を追加）
        </span>
        <button className="btn-primary btn-sm" onClick={handleAddHost}>ホストを追加</button>
      </div>

      <div className="conn-settings-body">
        <div className="conn-settings-tree-pane">
          {hosts.length === 0 && (
            <p className="preset-empty">接続先がまだ登録されていません。「ホストを追加」ボタンで登録できます。</p>
          )}

          {hosts.length > 0 && (
            <ul className="conn-tree conn-settings-tree">
              {hosts.map((h) => (
                <li key={h.id}>
                  {row(
                    { level: 1, hostId: h.id },
                    h.name,
                    h.target.type === "local" ? "Local" : h.target.host_alias,
                    () => handleAddDir(h.id),
                    "作業ディレクトリを追加"
                  )}
                  <ul>
                    {h.directories.map((d) => (
                      <li key={d.id}>
                        {row(
                          { level: 2, hostId: h.id, dirId: d.id },
                          d.name,
                          d.directory || "~",
                          () => handleAddLauncher(h.id, d.id),
                          "claude 設定を追加"
                        )}
                        <ul>
                          {d.launchers.map((l) => (
                            <li key={l.id}>
                              {row(
                                { level: 3, hostId: h.id, dirId: d.id, launcherId: l.id },
                                l.name,
                                `${l.agent_profile || "default"} / ${l.command || "claude"}`
                              )}
                            </li>
                          ))}
                        </ul>
                      </li>
                    ))}
                  </ul>
                </li>
              ))}
            </ul>
          )}
        </div>

        <div className="conn-settings-editor-pane">
          {!current && (
            <p className="preset-empty">左の一覧から編集する行を選んでください。</p>
          )}
          {current && (
            <div className="preset-editor">
              <h4 className="preset-editor-title">
                {joinConnectionName(current.path)} の編集
              </h4>
              {current.launcher ? (
                <LauncherEditor
                  key={current.launcher.id}
                  launcher={current.launcher}
                  onUpdate={(l) =>
                    saveHosts(
                      mapDir(current.host.id, current.dir.id, (d) => ({
                        ...d,
                        launchers: d.launchers.map((x) => (x.id === l.id ? l : x)),
                      }))
                    )
                  }
                />
              ) : current.dir ? (
                <DirectoryEditor
                  key={current.dir.id}
                  dir={current.dir}
                  isLocal={current.host.target.type === "local"}
                  onUpdate={(d) => saveHosts(mapDir(current.host.id, d.id, () => d))}
                />
              ) : (
                <HostEditor
                  key={current.host.id}
                  host={current.host}
                  onUpdate={(h) => saveHosts(mapHost(h.id, () => h))}
                />
              )}
            </div>
          )}
        </div>
      </div>

      {removeTarget && pendingRemove && (
        <ConfirmDialog
          title="接続先を削除"
          message={`「${joinConnectionName(removeTarget.path)}」${
            pendingRemove.level < 3 ? "と配下の設定すべて" : ""
          }を削除します。よろしいですか？`}
          confirmLabel="削除"
          destructive
          onConfirm={() => {
            const sel = pendingRemove;
            setPendingRemove(null);
            handleRemove(sel);
          }}
          onCancel={() => setPendingRemove(null)}
        />
      )}
    </div>
  );
}

// ─── 階層 1: ホストの編集 ────────────────────────────────────────────────────

function HostEditor({
  host,
  onUpdate,
}: {
  host: ConnectionHost;
  onUpdate: (h: ConnectionHost) => Promise<void>;
}) {
  const [name, setName] = useState(host.name);
  const [targetType, setTargetType] = useState<"local" | "remote">(host.target.type);
  const [hostAlias, setHostAlias] = useState(
    host.target.type === "remote" ? host.target.host_alias : ""
  );
  const [sshHosts, setSshHosts] = useState<SshHost[]>([]);
  const [showHostPicker, setShowHostPicker] = useState(false);

  const handleSave = useCallback(async () => {
    const target: PresetTarget =
      targetType === "remote" ? { type: "remote", host_alias: hostAlias.trim() } : { type: "local" };
    const fallback = targetType === "remote" ? hostAlias.trim() : "local";
    await onUpdate({ ...host, name: sanitizeNodeName(name) || sanitizeNodeName(fallback), target });
  }, [host, name, targetType, hostAlias, onUpdate]);

  const handleLoadSshHosts = useCallback(async () => {
    try {
      const hosts = await invoke<SshHost[]>("list_ssh_hosts");
      setSshHosts(hosts);
      setShowHostPicker(true);
    } catch {
      setSshHosts([]);
    }
  }, []);

  const handlePickHost = useCallback((alias: string) => {
    setShowHostPicker(false);
    setHostAlias(alias);
  }, []);

  return (
    <>
      <label className="settings-label">
        名前<span className="settings-hint">空欄ならホスト名（Local は local）</span>
      </label>
      <input
        className="settings-input"
        type="text"
        value={name}
        onChange={(e) => setName(e.target.value)}
        placeholder="例: local, dev"
        spellCheck={false}
      />

      <label className="settings-label">ターゲット</label>
      <div className="connection-toggle">
        <button
          className={`connection-toggle-btn${targetType === "local" ? " active" : ""}`}
          onClick={() => setTargetType("local")}
        >
          Local
        </button>
        <button
          className={`connection-toggle-btn${targetType === "remote" ? " active" : ""}`}
          onClick={() => setTargetType("remote")}
        >
          Remote
        </button>
      </div>

      {targetType === "remote" && (
        <>
          <div className="preset-ssh-header">
            <label className="settings-label">
              ホストエイリアス
              <span className="settings-hint">~/.ssh/config の Host 名</span>
            </label>
            <button className="btn-primary btn-sm" onClick={handleLoadSshHosts}>
              一覧から選択
            </button>
          </div>

          {showHostPicker && (
            <ul className="host-list compact">
              {sshHosts.map((h) => (
                <li
                  key={h.alias}
                  className={`host-item${h.alias === hostAlias ? " selected" : ""}`}
                  onClick={() => handlePickHost(h.alias)}
                >
                  <div className="host-alias">{h.alias}</div>
                  <div className="host-details">
                    {h.user ? `${h.user}@` : ""}
                    {h.hostname}
                    {h.port !== 22 ? `:${h.port}` : ""}
                  </div>
                </li>
              ))}
            </ul>
          )}

          <input
            className="settings-input"
            type="text"
            value={hostAlias}
            onChange={(e) => setHostAlias(e.target.value)}
            placeholder="例: dev-host"
            spellCheck={false}
          />
        </>
      )}

      <div className="settings-panel-actions">
        <button className="btn-primary" onClick={handleSave}>保存</button>
      </div>
    </>
  );
}

// ─── 階層 2: 作業ディレクトリの編集 ──────────────────────────────────────────

function DirectoryEditor({
  dir,
  isLocal,
  onUpdate,
}: {
  dir: ConnectionDirectory;
  isLocal: boolean;
  onUpdate: (d: ConnectionDirectory) => Promise<void>;
}) {
  const [name, setName] = useState(dir.name);
  const [directory, setDirectory] = useState(dir.directory);

  const handleSave = useCallback(async () => {
    await onUpdate({
      ...dir,
      name: sanitizeNodeName(name) || basenameOf(directory),
      directory: directory.trim(),
    });
  }, [dir, name, directory, onUpdate]);

  return (
    <>
      <label className="settings-label">
        名前<span className="settings-hint">空欄ならディレクトリ名</span>
      </label>
      <input
        className="settings-input"
        type="text"
        value={name}
        onChange={(e) => setName(e.target.value)}
        placeholder="例: ccc, myproject"
        spellCheck={false}
      />

      <label className="settings-label">作業ディレクトリ</label>
      <input
        className="settings-input"
        type="text"
        value={directory}
        onChange={(e) => setDirectory(e.target.value)}
        placeholder={isLocal ? "~/projects/myapp（空欄で HOME）" : "/home/user/work（空欄でリモートの既定）"}
        spellCheck={false}
        style={{ fontFamily: "monospace" }}
      />

      <div className="settings-panel-actions">
        <button className="btn-primary" onClick={handleSave}>保存</button>
      </div>
    </>
  );
}

// ─── 階層 3: claude 設定と起動コマンドの編集 ─────────────────────────────────

function LauncherEditor({
  launcher,
  onUpdate,
}: {
  launcher: ConnectionLauncher;
  onUpdate: (l: ConnectionLauncher) => Promise<void>;
}) {
  const [name, setName] = useState(launcher.name);
  const [agentProfile, setAgentProfile] = useState(launcher.agent_profile || "default");
  const [command, setCommand] = useState(launcher.command);
  const profileChoices = useClaudeProfiles(launcher.agent_profile || "default");

  const handleSave = useCallback(async () => {
    const profile = agentProfile.trim() || "default";
    await onUpdate({
      ...launcher,
      name: sanitizeNodeName(name) || sanitizeNodeName(profile),
      agent_profile: profile,
      command: command.trim() || "claude",
    });
  }, [launcher, name, agentProfile, command, onUpdate]);

  return (
    <>
      <label className="settings-label">
        名前<span className="settings-hint">空欄ならプロファイル名</span>
      </label>
      <input
        className="settings-input"
        type="text"
        value={name}
        onChange={(e) => setName(e.target.value)}
        placeholder="例: default, work"
        spellCheck={false}
      />

      <label className="settings-label">
        Claude プロファイル
        <span className="settings-hint">~/.ccc/agent_settings/claude/&lt;name&gt;/</span>
      </label>
      <input
        className="settings-input"
        type="text"
        list={`profile-list-${launcher.id}`}
        value={agentProfile}
        onChange={(e) => setAgentProfile(e.target.value)}
        placeholder="default"
        spellCheck={false}
        style={{ fontFamily: "monospace" }}
      />
      <datalist id={`profile-list-${launcher.id}`}>
        {profileChoices.map((p) => (
          <option key={p} value={p} />
        ))}
      </datalist>

      <label className="settings-label">コマンド</label>
      <input
        className="settings-input"
        type="text"
        value={command}
        onChange={(e) => setCommand(e.target.value)}
        placeholder="claude"
        spellCheck={false}
        style={{ fontFamily: "monospace" }}
      />

      <div className="settings-panel-actions">
        <button className="btn-primary" onClick={handleSave}>保存</button>
      </div>
    </>
  );
}

// ─── ツール設定パネル ────────────────────────────────────────────────────────

function ToolsSettingsPanel() {
  const [status, setStatus] = useState<CliToolStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(() => {
    invoke<CliToolStatus>("cli_tool_status")
      .then(setStatus)
      .catch(() => setStatus(null));
  }, []);

  useEffect(() => {
    refresh();
  }, [refresh]);

  const handleInstall = useCallback(async () => {
    setBusy(true);
    setError(null);
    setMessage(null);
    try {
      const result = await invoke<InstallResult>("install_cli_tool");
      const note = result.in_path
        ? ""
        : "（このディレクトリは PATH に含まれていません。シェル設定への追加が必要です）";
      setMessage(`インストールしました: ${result.link_path}${note}`);
      refresh();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, [refresh]);

  const stateLabel = !status
    ? "確認中…"
    : !status.installed
      ? "未インストール"
      : status.up_to_date
        ? "✓ インストール済み（最新）"
        : "⚠ インストール済み（古い／別のバイナリを指しています）";

  return (
    <div className="settings-panel">
      <h3 className="settings-panel-title">コマンドラインツール</h3>
      <p className="settings-hint" style={{ display: "block", marginBottom: 12 }}>
        同梱 CLI（<code>ccc-sessions</code>: セッション検索・振り返りの外部連携 /{" "}
        <code>ccc-ssh</code>: forward 台帳・gpg 修復付き ssh ラッパー）を{" "}
        <code>~/.local/bin</code> に symlink して、ターミナルから呼べるようにします。
      </p>

      <div className="settings-label" style={{ display: "block" }}>
        <div>同梱バイナリ: {status?.bundled_found ? "✓ あり" : "✗ 見つかりません"}</div>
        <div>
          リンク先: <code>{status?.link_path ?? "(未定)"}</code>
          {status && !status.in_path && (
            <span style={{ color: "#e5c07b" }}>（PATH 外）</span>
          )}
        </div>
        <div>状態: {stateLabel}</div>
      </div>

      {status && status.installed && !status.in_path && (
        <div className="settings-hint" style={{ display: "block", marginTop: 8 }}>
          <code>~/.local/bin</code> が PATH に含まれていません。お使いのシェルの設定ファイルに
          次の行を追記してください（追記後、新しいターミナルから有効になります）:
          <pre
            style={{
              margin: "6px 0",
              padding: "8px",
              background: "rgba(0,0,0,0.25)",
              borderRadius: 4,
              overflowX: "auto",
            }}
          >
            export PATH="$HOME/.local/bin:$PATH"
          </pre>
          zsh は <code>~/.zshrc</code>、bash は <code>~/.bashrc</code>（または{" "}
          <code>~/.bash_profile</code>）に追記します。
        </div>
      )}

      {error && (
        <p className="settings-hint" style={{ display: "block", color: "#e06c75" }}>
          失敗しました: {error}
        </p>
      )}
      {message && (
        <p className="settings-hint" style={{ display: "block", color: "#98c379" }}>
          {message}
        </p>
      )}

      <div className="settings-panel-actions">
        <button
          className="btn-primary"
          onClick={handleInstall}
          disabled={busy || !status?.bundled_found}
        >
          {status?.installed ? "再インストール／更新" : "インストール"}
        </button>
      </div>
    </div>
  );
}
