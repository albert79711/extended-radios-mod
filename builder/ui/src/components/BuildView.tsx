import { useEffect, useMemo, useRef, useState } from 'react';
import { api, errorMessage } from '../api';
import type {
  AppTab,
  BootstrapInfo,
  BuildLive,
  BuildPlanView,
  BuildStageName,
  LogFileView,
} from '../types';
import { planActionClass } from '../utils';
import { Banner, EmptyState, MetricCard, ProgressBar, SectionHeader, Spinner } from './ui';

type ToastKind = 'success' | 'error' | 'info';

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

interface SongRow {
  key: string;
  stationFolder: string;
  filename: string;
  relativePath: string;
  action: string;
  status: string;
  detail: string;
  analyzed?: boolean;
}

function stageIndex(stage: BuildStageName | null): number {
  if (!stage) return -1;
  return STAGES.findIndex((item) => item.id === stage);
}

function liveSongKey(station: string | null, song: string): string {
  return `${station ?? ''}/${song}`;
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
  const logRef = useRef<HTMLPreElement | null>(null);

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
    if (!logRef.current || !build.running) return;
    logRef.current.scrollTop = logRef.current.scrollHeight;
  }, [build.logLines.length, build.running]);

  const liveSongs = useMemo(() => {
    const map = new Map<string, { status: string; message: string | null; index: number; total: number }>();
    for (const event of build.events) {
      if (event.type === 'song') {
        map.set(liveSongKey(event.station, event.song), {
          status: event.status,
          message: event.message,
          index: event.index,
          total: event.total,
        });
      }
    }
    return map;
  }, [build.events]);

  const result = build.result;
  const plan = build.running ? planView?.plan ?? null : result?.plan ?? planView?.plan ?? null;

  const songRows = useMemo<SongRow[]>(() => {
    if (!build.running && result && result.songs.length > 0) {
      return result.songs.map((song) => ({
        key: song.relativePath,
        stationFolder: song.stationFolder,
        filename: song.filename,
        relativePath: song.relativePath,
        action: song.action,
        status: song.status,
        detail:
          song.error ??
          [song.metaState ? `meta: ${song.metaState}` : '', song.analyzed ? 'analyzed' : '']
            .filter(Boolean)
            .join(' · '),
        analyzed: song.analyzed,
      }));
    }
    const songs = plan?.songs ?? [];
    return songs.map((song) => {
      const live = liveSongs.get(liveSongKey(song.stationFolder, song.filename));
      return {
        key: song.relativePath,
        stationFolder: song.stationFolder,
        filename: song.filename,
        relativePath: song.relativePath,
        action: song.action,
        status: live?.status ?? (build.running ? 'queued' : song.action === 'error' ? 'error' : 'planned'),
        detail: live?.message ?? song.reason,
      };
    });
  }, [build.running, result, plan, liveSongs]);

  const activeStage = build.stage ?? (build.running ? 'plan' : result ? 'done' : null);
  const activeIndex = stageIndex(activeStage);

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

  const canStart = Boolean(planView?.canBuild) && !build.running && !planLoading;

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

      {planView ? (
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
                    tone={plan.prepareAudioCount > 0 ? 'neutral' : 'neutral'}
                  />
                  <MetricCard
                    label="Refresh sidecar"
                    value={plan.refreshMetaCount}
                    hint="analyze / metadata"
                    tone={plan.refreshMetaCount > 0 ? 'neutral' : 'neutral'}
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
            {planView.warnings.length > 0 ? (
              <div className="warning-box">
                {planView.warnings.map((warning) => (
                  <div key={warning} className="small warn-text">
                    {warning}
                  </div>
                ))}
              </div>
            ) : null}
          </div>
        </div>
      ) : !planLoading && !planError ? (
        <EmptyState
          title="No build plan yet"
          actions={
            <button
              type="button"
              className="btn primary"
              onClick={() => setPlanTick((tick) => tick + 1)}
            >
              Scan library
            </button>
          }
        >
          Choose a library folder in Settings, then scan the library to preview the build.
        </EmptyState>
      ) : null}

      {plan && plan.totalSongs === 0 && !build.running ? (
        <Banner
          tone="info"
          title="Nothing to build yet"
          actions={
            <button type="button" className="btn small" onClick={() => onNavigate('library')}>
              Open Library
            </button>
          }
        >
          The library has no custom songs. Import audio into a station in the Library tab, then
          rescan the plan.
        </Banner>
      ) : null}

      {build.running || (result && !build.running) ? (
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

          <div className="build-log-section">
            <div className="section-inline-head">
              <h4>Build events</h4>
              <span className="small muted">{build.logLines.length} line(s)</span>
            </div>
            <pre className="log-console" ref={logRef}>
              {build.logLines.length > 0
                ? build.logLines.join('\n')
                : build.running
                  ? 'Waiting for events…'
                  : 'No build events yet.'}
            </pre>
          </div>
        </div>
      ) : null}

      {!build.running && boot.lastBuild && !result ? (
        <Banner tone="info" title="Previous build on disk">
          Last build output: <span className="mono">{boot.lastBuild.outDir ?? '—'}</span>
        </Banner>
      ) : null}

      {songRows.length > 0 ? (
        <div className="card">
          <div className="card-head">
            <h3>Per-song status</h3>
            <span className="small muted">{songRows.length} song(s)</span>
          </div>
          <div className="table-scroll">
            <table className="data-table compact">
              <thead>
                <tr>
                  <th>Station</th>
                  <th>File</th>
                  <th>Plan action</th>
                  <th>Status</th>
                  <th>Detail</th>
                </tr>
              </thead>
              <tbody>
                {songRows.map((song) => (
                  <tr key={song.key}>
                    <td className="mono tiny">{song.stationFolder}</td>
                    <td>
                      <div>{song.filename}</div>
                      <div className="mono tiny muted">{song.relativePath}</div>
                    </td>
                    <td>
                      <span className={planActionClass(song.action)}>{song.action}</span>
                    </td>
                    <td>
                      <span
                        className={
                          song.status === 'error' || song.status === 'failed'
                            ? 'badge red'
                            : song.status === 'built' || song.status === 'analyzed' || song.status === 'reused'
                              ? 'badge green'
                              : song.status === 'queued' || song.status === 'planned'
                                ? 'badge slate'
                                : 'badge indigo'
                        }
                      >
                        {song.status}
                      </span>
                    </td>
                    <td className="small">{song.detail}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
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

