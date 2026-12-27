import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { open, save } from '@tauri-apps/plugin-dialog';
import type {
  AnalyzeResult,
  AssignmentOutcome,
  BootstrapInfo,
  BuildEvent,
  BuildPlanView,
  BuildResult,
  BuildStateView,
  ComponentInfo,
  ComponentProgressEvent,
  ComponentRemoveResult,
  ExportResult,
  ImportAudioArgs,
  ImportResult,
  InstallOutcome,
  InstallPlan,
  InstallReport,
  InstallState,
  InstallUiOptions,
  BulkMetaDeleteOutcome,
  BulkRemoveOutcome,
  LibraryRemoveOutcome,
  LibrarySnapshot,
  LocateResult,
  LogFileInfo,
  LogFileView,
  RollbackReport,
  RunnerCandidate,
  RunnerInfo,
  SidecarEdit,
  SongSidecarView,
  StationView,
  StockProgressEvent,
  StockSharingView,
  StockStatus,
  StockVerifyArgs,
  UiConfig,
} from './types';

function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  return invoke<T>(command, args);
}

export const api = {
  getBootstrap: () => call<BootstrapInfo>('get_bootstrap'),
  saveConfig: (config: UiConfig) => call<UiConfig>('save_config', { config }),
  importLegacyConfig: (path: string | null) =>
    call<BootstrapInfo>('import_legacy_config', { args: { path } }),
  initializeLibrary: (path: string | null) =>
    call<{ path: string }>('initialize_library', { path }),

  scanLibrary: () => call<LibrarySnapshot>('scan_library'),
  getStationView: (station: string) => call<StationView>('get_station_view', { station }),
  getStockSharing: () => call<StockSharingView>('get_stock_sharing'),
  verifyStock: (args: StockVerifyArgs) => call<StockStatus>('verify_stock', { args }),
  importAudio: (args: ImportAudioArgs) => call<ImportResult>('import_audio', { args }),
  setSongAssignments: (path: string, stations: string[]) =>
    call<string[]>('set_song_assignments', { args: { path, stations } }),
  updateSongAssignments: (paths: string[], station: string, add: boolean) =>
    call<AssignmentOutcome>('update_song_assignments', { args: { paths, station, add } }),
  clearSongAssignments: (paths: string[]) =>
    call<AssignmentOutcome>('clear_song_assignments', { args: { paths } }),
  readSongSidecar: (path: string) => call<SongSidecarView>('read_song_sidecar', { path }),
  saveSongSidecar: (path: string, value: unknown) =>
    call<SidecarEdit>('save_song_sidecar', { args: { path, value } }),
  patchSongMeta: (path: string, patch: Record<string, unknown>) =>
    call<SidecarEdit>('patch_song_meta', { args: { path, patch } }),
  analyzeSong: (path: string) => call<AnalyzeResult>('analyze_song', { path }),
  removeSong: (path: string) => call<LibraryRemoveOutcome>('remove_song', { path }),
  removeSongs: (paths: string[]) => call<BulkRemoveOutcome>('remove_songs', { args: { paths } }),
  deleteSongMeta: (paths: string[]) =>
    call<BulkMetaDeleteOutcome>('delete_song_meta', { args: { paths } }),

  listComponents: () => call<ComponentInfo[]>('list_components'),
  installComponent: (id: string, repair = false) =>
    call<InstallOutcome>('install_component', { args: { id, repair } }),
  cancelComponentInstall: () => call<boolean>('cancel_component_install'),
  locateComponent: (id: string, path: string) =>
    call<LocateResult>('locate_component', { args: { id, path } }),
  removeComponent: (id: string) => call<ComponentRemoveResult>('remove_component', { id }),

  getBuildPlan: () => call<BuildPlanView>('get_build_plan'),
  startBuild: () => call<{ started: boolean }>('start_build'),
  cancelBuild: () => call<boolean>('cancel_build'),
  getBuildState: () => call<BuildStateView>('get_build_state'),

  detectRunners: () => call<RunnerCandidate[]>('detect_runners'),
  validateRunner: (path: string) => call<RunnerInfo>('validate_runner', { path }),
  previewInstall: (args: InstallUiOptions) => call<InstallPlan>('preview_install', { args }),
  installBundle: (args: InstallUiOptions) => call<InstallReport>('install_bundle', { args }),
  rollbackInstall: () => call<RollbackReport>('rollback_install'),
  uninstallBundle: () => call<RollbackReport>('uninstall_bundle'),
  exportBundleZip: (dest: string | null) => call<ExportResult>('export_bundle_zip', { args: { dest } }),

  listLogs: () => call<LogFileInfo[]>('list_logs'),
  readLog: (path: string | null) => call<LogFileView>('read_log', { args: { path } }),
  openPath: (path: string, reveal = false) => call<boolean>('open_path', { args: { path, reveal } }),
};

export type { InstallState, RunnerInfo };

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export function errorMessage(error: unknown): string {
  if (typeof error === 'string') return error;
  if (error instanceof Error) return error.message;
  if (error && typeof error === 'object' && 'message' in error) {
    const message = (error as { message?: unknown }).message;
    if (typeof message === 'string') return message;
  }
  try {
    return JSON.stringify(error);
  } catch {
    return String(error);
  }
}

export const AUDIO_EXTENSIONS = ['mp3', 'flac', 'wav', 'ogg', 'opus', 'm4a', 'aac'];

export async function pickDirectory(title: string, defaultPath?: string | null): Promise<string | null> {
  const result = await open({
    directory: true,
    multiple: false,
    title,
    defaultPath: defaultPath || undefined,
  });
  return typeof result === 'string' ? result : null;
}

export async function pickFile(
  title: string,
  filters?: { name: string; extensions: string[] }[],
  defaultPath?: string | null,
): Promise<string | null> {
  const result = await open({
    directory: false,
    multiple: false,
    title,
    filters,
    defaultPath: defaultPath || undefined,
  });
  return typeof result === 'string' ? result : null;
}

export async function pickFiles(
  title: string,
  filters?: { name: string; extensions: string[] }[],
  defaultPath?: string | null,
): Promise<string[]> {
  const result = await open({
    directory: false,
    multiple: true,
    title,
    filters,
    defaultPath: defaultPath || undefined,
  });
  if (Array.isArray(result)) return result;
  if (typeof result === 'string') return [result];
  return [];
}

export async function pickSavePath(
  title: string,
  defaultPath: string,
  filters?: { name: string; extensions: string[] }[],
): Promise<string | null> {
  return save({ title, defaultPath, filters });
}

export function listenBuildEvents(
  onEvent: (event: BuildEvent) => void,
  onComplete: (result: BuildResult) => void,
): Promise<() => void> {
  let disposers: UnlistenFn[] = [];
  let disposed = false;
  const setup = async () => {
    const un1 = await listen<BuildEvent>('build-event', (event) => onEvent(event.payload));
    const un2 = await listen<BuildResult>('build-complete', (event) => onComplete(event.payload));
    if (disposed) {
      un1();
      un2();
      return;
    }
    disposers = [un1, un2];
  };
  void setup().catch(() => undefined);
  return Promise.resolve(() => {
    disposed = true;
    for (const dispose of disposers) dispose();
    disposers = [];
  });
}

export async function listenComponentProgress(
  onProgress: (event: ComponentProgressEvent) => void,
): Promise<UnlistenFn> {
  return listen<ComponentProgressEvent>('component-progress', (event) => onProgress(event.payload));
}

export async function listenStockProgress(
  onProgress: (event: StockProgressEvent) => void,
): Promise<UnlistenFn> {
  return listen<StockProgressEvent>('stock-progress', (event) => onProgress(event.payload));
}

export async function listenDragDrop(
  onActiveChange: (active: boolean) => void,
  onDrop: (paths: string[]) => void,
): Promise<UnlistenFn | null> {
  if (!isTauriRuntime()) return null;
  try {
    return await getCurrentWebview().onDragDropEvent((event) => {
      const payload = event.payload;
      if (payload.type === 'enter' || payload.type === 'over') {
        onActiveChange(true);
      } else if (payload.type === 'leave') {
        onActiveChange(false);
      } else if (payload.type === 'drop') {
        onActiveChange(false);
        if (payload.paths.length > 0) onDrop(payload.paths);
      }
    });
  } catch {
    return null;
  }
}

export function formatBuildEvent(event: BuildEvent): string {
  switch (event.type) {
    case 'stage':
      return event.message ? `[${event.stage}] ${event.message}` : `[${event.stage}]`;
    case 'progress': {
      const percent = event.percent != null ? ` (${event.percent.toFixed(0)}%)` : '';
      const song = event.song ? ` ${event.song}` : '';
      return `[${event.stage}] ${event.current}/${event.total}${percent}${song}`;
    }
    case 'log':
      return `[${event.stage}] ${event.message}`;
    case 'warning':
      return `warning${event.song ? ` (${event.song})` : ''}: ${event.message}`;
    case 'error':
      return `${event.fatal ? 'error' : 'song error'}${event.song ? ` (${event.song})` : ''}: ${event.message}`;
    case 'song':
      return `[${event.index}/${event.total}] ${event.station ? `${event.station}/` : ''}${event.song}: ${event.status}${event.message ? ` (${event.message})` : ''}`;
    case 'finished':
      return `finished: success=${event.success} cancelled=${event.cancelled} stations=${event.stations} songs=${event.songs} warnings=${event.warnings}${event.outDir ? ` out=${event.outDir}` : ''}`;
    default:
      return JSON.stringify(event);
  }
}
