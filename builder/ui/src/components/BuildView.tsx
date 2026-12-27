import { useEffect, useMemo, useRef, useState } from 'react';
import { api, errorMessage } from '../api';
import type {
  AppTab,
  BootstrapInfo,
  BuildLive,
  BuildPlanView,
  BuildStageName,
  LiveSongState,
  LogFileView,
} from '../types';
import { planActionClass } from '../utils';
import { Banner, EmptyState, MetricCard, ProgressBar, SectionHeader, Spinner } from './ui';

type ToastKind = 'success' | 'error' | 'info';
type SongFilter = 'active' | 'all' | 'issues';

interface BuildViewProps {
  boot: BootstrapInfo;
  build: BuildLive;
  onRefreshBootstrap: () => Promise<void>;
  onStartBuild: () => void;
  onCancelBuild: () => void;
  onNavigate: (tab: AppTab) => void;
  onToast: (kind: ToastKind, message: string) => void;
}

const STAGES: { id: BuildStageName; label: string }[] = [
  { id: 'plan', label: 'Plan' },
  { id: 'prepare', label: 'Prepare' },
  { id: 'analyze', label: 'Analyze' },
  { id: 'encode', label: 'Encode' },
  { id: 'nativeMerge', label: 'Native merge' },
  { id: 'bundle', label: 'Bundle' },
  { id: 'done', label: 'Done' },
];

const TERMINAL_SUCCESS = new Set(['encoded', 'built', 'done']);

interface SongRow {
  key: string;
  stationFolder: string;
  stationName: string;
  filename: string;
  relativePath: string;
  action: string;
  stage: BuildStageName | 'pending';
  status: string;
  detail: string;
  error: boolean;
  terminal: boolean;
  active: boolean;
}

function stageIndex(stage: BuildStageName | null): number {
  if (!stage) return -1;
  return STAGES.findIndex((item) => item.id === stage);
}

function songKey(station: string | null | undefined, song: string): string {
  return `${station ?? ''}/${song}`;
}

function isErrorStatus(status: string): boolean {
  return status === 'error' || status === 'failed' || status === 'cancelled';
}

function stepLabel(row: SongRow): string {
  if (row.stage === 'pending') return 'Queued';
  if (row.stage === 'prepare') {
    if (row.active) return 'Normalizing audio';
    if (row.error) return 'Prepare failed';
    return 'Audio prepared';
  }
  if (row.stage === 'analyze') {
    if (row.active) return 'Analyzing markers';
    if (row.error) return 'Analyze failed';
    return 'Metadata ready';
  }
  if (row.stage === 'encode') {
    if (row.active) return 'Encoding AWC';
    if (row.error) return 'Encode failed';
    return 'AWC encoded';
  }
  if (row.stage === 'nativeMerge') return 'Native merge';
  if (row.stage === 'bundle') return 'Bundling';
  if (row.stage === 'done') return 'Complete';
  return row.stage;
}

function statusLabel(status: string): string {
  switch (status) {
    case 'active':
      return 'active';
    case 'pending':
      return 'pending';
    case 'prepared':
      return 'prepared';
    case 'skipped':
      return 'cached';
    case 'reused':
      return 'reused';
    case 'analyzed':
      return 'analyzed';
    case 'reanalyzed':
      return 're-analyzed';
    case 'minimal':
      return 'minimal meta';
    case 'missing-sidecar':
      return 'no sidecar';
    case 'encoded':
      return 'encoded';
    case 'built':
      return 'built';
    case 'error':
    case 'failed':
      return 'error';
    default:
      return status.replace(/[-_]/g, ' ');
  }
}

function statusBadgeClass(row: SongRow): string {
  if (row.error) return 'badge red';
  if (row.active) return 'badge indigo';
  if (row.terminal) return 'badge green';
  if (row.status === 'pending') return 'badge slate';
  return 'badge teal';
}

export function BuildView({
  boot,
  build,
  onRefreshBootstrap,
  onStartBuild,
  onCancelBuild,
  onNavigate,
  onToast,
}: BuildViewProps) {
  const [planView, setPlanView] = useState<BuildPlanView | null>(null);
  const [planLoading, setPlanLoading] = useState(false);
  const [planError, setPlanError] = useState<string | null>(null);
  const [planTick, setPlanTick] = useState(0);
  const [logView, setLogView] = useState<LogFileView | null>(null);
  const [logLoading, setLogLoading] = useState(false);
  const [filter, setFilter] = useState<SongFilter>('active');
  const logRef = useRef<HTMLPreElement | null>(null);

  const scrollLogToBottom = () => {
    const element = logRef.current;
    if (element) element.scrollTop = element.scrollHeight;
  };

  const configKey = JSON.stringify({
    sourceDir: boot.config.sourceDir,
    gameDir: boot.config.gameDir,
    stockDir: boot.config.stockDir,
    nativeRefDir: boot.config.nativeRefDir,
    jobs: boot.config.jobs,
    fadeOut: boot.config.fadeOut,
    targetLufs: boot.config.targetLufs,
    targetTp: boot.config.targetTp,
    targetLra: boot.config.targetLra,
    trim: boot.config.trim,
    analyze: boot.config.analyze,
    allowTalk: boot.config.allowTalk,
    ffmpegPath: boot.config.ffmpegPath,
    ffprobePath: boot.config.ffprobePath,
  });

  useEffect(() => {
    let cancelled = false;
    setPlanLoading(true);
    api
      .getBuildPlan()
      .then((result) => {
        if (cancelled) return;
        setPlanView(result);
        setPlanError(null);
      })
      .catch((err) => {
        if (cancelled) return;
        setPlanError(errorMessage(err));
        setPlanView(null);
      })
      .finally(() => {
        if (!cancelled) setPlanLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [configKey, boot.lastBuild?.logPath, boot.embedded.pluginAvailable, planTick]);

  useEffect(() => {
    if (build.running) setFilter('active');
  }, [build.running]);

  useEffect(() => {
    scrollLogToBottom();
  }, [build.logLines.length]);

  const liveSongs = build.songStates;

  const result = build.result;
  const plan = build.running ? planView?.plan ?? null : result?.plan ?? planView?.plan ?? null;

  const rows = useMemo<SongRow[]>(() => {
    const map = new Map<string, SongRow>();

    for (const song of plan?.songs ?? []) {
      const key = songKey(song.stationFolder, song.filename);
      const error = song.action === 'error';
      map.set(key, {
        key,
        stationFolder: song.stationFolder,
        stationName: song.stationName,
        filename: song.filename,
        relativePath: song.relativePath,
        action: song.action,
        stage: 'pending',
        status: error ? 'error' : 'pending',
        detail: error ? song.reason : song.reason,
        error,
        terminal: false,
        active: false,
      });
    }

    if (result) {
      for (const song of result.songs) {
        const key = songKey(song.stationFolder, song.filename);
        const existing = map.get(key);
        const error = song.status === 'error' || Boolean(song.error);
        const detail =
          song.error ??
          [
            song.metaState ? `meta: ${song.metaState}` : '',
            song.analyzed ? 'analyzed' : '',
          ]
            .filter(Boolean)
            .join(' · ');
        const row: SongRow = existing ?? {
          key,
          stationFolder: song.stationFolder,
          stationName: song.stationFolder.replace(/_/g, ' '),
          filename: song.filename,
          relativePath: song.relativePath,
          action: song.action,
          stage: 'done',
          status: song.status,
          detail: detail || 'Completed',
          error,
          terminal: false,
          active: false,
        };
        if (!(key in liveSongs)) {
          row.action = song.action;
          row.stage = song.status === 'built' ? 'done' : row.stage;
          row.status = song.status;
          row.detail = detail || (song.status === 'built' ? 'Built into bundle' : 'Completed');
          row.error = error;
        }
        map.set(key, row);
      }
    }

    for (const [key, live] of Object.entries(liveSongs) as [string, LiveSongState][]) {
      if (key.endsWith('/')) continue;
      const slash = key.indexOf('/');
      const stationFolder = slash >= 0 ? key.slice(0, slash) : '';
      const filename = slash >= 0 ? key.slice(slash + 1) : key;
      const existing = map.get(key);
      const error = isErrorStatus(live.status);
      const active = live.status === 'active' || live.status === 'running';
      const row: SongRow = existing ?? {
        key,
        stationFolder,
        stationName: stationFolder.replace(/_/g, ' '),
        filename,
        relativePath: key,
        action: '',
        stage: live.stage,
        status: live.status,
        detail: live.message ?? '',
        error,
        terminal: false,
        active,
      };
      row.stage = live.stage;
      row.status = live.status;
      row.detail = live.message ?? row.detail;
      row.error = error;
      row.active = active;
      row.terminal = !error && TERMINAL_SUCCESS.has(live.status);
      map.set(key, row);
    }

    for (const row of map.values()) {
      if (isErrorStatus(row.status)) row.error = true;
      if (!row.error && TERMINAL_SUCCESS.has(row.status)) row.terminal = true;
      if (!row.detail) row.detail = row.error ? 'Failed' : row.terminal ? 'Completed' : 'Waiting';
    }

    return Array.from(map.values());
  }, [plan, result, liveSongs]);

  const counts = useMemo(() => {
    let active = 0;
    let issues = 0;
    for (const row of rows) {
      if (row.error) issues += 1;
      if (!row.terminal || row.error) active += 1;
    }
    return { active, issues, all: rows.length };
  }, [rows]);

  // Keep currently running songs at the top while preserving plan order for
  // everything else.
  const orderedRows = useMemo(
    () => [...rows].sort((a, b) => Number(b.active) - Number(a.active)),
    [rows],
  );

  const visibleRows = useMemo(() => {
    if (filter === 'all') return orderedRows;
    if (filter === 'issues') return orderedRows.filter((row) => row.error);
    return orderedRows.filter((row) => !row.terminal || row.error);
  }, [orderedRows, filter]);

  const activeStage = build.stage ?? (build.running ? 'plan' : result ? 'done' : null);
  const activeIndex = stageIndex(activeStage);
  const canStart = Boolean(planView?.canBuild) && !build.running && !planLoading;

  const openLog = async (path: string | null) => {
    setLogLoading(true);
    try {
      const view = await api.readLog(path);
      setLogView(view);
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setLogLoading(false);
    }
  };

  const openFolder = async (path: string | null) => {
    if (!path) return;
    try {
      await api.openPath(path);
    } catch (err) {
      onToast('error', errorMessage(err));
    }
  };

  return (
    <div className="page build-page">
      <SectionHeader
        title="Build"
        subtitle="Prepare changed songs, analyze sidecars, encode AWCs and assemble the portable bundle."
        actions={
          <div className="row-actions">
            <button
              type="button"
              className="btn"
              onClick={() => setPlanTick((tick) => tick + 1)}
              disabled={planLoading || build.running}
            >
              {planLoading ? <Spinner label="Scanning…" /> : 'Rescan plan'}
            </button>
            {build.running ? (
              <button type="button" className="btn danger" onClick={onCancelBuild}>
                Cancel build
              </button>
            ) : (
              <button
                type="button"
                className="btn primary"
                onClick={onStartBuild}
                disabled={!canStart}
                title={
                  planView && planView.blockers.length > 0
                    ? planView.blockers.join('\n')
                    : undefined
                }
              >
                Start build
              </button>
            )}
          </div>
        }
      />

      {planError ? (
        <Banner
          tone="error"
          title="Build plan could not be computed"
          actions={
            <button
              type="button"
              className="btn small"
              onClick={() => setPlanTick((tick) => tick + 1)}
            >
              Retry
            </button>
          }
        >
          {planError}
        </Banner>
      ) : null}

      {!build.running && planView ? (
        <div className="build-preflight-grid">
          <div className="card preflight-card">
            <div className="card-head">
              <h3>Pre-build plan</h3>
              {planLoading ? <Spinner label="Refreshing…" /> : null}
            </div>
            {plan ? (
              <>
                <div className="metric-grid tight">
                  <MetricCard label="Songs" value={plan.totalSongs} />
                  <MetricCard
                    label="Prepare audio"
                    value={plan.prepareAudioCount}
                    hint="new or changed source"
                  />
                  <MetricCard
                    label="Refresh sidecar"
                    value={plan.refreshMetaCount}
                    hint="analyze / metadata"
                  />
                  <MetricCard label="Reuse" value={plan.reuseCount} hint="unchanged cached" tone="good" />
                  <MetricCard
                    label="Errors"
                    value={plan.errorCount}
                    tone={plan.errorCount > 0 ? 'bad' : 'good'}
                  />
                </div>
                <div className="small muted break">
                  Library: <span className="mono">{plan.libraryRoot}</span>
                  <br />
                  Prepared cache: <span className="mono">{plan.preparedRoot}</span>
                </div>
              </>
            ) : (
              <p className="muted">Set up a library folder to see the incremental plan.</p>
            )}
          </div>

          <div className="card preflight-card">
            <div className="card-head">
              <h3>Readiness</h3>
              {planView.canBuild ? (
                <span className="badge green">Ready to build</span>
              ) : (
                <span className="badge amber">Needs attention</span>
              )}
            </div>
            <div className="check-list">
              <div className="check-item">
                <span className={planView.ffmpeg.ready ? 'badge green' : 'badge red'}>
                  {planView.ffmpeg.ready ? 'FFmpeg ready' : 'FFmpeg missing'}
                </span>
                <span className="small muted break">{planView.ffmpeg.detail}</span>
              </div>
              <div className="check-item">
                <span className={planView.stock.ready ? 'badge green' : 'badge red'}>
                  {planView.stock.ready ? 'Stock config ready' : 'Stock config missing'}
                </span>
                <span className="small muted break">{planView.stock.detail}</span>
              </div>
              <div className="check-item">
                <span className={planView.pluginAvailable ? 'badge green' : 'badge red'}>
                  {planView.pluginAvailable ? 'Embedded plugin present' : 'Embedded plugin missing'}
                </span>
                <span className="small muted">
                  {planView.iniAvailable
                    ? 'Embedded plugin INI present.'
                    : 'Embedded INI missing; built-in defaults will be used.'}
                </span>
              </div>
            </div>
            {planView.blockers.length > 0 ? (
              <div className="blocker-list">
                <strong className="small">Before building</strong>
                <ul>
                  {planView.blockers.map((blocker) => (
                    <li key={blocker}>{blocker}</li>
                  ))}
                </ul>
                <div className="row-actions wrap">
                  {!planView.ffmpeg.ready ? (
                    <button
                      type="button"
                      className="btn small"
                      onClick={() => onNavigate('components')}
                    >
                      Open Components
                    </button>
                  ) : null}
                  {!planView.stock.ready || !boot.config.sourceDir ? (
                    <button
                      type="button"
                      className="btn small"
                      onClick={() => onNavigate('settings')}
                    >
                      Open Settings
                    </button>
                  ) : null}
                  <button type="button" className="btn small" onClick={() => onNavigate('library')}>
                    Open Library
                  </button>
                </div>
              </div>
            ) : null}
            {!result && planView.warnings.length > 0 ? (
              <div className="warning-box">
                {planView.warnings.map((warning) => (
                  <div key={warning} className="small warn-text">
                    {warning}
                  </div>
                ))}
              </div>
            ) : null}
            {planView && !planView.canBuild && planView.blockers.length === 0 ? (
              <p className="small muted">Build is ready once a library folder is selected.</p>
            ) : null}
          </div>
        </div>
      ) : null}

      {build.running || result ? (
        <div className="card build-run-card">
          <div className="card-head">
            <div className="title-row">
              <h3>{build.running ? 'Building…' : 'Build result'}</h3>
              {build.running ? (
                <Spinner />
              ) : result?.success ? (
                <span className="badge green">Success</span>
              ) : result?.cancelled ? (
                <span className="badge amber">Cancelled</span>
              ) : (
                <span className="badge red">Failed</span>
              )}
            </div>
            {build.running ? (
              <button type="button" className="btn danger" onClick={onCancelBuild}>
                Cancel
              </button>
            ) : result?.outDir ? (
              <div className="row-actions">
                <button
                  type="button"
                  className="btn"
                  onClick={() => void openFolder(result.outDir)}
                >
                  Open output folder
                </button>
                <button
                  type="button"
                  className="btn primary"
                  onClick={() => onNavigate('install')}
                >
                  Go to Install
                </button>
              </div>
            ) : null}
          </div>

          {build.running ? (
            <>
              <div className="stage-strip">
                {STAGES.map((stage, index) => {
                  const state =
                    index < activeIndex
                      ? 'done'
                      : index === activeIndex
                        ? 'active'
                        : 'pending';
                  return (
                    <div key={stage.id} className={`stage-chip ${state}`}>
                      <span className="stage-dot" />
                      {stage.label}
                    </div>
                  );
                })}
              </div>
              <div className="progress-wrap">
                <ProgressBar
                  fraction={build.progress?.percent != null ? build.progress.percent / 100 : null}
                  indeterminate={build.progress?.percent == null}
                />
                <div className="progress-row">
                  <span className="small muted">
                    {build.progress
                      ? `${build.progress.stage} · ${build.progress.current}/${build.progress.total}${
                          build.progress.song ? ` · ${build.progress.song}` : ''
                        }`
                      : 'Waiting for build events…'}
                  </span>
                  {build.progress?.percent != null ? (
                    <span className="small muted">{build.progress.percent.toFixed(0)}%</span>
                  ) : null}
                </div>
              </div>
            </>
          ) : result ? (
            <>
              {result.error ? (
                <Banner tone="error" title="Build failed">
                  {result.error}
                </Banner>
              ) : null}
              {result.cancelled ? (
                <Banner tone="warning" title="Build cancelled">
                  The build stopped before finishing. Completed staged files remain in the work
                  folder and will be reused on the next run.
                </Banner>
              ) : null}
              <div className="metric-grid">
                <MetricCard label="Stations" value={result.stationCount} />
                <MetricCard label="Songs" value={result.songCount} />
                <MetricCard
                  label="Prepared updated"
                  value={result.preparedAudioUpdated}
                  hint={`${result.preparedReused} reused`}
                />
                <MetricCard label="Sidecars refreshed" value={result.sidecarsRefreshed} />
                <MetricCard label="Analyzed" value={result.analyzed} />
              </div>
              <div className="result-paths">
                <div>
                  <span className="meta-label">Output folder (bundle root)</span>
                  <span className="mono small break">{result.outDir ?? '—'}</span>
                </div>
                <div>
                  <span className="meta-label">Plugin bundle folder</span>
                  <span className="mono small break">{result.bundleDir ?? '—'}</span>
                </div>
                <div>
                  <span className="meta-label">Build log</span>
                  <span className="mono small break">{result.logPath ?? '—'}</span>
                </div>
                {result.summaryPath ? (
                  <div>
                    <span className="meta-label">Last build summary</span>
                    <span className="mono small break">{result.summaryPath}</span>
                  </div>
                ) : null}
              </div>
              {result.warnings.length > 0 ? (
                <div className="warning-box">
                  <strong className="small">Warnings ({result.warnings.length})</strong>
                  {result.warnings.map((warning) => (
                    <div key={warning} className="small warn-text">
                      {warning}
                    </div>
                  ))}
                </div>
              ) : null}
              {result.errors.length > 0 ? (
                <div className="warning-box error">
                  <strong className="small">Errors ({result.errors.length})</strong>
                  {result.errors.map((error) => (
                    <div key={error} className="small danger-text">
                      {error}
                    </div>
                  ))}
                </div>
              ) : null}
              {result.logPath ? (
                <div className="row-actions">
                  <button
                    type="button"
                    className="btn"
                    onClick={() => void openLog(result.logPath)}
                    disabled={logLoading}
                  >
                    {logLoading ? <Spinner label="Reading log…" /> : 'View build log'}
                  </button>
                </div>
              ) : null}
            </>
          ) : null}

          {build.logLines.length > 0 ? (
            <details
              className="build-log-details"
              onToggle={(event) => {
                if (event.currentTarget.open) {
                  window.requestAnimationFrame(scrollLogToBottom);
                }
              }}
            >
              <summary>
                Technical log <span className="muted">({build.logLines.length} lines)</span>
              </summary>
              <pre className="log-console" ref={logRef}>
                {build.logLines.join('\n')}
              </pre>
            </details>
          ) : null}
        </div>
      ) : null}

      {rows.length > 0 ? (
        <div className="card build-songs-card">
          <div className="card-head wrap-head">
            <div>
              <h3>Song progress</h3>
              <span className="small muted">
                {counts.active} pending/active
                {counts.issues > 0 ? ` · ${counts.issues} issue${counts.issues === 1 ? '' : 's'}` : ''}
                {' · '}
                {counts.all} total
              </span>
            </div>
            <div className="build-filter-tabs" role="tablist" aria-label="Song progress filter">
              <button
                type="button"
                role="tab"
                aria-selected={filter === 'active'}
                className={`filter-tab ${filter === 'active' ? 'active' : ''}`}
                onClick={() => setFilter('active')}
              >
                Pending / active <span>{counts.active}</span>
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={filter === 'all'}
                className={`filter-tab ${filter === 'all' ? 'active' : ''}`}
                onClick={() => setFilter('all')}
              >
                All <span>{counts.all}</span>
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={filter === 'issues'}
                className={`filter-tab ${filter === 'issues' ? 'active' : ''}`}
                onClick={() => setFilter('issues')}
              >
                Issues <span>{counts.issues}</span>
              </button>
            </div>
          </div>
          {visibleRows.length > 0 ? (
            <div className="table-scroll build-song-scroll">
              <table className="data-table compact build-song-table">
                <thead>
                  <tr>
                    <th>Station</th>
                    <th>Song</th>
                    <th>Step</th>
                    <th>Status</th>
                    <th>Progress / detail</th>
                  </tr>
                </thead>
                <tbody>
                  {visibleRows.map((row) => (
                    <tr
                      key={row.key}
                      className={`${row.active ? 'build-row-active' : ''} ${
                        row.error ? 'build-row-error' : ''
                      }`}
                    >
                      <td className="mono tiny">
                        <div>{row.stationFolder}</div>
                        {row.stationName && row.stationName !== row.stationFolder ? (
                          <div className="muted">{row.stationName}</div>
                        ) : null}
                      </td>
                      <td>
                        <div className="song-name-cell">{row.filename}</div>
                        <div className="mono tiny muted">{row.relativePath}</div>
                      </td>
                      <td>
                        <span className="small">{stepLabel(row)}</span>
                        {row.action ? (
                          <div>
                            <span className={`tiny ${planActionClass(row.action)}`}>
                              plan: {row.action}
                            </span>
                          </div>
                        ) : null}
                      </td>
                      <td>
                        <span className={statusBadgeClass(row)}>
                          {row.active ? <span className="mini-spinner" aria-hidden="true" /> : null}
                          {statusLabel(row.status)}
                        </span>
                      </td>
                      <td>
                        <div className="small song-detail-text">{row.detail}</div>
                        {row.active ? (
                          <div className="song-progress-line">
                            <ProgressBar indeterminate />
                          </div>
                        ) : null}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <EmptyState
              title={filter === 'issues' ? 'No issues reported' : 'No pending or active songs'}
              actions={
                filter !== 'all' ? (
                  <button type="button" className="btn small" onClick={() => setFilter('all')}>
                    Show all songs
                  </button>
                ) : undefined
              }
            >
              {filter === 'issues'
                ? 'All songs completed without errors.'
                : `${counts.all} song${counts.all === 1 ? '' : 's'} completed. Switch to All to review the per-song result.`}
            </EmptyState>
          )}
        </div>
      ) : null}

      {!build.running && boot.lastBuild && !result ? (
        <Banner tone="info" title="Previous build on disk">
          Last build output: <span className="mono">{boot.lastBuild.outDir ?? '—'}</span>
        </Banner>
      ) : null}

      {logView ? (
        <div className="modal-backdrop" role="presentation" onMouseDown={() => setLogView(null)}>
          <div
            className="modal wide"
            role="dialog"
            aria-modal="true"
            aria-label="Build log"
            onMouseDown={(event) => event.stopPropagation()}
          >
            <div className="card-head">
              <div>
                <h3>Build log</h3>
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
    </div>
  );
}
