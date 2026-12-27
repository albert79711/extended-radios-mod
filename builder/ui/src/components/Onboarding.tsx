import { useEffect, useState } from 'react';
import { pickDirectory, errorMessage } from '../api';
import type { BootstrapInfo, UiConfig } from '../types';
import { ComponentCard, type ComponentActions } from './ComponentCard';
import { Banner, Spinner } from './ui';

export interface OnboardingProps {
  boot: BootstrapInfo;
  componentActions: ComponentActions;
  onComplete: (config: UiConfig) => Promise<void>;
  onImportLegacy: (path: string | null) => Promise<void>;
  onInitializeLibrary: (path: string) => Promise<void>;
  onToast: (kind: 'success' | 'error' | 'info', message: string) => void;
}

export function BrandMark() {
  return (
    <svg className="brand-mark" viewBox="0 0 64 64" aria-hidden="true">
      <defs>
        <linearGradient id="brand-bg" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0%" stopColor="#13223a" />
          <stop offset="100%" stopColor="#0b1422" />
        </linearGradient>
      </defs>
      <rect x="4" y="4" width="56" height="56" rx="14" fill="url(#brand-bg)" stroke="#2b486e" />
      <circle cx="26" cy="32" r="4" fill="#e6f6ff" />
      <path d="M35 22c7 5 7 15 0 20" fill="none" stroke="#4cc2ff" strokeWidth="3.4" strokeLinecap="round" />
      <path d="M42 15c13 9 13 25 0 34" fill="none" stroke="#60a5fa" strokeWidth="3.4" strokeLinecap="round" />
      <path d="M49 8c19 13 19 35 0 48" fill="none" stroke="#818cf8" strokeWidth="3.4" strokeLinecap="round" />
      <rect x="14" y="22" width="4" height="20" rx="2" fill="#38bdf8" />
    </svg>
  );
}

export function Onboarding({
  boot,
  componentActions,
  onComplete,
  onImportLegacy,
  onInitializeLibrary,
  onToast,
}: OnboardingProps) {
  const [config, setConfig] = useState<UiConfig>(boot.config);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [importing, setImporting] = useState(false);
  const [initializing, setInitializing] = useState(false);
  const [initNote, setInitNote] = useState<string | null>(null);

  const configKey = JSON.stringify(boot.config);

  useEffect(() => {
    setConfig(boot.config);
    // Only resync when saved config values actually change (for example after
    // importing a legacy config), not on unrelated bootstrap refreshes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [configKey]);

  const update = <K extends keyof UiConfig>(key: K, value: UiConfig[K]) => {
    setConfig((previous) => ({ ...previous, [key]: value }));
  };

  const browse = async (key: 'sourceDir' | 'gameDir' | 'stockDir' | 'runnerDir', title: string) => {
    try {
      const selected = await pickDirectory(title, config[key]);
      if (selected) {
        update(key, selected);
        setInitNote(null);
      }
    } catch (err) {
      onToast('error', errorMessage(err));
    }
  };

  const complete = async (skip: boolean) => {
    setSaving(true);
    setError(null);
    try {
      await onComplete({ ...config, onboardingComplete: true });
      onToast('info', skip ? 'Setup skipped — you can change paths in Settings.' : 'Setup saved.');
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setSaving(false);
    }
  };

  const importLegacy = async () => {
    if (!boot.legacyConfig) return;
    setImporting(true);
    try {
      await onImportLegacy(boot.legacyConfig);
      onToast('success', 'Imported path settings from builder.config.json.');
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setImporting(false);
    }
  };

  const initialize = async () => {
    const path = (config.sourceDir ?? '').trim();
    if (!path) {
      setError('Enter or browse to a music library folder first.');
      return;
    }
    setInitializing(true);
    setError(null);
    try {
      await onInitializeLibrary(path);
      setInitNote(`Station folders are ready in ${path}.`);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setInitializing(false);
    }
  };

  const ffmpeg = boot.components.find((component) => component.id === 'ffmpeg');

  return (
    <div className="onboarding">
      <div className="onboarding-inner">
        <header className="onboarding-hero">
          <BrandMark />
          <div>
            <h1>Extended Radios Builder</h1>
            <p>
              Build and install the custom radio library as a portable Windows app. Everything is
              optional — you can skip this checklist and configure paths later in Settings.
            </p>
          </div>
        </header>

        <div className="onboarding-grid">
          <section className="card onboarding-card">
            <div className="step-title">
              <span className="step-dot">1</span>
              <h2>Portable data folder</h2>
            </div>
            <p className="muted">
              Configuration, caches, downloaded tools, logs and built bundles are stored here.
              When running beside a writable folder the app uses <code>data/</code> next to the
              executable; otherwise it falls back to the local user data folder.
            </p>
            <div className="path-box">
              <div>
                <span className="meta-label">Data folder</span>
                <span className="mono small break">{boot.paths.root}</span>
              </div>
              <div>
                <span className="meta-label">Config file</span>
                <span className="mono small break">{boot.paths.configFile}</span>
              </div>
            </div>
            {boot.legacyConfig ? (
              <Banner
                tone="info"
                title="Legacy builder.config.json found"
                actions={
                  <button
                    type="button"
                    className="btn small"
                    onClick={() => void importLegacy()}
                    disabled={importing}
                  >
                    {importing ? <Spinner label="Importing…" /> : 'Import paths'}
                  </button>
                }
              >
                <span className="mono small break">{boot.legacyConfig}</span>
              </Banner>
            ) : null}
          </section>

          <section className="card onboarding-card">
            <div className="step-title">
              <span className="step-dot">2</span>
              <h2>Music library</h2>
            </div>
            <p className="muted">
              Custom songs live in a station-folder layout under this folder. You can create a new
              folder, or point to an existing library. Creating station folders never overwrites
              existing files.
            </p>
            <label className="field">
              <span>Library folder</span>
              <div className="input-row">
                <input
                  type="text"
                  value={config.sourceDir ?? ''}
                  placeholder="Choose a folder for custom songs"
                  onChange={(event) => update('sourceDir', event.target.value || null)}
                />
                <button
                  type="button"
                  className="btn"
                  onClick={() => void browse('sourceDir', 'Choose music library folder')}
                >
                  Browse…
                </button>
              </div>
            </label>
            <div className="row-actions">
              <button
                type="button"
                className="btn"
                onClick={() => void initialize()}
                disabled={initializing || !(config.sourceDir ?? '').trim()}
              >
                {initializing ? <Spinner label="Preparing folders…" /> : 'Create / initialize station folders'}
              </button>
              {initNote ? <span className="success-text small">{initNote}</span> : null}
            </div>
          </section>

          <section className="card onboarding-card">
            <div className="step-title">
              <span className="step-dot">3</span>
              <h2>Game, stock and runner folders</h2>
            </div>
            <p className="muted">
              All optional. A game folder lets the app extract stock audio config on demand for
              provenance verification. A decoded stock folder containing <code>family86.bin</code>{' '}
              and <code>family166.bin</code> can be used instead. The VISE runner folder holds{' '}
              <code>plugins/</code> and <code>vise.ini</code>.
            </p>
            <label className="field">
              <span>Game folder (optional)</span>
              <div className="input-row">
                <input
                  type="text"
                  value={config.gameDir ?? ''}
                  placeholder="Folder containing audio.rpf and the title executable"
                  onChange={(event) => update('gameDir', event.target.value || null)}
                />
                <button
                  type="button"
                  className="btn"
                  onClick={() => void browse('gameDir', 'Choose game folder')}
                >
                  Browse…
                </button>
              </div>
            </label>
            <label className="field">
              <span>Decoded stock folder (optional, overrides game folder)</span>
              <div className="input-row">
                <input
                  type="text"
                  value={config.stockDir ?? ''}
                  placeholder="Folder containing family86.bin and family166.bin"
                  onChange={(event) => update('stockDir', event.target.value || null)}
                />
                <button
                  type="button"
                  className="btn"
                  onClick={() => void browse('stockDir', 'Choose decoded stock folder')}
                >
                  Browse…
                </button>
              </div>
            </label>
            <label className="field">
              <span>VISE runner folder (optional)</span>
              <div className="input-row">
                <input
                  type="text"
                  value={config.runnerDir ?? ''}
                  placeholder="Folder containing plugins/ and vise.ini"
                  onChange={(event) => update('runnerDir', event.target.value || null)}
                />
                <button
                  type="button"
                  className="btn"
                  onClick={() => void browse('runnerDir', 'Choose VISE runner folder')}
                >
                  Browse…
                </button>
              </div>
            </label>
          </section>

          <section className="card onboarding-card">
            <div className="step-title">
              <span className="step-dot">4</span>
              <h2>FFmpeg component checklist</h2>
            </div>
            <p className="muted">
              FFmpeg and ffprobe are needed for audio decoding, loudness preparation and the
              analyzer. They can be downloaded on demand into the portable data folder, or you can
              locate an existing installation on disk. Skipping is fine for browsing the library.
            </p>
            {ffmpeg && ffmpeg.status !== 'installed' && ffmpeg.status !== 'ready' ? (
              <p className="small muted">
                You can skip FFmpeg for now and install or locate it later from the Components tab.
              </p>
            ) : null}
            {ffmpeg ? (
              <ComponentCard component={ffmpeg} actions={componentActions} compact />
            ) : (
              <Banner tone="warning" title="Component manifest unavailable">
                The embedded component manifest could not be listed. You can still continue and
                retry from the Components tab.
              </Banner>
            )}
          </section>
        </div>

        {error ? (
          <Banner tone="error" title="Could not finish setup">
            {error}
          </Banner>
        ) : null}

        <footer className="onboarding-footer">
          <span className="muted small">
            Every step is optional. You can revisit paths, components and build options in
            Settings.
          </span>
          <div className="row-actions">
            <button type="button" className="btn ghost" onClick={() => void complete(true)} disabled={saving}>
              Skip setup
            </button>
            <button type="button" className="btn primary" onClick={() => void complete(false)} disabled={saving}>
              {saving ? <Spinner label="Saving…" /> : 'Continue to builder'}
            </button>
          </div>
        </footer>
      </div>
    </div>
  );
}
