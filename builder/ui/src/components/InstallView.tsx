import { useEffect, useState } from 'react';
import { api, errorMessage, pickDirectory, pickSavePath } from '../api';
import type {
  AppTab,
  BootstrapInfo,
  ExportResult,
  InstallPlan,
  InstallReport,
  LogFileView,
  RollbackReport,
  RunnerCandidate,
  RunnerInfo,
  ViseIniPlan,
} from '../types';
import { formatBytes, formatDate } from '../utils';
import {
  Banner,
  ConfirmDialog,
  EmptyState,
  MetricCard,
  SectionHeader,
  Spinner,
} from './ui';

type ToastKind = 'success' | 'error' | 'info';

interface InstallViewProps {
  boot: BootstrapInfo;
  onRefreshBootstrap: () => Promise<void>;
  onNavigate: (tab: AppTab) => void;
  onToast: (kind: ToastKind, message: string) => void;
}

function actionClass(action: string): string {
  switch (action) {
    case 'add':
      return 'badge green';
    case 'replace':
      return 'badge amber';
    case 'remove':
      return 'badge red';
    case 'unchanged':
    default:
      return 'badge slate';
  }
}

function viseLabel(plan: ViseIniPlan | null | undefined): { label: string; cls: string; detail: string } {
  if (!plan) return { label: 'Unknown', cls: 'badge slate', detail: '' };
  switch (plan.status) {
    case 'ok':
      return {
        label: 'enable_plugin_watch = false',
        cls: 'badge green',
        detail: 'vise.ini already has plugin watching disabled. Nothing to modify.',
      };
    case 'fixed':
      return {
        label: 'Will set enable_plugin_watch = false',
        cls: 'badge green',
        detail: 'Consent given: the builder will update vise.ini during install.',
      };
    case 'enabled_requires_consent':
      return {
        label: 'enable_plugin_watch = true',
        cls: 'badge amber',
        detail:
          'vise.ini enables plugin watching. Consent is required before the builder changes it; install can still proceed, but the plugin may not reload reliably.',
      };
    case 'missing_key':
      return {
        label: 'enable_plugin_watch not set',
        cls: 'badge amber',
        detail:
          'vise.ini does not disable plugin watching. Check the consent box to insert enable_plugin_watch = false.',
      };
    case 'inserted':
      return {
        label: 'Will insert enable_plugin_watch = false',
        cls: 'badge green',
        detail: 'Consent given: the builder will insert the setting into vise.ini.',
      };
    case 'missing':
      return {
        label: 'vise.ini not found',
        cls: 'badge amber',
        detail: 'vise.ini was not found in the runner folder. Set enable_plugin_watch = false manually.',
      };
    default:
      return { label: plan.status, cls: 'badge slate', detail: plan.warning ?? '' };
  }
}

export function InstallView({
  boot,
  onRefreshBootstrap,
  onNavigate,
  onToast,
}: InstallViewProps) {
  const [runnerDir, setRunnerDir] = useState(boot.config.runnerDir ?? '');
  const [runnerInfo, setRunnerInfo] = useState<RunnerInfo | null>(null);
  const [runnerChecking, setRunnerChecking] = useState(false);
  const [runnerError, setRunnerError] = useState<string | null>(null);
  const [candidates, setCandidates] = useState<RunnerCandidate[]>([]);
  const [detecting, setDetecting] = useState(false);

  const [allowRunning, setAllowRunning] = useState(false);
  const [fixViseIni, setFixViseIni] = useState(false);
  const [overridePrefix, setOverridePrefix] = useState(false);
  const [prefixValue, setPrefixValue] = useState('');

  const [plan, setPlan] = useState<InstallPlan | null>(null);
  const [planLoading, setPlanLoading] = useState(false);
  const [planError, setPlanError] = useState<string | null>(null);
  const [tick, setTick] = useState(0);

  const [installing, setInstalling] = useState(false);
  const [installReport, setInstallReport] = useState<InstallReport | null>(null);
  const [confirmAction, setConfirmAction] = useState<'rollback' | 'uninstall' | null>(null);
  const [actionBusy, setActionBusy] = useState<'rollback' | 'uninstall' | null>(null);
  const [rollbackReport, setRollbackReport] = useState<RollbackReport | null>(null);

  const [exporting, setExporting] = useState(false);
  const [exportResult, setExportResult] = useState<ExportResult | null>(null);
  const [exportError, setExportError] = useState<string | null>(null);
  const [logView, setLogView] = useState<LogFileView | null>(null);
  const [logLoading, setLogLoading] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setDetecting(true);
    api
      .detectRunners()
      .then((list) => {
        if (cancelled) return;
        setCandidates(list);
        setRunnerDir((current) => {
          if (!current.trim() && list.length === 1) return list[0].path;
          return current;
        });
      })
      .catch((err) => {
        if (!cancelled) onToast('error', errorMessage(err));
      })
      .finally(() => {
        if (!cancelled) setDetecting(false);
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const trimmed = runnerDir.trim();
    if (!trimmed) {
      setRunnerInfo(null);
      setRunnerError(null);
      setRunnerChecking(false);
      return;
    }
    let cancelled = false;
    setRunnerChecking(true);
    setRunnerError(null);
    const timer = window.setTimeout(() => {
      api
        .validateRunner(trimmed)
        .then((info) => {
          if (cancelled) return;
          setRunnerInfo(info);
          setRunnerError(null);
        })
        .catch((err) => {
          if (cancelled) return;
          setRunnerInfo(null);
          setRunnerError(errorMessage(err));
        })
        .finally(() => {
          if (!cancelled) setRunnerChecking(false);
        });
    }, 250);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [runnerDir, tick]);

  useEffect(() => {
    const trimmed = runnerDir.trim();
    if (!trimmed || !runnerInfo) {
      setPlan(null);
      setPlanError(null);
      setPlanLoading(false);
      return;
    }
    let cancelled = false;
    setPlanLoading(true);
    setPlanError(null);
    const timer = window.setTimeout(() => {
      api
        .previewInstall({
          runnerDir: trimmed,
          allowRunning,
          fixViseIni,
          prefixOverride: overridePrefix ? prefixValue : null,
        })
        .then((next) => {
          if (cancelled) return;
          setPlan(next);
          setPlanError(null);
        })
        .catch((err) => {
          if (cancelled) return;
          setPlan(null);
          setPlanError(errorMessage(err));
        })
        .finally(() => {
          if (cancelled) return;
          setPlanLoading(false);
        });
    }, 300);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [
    runnerDir,
    runnerInfo,
    allowRunning,
    fixViseIni,
    overridePrefix,
    prefixValue,
    tick,
    boot.lastBuild?.outDir,
  ]);

  const detectRunners = async () => {
    setDetecting(true);
    try {
      const list = await api.detectRunners();
      setCandidates(list);
      if (list.length === 0) onToast('info', 'No VISE runner folders were detected automatically.');
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setDetecting(false);
    }
  };

  const browseRunner = async () => {
    try {
      const selected = await pickDirectory('Choose VISE runner folder', runnerDir || boot.config.runnerDir);
      if (selected) setRunnerDir(selected);
    } catch (err) {
      onToast('error', errorMessage(err));
    }
  };

  const install = async () => {
    if (!plan) return;
    setInstalling(true);
    try {
      const report = await api.installBundle({
        runnerDir: runnerDir.trim(),
        allowRunning,
        fixViseIni,
        prefixOverride: overridePrefix ? prefixValue : null,
      });
      setInstallReport(report);
      onToast('success', `Installed ${report.verifiedFiles} verified file(s) into ${report.runnerDir}.`);
      await onRefreshBootstrap();
      setTick((value) => value + 1);
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setInstalling(false);
    }
  };

  const runRollbackAction = async () => {
    if (!confirmAction) return;
    const action = confirmAction;
    setActionBusy(action);
    try {
      const report = action === 'rollback' ? await api.rollbackInstall() : await api.uninstallBundle();
      setRollbackReport(report);
      onToast(
        'success',
        `${action === 'rollback' ? 'Rollback' : 'Uninstall'} complete: restored ${report.restoredFiles}, removed ${report.removedFiles}.`,
      );
      setConfirmAction(null);
      await onRefreshBootstrap();
      setTick((value) => value + 1);
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setActionBusy(null);
    }
  };

  const exportTo = async (destination: string | null) => {
    setExporting(true);
    setExportError(null);
    try {
      const result = await api.exportBundleZip(destination);
      setExportResult(result);
      onToast('success', `Exported bundle zip to ${result.zipPath}.`);
    } catch (err) {
      const message = errorMessage(err);
      setExportError(message);
      onToast('error', message);
    } finally {
      setExporting(false);
    }
  };

  const exportDialog = async () => {
    try {
      const destination = await pickSavePath(
        'Export bundle zip',
        'extended-radios-bundle.zip',
        [{ name: 'Zip archive', extensions: ['zip'] }],
      );
      if (!destination) return;
      await exportTo(destination);
    } catch (err) {
      onToast('error', errorMessage(err));
    }
  };

  const openPath = async (path: string) => {
    try {
      await api.openPath(path);
    } catch (err) {
      onToast('error', errorMessage(err));
    }
  };

  const openInstallLog = async () => {
    setLogLoading(true);
    try {
      const view = await api.readLog(boot.installLogPath);
      setLogView(view);
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setLogLoading(false);
    }
  };

  const runningBlocked = Boolean(plan && plan.runningProcesses.length > 0 && !allowRunning);
  const canInstall = Boolean(plan) && !planLoading && !installing && !runningBlocked;
  const vite = viseLabel(plan?.viseIni);
  const state = boot.installState;
  const noBundle = Boolean(
    planError && planError.toLowerCase().includes('no built bundle'),
  );

  return (
    <div className="page install-page">
      <SectionHeader
        title="Install"
        subtitle="Preview the bundle diff, back up runner files, install with verification, and roll back if needed."
        actions={
          <button type="button" className="btn" onClick={() => onNavigate('build')}>
            Go to Build
          </button>
        }
      />

      <div className="install-layout">
        <div className="install-column">
          <section className="card">
            <div className="card-head">
              <h3>Target VISE runner</h3>
              {runnerChecking ? <Spinner label="Checking…" /> : null}
            </div>
            <label className="field">
              <span>Runner folder</span>
              <div className="input-row">
                <input
                  type="text"
                  value={runnerDir}
                  placeholder="Folder containing plugins/ and vise.ini"
                  onChange={(event) => {
                    setRunnerDir(event.target.value);
                    setInstallReport(null);
                  }}
                />
                <button type="button" className="btn" onClick={() => void browseRunner()}>
                  Browse…
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() => void detectRunners()}
                  disabled={detecting}
                >
                  {detecting ? <Spinner label="Detecting…" /> : 'Detect'}
                </button>
              </div>
            </label>

            {runnerError ? (
              <Banner tone="error" title="Not a valid VISE runner">
                {runnerError}
              </Banner>
            ) : null}
            {runnerInfo ? (
              <div className="runner-info">
                <Banner tone="success" title="Runner validated">
                  <span className="break">{runnerInfo.description}</span>
                  <div className="chips-row">
                    <span className={runnerInfo.hasPluginsDir ? 'badge green' : 'badge amber'}>
                      plugins/ {runnerInfo.hasPluginsDir ? 'present' : 'will be created'}
                    </span>
                    <span className="badge slate">mods/ {runnerInfo.hasModsDir ? 'present' : 'absent'}</span>
                    <span className={runnerInfo.hasViseIni ? 'badge green' : 'badge amber'}>
                      vise.ini {runnerInfo.hasViseIni ? 'present' : 'missing'}
                    </span>
                    {runnerInfo.existingPlugin ? (
                      <span className="badge amber">existing plugin files found</span>
                    ) : null}
                  </div>
                </Banner>
              </div>
            ) : null}

            {candidates.length > 0 ? (
              <div className="candidate-list">
                <div className="section-inline-head">
                  <strong className="small">Detected runner candidates</strong>
                  <span className="small muted">{candidates.length} found</span>
                </div>
                {candidates.map((candidate) => (
                  <button
                    key={candidate.path}
                    type="button"
                    className={`candidate-item ${runnerDir.trim() === candidate.path ? 'active' : ''}`}
                    onClick={() => setRunnerDir(candidate.path)}
                  >
                    <div>
                      <div className="candidate-path mono small break">{candidate.path}</div>
                      <div className="small muted">
                        source: {candidate.source} · {candidate.info.description}
                      </div>
                    </div>
                    {candidate.info.existingPlugin ? (
                      <span className="badge amber">plugin present</span>
                    ) : null}
                  </button>
                ))}
              </div>
            ) : (
              <p className="muted small">
                No runner folder was detected automatically. Browse to the folder that contains
                the runner executable, <span className="mono">plugins/</span> and{' '}
                <span className="mono">vise.ini</span>.
              </p>
            )}
          </section>

          <section className="card">
            <div className="card-head">
              <h3>Install options</h3>
            </div>
            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={allowRunning}
                onChange={(event) => setAllowRunning(event.target.checked)}
              />
              <span>
                <strong>Allow install while the game or runner appears to be running</strong>
                <span className="small muted block">
                  Off by default. Only enable after closing the game when possible; running files may
                  be locked or partially updated.
                </span>
              </span>
            </label>
            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={fixViseIni}
                onChange={(event) => setFixViseIni(event.target.checked)}
              />
              <span>
                <strong>Consent to fix vise.ini: set enable_plugin_watch = false</strong>
                <span className="small muted block">
                  Only changes vise.ini when you check this box. Without consent, the builder reports
                  a warning and leaves the runner configuration untouched.
                </span>
              </span>
            </label>
            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={overridePrefix}
                onChange={(event) => setOverridePrefix(event.target.checked)}
              />
              <span>
                <strong>Override custom song prefix</strong>
                <span className="small muted block">
                  Leave unchecked to preserve the existing extended-radios.ini prefix in the runner
                  (or use the bundle default). Checking with an empty value disables the prefix.
                </span>
              </span>
            </label>
            {overridePrefix ? (
              <label className="field">
                <span>Custom song prefix (empty disables the prefix)</span>
                <input
                  type="text"
                  value={prefixValue}
                  placeholder='e.g. "Custom - "'
                  onChange={(event) => setPrefixValue(event.target.value)}
                />
              </label>
            ) : null}
            <div className="row-actions">
              <button
                type="button"
                className="btn primary"
                onClick={() => void install()}
                disabled={!canInstall}
                title={
                  runningBlocked
                    ? 'A running process was detected; enable the running-process option or close it first.'
                    : undefined
                }
              >
                {installing ? <Spinner label="Installing…" /> : 'Install bundle into runner'}
              </button>
              {planLoading ? <Spinner label="Refreshing preview…" /> : null}
            </div>
            {runningBlocked ? (
              <p className="small warn-text">
                A running game/runner process was detected ({plan?.runningProcesses.join(', ')}).
                Enable the running-process option or close the process before installing.
              </p>
            ) : null}
          </section>

          <section className="card">
            <div className="card-head">
              <h3>Export bundle</h3>
            </div>
            <p className="muted small">
              Package the latest built bundle (manifest, report and <span className="mono">plugins/</span>{' '}
              tree) as a zip archive.
            </p>
            <div className="row-actions">
              <button
                type="button"
                className="btn primary"
                onClick={() => void exportDialog()}
                disabled={exporting}
              >
                {exporting ? <Spinner label="Exporting…" /> : 'Export .zip…'}
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => void exportTo(null)}
                disabled={exporting}
              >
                Quick export to data folder
              </button>
            </div>
            {exportError ? (
              <div className="inline-error">{exportError}</div>
            ) : null}
            {exportResult ? (
              <div className="result-box">
                <div className="success-text strong">Zip exported</div>
                <div className="mono small break">{exportResult.zipPath}</div>
                <div className="small muted">
                  {formatBytes(exportResult.sizeBytes)} · source{' '}
                  <span className="mono">{exportResult.bundleDir}</span>
                </div>
                <div className="row-actions">
                  <button
                    type="button"
                    className="btn small"
                    onClick={() => void openPath(exportResult.zipPath)}
                  >
                    Reveal zip
                  </button>
                </div>
              </div>
            ) : null}
          </section>

          <section className="card">
            <div className="card-head">
              <h3>Install operation log</h3>
              {logLoading ? <Spinner label="Reading…" /> : null}
            </div>
            <p className="muted small">
              Install, rollback, uninstall and export operations append a line to this audit log.
            </p>
            <div className="mono small break">{boot.installLogPath}</div>
            <div className="row-actions">
              <button
                type="button"
                className="btn small"
                onClick={() => void openInstallLog()}
                disabled={logLoading}
              >
                View log
              </button>
              <button
                type="button"
                className="btn small"
                onClick={() => void openPath(boot.paths.logsDir)}
              >
                Open logs folder
              </button>
            </div>
          </section>

          {state ? (
            <section className="card">
              <div className="card-head">
                <h3>Installed state</h3>
                <span className="badge green">Installed</span>
              </div>
              <div className="meta-grid">
                <div>
                  <span className="meta-label">Installed at</span>
                  <span>{formatDate(state.installedAt)}</span>
                </div>
                <div>
                  <span className="meta-label">Files</span>
                  <span>{Object.keys(state.installed).length}</span>
                </div>
                <div className="span-2">
                  <span className="meta-label">Runner</span>
                  <span className="mono small break">{state.runnerDir}</span>
                </div>
                <div className="span-2">
                  <span className="meta-label">Bundle</span>
                  <span className="mono small break">{state.bundleDir}</span>
                </div>
                <div className="span-2">
                  <span className="meta-label">Backup</span>
                  <span className="mono small break">{state.backupDir}</span>
                </div>
                <div>
                  <span className="meta-label">Prefix</span>
                  <span className="mono small">
                    {state.prefix != null ? JSON.stringify(state.prefix) : '—'}
                  </span>
                </div>
                <div>
                  <span className="meta-label">vise.ini changed</span>
                  <span>{state.viseIniChanged ? 'yes' : 'no'}</span>
                </div>
              </div>
              {state.warnings.length > 0 ? (
                <div className="warning-box">
                  {state.warnings.map((warning) => (
                    <div key={warning} className="small warn-text">
                      {warning}
                    </div>
                  ))}
                </div>
              ) : null}
              <div className="row-actions">
                <button
                  type="button"
                  className="btn"
                  onClick={() => setConfirmAction('rollback')}
                  disabled={actionBusy != null}
                >
                  Rollback last install…
                </button>
                <button
                  type="button"
                  className="btn danger ghost"
                  onClick={() => setConfirmAction('uninstall')}
                  disabled={actionBusy != null}
                >
                  Uninstall…
                </button>
              </div>
            </section>
          ) : (
            <section className="card">
              <div className="card-head">
                <h3>Installed state</h3>
                <span className="badge slate">Not installed</span>
              </div>
              <p className="muted small">
                No install state exists under the data folder yet. After a successful install you
                can roll back or uninstall from here.
              </p>
            </section>
          )}
        </div>

        <div className="install-column">
          <section className="card">
            <div className="card-head">
              <h3>Install preview</h3>
              {planLoading ? <Spinner label="Diffing…" /> : null}
              {plan ? (
                <div className="chips-row">
                  {plan.existingInstall ? (
                    <span className="badge amber">Existing install</span>
                  ) : (
                    <span className="badge green">Fresh install</span>
                  )}
                </div>
              ) : null}
            </div>

            {!runnerDir.trim() ? (
              <EmptyState title="Select a runner folder">
                Choose or detect a VISE runner folder to preview the file diff and vise.ini status.
              </EmptyState>
            ) : !runnerInfo && !runnerChecking && !runnerError ? (
              <p className="muted small">Waiting for runner validation…</p>
            ) : planError ? (
              <Banner
                tone="error"
                title="Preview unavailable"
                actions={
                  noBundle ? (
                    <button type="button" className="btn small primary" onClick={() => onNavigate('build')}>
                      Go to Build
                    </button>
                  ) : (
                    <button
                      type="button"
                      className="btn small"
                      onClick={() => setTick((value) => value + 1)}
                    >
                      Retry
                    </button>
                  )
                }
              >
                {planError}
              </Banner>
            ) : plan ? (
              <>
                <div className="metric-grid tight">
                  <MetricCard label="Add" value={plan.addCount} tone={plan.addCount > 0 ? 'good' : 'neutral'} />
                  <MetricCard
                    label="Replace"
                    value={plan.replaceCount}
                    tone={plan.replaceCount > 0 ? 'warn' : 'neutral'}
                  />
                  <MetricCard label="Unchanged" value={plan.unchangedCount} />
                  <MetricCard
                    label="Remove"
                    value={plan.removeCount}
                    tone={plan.removeCount > 0 ? 'bad' : 'neutral'}
                  />
                </div>

                <div className="meta-grid install-paths">
                  <div className="span-2">
                    <span className="meta-label">Bundle source</span>
                    <span className="mono small break">{plan.bundleDir}</span>
                  </div>
                  <div className="span-2">
                    <span className="meta-label">Runner target</span>
                    <span className="mono small break">{plan.runnerDir}</span>
                  </div>
                </div>

                <div className="vise-card">
                  <div className="section-inline-head">
                    <strong>vise.ini</strong>
                    <span className={vite.cls}>{vite.label}</span>
                  </div>
                  <div className="small muted break">{vite.detail}</div>
                  {plan.viseIni.warning && plan.viseIni.warning !== vite.detail ? (
                    <div className="small warn-text">{plan.viseIni.warning}</div>
                  ) : null}
                  <div className="mono tiny muted break">{plan.viseIni.path ?? 'vise.ini path unknown'}</div>
                </div>

                {plan.runningProcesses.length > 0 ? (
                  <Banner tone={allowRunning ? 'warning' : 'error'} title="Running process detected">
                    {plan.runningProcesses.join(', ')} appears to be running.
                    {allowRunning
                      ? ' Installation is allowed because you enabled the running-process option; files may be in use.'
                      : ' Close it first or enable the running-process option above.'}
                  </Banner>
                ) : null}

                <div className="prefix-line small">
                  <span className="meta-label">Custom song prefix</span>{' '}
                  {plan.customSongPrefix != null ? (
                    <span className="mono">{JSON.stringify(plan.customSongPrefix)}</span>
                  ) : (
                    <span className="muted">not set</span>
                  )}{' '}
                  <span className="muted">
                    ({plan.prefixOverride ? 'override requested' : plan.customSongPrefixPreserved ? 'preserved from runner' : 'bundle / default'})
                  </span>
                </div>

                <div className="table-scroll install-diff">
                  <table className="data-table compact">
                    <thead>
                      <tr>
                        <th>Action</th>
                        <th>Relative path</th>
                        <th className="num">Size</th>
                      </tr>
                    </thead>
                    <tbody>
                      {plan.files.map((file) => (
                        <tr key={file.relativePath}>
                          <td>
                            <span className={actionClass(file.action)}>{file.action}</span>
                          </td>
                          <td>
                            <div className="mono small break">{file.relativePath}</div>
                            {file.targetPath ? (
                              <div className="mono tiny muted break">{file.targetPath}</div>
                            ) : null}
                          </td>
                          <td className="num">{file.size != null ? formatBytes(file.size) : '—'}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </>
            ) : (
              <p className="muted small">Waiting for preview…</p>
            )}
          </section>

          {installReport ? (
            <section className="card">
              <div className="card-head">
                <h3>Install complete</h3>
                <span className={installReport.success ? 'badge green' : 'badge amber'}>
                  {installReport.success ? 'Success' : 'Completed with warnings'}
                </span>
              </div>
              <div className="metric-grid tight">
                <MetricCard label="Added" value={installReport.added} tone="good" />
                <MetricCard label="Replaced" value={installReport.replaced} />
                <MetricCard label="Removed" value={installReport.removed} />
                <MetricCard label="Verified" value={installReport.verifiedFiles} tone="good" />
              </div>
              <div className="meta-grid">
                <div className="span-2">
                  <span className="meta-label">Runner</span>
                  <span className="mono small break">{installReport.runnerDir}</span>
                </div>
                <div className="span-2">
                  <span className="meta-label">Backup folder</span>
                  <span className="mono small break">{installReport.backupDir}</span>
                </div>
                <div className="span-2">
                  <span className="meta-label">Install state</span>
                  <span className="mono small break">{installReport.statePath}</span>
                </div>
                <div>
                  <span className="meta-label">Prefix</span>
                  <span className="mono small">
                    {installReport.prefix != null ? JSON.stringify(installReport.prefix) : '—'}
                  </span>
                </div>
                <div>
                  <span className="meta-label">Prefix preserved</span>
                  <span>{installReport.prefixPreserved ? 'yes' : 'no'}</span>
                </div>
                <div>
                  <span className="meta-label">vise.ini</span>
                  <span>{installReport.viseIni.status}</span>
                </div>
              </div>
              {installReport.warnings.length > 0 ? (
                <div className="warning-box">
                  {installReport.warnings.map((warning) => (
                    <div key={warning} className="small warn-text">
                      {warning}
                    </div>
                  ))}
                </div>
              ) : null}
              <div className="row-actions">
                <button
                  type="button"
                  className="btn"
                  onClick={() => void openPath(installReport.runnerDir)}
                >
                  Open runner folder
                </button>
              </div>
            </section>
          ) : null}

          {rollbackReport ? (
            <section className="card">
              <div className="card-head">
                <h3>{rollbackReport.action === 'rollback' ? 'Rollback complete' : 'Uninstall complete'}</h3>
                <span className={rollbackReport.success ? 'badge green' : 'badge amber'}>
                  {rollbackReport.success ? 'Success' : 'Warnings'}
                </span>
              </div>
              <div className="metric-grid tight">
                <MetricCard label="Restored files" value={rollbackReport.restoredFiles} />
                <MetricCard label="Removed files" value={rollbackReport.removedFiles} />
                <MetricCard
                  label="State cleared"
                  value={rollbackReport.removedState ? 'yes' : 'no'}
                />
              </div>
              <div className="meta-grid">
                <div className="span-2">
                  <span className="meta-label">Runner</span>
                  <span className="mono small break">{rollbackReport.runnerDir}</span>
                </div>
                <div className="span-2">
                  <span className="meta-label">Backup</span>
                  <span className="mono small break">{rollbackReport.backupDir}</span>
                </div>
              </div>
              {rollbackReport.warnings.length > 0 ? (
                <div className="warning-box">
                  {rollbackReport.warnings.map((warning) => (
                    <div key={warning} className="small warn-text">
                      {warning}
                    </div>
                  ))}
                </div>
              ) : null}
            </section>
          ) : null}
        </div>
      </div>

      {logView ? (
        <div className="modal-backdrop" role="presentation" onMouseDown={() => setLogView(null)}>
          <div
            className="modal wide"
            role="dialog"
            aria-modal="true"
            aria-label="Install operation log"
            onMouseDown={(event) => event.stopPropagation()}
          >
            <div className="card-head">
              <div>
                <h3>Install operation log</h3>
                <span className="mono tiny muted break">{logView.path}</span>
              </div>
              <button type="button" className="btn small" onClick={() => setLogView(null)}>
                Close
              </button>
            </div>
            {logView.truncated ? (
              <p className="small warn-text">Showing the end of a large log file.</p>
            ) : null}
            <pre className="log-console tall">{logView.text}</pre>
          </div>
        </div>
      ) : null}

      <ConfirmDialog
        open={confirmAction != null}
        title={confirmAction === 'rollback' ? 'Rollback the last install?' : 'Uninstall the installed bundle?'}
        confirmLabel={confirmAction === 'rollback' ? 'Rollback installation' : 'Uninstall bundle'}
        danger={confirmAction === 'uninstall'}
        busy={actionBusy != null}
        onCancel={() => setConfirmAction(null)}
        onConfirm={() => void runRollbackAction()}
      >
        {confirmAction === 'rollback' ? (
          <p>
            Files replaced or removed during the last install will be restored from the backup, and
            newly added plugin files will be deleted. Backups are kept under the data folder.
          </p>
        ) : (
          <p>
            All files installed from the latest bundle will be removed from the runner, and files
            that existed before the install will be restored from the backup. Backups are kept under
            the data folder.
          </p>
        )}
      </ConfirmDialog>
    </div>
  );
}
