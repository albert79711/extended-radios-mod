import { useState } from 'react';
import type { BootstrapInfo } from '../types';
import { ComponentCard, type ComponentActions } from './ComponentCard';
import { SectionHeader, Spinner } from './ui';

interface ComponentsViewProps {
  boot: BootstrapInfo;
  componentActions: ComponentActions;
  onRefreshBootstrap: () => Promise<void>;
}

export function ComponentsView({
  boot,
  componentActions,
  onRefreshBootstrap,
}: ComponentsViewProps) {
  const [refreshing, setRefreshing] = useState(false);

  const refresh = async () => {
    setRefreshing(true);
    try {
      await onRefreshBootstrap();
    } finally {
      setRefreshing(false);
    }
  };

  return (
    <div className="page components-page">
      <SectionHeader
        title="Components"
        subtitle="Managed tools are downloaded from the pinned manifest with SHA-256 verification, or you can point to an existing installation on disk."
        actions={
          <button type="button" className="btn" onClick={() => void refresh()} disabled={refreshing}>
            {refreshing ? <Spinner label="Refreshing…" /> : 'Refresh'}
          </button>
        }
      />

      <div className="components-grid">
        {boot.components.map((component) => (
          <ComponentCard
            key={component.id}
            component={component}
            actions={componentActions}
          />
        ))}
      </div>

      {boot.components.length === 0 ? (
        <div className="card">
          <p className="muted">
            No components are listed in the embedded manifest. FFmpeg/ffprobe can still be placed on
            PATH or configured in Settings.
          </p>
        </div>
      ) : null}

      <div className="card info-card">
        <h3>How locations work</h3>
        <p className="muted small">
          <strong>Install</strong> downloads the pinned archive into{' '}
          <span className="mono">{boot.paths.componentsDir}</span>, verifies its SHA-256, extracts
          only the tool binaries and license, and probes their versions. <strong>Locate file</strong>{' '}
          and <strong>Locate folder</strong> configure an existing ffmpeg/ffprobe pair without
          copying it. <strong>Remove</strong> deletes only managed copies and clears the configured
          location; your own tool files are never deleted.
        </p>
      </div>
    </div>
  );
}
