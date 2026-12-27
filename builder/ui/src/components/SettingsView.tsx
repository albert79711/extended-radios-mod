import { useEffect, useState } from 'react';
import { api, errorMessage, pickDirectory, pickFile } from '../api';
import type { BootstrapInfo, LogFileInfo, LogFileView, UiConfig } from '../types';
import {
  formatBytes,
  formatTimeMs,
} from '../utils';
import { Banner, EmptyState, SectionHeader, Spinner } from './ui';

type ToastKind = 'success' | 'error' | 'info';

interface SettingsViewProps {
  boot: BootstrapInfo;
  onSaveConfig: (config: UiConfig) => Promise<UiConfig>;
  onInitializeLibrary: (path: string) => Promise<void>;
  onToast: (kind: ToastKind, message: string) => void;
}

type SettingsTab = 'paths' | 'logs' | 'about';

interface FormState {
  sourceDir: string;
  gameDir: string;
  stockDir: string;
  runnerDir: string;
  ffmpegPath: string;
  ffprobePath: string;
  nativeRefDir: string;
  jobs: string;
  fadeOut: string;
  lufsAuto: boolean;
  targetLufs: string;
  tpAuto: boolean;
  targetTp: string;
  targetLra: string;
  trim: boolean;
  analyze: boolean;
  allowTalk: boolean;
  keepHistory: boolean;
}

function formFromConfig(config: UiConfig): FormState {
  return {
    sourceDir: config.sourceDir ?? '',
    gameDir: config.gameDir ?? '',
    stockDir: config.stockDir ?? '',
    runnerDir: config.runnerDir ?? '',
    ffmpegPath: config.ffmpegPath ?? '',
    ffprobePath: config.ffprobePath ?? '',
    nativeRefDir: config.nativeRefDir ?? '',
    jobs: String(config.jobs),
    fadeOut: String(config.fadeOut),
    lufsAuto: config.targetLufs == null,
    targetLufs: config.targetLufs != null ? String(config.targetLufs) : '',
    tpAuto: config.targetTp == null,
    targetTp: config.targetTp != null ? String(config.targetTp) : '',
    targetLra: String(config.targetLra),
    trim: config.trim,
    analyze: config.analyze,
    allowTalk: config.allowTalk,
    keepHistory: config.keepHistory,
  };
}

function cleanPath(value: string): string | null {
  const trimmed = value.trim();
  return trimmed ? trimmed : null;
}

function parseNumber(raw: string, label: string): number {
  const trimmed = raw.trim();
  if (!trimmed) throw new Error(`${label} is required.`);
  const value = Number(trimmed);
  if (!Number.isFinite(value)) throw new Error(`${label} must be a finite number.`);
  return value;
}

function parseInteger(raw: string, label: string): number {
  const value = parseNumber(raw, label);
  if (!Number.isInteger(value)) throw new Error(`${label} must be a whole number.`);
  return value;
}

function PathField({
  label,
  value,
  helper,
  onChange,
  onBrowse,
  onClear,
  placeholder,
}: {
  label: string;
  value: string;
  helper?: string;
  onChange: (value: string) => void;
  onBrowse: () => void;
  onClear?: () => void;
  placeholder?: string;
}) {
  return (
    <label className="field">
      <span>
        {label}
        {helper ? <span className="field-helper">{helper}</span> : null}
      </span>
      <div className="input-row">
        <input
          type="text"
          value={value}
          placeholder={placeholder}
          onChange={(event) => onChange(event.target.value)}
        />
        <button type="button" className="btn" onClick={onBrowse}>
          Browse…
        </button>
        {onClear && value ? (
          <button type="button" className="btn ghost" onClick={onClear} title="Clear path">
            Clear
          </button>
        ) : null}
      </div>
    </label>
  );
}

export function SettingsView({
  boot,
  onSaveConfig,
  onInitializeLibrary,
  onToast,
}: SettingsViewProps) {
  const [tab, setTab] = useState<SettingsTab>('paths');
  const [form, setForm] = useState<FormState>(() => formFromConfig(boot.config));
  const [saving, setSaving] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [initializing, setInitializing] = useState(false);

  const [logs, setLogs] = useState<LogFileInfo[]>([]);
  const [logsLoading, setLogsLoading] = useState(false);
  const [selectedLog, setSelectedLog] = useState<string | null>(null);
  const [logView, setLogView] = useState<LogFileView | null>(null);
  const [logLoading, setLogLoading] = useState(false);
  const [logError, setLogError] = useState<string | null>(null);

  const configKey = JSON.stringify(boot.config);

  useEffect(() => {
    setForm(formFromConfig(boot.config));
    // Reset only when the persisted configuration changes, so unrelated
    // bootstrap refreshes do not discard unsaved edits.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [configKey]);

  const update = <K extends keyof FormState>(key: K, value: FormState[K]) => {
    setForm((previous) => ({ ...previous, [key]: value }));
  };

  const browseDirectory = async (
    key: 'sourceDir' | 'gameDir' | 'stockDir' | 'runnerDir' | 'nativeRefDir',
    title: string,
  ) => {
    try {
      const selected = await pickDirectory(title, form[key] || null);
      if (selected) update(key, selected);
    } catch (err) {
      onToast('error', errorMessage(err));
    }
  };

  const browseTool = async (key: 'ffmpegPath' | 'ffprobePath', title: string) => {
    try {
      const selected = await pickFile(title, undefined, form[key] || null);
      if (selected) update(key, selected);
    } catch (err) {
      onToast('error', errorMessage(err));
    }
  };

  const save = async () => {
    setFormError(null);
    let config: UiConfig;
    try {
      const jobs = parseInteger(form.jobs, 'Parallel jobs');
      if (jobs < 0 || jobs > 64) throw new Error('Parallel jobs must be between 0 (auto) and 64.');
      const fadeOut = parseNumber(form.fadeOut, 'Fade-out');
      if (fadeOut < 0 || fadeOut > 60) throw new Error('Fade-out must be between 0 and 60 seconds.');
      const targetLufs = form.lufsAuto ? null : parseNumber(form.targetLufs, 'Target LUFS');
      if (targetLufs != null && (targetLufs < -60 || targetLufs > 0)) {
        throw new Error('Target LUFS must be between -60 and 0.');
      }
      const targetTp = form.tpAuto ? null : parseNumber(form.targetTp, 'Target true peak');
      if (targetTp != null && (targetTp < -20 || targetTp > 0)) {
        throw new Error('Target true peak must be between -20 and 0 dBTP.');
      }
      const targetLra = parseNumber(form.targetLra, 'Target LRA');
      if (targetLra < 0 || targetLra > 40) throw new Error('Target LRA must be between 0 and 40.');
      config = {
        sourceDir: cleanPath(form.sourceDir),
        gameDir: cleanPath(form.gameDir),
        stockDir: cleanPath(form.stockDir),
        runnerDir: cleanPath(form.runnerDir),
        ffmpegPath: cleanPath(form.ffmpegPath),
        ffprobePath: cleanPath(form.ffprobePath),
        nativeRefDir: cleanPath(form.nativeRefDir),
        jobs,
        fadeOut,
        targetLufs,
        targetTp,
        targetLra,
        trim: form.trim,
        analyze: form.analyze,
        allowTalk: form.allowTalk,
        keepHistory: form.keepHistory,
        onboardingComplete: boot.config.onboardingComplete,
      };
    } catch (err) {
      setFormError(errorMessage(err));
      return;
    }
    setSaving(true);
    try {
      await onSaveConfig(config);
      onToast('success', 'Settings saved.');
    } catch (err) {
      const message = errorMessage(err);
      setFormError(message);
      onToast('error', message);
    } finally {
      setSaving(false);
    }
  };

  const initializeLibrary = async () => {
    const path = form.sourceDir.trim();
    if (!path) {
      setFormError('Enter or browse to a library folder first.');
      return;
    }
    setInitializing(true);
    setFormError(null);
    try {
      await onInitializeLibrary(path);
    } catch (err) {
      const message = errorMessage(err);
      setFormError(message);
      onToast('error', message);
    } finally {
      setInitializing(false);
    }
  };

  const openShellPath = async (path: string) => {
    try {
      await api.openPath(path);
    } catch (err) {
      onToast('error', errorMessage(err));
    }
  };

  const openLog = async (path: string) => {
    setSelectedLog(path);
    setLogLoading(true);
    setLogError(null);
    try {
      const view = await api.readLog(path);
      setLogView(view);
    } catch (err) {
      setLogView(null);
      setLogError(errorMessage(err));
    } finally {
      setLogLoading(false);
    }
  };

  const refreshLogs = async (preferred?: string | null) => {
    setLogsLoading(true);
    setLogError(null);
    try {
      const list = await api.listLogs();
      setLogs(list);
      const target = preferred ?? selectedLog ?? list[0]?.path ?? null;
      if (target && list.some((item) => item.path === target)) {
        await openLog(target);
      } else if (list[0]) {
        await openLog(list[0].path);
      } else {
        setSelectedLog(null);
        setLogView(null);
      }
    } catch (err) {
      setLogError(errorMessage(err));
    } finally {
      setLogsLoading(false);
    }
  };

  useEffect(() => {
    if (tab !== 'logs') return;
    void refreshLogs();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tab]);

  return (
    <div className="page settings-page">
      <SectionHeader
        title="Settings"
        subtitle="Paths, build options, portable data layout, logs and embedded component details."
      />

      <div className="tabs sub-tabs">
        <button
          type="button"
          className={tab === 'paths' ? 'active' : ''}
          onClick={() => setTab('paths')}
        >
          Paths &amp; build options
        </button>
        <button
          type="button"
          className={tab === 'logs' ? 'active' : ''}
          onClick={() => setTab('logs')}
        >
          Logs
        </button>
        <button
          type="button"
          className={tab === 'about' ? 'active' : ''}
          onClick={() => setTab('about')}
        >
          About &amp; licenses
        </button>
      </div>

      {tab === 'paths' ? (
        <div className="settings-layout">
          <div className="settings-main">
            {formError ? (
              <Banner tone="error" title="Settings were not saved">
                {formError}
              </Banner>
            ) : null}

            <section className="card">
              <div className="card-head">
                <h3>Folders &amp; tools</h3>
                <span className="small muted">Saved to {boot.paths.configFile}</span>
              </div>
              <PathField
                label="Music library folder"
                helper="Custom songs in a per-station folder layout."
                value={form.sourceDir}
                onChange={(value) => update('sourceDir', value)}
                onBrowse={() => void browseDirectory('sourceDir', 'Choose music library folder')}
                onClear={() => update('sourceDir', '')}
              />
              <div className="row-actions indent">
                <button
                  type="button"
                  className="btn small"
                  onClick={() => void initializeLibrary()}
                  disabled={initializing || !form.sourceDir.trim()}
                >
                  {initializing ? <Spinner label="Preparing…" /> : 'Create library folder'}
                </button>
                <span className="small muted">
                  Creates the library folder if needed. Songs are stored as loose files and
                  assigned to stations in the Songs view.
                </span>
              </div>
              <PathField
                label="Game folder"
                helper="Optional. Folder containing audio.rpf and the title executable; used to extract and cache stock resources on demand."
                value={form.gameDir}
                onChange={(value) => update('gameDir', value)}
                onBrowse={() => void browseDirectory('gameDir', 'Choose game folder')}
                onClear={() => update('gameDir', '')}
              />
              <PathField
                label="Decoded stock folder"
                helper="Optional. Folder containing family86.bin and family166.bin. Takes precedence over the game folder."
                value={form.stockDir}
                onChange={(value) => update('stockDir', value)}
                onBrowse={() => void browseDirectory('stockDir', 'Choose decoded stock folder')}
                onClear={() => update('stockDir', '')}
              />
              <PathField
                label="VISE runner folder"
                helper="Optional. Folder containing plugins/ and vise.ini for install/rollback."
                value={form.runnerDir}
                onChange={(value) => update('runnerDir', value)}
                onBrowse={() => void browseDirectory('runnerDir', 'Choose VISE runner folder')}
                onClear={() => update('runnerDir', '')}
              />
              <PathField
                label="Native reference folder"
                helper="Optional. Used to derive loudness targets when Target LUFS / true peak are automatic."
                value={form.nativeRefDir}
                onChange={(value) => update('nativeRefDir', value)}
                onBrowse={() => void browseDirectory('nativeRefDir', 'Choose native reference folder')}
                onClear={() => update('nativeRefDir', '')}
              />
              <div className="field-grid two">
                <PathField
                  label="FFmpeg executable override"
                  helper="Optional. Leave empty to use installed components or PATH."
                  value={form.ffmpegPath}
                  onChange={(value) => update('ffmpegPath', value)}
                  onBrowse={() => void browseTool('ffmpegPath', 'Choose ffmpeg executable')}
                  onClear={() => update('ffmpegPath', '')}
                />
                <PathField
                  label="FFprobe executable override"
                  helper="Optional. Leave empty to use installed components or PATH."
                  value={form.ffprobePath}
                  onChange={(value) => update('ffprobePath', value)}
                  onBrowse={() => void browseTool('ffprobePath', 'Choose ffprobe executable')}
                  onClear={() => update('ffprobePath', '')}
                />
              </div>
            </section>

            <section className="card">
              <div className="card-head">
                <h3>Build &amp; analysis options</h3>
              </div>
              <div className="field-grid two">
                <label className="field">
                  <span>
                    Parallel jobs
                    <span className="field-helper">0 = automatic (uses available CPUs)</span>
                  </span>
                  <input
                    type="number"
                    min={0}
                    max={64}
                    value={form.jobs}
                    onChange={(event) => update('jobs', event.target.value)}
                  />
                </label>
                <label className="field">
                  <span>
                    Fade-out seconds
                    <span className="field-helper">0 disables the fade-out tail</span>
                  </span>
                  <input
                    type="number"
                    min={0}
                    max={60}
                    step={0.1}
                    value={form.fadeOut}
                    onChange={(event) => update('fadeOut', event.target.value)}
                  />
                </label>
                <label className="field">
                  <span>
                    Target LUFS
                    <span className="field-helper">Loudness normalization target</span>
                  </span>
                  <div className="input-row">
                    <input
                      type="number"
                      min={-60}
                      max={0}
                      step={0.1}
                      value={form.lufsAuto ? '' : form.targetLufs}
                      placeholder={form.lufsAuto ? 'Automatic' : '-11.5'}
                      disabled={form.lufsAuto}
                      onChange={(event) => update('targetLufs', event.target.value)}
                    />
                    <label className="inline-check">
                      <input
                        type="checkbox"
                        checked={form.lufsAuto}
                        onChange={(event) => update('lufsAuto', event.target.checked)}
                      />
                      Auto
                    </label>
                  </div>
                </label>
                <label className="field">
                  <span>
                    Target true peak (dBTP)
                    <span className="field-helper">Limiter ceiling</span>
                  </span>
                  <div className="input-row">
                    <input
                      type="number"
                      min={-20}
                      max={0}
                      step={0.1}
                      value={form.tpAuto ? '' : form.targetTp}
                      placeholder={form.tpAuto ? 'Automatic' : '-1.0'}
                      disabled={form.tpAuto}
                      onChange={(event) => update('targetTp', event.target.value)}
                    />
                    <label className="inline-check">
                      <input
                        type="checkbox"
                        checked={form.tpAuto}
                        onChange={(event) => update('tpAuto', event.target.checked)}
                      />
                      Auto
                    </label>
                  </div>
                </label>
                <label className="field">
                  <span>
                    Target LRA
                    <span className="field-helper">Loudness range target</span>
                  </span>
                  <input
                    type="number"
                    min={0}
                    max={40}
                    step={0.1}
                    value={form.targetLra}
                    onChange={(event) => update('targetLra', event.target.value)}
                  />
                </label>
              </div>
              <div className="checkbox-grid">
                <label className="checkbox-row">
                  <input
                    type="checkbox"
                    checked={form.trim}
                    onChange={(event) => update('trim', event.target.checked)}
                  />
                  <span>
                    <strong>Trim leading/trailing silence</strong>
                    <span className="small muted block">
                      Applies the preparation trim before loudness normalization.
                    </span>
                  </span>
                </label>
                <label className="checkbox-row">
                  <input
                    type="checkbox"
                    checked={form.analyze}
                    onChange={(event) => update('analyze', event.target.checked)}
                  />
                  <span>
                    <strong>Analyze sidecars during build</strong>
                    <span className="small muted block">
                      Runs the Rust beat/energy analyzer when sidecars need refreshing.
                    </span>
                  </span>
                </label>
                <label className="checkbox-row">
                  <input
                    type="checkbox"
                    checked={form.allowTalk}
                    onChange={(event) => update('allowTalk', event.target.checked)}
                  />
                  <span>
                    <strong>Allow talk stations (experimental)</strong>
                    <span className="small muted block">
                      Talk stations are skipped unless explicitly allowed. Premixed stations always
                      show an experimental warning.
                    </span>
                  </span>
                </label>
                <label className="checkbox-row">
                  <input
                    type="checkbox"
                    checked={form.keepHistory}
                    onChange={(event) => update('keepHistory', event.target.checked)}
                  />
                  <span>
                    <strong>Keep build history copies</strong>
                    <span className="small muted block">
                      Archives each successful bundle under data/bundles/history.
                    </span>
                  </span>
                </label>
              </div>
              <div className="row-actions">
                <button
                  type="button"
                  className="btn primary"
                  onClick={() => void save()}
                  disabled={saving}
                >
                  {saving ? <Spinner label="Saving…" /> : 'Save settings'}
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() => {
                    setForm(formFromConfig(boot.config));
                    setFormError(null);
                  }}
                  disabled={saving}
                >
                  Reset changes
                </button>
              </div>
            </section>
          </div>

          <aside className="settings-side">
            <section className="card">
              <div className="card-head">
                <h3>Portable data layout</h3>
              </div>
              <div className="path-list">
                <div>
                  <span className="meta-label">Data root</span>
                  <span className="mono small break">{boot.paths.root}</span>
                </div>
                <div>
                  <span className="meta-label">Config</span>
                  <span className="mono small break">{boot.paths.configFile}</span>
                </div>
                <div>
                  <span className="meta-label">Cache</span>
                  <span className="mono small break">{boot.paths.cacheDir}</span>
                </div>
                <div>
                  <span className="meta-label">Components</span>
                  <span className="mono small break">{boot.paths.componentsDir}</span>
                </div>
                <div>
                  <span className="meta-label">Logs</span>
                  <span className="mono small break">{boot.paths.logsDir}</span>
                </div>
                <div>
                  <span className="meta-label">Work / prepared cache</span>
                  <span className="mono small break">{boot.paths.workDir}</span>
                </div>
                <div>
                  <span className="meta-label">Bundles</span>
                  <span className="mono small break">{boot.paths.bundlesDir}</span>
                </div>
              </div>
              <div className="row-actions">
                <button
                  type="button"
                  className="btn small"
                  onClick={() => void openShellPath(boot.paths.root)}
                >
                  Open data folder
                </button>
                <button
                  type="button"
                  className="btn small"
                  onClick={() => void openShellPath(boot.paths.logsDir)}
                >
                  Open logs folder
                </button>
              </div>
              <p className="muted tiny">
                The portable data folder is resolved beside the executable when writable (or via
                the EXTENDED_RADIOS_DATA_DIR environment override), otherwise under the local user
                data folder.
              </p>
            </section>
          </aside>
        </div>
      ) : null}

      {tab === 'logs' ? (
        <div className="logs-layout">
          <aside className="card logs-list">
            <div className="card-head">
              <h3>Log files</h3>
              <button
                type="button"
                className="btn small"
                onClick={() => void refreshLogs()}
                disabled={logsLoading}
              >
                {logsLoading ? <Spinner /> : 'Refresh'}
              </button>
            </div>
            {logs.length === 0 && !logsLoading ? (
              <p className="muted small">No log files yet. Builds write logs under the data folder.</p>
            ) : null}
            <div className="log-items">
              {logs.map((log) => (
                <button
                  key={log.path}
                  type="button"
                  className={`log-item ${selectedLog === log.path ? 'active' : ''}`}
                  onClick={() => void openLog(log.path)}
                >
                  <span className="mono small break">{log.name}</span>
                  <span className="small muted">
                    {formatBytes(log.size)} · {formatTimeMs(log.modifiedMs)}
                  </span>
                </button>
              ))}
            </div>
            <div className="row-actions">
              <button
                type="button"
                className="btn small"
                onClick={() => void openShellPath(boot.paths.logsDir)}
              >
                Open logs folder
              </button>
            </div>
          </aside>
          <section className="card logs-viewer">
            <div className="card-head">
              <div>
                <h3>Log viewer</h3>
                <span className="mono tiny muted break">{logView?.path ?? selectedLog ?? ''}</span>
              </div>
              {logLoading ? <Spinner label="Loading…" /> : null}
            </div>
            {logError ? (
              <Banner tone="error" title="Cannot read log">
                {logError}
              </Banner>
            ) : null}
            {logView?.truncated ? (
              <p className="small warn-text">Showing the last part of a large log file.</p>
            ) : null}
            {logView ? (
              <pre className="log-console tall">{logView.text}</pre>
            ) : !logLoading && !logError ? (
              <EmptyState title="No log selected">
                Choose a log file on the left or run a build to create one.
              </EmptyState>
            ) : null}
          </section>
        </div>
      ) : null}

      {tab === 'about' ? (
        <div className="about-layout">
          <section className="card">
            <div className="card-head">
              <h3>Extended Radios Builder</h3>
              <span className="chip">v{boot.version}</span>
            </div>
            <p className="muted">
              Portable desktop builder for preparing, analyzing, building and optionally installing
              the Extended Radios bundle. Stock catalog metadata and the plugin/INI assets are
              embedded in this executable; FFmpeg is downloaded on demand from the pinned manifest
              or located on disk.
            </p>
            <div className="meta-grid">
              <div>
                <span className="meta-label">Embedded catalog</span>
                <span>
                  {boot.embedded.catalogStationCount} stations · {boot.embedded.catalogSongCount}{' '}
                  catalog songs
                </span>
              </div>
              <div>
                <span className="meta-label">Embedded component manifest</span>
                <span>{boot.embedded.componentCount} component(s)</span>
              </div>
              <div>
                <span className="meta-label">Embedded plugin binary</span>
                <span>
                  {boot.embedded.pluginAvailable
                    ? `available (${formatBytes(boot.embedded.pluginBytes)})`
                    : 'missing'}
                </span>
              </div>
              <div>
                <span className="meta-label">Embedded plugin INI</span>
                <span>{boot.embedded.iniAvailable ? 'available' : 'missing (built-in defaults)'}</span>
              </div>
              <div className="span-2">
                <span className="meta-label">Portable data folder</span>
                <span className="mono small break">{boot.paths.root}</span>
              </div>
            </div>
            {boot.embedded.iniText ? (
              <details className="artifacts">
                <summary>View embedded extended-radios.ini</summary>
                <pre className="log-console">{boot.embedded.iniText}</pre>
              </details>
            ) : null}
            <p className="muted tiny">
              No auto-updater or versioning service is included in this build. Version{' '}
              {boot.version}.
            </p>
          </section>

          <section className="card">
            <div className="card-head">
              <h3>Components, sources &amp; licenses</h3>
            </div>
            {boot.components.length === 0 ? (
              <p className="muted small">No components are embedded in the manifest.</p>
            ) : (
              <div className="license-list">
                {boot.components.map((component) => (
                  <div key={component.id} className="license-item">
                    <div className="title-row">
                      <h4>{component.name}</h4>
                      <span className="chip">{component.id}</span>
                      <span className="badge slate">v{component.version}</span>
                      <span className="badge slate">{formatBytes(component.size)}</span>
                    </div>
                    <p className="muted small">{component.description}</p>
                    <div className="license-grid">
                      <div>
                        <span className="meta-label">License</span>
                        <span className="small">{component.license.name}</span>
                      </div>
                      <div>
                        <span className="meta-label">Kind / source</span>
                        <span className="small break">
                          {component.kind} · {component.source}
                        </span>
                      </div>
                      <div className="span-2">
                        <span className="meta-label">License URL</span>
                        <span className="mono small break">{component.license.sourceUrl}</span>
                      </div>
                      {component.license.licenseUrl ? (
                        <div className="span-2">
                          <span className="meta-label">License text URL</span>
                          <span className="mono small break">{component.license.licenseUrl}</span>
                        </div>
                      ) : null}
                      {component.license.buildSourceUrl ? (
                        <div className="span-2">
                          <span className="meta-label">Build source URL</span>
                          <span className="mono small break">{component.license.buildSourceUrl}</span>
                        </div>
                      ) : null}
                      {component.homepage ? (
                        <div className="span-2">
                          <span className="meta-label">Homepage</span>
                          <span className="mono small break">{component.homepage}</span>
                        </div>
                      ) : null}
                      {component.artifacts.map((artifact) => (
                        <div key={artifact.platform} className="span-2 artifact-row">
                          <span className="meta-label">Artifact ({artifact.platform})</span>
                          <div className="mono small break">{artifact.url}</div>
                          <div className="mono tiny muted break">sha256 {artifact.sha256}</div>
                        </div>
                      ))}
                    </div>
                  </div>
                ))}
              </div>
            )}
            <p className="muted tiny">
              Downloads are verified against the pinned SHA-256 and size in the embedded manifest
              before extraction. Refresh the Components list after installing or changing tool paths.
            </p>
          </section>
        </div>
      ) : null}

    </div>
  );
}
