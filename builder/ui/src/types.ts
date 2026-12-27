export type JsonValue =
  | string
  | number
  | boolean
  | null
  | JsonValue[]
  | { [key: string]: JsonValue };

export interface DataPathsView {
  root: string;
  configFile: string;
  cacheDir: string;
  componentsDir: string;
  logsDir: string;
  workDir: string;
  bundlesDir: string;
}

export interface UiConfig {
  sourceDir: string | null;
  gameDir: string | null;
  stockDir: string | null;
  runnerDir: string | null;
  ffmpegPath: string | null;
  ffprobePath: string | null;
  nativeRefDir: string | null;
  jobs: number;
  fadeOut: number;
  targetLufs: number | null;
  targetTp: number | null;
  targetLra: number;
  trim: boolean;
  analyze: boolean;
  allowTalk: boolean;
  keepHistory: boolean;
  onboardingComplete: boolean;
}

export interface CatalogStationSummary {
  folder: string;
  name: string;
  kind: string;
  hash: string | null;
  namespace: string | null;
  stockSongCount: number;
  publicCreditCount: number;
  warnings: string[];
}

export interface VerificationSummary {
  catalogStationCount: number;
  catalogStationsWithHash: number;
  catalogStationsMatchedNative: number;
  catalogSongCount: number;
  matchedCatalogRowCount: number;
  unmatchedCatalogRowCount: number;
  nativeStationCount: number;
  nativeStationWithRecordsCount: number;
  nativeOnlyStationCount: number;
  nativeStationRecordCount: number;
  indexedNativeSlotCount: number;
  nativeSlotVerifiedCount: number;
  nativeMemberCount: number;
  publicCreditCount: number;
  catalogOnlyCount: number;
  nativeUnknownCount: number;
  duplicatePoolEntryCount: number;
  banklessNativeRecordCount: number;
  anomalyCount: number;
}

export interface StockStationSummary {
  stationName: string;
  stationFolder: string | null;
  stationHash: string | null;
  catalogStation: boolean;
  totalRows: number;
  nativeSlotVerified: number;
  nativeMember: number;
  publicCredit: number;
  catalogOnly: number;
  nativeUnknown: number;
}

export interface StockStatus {
  exists: boolean;
  verified: boolean;
  generatedAt: string | null;
  sourceKind: string | null;
  summary: VerificationSummary | null;
  stations: StockStationSummary[];
  anomalies: string[];
}

export type ProvenanceStatus =
  | 'NativeSlotVerified'
  | 'NativeMember'
  | 'PublicCredit'
  | 'CatalogOnly'
  | 'NativeUnknown';

export type SongStatus =
  | 'new'
  | 'needsAnalysis'
  | 'prepared'
  | 'built'
  | 'installed'
  | 'error';

export type SongStatusLabel = SongStatus;

export interface SidecarMeta {
  path: string;
  valid: boolean;
  error: string | null;
  title: string | null;
  artist: string | null;
  album: string | null;
  durationMs: number | null;
  durationS: number | null;
  bpm: number | null;
  hasAnalysis: boolean;
  minimal: boolean;
}

export interface LibrarySong {
  relativePath: string;
  stations: string[];
  filename: string;
  leaf: string;
  size: number;
  modifiedNs: number | null;
  sidecarPath: string | null;
  sidecar: SidecarMeta | null;
  title: string | null;
  artist: string | null;
  durationMs: number | null;
  status: SongStatus;
  statusDetail: string | null;
  warnings: string[];
}

export interface LibraryStation {
  folder: string;
  name: string;
  kind: string;
  hash: string | null;
  namespace: string | null;
  recognized: boolean;
  warnings: string[];
  songs: LibrarySong[];
}

export interface LibrarySnapshot {
  format: string;
  libraryRoot: string;
  songs: LibrarySong[];
  stations: LibraryStation[];
}

export interface StationSummary {
  folder: string;
  name: string;
  kind: string;
  hash: string | null;
  namespace: string | null;
  recognized: boolean;
  warnings: string[];
}

export interface StockRowView {
  title: string;
  artist: string;
  source: string | null;
  awc: string | null;
  durationS: number | null;
  provenance: ProvenanceStatus;
  provenanceLabel: string;
  status: string;
  slotHash: string | null;
  slotKey: string | null;
  awcNameHash: string | null;
  entryHash: string | null;
  bankName: string | null;
  nativeName: string | null;
  inStationMembers: boolean;
  matchBasis: string[];
  note: string | null;
}

export interface StationViewCounts {
  stockRows: number;
  nativeSlotVerified: number;
  nativeMember: number;
  publicCredit: number;
  catalogOnly: number;
  nativeUnknown: number;
  customRows: number;
  customNew: number;
  customNeedsAnalysis: number;
  customPrepared: number;
  customBuilt: number;
  customInstalled: number;
  customError: number;
}

export interface StationView {
  format: string;
  station: StationSummary;
  stockVerified: boolean;
  stockNote: string | null;
  stockRows: StockRowView[];
  customRows: LibrarySong[];
  counts: StationViewCounts;
}

export interface SharedStockStation {
  folder: string;
  name: string;
  kind: string;
  hash: string | null;
  known: boolean;
}

export interface SharedStockSong {
  slotKey: string;
  title: string;
  artist: string;
  bankName: string | null;
  awc: string | null;
  durationMs: number | null;
  provenance: ProvenanceStatus | null;
  provenanceLabel: string;
  named: boolean;
  stations: SharedStockStation[];
}

export interface StockSharingView {
  format: string;
  verified: boolean;
  generatedAt: string | null;
  songCount: number;
  namedCount: number;
  unnamedCount: number;
  songs: SharedStockSong[];
}

export interface ImportIssue {
  source: string;
  reason: string;
}

export interface ImportedFile {
  source: string;
  destination: string;
  relativePath: string;
  sidecar: string | null;
  renamed: boolean;
  stations: string[];
}

export interface ImportResult {
  station: StationSummary | null;
  imported: ImportedFile[];
  skipped: ImportIssue[];
  errors: ImportIssue[];
  warnings: string[];
}

export interface AssignmentOutcome {
  updatedSongs: number;
  errors: BulkActionIssue[];
}

export interface SidecarEdit {
  path: string;
  created: boolean;
  meta: unknown;
  value: JsonValue;
}

export interface SongSidecarView {
  audioPath: string;
  relativePath: string;
  sidecarPath: string;
  exists: boolean;
  value: JsonValue | null;
}

export interface AnalyzeResult {
  audioPath: string;
  sidecarPath: string;
  value: JsonValue;
  bpm: number;
  durationS: number;
  notes: string[];
}

export interface LibraryRemoveOutcome {
  song: string;
  permanent: boolean;
  removed: string[];
  trashDir: string | null;
}

export interface BulkActionIssue {
  path: string;
  error: string;
}

export interface BulkRemoveOutcome {
  removedSongs: number;
  removedFiles: number;
  trashDirs: string[];
  errors: BulkActionIssue[];
}

export interface BulkMetaDeleteOutcome {
  clearedSongs: number;
  removedFiles: string[];
  missing: number;
  errors: BulkActionIssue[];
}

export interface ComponentLicense {
  name: string;
  sourceUrl: string;
  licenseUrl: string | null;
  buildSourceUrl: string | null;
}

export interface ComponentArtifact {
  platform: string;
  url: string;
  sha256: string;
  size: number;
  archive: string;
  ffmpegEntry: string;
  ffprobeEntry: string;
  licenseEntry: string | null;
}

export type ComponentStatus = 'available' | 'installed' | 'missing' | 'needsUpdate' | 'ready';

export interface ComponentInfo {
  id: string;
  name: string;
  version: string;
  description: string;
  kind: string;
  license: ComponentLicense;
  source: string;
  homepage: string | null;
  size: number;
  artifacts: ComponentArtifact[];
  platform: string;
  installed: boolean;
  installedVersion: string | null;
  installedPath: string | null;
  resolvedPath: string | null;
  ffmpegPath: string | null;
  ffprobePath: string | null;
  licensePath: string | null;
  status: ComponentStatus;
  statusDetail: string | null;
}

export interface InstallOutcome {
  id: string;
  version: string;
  platform: string;
  installedDir: string;
  ffmpeg: string;
  ffprobe: string;
  licensePath: string | null;
  ffmpegVersion: string;
  ffprobeVersion: string;
  statePath: string;
}

export interface ComponentRemoveOutcome {
  id: string;
  removedDir: string | null;
  removedFiles: number;
}

export interface ComponentRemoveResult {
  outcome: ComponentRemoveOutcome;
  clearedLocation: boolean;
}

export interface ComponentProgressEvent {
  id: string;
  downloaded: number;
  total: number | null;
  fraction: number | null;
  phase: 'downloading' | 'done' | 'error' | 'starting';
  error: string | null;
}

export interface LocateResult {
  id: string;
  ffmpeg: string;
  ffprobe: string;
}

export type PlanAction = 'prepare' | 'refreshMeta' | 'reuse' | 'error';

export interface PlanSong {
  stationFolder: string;
  stationName: string;
  relativePath: string;
  filename: string;
  leaf: string;
  sourceSize: number;
  sourceModifiedNs: number | null;
  sourceSha256: string | null;
  sidecarSha256: string | null;
  preparedAudioExists: boolean;
  sidecarChanged: boolean;
  audioChanged: boolean;
  action: PlanAction;
  reason: string;
}

export interface BuildPlan {
  format: string;
  libraryRoot: string;
  preparedRoot: string;
  optionsKey: string;
  totalSongs: number;
  prepareAudioCount: number;
  refreshMetaCount: number;
  reuseCount: number;
  errorCount: number;
  songs: PlanSong[];
  warnings: string[];
}

export interface StockReadiness {
  ready: boolean;
  mode: string;
  detail: string;
}

export interface FfmpegReadiness {
  ready: boolean;
  detail: string;
  ffmpegPath: string | null;
  ffprobePath: string | null;
}

export interface BuildPlanView {
  plan: BuildPlan | null;
  blockers: string[];
  warnings: string[];
  canBuild: boolean;
  stock: StockReadiness;
  ffmpeg: FfmpegReadiness;
  pluginAvailable: boolean;
  iniAvailable: boolean;
}

export interface LastBuildSong {
  stationFolder: string;
  filename: string;
  relativePath: string;
  leaf: string;
  size: number;
  modifiedNs: number | null;
  action: string;
  status: string;
  metaState: string | null;
  analyzed: boolean;
  error: string | null;
}

export interface BuildResult {
  format: string;
  success: boolean;
  cancelled: boolean;
  outDir: string | null;
  bundleDir: string | null;
  historyDir: string | null;
  stationCount: number;
  songCount: number;
  warnings: string[];
  errors: string[];
  error: string | null;
  plan: BuildPlan | null;
  songs: LastBuildSong[];
  preparedAudioUpdated: number;
  preparedReused: number;
  sidecarsRefreshed: number;
  analyzed: number;
  logPath: string | null;
  summaryPath: string | null;
}

export type BuildStageName =
  | 'plan'
  | 'prepare'
  | 'analyze'
  | 'encode'
  | 'nativeMerge'
  | 'bundle'
  | 'done';

export type BuildEvent =
  | { type: 'stage'; stage: BuildStageName; message: string | null }
  | {
      type: 'progress';
      stage: BuildStageName;
      current: number;
      total: number;
      song: string | null;
      percent: number | null;
    }
  | { type: 'log'; stage: BuildStageName; message: string }
  | { type: 'warning'; stage: BuildStageName; message: string; song: string | null }
  | {
      type: 'error';
      stage: BuildStageName;
      message: string;
      song: string | null;
      fatal: boolean;
    }
  | {
      type: 'song';
      stage: BuildStageName;
      station: string | null;
      song: string;
      status: string;
      message: string | null;
      index: number;
      total: number;
    }
  | {
      type: 'finished';
      success: boolean;
      cancelled: boolean;
      outDir: string | null;
      stations: number;
      songs: number;
      warnings: number;
    };

export interface BuildStateView {
  running: boolean;
  result: BuildResult | null;
  logLines: string[];
}

export interface RunnerInfo {
  root: string;
  pluginsDir: string;
  hasPluginsDir: boolean;
  hasModsDir: boolean;
  hasViseIni: boolean;
  existingPlugin: boolean;
  description: string;
}

export interface RunnerCandidate {
  path: string;
  source: string;
  info: RunnerInfo;
}

export interface ViseIniPlan {
  path: string | null;
  present: boolean;
  enablePluginWatch: boolean | null;
  status: string;
  warning: string | null;
}

export interface InstallFileDiff {
  relativePath: string;
  targetPath: string;
  action: string;
  bundleSha256: string | null;
  existingSha256: string | null;
  size: number | null;
}

export interface InstallPlan {
  format: string;
  bundleDir: string;
  runnerDir: string;
  runnerDescription: string;
  files: InstallFileDiff[];
  addCount: number;
  replaceCount: number;
  unchangedCount: number;
  removeCount: number;
  customSongPrefix: string | null;
  customSongPrefixPreserved: boolean;
  prefixOverride: boolean;
  viseIni: ViseIniPlan;
  lockedFiles: string[];
  backupDir: string | null;
  existingInstall: boolean;
}

export interface InstallReport {
  format: string;
  success: boolean;
  bundleDir: string;
  runnerDir: string;
  backupDir: string;
  statePath: string;
  added: number;
  replaced: number;
  removed: number;
  unchanged: number;
  verifiedFiles: number;
  prefix: string | null;
  prefixPreserved: boolean;
  viseIni: ViseIniPlan;
  lockedFiles: string[];
  warnings: string[];
}

export interface RollbackReport {
  success: boolean;
  action: string;
  runnerDir: string;
  backupDir: string;
  restoredFiles: number;
  removedFiles: number;
  removedState: boolean;
  warnings: string[];
}

export interface InstalledFile {
  sha256: string;
  size: number;
}

export interface InstallState {
  format: string;
  installedAt: string;
  runnerDir: string;
  bundleDir: string;
  bundleManifestSha256: string | null;
  backupDir: string;
  installed: Record<string, InstalledFile>;
  removed: string[];
  prefix: string | null;
  prefixPreserved: boolean;
  warnings: string[];
}

export interface ExportResult {
  zipPath: string;
  sizeBytes: number;
  bundleDir: string;
}

export interface LogFileInfo {
  name: string;
  path: string;
  size: number;
  modifiedMs: number | null;
}

export interface LogFileView {
  path: string;
  text: string;
  truncated: boolean;
  size: number;
}

export interface EmbeddedInfo {
  pluginAvailable: boolean;
  pluginBytes: number;
  iniAvailable: boolean;
  iniText: string | null;
  catalogStationCount: number;
  catalogSongCount: number;
  componentCount: number;
}

export interface BootstrapInfo {
  paths: DataPathsView;
  config: UiConfig;
  configExists: boolean;
  catalog: CatalogStationSummary[];
  stock: StockStatus;
  lastBuild: BuildResult | null;
  components: ComponentInfo[];
  installState: InstallState | null;
  embedded: EmbeddedInfo;
  legacyConfig: string | null;
  buildRunning: boolean;
  version: string;
  installLogPath: string;
}

export interface StockVerifyArgs {
  gameDir?: string | null;
  stockDir?: string | null;
  refresh: boolean;
}

export interface ImportAudioArgs {
  station: string;
  sources: string[];
  allowTalk: boolean;
}

export interface InstallUiOptions {
  runnerDir: string | null;
  allowInUse: boolean;
  prefixOverride: string | null;
}

export interface StockProgressEvent {
  phase: string;
  message: string;
}

export type AppTab = 'songs' | 'library' | 'build' | 'install' | 'components' | 'settings';

export interface BuildProgressLive {
  stage: BuildStageName;
  current: number;
  total: number;
  percent: number | null;
  song: string | null;
}

export interface LiveSongState {
  stage: BuildStageName;
  status: string;
  message: string | null;
  index: number;
  total: number;
}

export interface BuildLive {
  running: boolean;
  result: BuildResult | null;
  logLines: string[];
  songStates: Record<string, LiveSongState>;
  stage: BuildStageName | null;
  progress: BuildProgressLive | null;
}
