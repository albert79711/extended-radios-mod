import { useEffect, useMemo, useRef, useState } from 'react';
import {
  AUDIO_EXTENSIONS,
  api,
  errorMessage,
  listenDragDrop,
  listenStockProgress,
  pickDirectory,
  pickFiles,
} from '../api';
import type {
  AppTab,
  BootstrapInfo,
  ImportResult,
  JsonValue,
  LibrarySnapshot,
  LibrarySong,
  SongSidecarView,
  StationView,
  StockRowView,
} from '../types';
import {
  basename,
  durationSecondsFromMs,
  formatBytes,
  formatDate,
  formatDuration,
  kindGroup,
  kindOrder,
  provenanceClass,
  songStatusClass,
  songStatusLabel,
  stemFromFilename,
  titleCaseKind,
} from '../utils';
import { Banner, ConfirmDialog, EmptyState, Spinner } from './ui';

type ToastKind = 'success' | 'error' | 'info';
type SortKey = 'source' | 'title' | 'artist' | 'duration' | 'status';
type SortDir = 'asc' | 'desc';

const MATCH_BASIS_LABELS: Record<string, string> = {
  nativeSlot: 'native slot record',
  slotHash: 'slot hash',
  entryHash: 'station entry hash',
  awc: 'AWC filename',
  awcNameHash: 'AWC name hash',
  nativeName: 'native leaf name',
  durationS: 'duration fallback',
  sharedSlot: 'shared stock slot',
  sharedName: 'shared stock name',
  unmatchedNative: 'unmatched local record',
};

const PROVENANCE_HELP: Record<string, string> = {
  NativeSlotVerified:
    'Verified against a specific native slot record and its bank/provider/wave/hash details.',
  NativeMember:
    'Present in this station’s local native pool and matched to known stock metadata by filename/hash or shared-slot evidence; no direct native-slot observation exists for this credit.',
  PublicCredit:
    'Listed in public station credits, but no matching local native record was found. Its duration and AWC identity are unknown; this can be an alternate version label, a credit not present in this build, or an unmatched record.',
  CatalogOnly:
    'Embedded catalog metadata only. Run Verify stock to check against the local game configuration.',
  NativeUnknown:
    'Local station-pool record not matched to any catalog entry. May be an ad/DJ/segment or a stock track missing from the catalog.',
};

function formatMatchEvidence(row: StockRowView): string[] {
  const parts: string[] = [];
  const seen = new Set<string>();
  const add = (value: string | null | undefined) => {
    if (!value || seen.has(value)) return;
    seen.add(value);
    parts.push(value);
  };
  const basis = new Set(row.matchBasis);
  if (basis.has('nativeSlot')) add(row.slotKey ? `native slot ${row.slotKey}` : 'native slot');
  else if (basis.has('slotHash')) add(row.slotKey ? `slot ${row.slotKey}` : null);
  else if (basis.has('sharedSlot') && row.slotKey) add(`slot ${row.slotKey}`);
  if (basis.has('entryHash')) add(row.entryHash ? `entry ${row.entryHash}` : 'entry hash');
  if (basis.has('awc') && row.awc) add(`AWC ${row.awc}`);
  if (basis.has('awcNameHash')) add(row.awcNameHash ? `hash ${row.awcNameHash}` : 'AWC name hash');
  if (basis.has('nativeName')) {
    const leaf = row.nativeName ?? row.bankName;
    add(leaf ? `leaf ${leaf}` : 'native leaf name');
  }
  if (basis.has('durationS')) {
    add(row.durationS != null ? `duration ${formatDuration(row.durationS)}` : 'duration fallback');
  }
  if (basis.has('sharedSlot')) add('shared slot');
  if (basis.has('sharedName')) add('shared name');
  if (basis.has('unmatchedNative')) parts.push('unmatched local record');
  if (parts.length === 0) {
    return row.matchBasis.map((item) => MATCH_BASIS_LABELS[item] ?? item);
  }
  return parts;
}

type TableRow =
  | { kind: 'stock'; key: string; row: StockRowView }
  | { kind: 'custom'; key: string; song: LibrarySong };

interface SidebarStation {
  folder: string;
  name: string;
  kind: string;
  hash: string | null;
  namespace: string | null;
  stockCount: number;
  customCount: number;
}

interface LibraryViewProps {
  boot: BootstrapInfo;
  onNavigate: (tab: AppTab) => void;
  onRefreshBootstrap: () => Promise<void>;
  onToast: (kind: ToastKind, message: string) => void;
}

function stringField(value: Record<string, JsonValue>, key: string): string | null {
  const raw = value[key];
  if (typeof raw === 'string') return raw;
  if (Array.isArray(raw)) {
    const joined = raw.filter((item): item is string => typeof item === 'string').join(', ');
    return joined || null;
  }
  return null;
}

function songTitle(song: LibrarySong): string {
  return song.title || song.sidecar?.title || stemFromFilename(song.filename);
}

function songArtist(song: LibrarySong): string {
  return song.artist || song.sidecar?.artist || 'Unknown';
}

function songDuration(song: LibrarySong): number | null {
  return durationSecondsFromMs(song.durationMs ?? song.sidecar?.durationMs ?? null);
}

function jsonNumber(value: JsonValue | undefined): number | null {
  if (typeof value === 'number' && Number.isFinite(value)) return value;
  if (typeof value === 'string' && value.trim() !== '') {
    const parsed = Number(value);
    if (Number.isFinite(parsed)) return parsed;
  }
  return null;
}

function jsonText(value: JsonValue | undefined): string | null {
  if (typeof value === 'string' && value.trim() !== '') return value;
  if (Array.isArray(value)) {
    const joined = value.filter((item): item is string => typeof item === 'string').join(', ');
    return joined || null;
  }
  return null;
}

interface SidecarSummary {
  title: string | null;
  artist: string | null;
  album: string | null;
  durationMs: number | null;
  bpm: number | null;
  beatSections: number | null;
  beats: number | null;
  energy: number | null;
  intro: number | null;
  outro: number | null;
  djCount: number | null;
  source: string | null;
}

function sidecarSummary(value: JsonValue | null | undefined): SidecarSummary | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const obj = value as Record<string, JsonValue>;
  const markersValue = obj.markers;
  const markers =
    markersValue && typeof markersValue === 'object' && !Array.isArray(markersValue)
      ? (markersValue as Record<string, JsonValue>)
      : null;
  const durationS = jsonNumber(obj.duration_s);
  const durationMs = jsonNumber(obj.duration_ms) ?? (durationS != null ? durationS * 1000 : null);
  return {
    title: jsonText(obj.title),
    artist: jsonText(obj.artist ?? obj.artists),
    album: jsonText(obj.album),
    durationMs,
    bpm: jsonNumber(obj.bpm) ?? (markers ? jsonNumber(markers.bpm) : null),
    beatSections:
      markers && Array.isArray(markers.beat_sections) ? markers.beat_sections.length : null,
    beats: markers && Array.isArray(markers.beats) ? markers.beats.length : null,
    energy: markers && Array.isArray(markers.energy) ? markers.energy.length : null,
    intro: markers ? jsonNumber(markers.intro) : null,
    outro: markers ? jsonNumber(markers.outro) : null,
    djCount: markers && Array.isArray(markers.dj) ? markers.dj.length : null,
    source: jsonText(obj.source),
  };
}

export function LibraryView({
  boot,
  onNavigate,
  onRefreshBootstrap,
  onToast,
}: LibraryViewProps) {
  const [snapshot, setSnapshot] = useState<LibrarySnapshot | null>(null);
  const [scanLoading, setScanLoading] = useState(false);
  const [scanError, setScanError] = useState<string | null>(null);
  const [selectedFolder, setSelectedFolder] = useState<string>(() => {
    return (
      boot.catalog.find((station) => station.kind === 'music')?.folder ??
      boot.catalog[0]?.folder ??
      ''
    );
  });
  const [view, setView] = useState<StationView | null>(null);
  const [viewLoading, setViewLoading] = useState(false);
  const [viewError, setViewError] = useState<string | null>(null);
  const [reloadTick, setReloadTick] = useState(0);
  const [sidebarSearch, setSidebarSearch] = useState('');
  const [tableSearch, setTableSearch] = useState('');
  const [filter, setFilter] = useState<'all' | 'stock' | 'custom'>('all');
  const [showUnknownNative, setShowUnknownNative] = useState(false);
  const [sortKey, setSortKey] = useState<SortKey | null>('title');
  const [sortDir, setSortDir] = useState<SortDir>('asc');

  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [sidecarView, setSidecarView] = useState<SongSidecarView | null>(null);
  const [sidecarLoading, setSidecarLoading] = useState(false);
  const [sidecarError, setSidecarError] = useState<string | null>(null);
  const [jsonText, setJsonText] = useState('');
  const [jsonError, setJsonError] = useState<string | null>(null);
  const [savingJson, setSavingJson] = useState(false);
  const [metaTitle, setMetaTitle] = useState('');
  const [metaArtist, setMetaArtist] = useState('');
  const [metaAlbum, setMetaAlbum] = useState('');
  const [savingMeta, setSavingMeta] = useState(false);
  const [analyzing, setAnalyzing] = useState(false);
  const [analyzeNotes, setAnalyzeNotes] = useState<string[]>([]);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [selectedPaths, setSelectedPaths] = useState<Set<string>>(() => new Set());
  const [confirmBulk, setConfirmBulk] = useState<'remove' | 'meta' | null>(null);
  const [bulkBusy, setBulkBusy] = useState(false);
  const selectAllRef = useRef<HTMLInputElement | null>(null);

  const [importing, setImporting] = useState(false);
  const [importResult, setImportResult] = useState<ImportResult | null>(null);
  const [importError, setImportError] = useState<string | null>(null);
  const [allowTalk, setAllowTalk] = useState(false);
  const [dragActive, setDragActive] = useState(false);

  const [verifyRunning, setVerifyRunning] = useState(false);
  const [stockProgress, setStockProgress] = useState<string | null>(null);

  const viewRef = useRef<StationView | null>(null);
  viewRef.current = view;

  useEffect(() => {
    let cancelled = false;
    if (!boot.config.sourceDir) {
      setSnapshot(null);
      setScanError(null);
      setScanLoading(false);
      return;
    }
    setScanLoading(true);
    api
      .scanLibrary()
      .then((result) => {
        if (cancelled) return;
        setSnapshot(result);
        setScanError(null);
      })
      .catch((err) => {
        if (cancelled) return;
        setScanError(errorMessage(err));
        setSnapshot(null);
      })
      .finally(() => {
        if (!cancelled) setScanLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [boot.config.sourceDir, reloadTick]);

  useEffect(() => {
    let cancelled = false;
    if (!selectedFolder || !boot.config.sourceDir) {
      setView(null);
      return;
    }
    setViewLoading(true);
    api
      .getStationView(selectedFolder)
      .then((result) => {
        if (cancelled) return;
        setView(result);
        setViewError(null);
      })
      .catch((err) => {
        if (cancelled) return;
        setViewError(errorMessage(err));
        setView(null);
      })
      .finally(() => {
        if (!cancelled) setViewLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [selectedFolder, boot.config.sourceDir, reloadTick, boot.stock.generatedAt, boot.stock.verified]);

  useEffect(() => {
    let cancelled = false;
    let dispose: (() => void) | null = null;
    listenStockProgress((event) => {
      if (!cancelled) setStockProgress(event.message);
    })
      .then((unlisten) => {
        if (cancelled) unlisten();
        else dispose = unlisten;
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
      if (dispose) dispose();
    };
  }, []);

  const stations = useMemo<SidebarStation[]>(() => {
    const customCounts = new Map<string, number>();
    for (const station of snapshot?.stations ?? []) {
      customCounts.set(station.folder, station.songs.length);
    }
    const verifiedStock = new Map<string, number>();
    if (boot.stock.verified) {
      for (const station of boot.stock.stations) {
        const knownRows = Math.max(0, station.totalRows - station.nativeUnknown);
        if (station.stationFolder) {
          verifiedStock.set(station.stationFolder, knownRows);
        }
        if (station.stationHash) {
          verifiedStock.set(station.stationHash.toLowerCase(), knownRows);
        }
      }
    }
    const byFolder = new Map<string, SidebarStation>();
    for (const catalogStation of boot.catalog) {
      const fallbackStock =
        verifiedStock.get(catalogStation.folder) ??
        (catalogStation.hash ? verifiedStock.get(catalogStation.hash.toLowerCase()) : undefined) ??
        0;
      byFolder.set(catalogStation.folder, {
        folder: catalogStation.folder,
        name: catalogStation.name,
        kind: catalogStation.kind,
        hash: catalogStation.hash,
        namespace: catalogStation.namespace,
        stockCount: catalogStation.stockSongCount > 0 ? catalogStation.stockSongCount : fallbackStock,
        customCount: customCounts.get(catalogStation.folder) ?? 0,
      });
    }
    for (const station of snapshot?.stations ?? []) {
      if (!byFolder.has(station.folder)) {
        byFolder.set(station.folder, {
          folder: station.folder,
          name: station.name,
          kind: station.kind || 'unknown',
          hash: station.hash,
          namespace: station.namespace,
          stockCount: 0,
          customCount: station.songs.length,
        });
      }
    }
    return Array.from(byFolder.values());
  }, [boot.catalog, snapshot]);

  const groupedStations = useMemo(() => {
    const query = sidebarSearch.trim().toLowerCase();
    const filtered = stations.filter((station) => {
      if (!query) return true;
      return (
        station.name.toLowerCase().includes(query) ||
        station.folder.toLowerCase().includes(query) ||
        station.kind.toLowerCase().includes(query)
      );
    });
    const groups = new Map<string, SidebarStation[]>();
    for (const station of filtered) {
      const label = kindGroup(station.kind);
      const list = groups.get(label) ?? [];
      list.push(station);
      groups.set(label, list);
    }
    return Array.from(groups.entries())
      .map(([label, items]) => {
        const sorted = [...items].sort((a, b) => a.name.localeCompare(b.name));
        return {
          label,
          order: kindOrder(sorted[0]?.kind ?? ''),
          items: sorted,
        };
      })
      .sort((a, b) => a.order - b.order);
  }, [stations, sidebarSearch]);

  const selectedSong = useMemo(
    () => view?.customRows.find((song) => song.relativePath === selectedPath) ?? null,
    [view, selectedPath],
  );

  const sidecarMeta = useMemo(() => sidecarSummary(sidecarView?.value), [sidecarView]);

  const unknownNativeCount = useMemo(
    () =>
      (view?.stockRows ?? []).filter((row) => row.provenance === 'NativeUnknown').length,
    [view],
  );

  const customPathSet = useMemo(
    () => new Set((view?.customRows ?? []).map((song) => song.relativePath)),
    [view],
  );

  useEffect(() => {
    setSelectedPaths((previous) => {
      if (previous.size === 0) return previous;
      const next = new Set(Array.from(previous).filter((path) => customPathSet.has(path)));
      return next.size === previous.size ? previous : next;
    });
  }, [customPathSet]);

  const stockRowsFiltered = useMemo(() => {
    if (filter === 'custom') return [];
    let rows = view?.stockRows ?? [];
    if (!showUnknownNative) {
      rows = rows.filter((row) => row.provenance !== 'NativeUnknown');
    }
    const query = tableSearch.trim().toLowerCase();
    if (!query) return rows;
    return rows.filter((row) =>
      [
        row.title,
        row.artist,
        row.source ?? '',
        row.provenanceLabel,
        row.nativeName ?? '',
        row.bankName ?? '',
        row.awc ?? '',
        row.slotKey ?? '',
        row.slotHash ?? '',
        row.awcNameHash ?? '',
        row.entryHash ?? '',
        row.note ?? '',
      ].some((text) => text.toLowerCase().includes(query)),
    );
  }, [view, filter, tableSearch, showUnknownNative]);

  const customRowsFiltered = useMemo(() => {
    if (filter === 'stock') return [];
    const rows = view?.customRows ?? [];
    const query = tableSearch.trim().toLowerCase();
    if (!query) return rows;
    return rows.filter((song) =>
      [
        songTitle(song),
        songArtist(song),
        song.filename,
        song.relativePath,
        songStatusLabel(song.status),
      ].some((text) => text.toLowerCase().includes(query)),
    );
  }, [view, filter, tableSearch]);

  const tableRows = useMemo<TableRow[]>(() => {
    const combined: TableRow[] = [
      ...stockRowsFiltered.map((row, index) => ({
        kind: 'stock' as const,
        key: `stock-${row.provenance}-${row.slotHash ?? row.awc ?? row.nativeName ?? 'row'}-${index}`,
        row,
      })),
      ...customRowsFiltered.map((song) => ({
        kind: 'custom' as const,
        key: `custom-${song.relativePath}`,
        song,
      })),
    ];
    if (!sortKey) return combined;
    const direction = sortDir === 'asc' ? 1 : -1;
    const text = (value: string | null | undefined) => (value ?? '').toLocaleLowerCase();
    const compare = (a: TableRow, b: TableRow): number => {
      if (sortKey === 'duration') {
        const av = a.kind === 'stock' ? a.row.durationS : songDuration(a.song);
        const bv = b.kind === 'stock' ? b.row.durationS : songDuration(b.song);
        if (av == null && bv == null) return 0;
        if (av == null) return 1;
        if (bv == null) return -1;
        return (av - bv) * direction;
      }
      let av = '';
      let bv = '';
      if (sortKey === 'source') {
        av = a.kind;
        bv = b.kind;
      } else if (sortKey === 'title') {
        av = a.kind === 'stock' ? a.row.title : songTitle(a.song);
        bv = b.kind === 'stock' ? b.row.title : songTitle(b.song);
      } else if (sortKey === 'artist') {
        av = a.kind === 'stock' ? a.row.artist : songArtist(a.song);
        bv = b.kind === 'stock' ? b.row.artist : songArtist(b.song);
      } else {
        av = a.kind === 'stock' ? a.row.provenanceLabel : songStatusLabel(a.song.status);
        bv = b.kind === 'stock' ? b.row.provenanceLabel : songStatusLabel(b.song.status);
      }
      const result = text(av).localeCompare(text(bv));
      return result !== 0 ? result * direction : 0;
    };
    return combined
      .map((item, index) => ({ item, index }))
      .sort((a, b) => compare(a.item, b.item) || a.index - b.index)
      .map(({ item }) => item);
  }, [stockRowsFiltered, customRowsFiltered, sortKey, sortDir]);

  const visibleCustomPaths = useMemo(
    () => customRowsFiltered.map((song) => song.relativePath),
    [customRowsFiltered],
  );

  const visibleSelectedCount = useMemo(
    () => visibleCustomPaths.filter((path) => selectedPaths.has(path)).length,
    [visibleCustomPaths, selectedPaths],
  );

  useEffect(() => {
    if (selectAllRef.current) {
      selectAllRef.current.indeterminate =
        visibleSelectedCount > 0 && visibleSelectedCount < visibleCustomPaths.length;
    }
  }, [visibleSelectedCount, visibleCustomPaths.length]);

  const toggleSelectAll = () => {
    if (visibleCustomPaths.length === 0) return;
    setSelectedPaths((previous) => {
      const next = new Set(previous);
      const allSelected = visibleCustomPaths.every((path) => next.has(path));
      if (allSelected) {
        visibleCustomPaths.forEach((path) => next.delete(path));
      } else {
        visibleCustomPaths.forEach((path) => next.add(path));
      }
      return next;
    });
  };

  const toggleSongSelected = (path: string) => {
    setSelectedPaths((previous) => {
      const next = new Set(previous);
      if (next.has(path)) {
        next.delete(path);
      } else {
        next.add(path);
      }
      return next;
    });
  };

  const toggleSort = (key: SortKey) => {
    if (sortKey === key) {
      setSortDir((previous) => (previous === 'asc' ? 'desc' : 'asc'));
    } else {
      setSortKey(key);
      setSortDir('asc');
    }
  };

  const sortHeader = (key: SortKey, label: string, className?: string) => (
    <th
      className={className}
      aria-sort={
        sortKey === key ? (sortDir === 'asc' ? 'ascending' : 'descending') : 'none'
      }
    >
      <button type="button" className="sort-header" onClick={() => toggleSort(key)}>
        {label}
        <span className="sort-arrow" aria-hidden="true">
          {sortKey === key ? (sortDir === 'asc' ? '▲' : '▼') : '↕'}
        </span>
      </button>
    </th>
  );

  const selectStation = (folder: string) => {
    if (folder === selectedFolder) return;
    setSelectedFolder(folder);
    setView(null);
    setViewError(null);
    setSelectedPath(null);
    setSidecarView(null);
    setSidecarError(null);
    setAnalyzeNotes([]);
    setImportResult(null);
    setImportError(null);
    setAllowTalk(false);
    setFilter('all');
    setTableSearch('');
    setShowUnknownNative(false);
    setSelectedPaths(new Set());
    setConfirmBulk(null);
  };

  const loadSidecar = async (path: string) => {
    setSidecarLoading(true);
    setSidecarError(null);
    setJsonError(null);
    setAnalyzeNotes([]);
    try {
      const result = await api.readSongSidecar(path);
      setSidecarView(result);
      const fallbackSong = viewRef.current?.customRows.find((song) => song.relativePath === path);
      let value: Record<string, JsonValue> = {};
      if (result.value && typeof result.value === 'object' && !Array.isArray(result.value)) {
        value = result.value as Record<string, JsonValue>;
      } else if (!result.exists) {
        value = {
          title: fallbackSong?.title ?? (fallbackSong ? stemFromFilename(fallbackSong.filename) : ''),
          artist: fallbackSong?.artist ?? '',
          album: fallbackSong?.sidecar?.album ?? '',
        };
      }
      setJsonText(JSON.stringify(value, null, 2));
      setMetaTitle(stringField(value, 'title') ?? fallbackSong?.title ??'');
      setMetaArtist(stringField(value, 'artist') ?? fallbackSong?.artist ?? '');
      setMetaAlbum(stringField(value, 'album') ?? fallbackSong?.sidecar?.album ?? '');
    } catch (err) {
      setSidecarView(null);
      setSidecarError(errorMessage(err));
      setJsonText('');
    } finally {
      setSidecarLoading(false);
    }
  };

  useEffect(() => {
    if (!selectedPath) {
      setSidecarView(null);
      setSidecarError(null);
      setAnalyzeNotes([]);
      return;
    }
    void loadSidecar(selectedPath);
    // Only reload when a different song is selected; explicit actions reload directly.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedPath]);

  const verifyStock = async (refresh: boolean) => {
    if (!boot.config.gameDir) {
      onToast('error', 'Set a game folder in Settings before verifying stock.');
      return;
    }
    setVerifyRunning(true);
    setStockProgress('Resolving stock audio configuration…');
    try {
      const status = await api.verifyStock({ refresh });
      const summary = status.summary;
      if (summary) {
        onToast(
          'success',
          `Stock verified: ${summary.nativeSlotVerifiedCount} native slots verified, ${summary.nativeMemberCount} native members, ${summary.catalogOnlyCount} catalog only, ${summary.unmatchedCatalogRowCount} unmatched catalog rows.`,
        );
      } else {
        onToast('success', 'Stock verification complete.');
      }
      setReloadTick((tick) => tick + 1);
      await onRefreshBootstrap();
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setVerifyRunning(false);
      setStockProgress(null);
    }
  };

  const importSources = async (sources: string[], talkAllowed = allowTalk) => {
    if (!selectedFolder || sources.length === 0) return;
    if (view?.station.kind === 'talk' && !talkAllowed) {
      onToast(
        'error',
        'Talk station imports are disabled unless you enable the experimental checkbox.',
      );
      return;
    }
    setImporting(true);
    setImportError(null);
    setImportResult(null);
    try {
      const result = await api.importAudio({
        station: selectedFolder,
        sources,
        allowTalk: talkAllowed,
      });
      setImportResult(result);
      if (result.imported.length === 0 && result.errors.length > 0) {
        setImportError(result.errors[0]?.reason ?? 'Import failed.');
        onToast('error', result.errors[0]?.reason ?? 'Import failed.');
      } else {
        onToast(
          'success',
          `Imported ${result.imported.length} file(s) into ${
            result.station?.name ?? selectedFolder
          }${result.skipped.length ? ` · ${result.skipped.length} skipped` : ''}.`,
        );
      }
      setReloadTick((tick) => tick + 1);
    } catch (err) {
      const message = errorMessage(err);
      setImportError(message);
      onToast('error', message);
    } finally {
      setImporting(false);
    }
  };

  const dropHandlerRef = useRef<(paths: string[]) => void>(() => undefined);
  dropHandlerRef.current = (paths: string[]) => {
    if (importing) return;
    void importSources(paths);
  };

  useEffect(() => {
    let cancelled = false;
    let dispose: (() => void) | null = null;
    listenDragDrop(setDragActive, (paths) => dropHandlerRef.current(paths))
      .then((unlisten) => {
        if (!unlisten) return;
        if (cancelled) unlisten();
        else dispose = unlisten;
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
      if (dispose) dispose();
    };
  }, []);

  const addFiles = async () => {
    try {
      const files = await pickFiles(
        'Add music files',
        [{ name: 'Audio', extensions: AUDIO_EXTENSIONS }],
        boot.config.sourceDir,
      );
      if (files.length > 0) await importSources(files);
    } catch (err) {
      onToast('error', errorMessage(err));
    }
  };

  const addFolder = async () => {
    try {
      const folder = await pickDirectory('Add music folder', boot.config.sourceDir);
      if (folder) await importSources([folder]);
    } catch (err) {
      onToast('error', errorMessage(err));
    }
  };

  const saveMeta = async () => {
    if (!selectedPath) return;
    setSavingMeta(true);
    try {
      const edit = await api.patchSongMeta(selectedPath, {
        title: metaTitle.trim(),
        artist: metaArtist.trim(),
        album: metaAlbum.trim(),
      });
      onToast('success', edit.created ? 'Sidecar created and metadata saved.' : 'Metadata saved.');
      setReloadTick((tick) => tick + 1);
      await loadSidecar(selectedPath);
      await onRefreshBootstrap();
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setSavingMeta(false);
    }
  };

  const saveJson = async () => {
    if (!selectedPath) return;
    let parsed: unknown;
    try {
      parsed = JSON.parse(jsonText);
    } catch (err) {
      setJsonError(`Invalid JSON: ${errorMessage(err)}`);
      return;
    }
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
      setJsonError('Sidecar JSON must be an object.');
      return;
    }
    setSavingJson(true);
    setJsonError(null);
    try {
      const edit = await api.saveSongSidecar(selectedPath, parsed);
      onToast('success', edit.created ? 'Sidecar created.' : 'Sidecar saved.');
      setReloadTick((tick) => tick + 1);
      await loadSidecar(selectedPath);
      await onRefreshBootstrap();
    } catch (err) {
      setJsonError(errorMessage(err));
    } finally {
      setSavingJson(false);
    }
  };

  const formatJson = () => {
    try {
      const parsed = JSON.parse(jsonText);
      setJsonText(JSON.stringify(parsed, null, 2));
      setJsonError(null);
    } catch (err) {
      setJsonError(`Invalid JSON: ${errorMessage(err)}`);
    }
  };

  const analyzeSong = async () => {
    if (!selectedPath) return;
    setAnalyzing(true);
    setAnalyzeNotes([]);
    try {
      const result = await api.analyzeSong(selectedPath);
      setAnalyzeNotes(result.notes ?? []);
      onToast(
        'success',
        `Analyzed ${basename(result.audioPath)}: ${result.bpm.toFixed(1)} BPM, ${formatDuration(
          result.durationS,
        )}.`,
      );
      setReloadTick((tick) => tick + 1);
      await loadSidecar(selectedPath);
      await onRefreshBootstrap();
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setAnalyzing(false);
    }
  };

  const removeSelected = async () => {
    if (!selectedPath) return;
    setRemoving(true);
    try {
      const outcome = await api.removeSong(selectedPath);
      onToast(
        'success',
        outcome.trashDir
          ? `Moved to trash: ${outcome.trashDir}`
          : `Removed ${outcome.song}.`,
      );
      setConfirmRemove(false);
      setSelectedPath(null);
      setSidecarView(null);
      setReloadTick((tick) => tick + 1);
      await onRefreshBootstrap();
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setRemoving(false);
    }
  };

  const bulkRemoveSelected = async () => {
    const paths = Array.from(selectedPaths);
    if (paths.length === 0) return;
    setBulkBusy(true);
    try {
      const outcome = await api.removeSongs(paths);
      if (outcome.removedSongs > 0) {
        const trash = outcome.trashDirs[0];
        onToast(
          'success',
          trash
            ? `Moved ${outcome.removedSongs} song${outcome.removedSongs === 1 ? '' : 's'} to trash: ${trash}`
            : `Removed ${outcome.removedSongs} referenced song${outcome.removedSongs === 1 ? '' : 's'} from the library.`,
        );
      }
      if (outcome.errors.length > 0) {
        const first = outcome.errors[0];
        onToast(
          'error',
          `${outcome.errors.length} failed: ${first.path}: ${first.error}`,
        );
      }
      setConfirmBulk(null);
      setSelectedPaths(new Set());
      if (selectedPath && paths.includes(selectedPath)) {
        setSelectedPath(null);
        setSidecarView(null);
      }
      setReloadTick((tick) => tick + 1);
      await onRefreshBootstrap();
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setBulkBusy(false);
    }
  };

  const bulkDeleteMetaSelected = async () => {
    const paths = Array.from(selectedPaths);
    if (paths.length === 0) return;
    setBulkBusy(true);
    try {
      const outcome = await api.deleteSongMeta(paths);
      if (outcome.clearedSongs > 0 || outcome.removedFiles.length > 0) {
        onToast(
          'success',
          `Deleted metadata for ${outcome.clearedSongs} song${
            outcome.clearedSongs === 1 ? '' : 's'
          } (${outcome.removedFiles.length} file${
            outcome.removedFiles.length === 1 ? '' : 's'
          }). Audio kept; next analyze/build regenerates it.`,
        );
      } else if (outcome.missing > 0 && outcome.errors.length === 0) {
        onToast('info', 'No sidecar metadata files were found for the selected songs.');
      }
      if (outcome.errors.length > 0) {
        const first = outcome.errors[0];
        onToast('error', `${outcome.errors.length} failed: ${first.path}: ${first.error}`);
      }
      setConfirmBulk(null);
      setSelectedPaths(new Set());
      setReloadTick((tick) => tick + 1);
      if (selectedPath && paths.includes(selectedPath)) {
        await loadSidecar(selectedPath);
      }
      await onRefreshBootstrap();
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setBulkBusy(false);
    }
  };

  if (!boot.config.sourceDir) {
    return (
      <div className="page">
        <EmptyState
          title="No music library configured"
          actions={
            <button type="button" className="btn primary" onClick={() => onNavigate('settings')}>
              Open Settings
            </button>
          }
        >
          Choose a library folder in Settings (or complete setup) to browse stations and import
          custom songs. Stock catalog metadata is still available once a library folder exists.
        </EmptyState>
      </div>
    );
  }

  const stockSummary = boot.stock.summary;
  const customCount = view?.customRows.length ?? 0;
  const stockCount = view?.stockRows.length ?? 0;
  const visibleStockCount = showUnknownNative ? stockCount : stockCount - unknownNativeCount;
  const allCount = visibleStockCount + customCount;

  return (
    <div className="page library-page">
      <aside className="library-sidebar card">
        <div className="sidebar-head">
          <div>
            <h2>Stations</h2>
            <p className="muted small">{stations.length} stations</p>
          </div>
          {scanLoading ? <Spinner /> : null}
        </div>
        <input
          className="search-input"
          type="search"
          placeholder="Search stations…"
          value={sidebarSearch}
          onChange={(event) => setSidebarSearch(event.target.value)}
        />
        <div className="sidebar-list">
          {scanError ? (
            <Banner tone="error" title="Library scan failed">
              {scanError}
            </Banner>
          ) : null}
          {groupedStations.map((group) => (
            <div key={group.label} className="station-group">
              <div className="station-group-title">
                <span>{group.label}</span>
                <span className="count-pill">{group.items.length}</span>
              </div>
              {group.items.map((station) => (
                <button
                  key={station.folder}
                  type="button"
                  className={`station-item ${
                    station.folder === selectedFolder ? 'active' : ''
                  } ${station.customCount > 0 ? 'has-custom' : ''}`}
                  onClick={() => selectStation(station.folder)}
                >
                  <div className="station-item-top">
                    <span className="station-name">{station.name}</span>
                    <span className="station-item-badges">
                      {station.customCount > 0 ? (
                        <span
                          className="custom-pill"
                          title={`${station.customCount} custom song${
                            station.customCount === 1 ? '' : 's'
                          } added`}
                        >
                          {station.customCount} custom
                        </span>
                      ) : null}
                      <span
                        className={`kind-dot kind-${station.kind}`}
                        title={titleCaseKind(station.kind)}
                      />
                    </span>
                  </div>
                  <div className="station-item-meta">
                    <span className="mono tiny">{station.folder}</span>
                  </div>
                  <div className="station-item-counts">
                    <span>{station.stockCount} stock</span>
                    {station.customCount === 0 ? <span>0 custom</span> : null}
                    {station.kind === 'talk' ? <span className="warn-text">talk</span> : null}
                    {station.kind === 'premixed' ? <span className="warn-text">premixed</span> : null}
                  </div>
                </button>
              ))}
            </div>
          ))}
          {!scanLoading && groupedStations.length === 0 ? (
            <p className="muted small">No stations match that search.</p>
          ) : null}
        </div>
        <div className="sidebar-foot">
          <span className="small muted break">{boot.config.sourceDir}</span>
          <button
            type="button"
            className="btn small ghost"
            onClick={() => void onRefreshBootstrap()}
          >
            Refresh
          </button>
        </div>
      </aside>

      <main className="library-main card">
        {dragActive ? (
          <div className="drop-overlay">
            <div>Drop audio files to import into {view?.station.name ?? 'the selected station'}</div>
          </div>
        ) : null}

        <div className="library-header">
          <div className="library-title-row">
            <div>
              <div className="title-row">
                <h1>{view?.station.name ?? 'Select a station'}</h1>
                {view ? (
                  <span className={`kind-badge kind-${view.station.kind}`}>
                    {titleCaseKind(view.station.kind)}
                  </span>
                ) : null}
                {view?.station.hash ? (
                  <span className="chip mono">{view.station.hash}</span>
                ) : null}
              </div>
              <div className="muted small">
                {view?.station.folder ? (
                  <>
                    <span className="mono">{view.station.folder}</span>
                    {view.station.namespace ? ` · ${view.station.namespace}` : ''}
                  </>
                ) : (
                  'Choose a station from the sidebar.'
                )}
              </div>
            </div>
            <div className="library-header-actions">
              <button
                type="button"
                className="btn"
                onClick={() => void verifyStock(Boolean(boot.stock.verified))}
                disabled={verifyRunning}
              >
                {verifyRunning ? (
                  <Spinner label="Verifying…" />
                ) : boot.stock.verified ? (
                  'Refresh stock verification'
                ) : (
                  'Verify stock'
                )}
              </button>
            </div>
          </div>

          <div className="stock-bar">
            {boot.stock.verified && stockSummary ? (
              <>
                <span className="badge green">Stock verified</span>
                <span className="small muted">
                  {formatDate(boot.stock.generatedAt)} · {stockSummary.nativeSlotVerifiedCount}{' '}
                  verified slots · {stockSummary.nativeMemberCount} native members ·{' '}
                  {stockSummary.publicCreditCount} public credits · {stockSummary.catalogOnlyCount}{' '}
                  catalog only · {stockSummary.nativeUnknownCount} unknown native
                </span>
              </>
            ) : (
              <>
                <span className="badge slate">Catalog only</span>
                <span className="small muted">
                  Stock resources are not verified yet. Showing embedded catalog metadata.
                </span>
              </>
            )}
            {stockProgress ? <span className="small accent">{stockProgress}</span> : null}
            {!boot.config.gameDir ? (
              <span className="small warn-text">
                Set a game folder in Settings to verify stock.
              </span>
            ) : null}
          </div>

          <details className="provenance-help">
            <summary>What do the stock labels mean?</summary>
            <div className="provenance-help-grid">
              <div>
                <span className="badge green">Native slot verified</span>
                <span className="small muted">{PROVENANCE_HELP.NativeSlotVerified}</span>
              </div>
              <div>
                <span className="badge teal">Native member</span>
                <span className="small muted">{PROVENANCE_HELP.NativeMember}</span>
              </div>
              <div>
                <span className="badge indigo">Public credit</span>
                <span className="small muted">{PROVENANCE_HELP.PublicCredit}</span>
              </div>
              <div>
                <span className="badge slate">Catalog only</span>
                <span className="small muted">{PROVENANCE_HELP.CatalogOnly}</span>
              </div>
              <div>
                <span className="badge amber">Unknown native</span>
                <span className="small muted">{PROVENANCE_HELP.NativeUnknown}</span>
              </div>
              <div className="span-2 small muted">
                <strong>station member</strong>: the catalog research lists this recording in the
                station&apos;s membership set. Evidence labels such as{' '}
                <span className="mono">AWC filename · AWC name hash · native leaf name</span> show
                how a catalog credit was matched to a local stock record.
              </div>
            </div>
          </details>

          {view?.stockNote ? (
            <Banner tone="warning">{view.stockNote}</Banner>
          ) : null}
          {view && view.station.warnings.length > 0 ? (
            <div className="warning-stack">
              {view.station.warnings.map((warning) => (
                <Banner key={warning} tone={view.station.kind === 'talk' ? 'error' : 'warning'}>
                  {warning}
                  {view.station.kind === 'talk' ? (
                    <label className="inline-check">
                      <input
                        type="checkbox"
                        checked={allowTalk}
                        onChange={(event) => setAllowTalk(event.target.checked)}
                      />
                      Allow experimental import/build for this talk station
                    </label>
                  ) : null}
                </Banner>
              ))}
            </div>
          ) : null}
        </div>

        <div className="library-toolbar">
          <div className="segmented">
            <button
              type="button"
              className={filter === 'all' ? 'active' : ''}
              onClick={() => setFilter('all')}
            >
              All <span className="count-pill">{allCount}</span>
            </button>
            <button
              type="button"
              className={filter === 'stock' ? 'active' : ''}
              onClick={() => setFilter('stock')}
            >
              Stock <span className="count-pill">{visibleStockCount}</span>
            </button>
            <button
              type="button"
              className={filter === 'custom' ? 'active' : ''}
              onClick={() => setFilter('custom')}
            >
              Custom <span className="count-pill">{customCount}</span>
            </button>
          </div>
          <input
            className="search-input table-search"
            type="search"
            placeholder="Filter by title, artist, source or status…"
            value={tableSearch}
            onChange={(event) => setTableSearch(event.target.value)}
          />
          {unknownNativeCount > 0 ? (
            <label
              className="inline-check small"
              title="Unmatched local station-pool entries (unnamed segments, ads/DJ, or stock songs missing from the catalog)."
            >
              <input
                type="checkbox"
                checked={showUnknownNative}
                onChange={(event) => setShowUnknownNative(event.target.checked)}
              />
              Show unknown native ({unknownNativeCount})
            </label>
          ) : null}
          <div className="row-actions">
            <button
              type="button"
              className="btn primary"
              onClick={() => void addFiles()}
              disabled={importing || !selectedFolder}
            >
              {importing ? <Spinner label="Importing…" /> : 'Add music…'}
            </button>
            <button
              type="button"
              className="btn"
              onClick={() => void addFolder()}
              disabled={importing || !selectedFolder}
            >
              Add folder…
            </button>
          </div>
        </div>

        {selectedPaths.size > 0 ? (
          <div className="bulk-bar">
            <span className="bulk-count">
              <strong>{selectedPaths.size}</strong> custom song
              {selectedPaths.size === 1 ? '' : 's'} selected
            </span>
            <div className="row-actions">
              <button
                type="button"
                className="btn small"
                onClick={() => setConfirmBulk('meta')}
                disabled={bulkBusy}
                title="Delete sidecar metadata only; audio files are kept and metadata is regenerated on analyze/build."
              >
                Delete metadata
              </button>
              <button
                type="button"
                className="btn small danger"
                onClick={() => setConfirmBulk('remove')}
                disabled={bulkBusy}
              >
                Move to trash
              </button>
              <button
                type="button"
                className="btn small ghost"
                onClick={() => setSelectedPaths(new Set())}
                disabled={bulkBusy}
              >
                Clear selection
              </button>
            </div>
          </div>
        ) : null}

        {importError ? (
          <Banner tone="error" title="Import problem">
            {importError}
          </Banner>
        ) : null}

        {importResult ? (
          <div className="import-summary">
            <div className="import-summary-head">
              <strong>
                Last import into {importResult.station?.name ?? selectedFolder}:{' '}
                {importResult.imported.length} added, {importResult.skipped.length} skipped,{' '}
                {importResult.errors.length} error(s)
              </strong>
              <button
                type="button"
                className="btn small ghost"
                onClick={() => setImportResult(null)}
              >
                Dismiss
              </button>
            </div>
            {importResult.warnings.map((warning) => (
              <div key={warning} className="small warn-text">
                {warning}
              </div>
            ))}
            {importResult.imported.map((item) => (
              <div key={item.relativePath} className="small">
                <span className="badge green">added</span> <span className="mono">{item.relativePath}</span>
                {item.renamed ? ' (renamed to avoid overwrite)' : ''}
                {item.sidecar ? ' + sidecar' : ''}
              </div>
            ))}
            {importResult.skipped.map((item, index) => (
              <div key={`skip-${index}`} className="small muted">
                skipped {basename(item.source)}: {item.reason}
              </div>
            ))}
            {importResult.errors.map((item, index) => (
              <div key={`error-${index}`} className="small danger-text">
                error {basename(item.source)}: {item.reason}
              </div>
            ))}
          </div>
        ) : null}

        <div className="library-table-wrap">
          {viewLoading && !view ? (
            <div className="loading-block">
              <Spinner label="Loading station view…" />
            </div>
          ) : viewError ? (
            <Banner tone="error" title="Cannot load station">
              {viewError}
            </Banner>
          ) : (
            <table className="data-table">
              <thead>
                <tr>
                  <th className="select-cell">
                    <input
                      ref={selectAllRef}
                      type="checkbox"
                      aria-label="Select all visible custom songs"
                      title="Select all visible custom songs"
                      checked={
                        visibleCustomPaths.length > 0 &&
                        visibleSelectedCount === visibleCustomPaths.length
                      }
                      disabled={visibleCustomPaths.length === 0}
                      onChange={toggleSelectAll}
                    />
                  </th>
                  {sortHeader('source', 'Source')}
                  {sortHeader('title', 'Title')}
                  {sortHeader('artist', 'Artist')}
                  {sortHeader('duration', 'Duration', 'num')}
                  {sortHeader('status', 'Provenance / status')}
                </tr>
              </thead>
              <tbody>
                {tableRows.map((entry) =>
                  entry.kind === 'stock' ? (
                    <tr key={entry.key} className="stock-row">
                      <td className="select-cell" />
                      <td>
                        <span className="badge slate">Stock</span>
                      </td>
                      <td>
                        <div className="cell-title">{entry.row.title}</div>
                        {entry.row.nativeName || entry.row.awc ? (
                          <div className="cell-sub mono tiny">
                            {entry.row.nativeName ?? entry.row.awc}
                            {entry.row.inStationMembers ? ' · station member' : ''}
                          </div>
                        ) : null}
                      </td>
                      <td>{entry.row.artist}</td>
                      <td className="num">
                        {entry.row.durationS != null ? (
                          formatDuration(entry.row.durationS)
                        ) : (
                          <span
                            className="muted"
                            title="No duration known: no matching local native record was found."
                          >
                            —
                          </span>
                        )}
                      </td>
                      <td>
                        <span
                          className={provenanceClass(entry.row.provenance)}
                          title={[PROVENANCE_HELP[entry.row.provenance], entry.row.note]
                            .filter(Boolean)
                            .join(' ')}
                        >
                          {entry.row.provenanceLabel}
                        </span>
                        {entry.row.matchBasis.length > 0 ? (
                          <div
                            className="cell-sub tiny mono muted evidence-line"
                            title={[
                              entry.row.matchBasis
                                .map((item) => MATCH_BASIS_LABELS[item] ?? item)
                                .join(' · '),
                              'Evidence used to match this entry to a local native record',
                            ]
                              .filter(Boolean)
                              .join(' — ')}
                          >
                            {formatMatchEvidence(entry.row).join(' · ')}
                          </div>
                        ) : null}
                      </td>
                    </tr>
                  ) : (
                    <tr
                      key={entry.key}
                      className={`custom-row clickable ${
                        entry.song.relativePath === selectedPath ? 'selected' : ''
                      } ${selectedPaths.has(entry.song.relativePath) ? 'checked-row' : ''}`}
                      onClick={() => setSelectedPath(entry.song.relativePath)}
                      onKeyDown={(event) => {
                        if (event.target !== event.currentTarget) return;
                        if (event.key === 'Enter' || event.key === ' ') {
                          event.preventDefault();
                          setSelectedPath(entry.song.relativePath);
                        }
                      }}
                      tabIndex={0}
                      role="button"
                    >
                      <td
                        className="select-cell"
                        onClick={(event) => event.stopPropagation()}
                        onKeyDown={(event) => event.stopPropagation()}
                      >
                        <input
                          type="checkbox"
                          aria-label={`Select ${songTitle(entry.song)}`}
                          checked={selectedPaths.has(entry.song.relativePath)}
                          onChange={() => toggleSongSelected(entry.song.relativePath)}
                        />
                      </td>
                      <td>
                        <span className="badge teal">Custom</span>
                      </td>
                      <td>
                        <div className="cell-title">{songTitle(entry.song)}</div>
                        <div className="cell-sub mono tiny">{entry.song.filename}</div>
                      </td>
                      <td>{songArtist(entry.song)}</td>
                      <td className="num">{formatDuration(songDuration(entry.song))}</td>
                      <td>
                        <span className={songStatusClass(entry.song.status)}>
                          {songStatusLabel(entry.song.status)}
                        </span>
                        {entry.song.warnings.length > 0 ? (
                          <div className="cell-sub tiny warn-text">
                            {entry.song.warnings.join(' · ')}
                          </div>
                        ) : null}
                        {entry.song.statusDetail && entry.song.status !== 'error' ? (
                          <div className="cell-sub tiny muted">{entry.song.statusDetail}</div>
                        ) : null}
                        {entry.song.statusDetail && entry.song.status === 'error' ? (
                          <div className="cell-sub tiny danger-text">{entry.song.statusDetail}</div>
                        ) : null}
                      </td>
                    </tr>
                  ),
                )}
                {tableRows.length === 0 ? (
                  <tr>
                    <td colSpan={6}>
                      <div className="table-empty">
                        {view && view.stockRows.length === 0 && view.customRows.length === 0 ? (
                          <>
                            <p>This station has no stock rows or custom songs yet.</p>
                            <p className="muted small">
                              Drag audio files here or use “Add music…” to reference them for{' '}
                              <span className="mono">{view.station.folder}</span>. Original files
                              stay in place and are never moved or overwritten.
                            </p>
                          </>
                        ) : unknownNativeCount > 0 && !showUnknownNative && filter !== 'custom' ? (
                          <>
                            <p>No listed stock rows match the current view.</p>
                            <p className="muted small">
                              {unknownNativeCount} unknown native pool entries are hidden; enable
                              “Show unknown native” to inspect them.
                            </p>
                          </>
                        ) : (
                          <p>No rows match the current filter.</p>
                        )}
                      </div>
                    </td>
                  </tr>
                ) : null}
              </tbody>
            </table>
          )}
        </div>

        {selectedPath ? (
          <div
            className="modal-backdrop"
            role="presentation"
            onMouseDown={() => setSelectedPath(null)}
          >
            <aside
              className="modal song-modal"
              role="dialog"
              aria-modal="true"
              aria-label="Song details"
              onMouseDown={(event) => event.stopPropagation()}
            >
              <div className="drawer-head">
                <div>
                  <h2>{selectedSong ? songTitle(selectedSong) : basename(selectedPath)}</h2>
                  <div className="mono tiny muted break">{selectedPath}</div>
                </div>
                <button
                  type="button"
                  className="btn small ghost"
                  onClick={() => setSelectedPath(null)}
                >
                  Close
                </button>
              </div>
              <div className="drawer-body">
                {selectedSong ? (
                  <div className="song-facts">
                    <div>
                      <span className="meta-label">Status</span>
                      <span className={songStatusClass(selectedSong.status)}>
                        {songStatusLabel(selectedSong.status)}
                      </span>
                    </div>
                    <div>
                      <span className="meta-label">File</span>
                      <span>{formatBytes(selectedSong.size)}</span>
                    </div>
                    <div>
                      <span className="meta-label">Modified</span>
                      <span>
                        {selectedSong.modifiedNs != null
                          ? new Date(selectedSong.modifiedNs / 1_000_000).toLocaleString()
                          : '—'}
                      </span>
                    </div>
                    <div>
                      <span className="meta-label">Leaf name</span>
                      <span className="mono small">{selectedSong.leaf}</span>
                    </div>
                  </div>
                ) : null}

                {sidecarLoading ? (
                  <Spinner label="Reading sidecar…" />
                ) : sidecarError ? (
                  <Banner tone="error" title="Sidecar could not be read">
                    <p>{sidecarError}</p>
                    <p className="small muted">
                      You can still run Re-analyze to replace an invalid sidecar with fresh
                      analysis output.
                    </p>
                  </Banner>
                ) : (
                  <>
                    <div className="sidecar-status">
                      {sidecarView?.exists ? (
                        <>
                          <span
                            className={
                              selectedSong?.sidecar && !selectedSong.sidecar.valid
                                ? 'badge red'
                                : selectedSong?.sidecar?.minimal
                                  ? 'badge amber'
                                  : selectedSong?.sidecar?.hasAnalysis
                                    ? 'badge green'
                                    : 'badge slate'
                            }
                          >
                            {selectedSong?.sidecar?.minimal
                              ? 'Minimal sidecar'
                              : selectedSong?.sidecar?.hasAnalysis
                                ? 'Analysis present'
                                : 'Sidecar present'}
                          </span>
                          {selectedSong?.sidecar?.bpm != null ? (
                            <span className="small muted">
                              {selectedSong.sidecar.bpm.toFixed(1)} BPM
                            </span>
                          ) : null}
                        </>
                      ) : (
                        <span className="badge slate">No sidecar yet</span>
                      )}
                      <span className="mono tiny muted break">{sidecarView?.sidecarPath ?? ''}</span>
                    </div>

                    {sidecarView?.exists && sidecarMeta ? (
                      <section className="drawer-section">
                        <h3>Sidecar metadata</h3>
                        <div className="song-facts sidecar-facts">
                          <div>
                            <span className="meta-label">Title</span>
                            <span>{sidecarMeta.title ?? '—'}</span>
                          </div>
                          <div>
                            <span className="meta-label">Artist</span>
                            <span>{sidecarMeta.artist ?? '—'}</span>
                          </div>
                          <div>
                            <span className="meta-label">Album</span>
                            <span>{sidecarMeta.album || '—'}</span>
                          </div>
                          <div>
                            <span className="meta-label">Duration</span>
                            <span>
                              {formatDuration(
                                sidecarMeta.durationMs != null
                                  ? durationSecondsFromMs(sidecarMeta.durationMs)
                                  : null,
                              )}
                            </span>
                          </div>
                          <div>
                            <span className="meta-label">BPM</span>
                            <span>{sidecarMeta.bpm != null ? sidecarMeta.bpm.toFixed(1) : '—'}</span>
                          </div>
                          <div>
                            <span className="meta-label">Beat sections</span>
                            <span>{sidecarMeta.beatSections ?? '—'}</span>
                          </div>
                          <div>
                            <span className="meta-label">Energy events</span>
                            <span>{sidecarMeta.energy ?? '—'}</span>
                          </div>
                          <div>
                            <span className="meta-label">Intro / Outro</span>
                            <span>
                              {sidecarMeta.intro != null ? `${sidecarMeta.intro.toFixed(2)}s` : '—'}
                              {' / '}
                              {sidecarMeta.outro != null ? `${sidecarMeta.outro.toFixed(2)}s` : '—'}
                            </span>
                          </div>
                          <div>
                            <span className="meta-label">DJ markers</span>
                            <span>{sidecarMeta.djCount ?? '—'}</span>
                          </div>
                          {sidecarMeta.source ? (
                            <div className="span-2">
                              <span className="meta-label">Source tag</span>
                              <span className="mono small break">{sidecarMeta.source}</span>
                            </div>
                          ) : null}
                        </div>
                      </section>
                    ) : null}

                    <section className="drawer-section">
                      <h3>Metadata</h3>
                      <label className="field">
                        <span>Title</span>
                        <input
                          type="text"
                          value={metaTitle}
                          onChange={(event) => setMetaTitle(event.target.value)}
                        />
                      </label>
                      <label className="field">
                        <span>Artist</span>
                        <input
                          type="text"
                          value={metaArtist}
                          onChange={(event) => setMetaArtist(event.target.value)}
                        />
                      </label>
                      <label className="field">
                        <span>Album</span>
                        <input
                          type="text"
                          value={metaAlbum}
                          onChange={(event) => setMetaAlbum(event.target.value)}
                        />
                      </label>
                      <div className="row-actions">
                        <button
                          type="button"
                          className="btn primary"
                          onClick={() => void saveMeta()}
                          disabled={savingMeta || sidecarLoading}
                        >
                          {savingMeta ? <Spinner label="Saving…" /> : 'Save metadata'}
                        </button>
                        <button
                          type="button"
                          className="btn"
                          onClick={() => void loadSidecar(selectedPath)}
                          disabled={sidecarLoading}
                        >
                          Reload sidecar
                        </button>
                      </div>
                    </section>

                    <section className="drawer-section">
                      <div className="section-inline-head">
                        <h3>Sidecar JSON</h3>
                        <button type="button" className="btn small ghost" onClick={formatJson}>
                          Format
                        </button>
                      </div>
                      <textarea
                        className="json-editor mono"
                        spellCheck={false}
                        rows={14}
                        value={jsonText}
                        onChange={(event) => setJsonText(event.target.value)}
                      />
                      {jsonError ? <div className="inline-error">{jsonError}</div> : null}
                      <div className="row-actions">
                        <button
                          type="button"
                          className="btn primary"
                          onClick={() => void saveJson()}
                          disabled={savingJson || !jsonText.trim()}
                        >
                          {savingJson ? <Spinner label="Validating…" /> : 'Save JSON'}
                        </button>
                        <button
                          type="button"
                          className="btn"
                          onClick={() => void loadSidecar(selectedPath)}
                          disabled={savingJson}
                        >
                          Discard changes
                        </button>
                      </div>
                      <p className="muted tiny">
                        JSON is validated through the song metadata schema before writing; unknown
                        fields are preserved.
                      </p>
                    </section>

                    <section className="drawer-section">
                      <h3>Analysis</h3>
                      <div className="row-actions">
                        <button
                          type="button"
                          className="btn"
                          onClick={() => void analyzeSong()}
                          disabled={analyzing}
                        >
                          {analyzing ? <Spinner label="Analyzing…" /> : 'Re-analyze song'}
                        </button>
                        <button
                          type="button"
                          className="btn danger ghost"
                          onClick={() => setConfirmRemove(true)}
                          disabled={removing}
                        >
                          Remove song…
                        </button>
                      </div>
                      <p className="muted tiny">
                        Re-analyze decodes with FFmpeg, refreshes BPM/beat/energy markers in the
                        sidecar and keeps your title, artist and album edits.
                      </p>
                      {analyzeNotes.length > 0 ? (
                        <div className="analysis-notes">
                          <strong className="small">Analyzer notes</strong>
                          <ul>
                            {analyzeNotes.map((note, index) => (
                              <li key={index} className="small muted">
                                {note}
                              </li>
                            ))}
                          </ul>
                        </div>
                      ) : null}
                    </section>
                  </>
                )}
              </div>
            </aside>
          </div>
        ) : null}

        <ConfirmDialog
          open={confirmBulk === 'remove'}
          title={`Move ${selectedPaths.size} song${
            selectedPaths.size === 1 ? '' : 's'
          } to trash?`}
          confirmLabel="Move to trash"
          danger
          busy={bulkBusy}
          onCancel={() => setConfirmBulk(null)}
          onConfirm={() => void bulkRemoveSelected()}
        >
          <p>
            The selected custom song files and their metadata sidecars will be moved to the data
            folder&apos;s trash. Nothing is permanently deleted.
          </p>
          <ul className="bulk-confirm-list">
            {Array.from(selectedPaths).map((path) => (
              <li key={path} className="mono small">
                {path}
              </li>
            ))}
          </ul>
        </ConfirmDialog>

        <ConfirmDialog
          open={confirmBulk === 'meta'}
          title={`Delete metadata for ${selectedPaths.size} song${
            selectedPaths.size === 1 ? '' : 's'
          }?`}
          confirmLabel="Delete metadata"
          danger
          busy={bulkBusy}
          onCancel={() => setConfirmBulk(null)}
          onConfirm={() => void bulkDeleteMetaSelected()}
        >
          <p>
            Only the metadata sidecar files are removed. Audio files are kept; the next analyze or
            build run will regenerate their metadata.
          </p>
          <ul className="bulk-confirm-list">
            {Array.from(selectedPaths).map((path) => (
              <li key={path} className="mono small">
                {path}
              </li>
            ))}
          </ul>
        </ConfirmDialog>

        <ConfirmDialog
          open={confirmRemove}
          title="Remove this song from the library?"
          confirmLabel="Move to trash"
          danger
          busy={removing}
          onCancel={() => setConfirmRemove(false)}
          onConfirm={() => void removeSelected()}
        >
          <p>
            <span className="mono">{selectedPath}</span> will be removed from the library. Managed
            files move to the data folder&apos;s trash; imported source references are detached
            only and original files are never deleted.
          </p>
        </ConfirmDialog>
      </main>

    </div>
  );
}
