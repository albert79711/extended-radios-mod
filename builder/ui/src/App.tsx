import { useCallback, useEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import {
  api,
  errorMessage,
  formatBuildEvent,
  isTauriRuntime,
  pickDirectory,
  pickFile,
} from './api';
import type {
  AppTab,
  BootstrapInfo,
  BuildEvent,
  BuildLive,
  BuildResult,
  ComponentProgressEvent,
  UiConfig,
} from './types';
import { basename, componentStatusClass, componentStatusLabel } from './utils';
import { BrandMark, Onboarding } from './components/Onboarding';
import { LibraryView } from './components/LibraryView';
import { SongsView } from './components/SongsView';
import { BuildView } from './components/BuildView';
import { InstallView } from './components/InstallView';
import { ComponentsView } from './components/ComponentsView';
import { SettingsView } from './components/SettingsView';
import type { ComponentActions } from './components/ComponentCard';
import { Banner, Spinner } from './components/ui';

type ToastKind = 'success' | 'error' | 'info';

interface ToastItem {
  id: number;
  kind: ToastKind;
  message: string;
}

const EMPTY_BUILD: BuildLive = {
  running: false,
  result: null,
  logLines: [],
  songStates: {},
  stage: null,
  progress: null,
};

function ToastHost({
  toasts,
  onDismiss,
}: {
  toasts: ToastItem[];
  onDismiss: (id: number) => void;
}) {
  return (
    <div className="toasts" aria-live="polite">
      {toasts.map((toast) => (
        <button
          key={toast.id}
          type="button"
          className={`toast ${toast.kind}`}
          onClick={() => onDismiss(toast.id)}
          title="Dismiss"
        >
          <span className="toast-dot" />
          <span>{toast.message}</span>
        </button>
      ))}
    </div>
  );
}

export default function App() {
  const [boot, setBoot] = useState<BootstrapInfo | null>(null);
  const [bootError, setBootError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [tab, setTab] = useState<AppTab>('songs');
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const toastIdRef = useRef(0);
  const toastTimers = useRef<number[]>([]);
  const autoStockVerifyAttempted = useRef(false);

  const [build, setBuild] = useState<BuildLive>(EMPTY_BUILD);
  const [componentJobs, setComponentJobs] = useState<Record<string, ComponentProgressEvent>>({});
  const [componentBusy, setComponentBusy] = useState<Record<string, boolean>>({});

  const dismissToast = useCallback((id: number) => {
    setToasts((previous) => previous.filter((toast) => toast.id !== id));
  }, []);

  const pushToast = useCallback((kind: ToastKind, message: string) => {
    const id = ++toastIdRef.current;
    setToasts((previous) => [...previous.slice(-5), { id, kind, message }]);
    const timer = window.setTimeout(() => {
      setToasts((previous) => previous.filter((toast) => toast.id !== id));
    }, 7000);
    toastTimers.current.push(timer);
  }, []);

  useEffect(() => {
    return () => {
      for (const timer of toastTimers.current) window.clearTimeout(timer);
      toastTimers.current = [];
    };
  }, []);

  const refreshBootstrap = useCallback(
    async (silent = false) => {
      try {
        const next = await api.getBootstrap();
        setBoot(next);
      } catch (err) {
        if (!silent) pushToast('error', errorMessage(err));
      }
    },
    [pushToast],
  );

  const loadInitial = useCallback(async () => {
    setLoading(true);
    setBootError(null);
    try {
      const [nextBoot, buildState] = await Promise.all([
        api.getBootstrap(),
        api.getBuildState().catch(() => null),
      ]);
      setBoot(nextBoot);
      if (buildState) {
        setBuild({
          running: buildState.running || nextBoot.buildRunning,
          result: buildState.result ?? nextBoot.lastBuild,
          logLines: buildState.logLines ?? [],
          songStates: {},
          stage: buildState.running ? 'plan' : buildState.result || nextBoot.lastBuild ? 'done' : null,
          progress: null,
        });
      } else {
        setBuild({
          ...EMPTY_BUILD,
          result: nextBoot.lastBuild,
          stage: nextBoot.lastBuild ? 'done' : null,
        });
      }
    } catch (err) {
      setBootError(errorMessage(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadInitial();
  }, [loadInitial]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    if (!boot || !boot.config.onboardingComplete) return;
    if (!boot.config.gameDir?.trim()) return;
    if (boot.stock.verified) return;
    if (autoStockVerifyAttempted.current) return;
    autoStockVerifyAttempted.current = true;
    let cancelled = false;
    void (async () => {
      try {
        const status = await api.verifyStock({ refresh: false });
        if (cancelled) return;
        const summary = status.summary;
        pushToast(
          'success',
          summary
            ? `Stock verified: ${summary.nativeSlotVerifiedCount} verified slots, ${summary.nativeMemberCount} native members.`
            : 'Stock verification complete.',
        );
        await refreshBootstrap(true);
      } catch (err) {
        if (!cancelled) {
          pushToast('error', `Stock verification failed: ${errorMessage(err)}`);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [boot, pushToast, refreshBootstrap]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    const unsubs: Array<() => void> = [];
    const setup = async () => {
      try {
        const unEvent = await listen<BuildEvent>('build-event', (event) => {
          const payload = event.payload;
          const line = formatBuildEvent(payload);
          setBuild((previous) => {
            const next: BuildLive = {
              ...previous,
              logLines: [...previous.logLines.slice(-4500), line],
            };
            if (payload.type === 'song') {
              const key = `${payload.station ?? ''}/${payload.song}`;
              next.songStates = {
                ...previous.songStates,
                [key]: {
                  stage: payload.stage,
                  status: payload.status,
                  message: payload.message,
                  index: payload.index,
                  total: payload.total,
                },
              };
            }
            if (payload.type === 'stage') {
              next.stage = payload.stage;
            } else if (payload.type === 'progress') {
              next.stage = payload.stage;
              next.progress = {
                stage: payload.stage,
                current: payload.current,
                total: payload.total,
                percent: payload.percent,
                song: payload.song,
              };
            } else if (
              payload.type === 'song' ||
              payload.type === 'warning' ||
              payload.type === 'error' ||
              payload.type === 'log'
            ) {
              next.stage = payload.stage;
            } else if (payload.type === 'finished') {
              next.running = false;
              next.stage = 'done';
            }
            return next;
          });
        });
        const unComplete = await listen<BuildResult>('build-complete', (event) => {
          const result = event.payload;
          setBuild((previous) => ({
            ...previous,
            running: false,
            result,
            stage: 'done',
          }));
          if (result.success) {
            pushToast(
              'success',
              `Build complete: ${result.stationCount} station(s), ${result.songCount} song(s).`,
            );
          } else if (result.cancelled) {
            pushToast('info', 'Build cancelled.');
          } else {
            pushToast('error', `Build failed${result.error ? `: ${result.error}` : '.'}`);
          }
          void refreshBootstrap(true);
        });
        const unComponent = await listen<ComponentProgressEvent>(
          'component-progress',
          (event) => {
            const progress = event.payload;
            if (progress.phase === 'done') {
              setComponentJobs((previous) => {
                const next = { ...previous };
                delete next[progress.id];
                return next;
              });
              return;
            }
            setComponentJobs((previous) => ({ ...previous, [progress.id]: progress }));
          },
        );
        if (disposed) {
          unEvent();
          unComplete();
          unComponent();
          return;
        }
        unsubs.push(unEvent, unComplete, unComponent);
      } catch {
        // Running outside the Tauri runtime (for example vite preview) has no event bridge.
      }
    };
    void setup();
    return () => {
      disposed = true;
      for (const unlisten of unsubs) unlisten();
    };
  }, [pushToast, refreshBootstrap]);

  const saveConfig = useCallback(
    async (config: UiConfig): Promise<UiConfig> => {
      const saved = await api.saveConfig(config);
      setBoot((previous) => (previous ? { ...previous, config: saved } : previous));
      await refreshBootstrap(true);
      return saved;
    },
    [refreshBootstrap],
  );

  const importLegacy = useCallback(async (path: string | null) => {
    const updated = await api.importLegacyConfig(path);
    setBoot(updated);
  }, []);

  const initializeLibrary = useCallback(
    async (path: string) => {
      const result = await api.initializeLibrary(path);
      pushToast('success', `Library folder ready at ${result.path}.`);
    },
    [pushToast],
  );

  const startBuild = useCallback(() => {
    setBuild({
      running: true,
      result: null,
      logLines: ['Starting build...'],
      songStates: {},
      stage: 'plan',
      progress: null,
    });
    api
      .startBuild()
      .then((response) => {
        if (!response.started) {
          setBuild((previous) => ({ ...previous, running: false }));
          pushToast('error', 'The build did not start.');
        }
      })
      .catch((err) => {
        setBuild((previous) => ({ ...previous, running: false }));
        pushToast('error', errorMessage(err));
      });
  }, [pushToast]);

  const cancelBuild = useCallback(() => {
    api
      .cancelBuild()
      .then((cancelled) => {
        pushToast('info', cancelled ? 'Cancellation requested…' : 'No build is currently running.');
      })
      .catch((err) => pushToast('error', errorMessage(err)));
  }, [pushToast]);

  const installComponent = useCallback(
    async (id: string, repair = false) => {
      setComponentBusy((previous) => ({ ...previous, [id]: true }));
      setComponentJobs((previous) => ({
        ...previous,
        [id]: {
          id,
          downloaded: 0,
          total: null,
          fraction: null,
          phase: 'starting',
          error: null,
        },
      }));
      try {
        const outcome = await api.installComponent(id, repair);
        pushToast(
          'success',
          `${outcome.id} ${outcome.version} installed (ffmpeg ${outcome.ffmpegVersion}).`,
        );
        setComponentJobs((previous) => {
          const next = { ...previous };
          delete next[id];
          return next;
        });
      } catch (err) {
        const message = errorMessage(err);
        setComponentJobs((previous) => ({
          ...previous,
          [id]: {
            id,
            downloaded: previous[id]?.downloaded ?? 0,
            total: previous[id]?.total ?? null,
            fraction: previous[id]?.fraction ?? null,
            phase: 'error',
            error: message,
          },
        }));
        pushToast('error', message);
      } finally {
        setComponentBusy((previous) => ({ ...previous, [id]: false }));
        await refreshBootstrap(true);
      }
    },
    [pushToast, refreshBootstrap],
  );

  const cancelComponent = useCallback(
    (id: string) => {
      api
        .cancelComponentInstall()
        .then((cancelled) => {
          pushToast(
            'info',
            cancelled ? `Cancellation requested for ${id}…` : `No component install is running for ${id}.`,
          );
        })
        .catch((err) => pushToast('error', errorMessage(err)));
    },
    [pushToast],
  );

  const locateComponent = useCallback(
    async (id: string, mode: 'file' | 'folder') => {
      try {
        const path =
          mode === 'file'
            ? await pickFile('Locate existing ffmpeg or ffprobe executable')
            : await pickDirectory('Locate existing FFmpeg folder');
        if (!path) return;
        const result = await api.locateComponent(id, path);
        pushToast(
          'success',
          `Configured ${result.id} tools: ${basename(result.ffmpeg)} · ${basename(result.ffprobe)}.`,
        );
        await refreshBootstrap(true);
      } catch (err) {
        pushToast('error', errorMessage(err));
      }
    },
    [pushToast, refreshBootstrap],
  );

  const removeComponent = useCallback(
    async (id: string) => {
      try {
        const result = await api.removeComponent(id);
        const removed = result.outcome.removedDir
          ? `removed managed ${id} (${result.outcome.removedFiles} files)`
          : `no managed ${id} files were installed`;
        pushToast(
          'success',
          `${removed}${result.clearedLocation ? ' · cleared configured location' : ''}.`,
        );
        await refreshBootstrap(true);
      } catch (err) {
        pushToast('error', errorMessage(err));
      }
    },
    [pushToast, refreshBootstrap],
  );

  const componentActions: ComponentActions = {
    jobs: componentJobs,
    busy: componentBusy,
    onInstall: (id) => void installComponent(id, false),
    onCancel: (id) => cancelComponent(id),
    onLocateFile: (id) => void locateComponent(id, 'file'),
    onLocateFolder: (id) => void locateComponent(id, 'folder'),
    onRemove: (id) => void removeComponent(id),
    onRepair: (id) => void installComponent(id, true),
  };

  if (loading && !boot) {
    return (
      <div className="splash">
        <BrandMark />
        <h1>Extended Radios Builder</h1>
        <Spinner label="Loading portable data…" />
      </div>
    );
  }

  if (bootError && !boot) {
    return (
      <div className="splash error-splash">
        <BrandMark />
        <h1>Extended Radios Builder</h1>
        <Banner tone="error" title="Could not start the builder">
          {bootError}
        </Banner>
        <button type="button" className="btn primary" onClick={() => void loadInitial()}>
          Retry
        </button>
      </div>
    );
  }

  if (!boot) {
    return (
      <div className="splash">
        <BrandMark />
        <Spinner label="Loading…" />
      </div>
    );
  }

  if (!boot.config.onboardingComplete) {
    return (
      <>
        <Onboarding
          boot={boot}
          componentActions={componentActions}
          onComplete={async (config) => {
            await saveConfig(config);
          }}
          onImportLegacy={importLegacy}
          onToast={pushToast}
        />
        <ToastHost toasts={toasts} onDismiss={dismissToast} />
      </>
    );
  }

  const ffmpeg = boot.components.find((component) => component.id === 'ffmpeg');
  const primaryTabs: { id: AppTab; label: string }[] = [
    { id: 'songs', label: 'Songs' },
    { id: 'library', label: 'Stations' },
    { id: 'build', label: 'Build' },
    { id: 'install', label: 'Install' },
  ];
  const utilityTabs: { id: AppTab; label: string }[] = [
    { id: 'components', label: 'Components' },
    { id: 'settings', label: 'Settings' },
  ];
  const renderTab = (item: { id: AppTab; label: string }) => (
    <button
      key={item.id}
      type="button"
      className={tab === item.id ? 'active' : ''}
      onClick={() => setTab(item.id)}
    >
      {item.label}
      {item.id === 'build' && build.running ? <span className="tab-dot" /> : null}
    </button>
  );

  return (
    <div className="app-shell">
      <header className="app-header">
        <div className="brand">
          <BrandMark />
          <div className="brand-text">
            <span className="brand-title">Extended Radios</span>
            <span className="brand-sub">Builder v{boot.version}</span>
          </div>
        </div>
        <nav className="tabs main-tabs" aria-label="Builder sections">
          {primaryTabs.map(renderTab)}
        </nav>
        <div className="header-utility">
          <div className="header-status">
            {ffmpeg ? (
              <span
                className={componentStatusClass(ffmpeg.status)}
                title={ffmpeg.statusDetail ?? undefined}
              >
                FFmpeg: {componentStatusLabel(ffmpeg.status)}
              </span>
            ) : null}
            <span
              className={boot.stock.verified ? 'badge green' : 'badge slate'}
              title={boot.stock.generatedAt ?? 'Stock files not verified yet'}
            >
              {boot.stock.verified ? 'Stock verified' : 'Stock unverified'}
            </span>
            <span className="badge slate mono" title={boot.paths.root}>
              portable data
            </span>
          </div>
          <nav className="tabs main-tabs" aria-label="Builder utilities">
            {utilityTabs.map(renderTab)}
          </nav>
        </div>
      </header>

      <main className="app-content">
        {tab === 'songs' ? (
          <SongsView
            boot={boot}
            onNavigate={setTab}
            onRefreshBootstrap={refreshBootstrap}
            onToast={pushToast}
          />
        ) : null}
        {tab === 'library' ? (
          <LibraryView
            boot={boot}
            onNavigate={setTab}
            onRefreshBootstrap={refreshBootstrap}
            onToast={pushToast}
          />
        ) : null}
        {tab === 'build' ? (
          <BuildView
            boot={boot}
            build={build}
            onRefreshBootstrap={refreshBootstrap}
            onStartBuild={startBuild}
            onCancelBuild={cancelBuild}
            onNavigate={setTab}
            onToast={pushToast}
          />
        ) : null}
        {tab === 'install' ? (
          <InstallView
            boot={boot}
            onRefreshBootstrap={refreshBootstrap}
            onNavigate={setTab}
            onToast={pushToast}
          />
        ) : null}
        {tab === 'components' ? (
          <ComponentsView
            boot={boot}
            componentActions={componentActions}
            onRefreshBootstrap={refreshBootstrap}
          />
        ) : null}
        {tab === 'settings' ? (
          <SettingsView
            boot={boot}
            onSaveConfig={saveConfig}
            onInitializeLibrary={initializeLibrary}
            onToast={pushToast}
          />
        ) : null}
      </main>

      <ToastHost toasts={toasts} onDismiss={dismissToast} />
    </div>
  );
}
