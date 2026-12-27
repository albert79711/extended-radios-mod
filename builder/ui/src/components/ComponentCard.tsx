import { useState } from 'react';
import type { ComponentInfo, ComponentProgressEvent } from '../types';
import {
  componentStatusClass,
  componentStatusLabel,
  formatBytes,
} from '../utils';
import { ConfirmDialog, ProgressBar, Spinner } from './ui';

export interface ComponentActions {
  jobs: Record<string, ComponentProgressEvent>;
  busy: Record<string, boolean>;
  onInstall: (id: string, repair?: boolean) => void;
  onCancel: (id: string) => void;
  onLocateFile: (id: string) => void;
  onLocateFolder: (id: string) => void;
  onRemove: (id: string) => void;
  onRepair: (id: string) => void;
}

export function ComponentCard({
  component,
  actions,
  compact = false,
}: {
  component: ComponentInfo;
  actions: ComponentActions;
  compact?: boolean;
}) {
  const [confirmRemove, setConfirmRemove] = useState(false);
  const job = actions.jobs[component.id];
  const busy = Boolean(actions.busy[component.id]);
  const downloading = busy && (job?.phase === 'downloading' || job?.phase === 'starting' || !job?.phase);
  const progressError = job?.phase === 'error' ? job.error : null;
  const hasLocation = component.installed || component.status === 'ready' || Boolean(component.resolvedPath);
  const canInstall = component.status !== 'installed' && component.status !== 'ready';

  return (
    <div className={`card component-card ${compact ? 'compact' : ''}`}>
      <div className="card-head">
        <div>
          <div className="title-row">
            <h3>{component.name}</h3>
            <span className="chip">{component.id}</span>
            <span className="muted">v{component.version}</span>
          </div>
          <p className="muted description">{component.description}</p>
        </div>
        <span className={componentStatusClass(component.status)}>
          {componentStatusLabel(component.status)}
        </span>
      </div>

      <div className="meta-grid">
        <div>
          <span className="meta-label">Size</span>
          <span>{formatBytes(component.size)}</span>
        </div>
        <div>
          <span className="meta-label">Platform</span>
          <span>{component.platform}</span>
        </div>
        <div>
          <span className="meta-label">License</span>
          <span>{component.license.name}</span>
        </div>
        <div>
          <span className="meta-label">Installed</span>
          <span>
            {component.installed
              ? `v${component.installedVersion ?? component.version}`
              : 'not managed'}
          </span>
        </div>
        {!compact ? (
          <>
            <div className="span-2">
              <span className="meta-label">Source</span>
              <span className="break">{component.source}</span>
            </div>
            <div className="span-2">
              <span className="meta-label">License / source URLs</span>
              <span className="break mono small">
                {component.license.sourceUrl}
                {component.license.licenseUrl ? ` · ${component.license.licenseUrl}` : ''}
                {component.license.buildSourceUrl ? ` · ${component.license.buildSourceUrl}` : ''}
              </span>
            </div>
            {component.homepage ? (
              <div className="span-2">
                <span className="meta-label">Homepage</span>
                <span className="break">{component.homepage}</span>
              </div>
            ) : null}
          </>
        ) : null}
        {component.installedPath ? (
          <div className="span-2">
            <span className="meta-label">Installed folder</span>
            <span className="break mono small">{component.installedPath}</span>
          </div>
        ) : null}
        {component.ffmpegPath || component.ffprobePath ? (
          <div className="span-2">
            <span className="meta-label">Resolved tools</span>
            <span className="break mono small">
              {component.ffmpegPath ?? '—'}
              {component.ffprobePath ? ` · ${component.ffprobePath}` : ''}
            </span>
          </div>
        ) : null}
        {component.statusDetail ? (
          <div className="span-2">
            <span className="meta-label">Status detail</span>
            <span className="break small">{component.statusDetail}</span>
          </div>
        ) : null}
      </div>

      {downloading ? (
        <div className="component-progress">
          <ProgressBar fraction={job?.fraction ?? null} indeterminate={job?.fraction == null} />
          <div className="progress-row">
            <span className="small muted">
              {job?.total
                ? `${formatBytes(job.downloaded)} / ${formatBytes(job.total)}`
                : job?.downloaded
                  ? `${formatBytes(job.downloaded)} downloaded`
                  : 'Starting download…'}
            </span>
            <button type="button" className="btn small" onClick={() => actions.onCancel(component.id)}>
              Cancel
            </button>
          </div>
        </div>
      ) : null}

      {progressError ? (
        <div className="inline-error">Download failed: {progressError}</div>
      ) : null}

      <div className="card-actions">
        {canInstall ? (
          <button
            type="button"
            className="btn primary"
            disabled={busy}
            onClick={() => actions.onInstall(component.id)}
          >
            {busy ? <Spinner label="Installing…" /> : 'Install'}
          </button>
        ) : null}
        {!compact && component.installed ? (
          <button
            type="button"
            className="btn"
            disabled={busy}
            onClick={() => actions.onRepair(component.id)}
          >
            {busy ? <Spinner label="Repairing…" /> : 'Repair'}
          </button>
        ) : null}
        <button
          type="button"
          className="btn"
          disabled={busy}
          onClick={() => actions.onLocateFile(component.id)}
        >
          Locate file…
        </button>
        <button
          type="button"
          className="btn"
          disabled={busy}
          onClick={() => actions.onLocateFolder(component.id)}
        >
          Locate folder…
        </button>
        {!compact && hasLocation ? (
          <button
            type="button"
            className="btn danger ghost"
            disabled={busy}
            onClick={() => setConfirmRemove(true)}
          >
            Remove
          </button>
        ) : null}
      </div>

      {!compact && component.artifacts.length > 0 ? (
        <details className="artifacts">
          <summary>Pinned artifacts ({component.artifacts.length})</summary>
          {component.artifacts.map((artifact) => (
            <div key={artifact.platform} className="artifact-row">
              <div>
                <strong>{artifact.platform}</strong> · {artifact.archive} ·{' '}
                {formatBytes(artifact.size)}
              </div>
              <div className="mono small break">{artifact.url}</div>
              <div className="mono small muted break">sha256 {artifact.sha256}</div>
            </div>
          ))}
        </details>
      ) : null}

      <ConfirmDialog
        open={confirmRemove}
        title={`Remove ${component.name}?`}
        confirmLabel="Remove component"
        danger
        onCancel={() => setConfirmRemove(false)}
        onConfirm={() => {
          setConfirmRemove(false);
          actions.onRemove(component.id);
        }}
      >
        <p>
          Managed files under the data folder will be removed. Any external tools you located
          yourself are not deleted, but the configured location is cleared.
        </p>
      </ConfirmDialog>
    </div>
  );
}
