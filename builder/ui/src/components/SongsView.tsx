import { useEffect, useMemo, useRef, useState } from 'react';
import {
  AUDIO_EXTENSIONS,
  api,
  errorMessage,
  listenDragDrop,
  pickDirectory,
  pickFiles,
} from '../api';
import type {
  AppTab,
  BootstrapInfo,
  ImportResult,
  LibrarySnapshot,
  LibrarySong,
} from '../types';
import {
  basename,
  durationSecondsFromMs,
  formatDuration,
  kindOrder,
  songStatusClass,
  songStatusLabel,
  stemFromFilename,
} from '../utils';
import { Banner, ConfirmDialog, EmptyState, Spinner } from './ui';
import { StockSharingPanel } from './StockSharingPanel';

type ToastKind = 'success' | 'error' | 'info';
type SortKey = 'title' | 'artist' | 'duration' | 'stations' | 'status';
type SortDir = 'asc' | 'desc';
type SongFilter = 'all' | 'assigned' | 'unassigned';

interface SongsViewProps {
  boot: BootstrapInfo;
  onNavigate: (tab: AppTab) => void;
  onRefreshBootstrap: () => Promise<void>;
  onToast: (kind: ToastKind, message: string) => void;
}

interface StationOption {
  folder: string;
  name: string;
  kind: string;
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

export function SongsView({
  boot,
  onNavigate,
  onRefreshBootstrap,
  onToast,
}: SongsViewProps) {
  const [mode, setMode] = useState<'library' | 'stock'>('library');
  const [snapshot, setSnapshot] = useState<LibrarySnapshot | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [reloadTick, setReloadTick] = useState(0);
  const [search, setSearch] = useState('');
  const [filter, setFilter] = useState<SongFilter>('all');
  const [sortKey, setSortKey] = useState<SortKey>('title');
  const [sortDir, setSortDir] = useState<SortDir>('asc');
  const [selectedPaths, setSelectedPaths] = useState<Set<string>>(() => new Set());
  const [bulkStation, setBulkStation] = useState('');
  const [bulkBusy, setBulkBusy] = useState(false);
  const [confirmBulk, setConfirmBulk] = useState<'remove' | 'meta' | 'clear' | null>(null);
  const [editingSong, setEditingSong] = useState<LibrarySong | null>(null);
  const [editStations, setEditStations] = useState<Set<string>>(() => new Set());
  const [editBusy, setEditBusy] = useState(false);
  const [importing, setImporting] = useState(false);
  const [importResult, setImportResult] = useState<ImportResult | null>(null);
  const [importError, setImportError] = useState<string | null>(null);
  const [dragActive, setDragActive] = useState(false);
  const selectAllRef = useRef<HTMLInputElement | null>(null);

  const stationOptions = useMemo<StationOption[]>(() => {
    const byFolder = new Map<string, StationOption>();
    for (const station of boot.catalog) {
      if (!station.folder || !station.hash || !station.namespace) continue;
      byFolder.set(station.folder, {
        folder: station.folder,
        name: station.name,
        kind: station.kind,
      });
    }
    for (const station of snapshot?.stations ?? []) {
      if (!byFolder.has(station.folder)) {
        byFolder.set(station.folder, {
          folder: station.folder,
          name: station.name,
          kind: station.kind,
        });
      }
    }
    return Array.from(byFolder.values()).sort((a, b) => {
      const order = kindOrder(a.kind) - kindOrder(b.kind);
      return order !== 0 ? order : a.name.localeCompare(b.name);
    });
  }, [boot.catalog, snapshot]);

  const stationNames = useMemo(() => {
    const names = new Map<string, string>();
    for (const station of stationOptions) names.set(station.folder, station.name);
    return names;
  }, [stationOptions]);

  useEffect(() => {
    let cancelled = false;
    if (!boot.config.sourceDir) {
      setSnapshot(null);
      setError(null);
      setLoading(false);
      return;
    }
    setLoading(true);
    api
      .scanLibrary()
      .then((result) => {
        if (cancelled) return;
        setSnapshot(result);
        setError(null);
      })
      .catch((err) => {
        if (cancelled) return;
        setError(errorMessage(err));
        setSnapshot(null);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [boot.config.sourceDir, reloadTick]);

  const allSongs = snapshot?.songs ?? [];

  useEffect(() => {
    const valid = new Set(allSongs.map((song) => song.relativePath));
    setSelectedPaths((previous) => {
      if (previous.size === 0) return previous;
      const next = new Set(Array.from(previous).filter((path) => valid.has(path)));
      return next.size === previous.size ? previous : next;
    });
  }, [allSongs]);

  const counts = useMemo(() => {
    let assigned = 0;
    for (const song of allSongs) if (song.stations.length > 0) assigned += 1;
    return {
      all: allSongs.length,
      assigned,
      unassigned: allSongs.length - assigned,
    };
  }, [allSongs]);

  const filteredSongs = useMemo(() => {
    const query = search.trim().toLowerCase();
    return allSongs.filter((song) => {
      if (filter === 'assigned' && song.stations.length === 0) return false;
      if (filter === 'unassigned' && song.stations.length > 0) return false;
      if (!query) return true;
      const stationText = song.stations
        .map((folder) => `${folder} ${stationNames.get(folder) ?? ''}`)
        .join(' ');
      return [
        songTitle(song),
        songArtist(song),
        song.filename,
        song.relativePath,
        stationText,
        songStatusLabel(song.status),
      ].some((text) => text.toLowerCase().includes(query));
    });
  }, [allSongs, filter, search, stationNames]);

  const sortedSongs = useMemo(() => {
    const direction = sortDir === 'asc' ? 1 : -1;
    const text = (value: string | null | undefined) => (value ?? '').toLocaleLowerCase();
    const compare = (a: LibrarySong, b: LibrarySong): number => {
      if (sortKey === 'duration') {
        const av = songDuration(a);
        const bv = songDuration(b);
        if (av == null && bv == null) return 0;
        if (av == null) return 1;
        if (bv == null) return -1;
        return (av - bv) * direction;
      }
      let av = '';
      let bv = '';
      if (sortKey === 'title') {
        av = songTitle(a);
        bv = songTitle(b);
      } else if (sortKey === 'artist') {
        av = songArtist(a);
        bv = songArtist(b);
      } else if (sortKey === 'stations') {
        av = a.stations
          .map((folder) => stationNames.get(folder) ?? folder)
          .sort()
          .join(', ');
        bv = b.stations
          .map((folder) => stationNames.get(folder) ?? folder)
          .sort()
          .join(', ');
      } else {
        av = songStatusLabel(a.status);
        bv = songStatusLabel(b.status);
      }
      const result = text(av).localeCompare(text(bv));
      return result !== 0 ? result * direction : 0;
    };
    return filteredSongs
      .map((song, index) => ({ song, index }))
      .sort((a, b) => compare(a.song, b.song) || a.index - b.index)
      .map(({ song }) => song);
  }, [filteredSongs, sortDir, sortKey, stationNames]);

  const visiblePaths = useMemo(
    () => sortedSongs.map((song) => song.relativePath),
    [sortedSongs],
  );
  const visibleSelected = useMemo(
    () => visiblePaths.filter((path) => selectedPaths.has(path)).length,
    [visiblePaths, selectedPaths],
  );

  useEffect(() => {
    if (selectAllRef.current) {
      selectAllRef.current.indeterminate =
        visibleSelected > 0 && visibleSelected < visiblePaths.length;
    }
  }, [visibleSelected, visiblePaths.length]);

  const toggleSelectAll = () => {
    if (visiblePaths.length === 0) return;
    setSelectedPaths((previous) => {
      const next = new Set(previous);
      const allSelected = visiblePaths.every((path) => next.has(path));
      if (allSelected) visiblePaths.forEach((path) => next.delete(path));
      else visiblePaths.forEach((path) => next.add(path));
      return next;
    });
  };

  const toggleSelected = (path: string) => {
    setSelectedPaths((previous) => {
      const next = new Set(previous);
      if (next.has(path)) next.delete(path);
      else next.add(path);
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

  const refresh = async () => {
    setReloadTick((tick) => tick + 1);
    await onRefreshBootstrap();
  };

  const importSources = async (sources: string[]) => {
    if (sources.length === 0) return;
    setImporting(true);
    setImportError(null);
    setImportResult(null);
    try {
      const result = await api.importAudio({ station: '', sources, allowTalk: false });
      setImportResult(result);
      if (result.imported.length === 0 && result.errors.length > 0) {
        const message = result.errors[0]?.reason ?? 'Import failed.';
        setImportError(message);
        onToast('error', message);
      } else {
        onToast(
          'success',
          `Added ${result.imported.length} song${result.imported.length === 1 ? '' : 's'} to the library. Assign them to stations when ready.`,
        );
      }
      await refresh();
    } catch (err) {
      const message = errorMessage(err);
      setImportError(message);
      onToast('error', message);
    } finally {
      setImporting(false);
    }
  };

  const addFiles = async () => {
    try {
      const files = await pickFiles(
        'Add songs',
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
      const folder = await pickDirectory('Add songs from folder', boot.config.sourceDir);
      if (folder) await importSources([folder]);
    } catch (err) {
      onToast('error', errorMessage(err));
    }
  };

  const dropHandlerRef = useRef<(paths: string[]) => void>(() => undefined);
  dropHandlerRef.current = (paths: string[]) => {
    if (!importing) void importSources(paths);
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

  const applyBulkStation = async (add: boolean) => {
    if (!bulkStation || selectedPaths.size === 0) return;
    setBulkBusy(true);
    try {
      const outcome = await api.updateSongAssignments(
        Array.from(selectedPaths),
        bulkStation,
        add,
      );
      const name = stationNames.get(bulkStation) ?? bulkStation;
      if (outcome.updatedSongs > 0) {
        onToast(
          'success',
          `${add ? 'Assigned' : 'Removed'} ${outcome.updatedSongs} song${
            outcome.updatedSongs === 1 ? '' : 's'
          } ${add ? 'to' : 'from'} ${name}.`,
        );
      }
      if (outcome.errors.length > 0) {
        const first = outcome.errors[0];
        onToast('error', `${outcome.errors.length} failed: ${first.path}: ${first.error}`);
      }
      setSelectedPaths(new Set());
      setBulkStation('');
      await refresh();
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setBulkBusy(false);
    }
  };

  const bulkClearAssignments = async () => {
    const paths = Array.from(selectedPaths);
    if (paths.length === 0) return;
    setBulkBusy(true);
    try {
      const outcome = await api.clearSongAssignments(paths);
      if (outcome.updatedSongs > 0) {
        onToast(
          'success',
          `Removed station assignments from ${outcome.updatedSongs} song${
            outcome.updatedSongs === 1 ? '' : 's'
          }.`,
        );
      } else {
        onToast('info', 'Selected songs had no station assignments.');
      }
      if (outcome.errors.length > 0) {
        const first = outcome.errors[0];
        onToast('error', `${outcome.errors.length} failed: ${first.path}: ${first.error}`);
      }
      setConfirmBulk(null);
      setSelectedPaths(new Set());
      setBulkStation('');
      await refresh();
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setBulkBusy(false);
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
        onToast('error', `${outcome.errors.length} failed: ${first.path}: ${first.error}`);
      }
      setConfirmBulk(null);
      setSelectedPaths(new Set());
      await refresh();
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
          }. Audio kept; next analyze/build regenerates it.`,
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
      await refresh();
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setBulkBusy(false);
    }
  };

  const openStationEditor = (song: LibrarySong) => {
    setEditingSong(song);
    setEditStations(new Set(song.stations));
  };

  const toggleEditStation = (folder: string) => {
    setEditStations((previous) => {
      const next = new Set(previous);
      if (next.has(folder)) next.delete(folder);
      else next.add(folder);
      return next;
    });
  };

  const saveStationEditor = async () => {
    if (!editingSong) return;
    setEditBusy(true);
    try {
      const updated = await api.setSongAssignments(
        editingSong.relativePath,
        Array.from(editStations),
      );
      onToast(
        'success',
        updated.length > 0
          ? `Saved ${updated.length} station assignment${updated.length === 1 ? '' : 's'}.`
          : 'Song is now unassigned.',
      );
      setEditingSong(null);
      await refresh();
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setEditBusy(false);
    }
  };

  const removeAllStations = async () => {
    if (!editingSong) return;
    setEditBusy(true);
    try {
      await api.clearSongAssignments([editingSong.relativePath]);
      onToast('success', `${songTitle(editingSong)} is now unassigned.`);
      setEditingSong(null);
      await refresh();
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setEditBusy(false);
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
          Choose a library folder in Settings (or complete setup) to manage songs and assign them
          to stations.
        </EmptyState>
      </div>
    );
  }

  return (
    <div className="page songs-page">
      <div className="songs-mode-bar segmented" role="tablist" aria-label="Songs view">
        <button
          type="button"
          role="tab"
          aria-selected={mode === 'library'}
          className={mode === 'library' ? 'active' : ''}
          onClick={() => setMode('library')}
        >
          My songs <span className="count-pill">{counts.all}</span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={mode === 'stock'}
          className={mode === 'stock' ? 'active' : ''}
          onClick={() => setMode('stock')}
        >
          Stock sharing
        </button>
      </div>

      {mode === 'stock' ? (
        <StockSharingPanel
          boot={boot}
          onRefreshBootstrap={onRefreshBootstrap}
          onToast={onToast}
        />
      ) : (
      <div className="card songs-card">
        <div className="library-header">
          <div className="library-title-row">
            <div>
              <div className="title-row">
                <h1>Songs</h1>
                <span className="badge slate">{counts.all} songs</span>
                <span className="badge teal">{counts.assigned} assigned</span>
                {counts.unassigned > 0 ? (
                  <span className="badge amber">{counts.unassigned} unassigned</span>
                ) : null}
              </div>
              <div className="muted small">
                Songs in <span className="mono">{boot.config.sourceDir}</span> and imported source
                references. Original files stay in place; assign each song to one or more stations.
              </div>
            </div>
            <div className="library-header-actions">
              <button
                type="button"
                className="btn primary"
                onClick={() => void addFiles()}
                disabled={importing}
              >
                {importing ? <Spinner label="Importing…" /> : 'Add songs…'}
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => void addFolder()}
                disabled={importing}
              >
                Add folder…
              </button>
            </div>
          </div>
        </div>

        <div className="library-toolbar">
          <div className="segmented">
            <button
              type="button"
              className={filter === 'all' ? 'active' : ''}
              onClick={() => setFilter('all')}
            >
              All <span className="count-pill">{counts.all}</span>
            </button>
            <button
              type="button"
              className={filter === 'assigned' ? 'active' : ''}
              onClick={() => setFilter('assigned')}
            >
              Assigned <span className="count-pill">{counts.assigned}</span>
            </button>
            <button
              type="button"
              className={filter === 'unassigned' ? 'active' : ''}
              onClick={() => setFilter('unassigned')}
            >
              Unassigned <span className="count-pill">{counts.unassigned}</span>
            </button>
          </div>
          <input
            className="search-input table-search"
            type="search"
            placeholder="Filter by title, artist, filename or station…"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
          />
          {loading ? <Spinner label="Scanning…" /> : null}
          <div className="row-actions">
            <button
              type="button"
              className="btn small"
              onClick={() => setReloadTick((tick) => tick + 1)}
              disabled={loading}
            >
              Rescan
            </button>
          </div>
        </div>

        {selectedPaths.size > 0 ? (
          <div className="bulk-bar assign-bar">
            <span className="bulk-count">
              <strong>{selectedPaths.size}</strong> song
              {selectedPaths.size === 1 ? '' : 's'} selected
            </span>
            <label className="inline-check bulk-station-picker">
              <span className="small muted">Target station</span>
              <select
                value={bulkStation}
                onChange={(event) => setBulkStation(event.target.value)}
                disabled={bulkBusy || stationOptions.length === 0}
                aria-label="Target station"
              >
                <option value="">Choose a station…</option>
                {stationOptions.map((station) => (
                  <option key={station.folder} value={station.folder}>
                    {station.name}
                    {station.kind === 'venue'
                      ? ' (venue)'
                      : station.kind === 'premixed'
                        ? ' (premixed)'
                        : station.kind === 'talk'
                          ? ' (talk)'
                          : ''}
                  </option>
                ))}
              </select>
            </label>
            <div className="row-actions">
              <button
                type="button"
                className="btn small primary"
                onClick={() => void applyBulkStation(true)}
                disabled={bulkBusy || !bulkStation}
                title={
                  bulkStation
                    ? `Assign selected songs to ${stationNames.get(bulkStation) ?? bulkStation}`
                    : 'Choose a target station first'
                }
              >
                Assign
              </button>
              <button
                type="button"
                className="btn small"
                onClick={() => void applyBulkStation(false)}
                disabled={bulkBusy || !bulkStation}
                title={
                  bulkStation
                    ? `Remove selected songs from ${stationNames.get(bulkStation) ?? bulkStation}`
                    : 'Choose a target station first'
                }
              >
                Remove from station
              </button>
              <button
                type="button"
                className="btn small danger ghost"
                onClick={() => setConfirmBulk('clear')}
                disabled={bulkBusy}
              >
                Remove from all stations
              </button>
              <button
                type="button"
                className="btn small"
                onClick={() => setConfirmBulk('meta')}
                disabled={bulkBusy}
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
                Clear
              </button>
            </div>
          </div>
        ) : null}

        {error ? (
          <div className="songs-banner-wrap">
            <Banner tone="error" title="Library scan failed">
              {error}
            </Banner>
          </div>
        ) : null}
        {importError ? (
          <div className="songs-banner-wrap">
            <Banner tone="error" title="Import problem">
              {importError}
            </Banner>
          </div>
        ) : null}
        {importResult ? (
          <div className="import-summary">
            <div className="import-summary-head">
              <strong>
                Last add: {importResult.imported.length} added, {importResult.skipped.length}{' '}
                skipped, {importResult.errors.length} error(s)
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
                <span className="badge green">added</span>{' '}
                <span className="mono">{item.relativePath}</span>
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

        <div className="library-table-wrap songs-table-wrap">
          {dragActive ? (
            <div className="drop-overlay">
              <div>Drop audio files to copy them into your library</div>
            </div>
          ) : null}
          {loading && !snapshot ? (
            <div className="loading-block">
              <Spinner label="Loading songs…" />
            </div>
          ) : allSongs.length === 0 ? (
            <EmptyState
              title="No songs in the library yet"
              actions={
                <button
                  type="button"
                  className="btn primary"
                  onClick={() => void addFiles()}
                  disabled={importing}
                >
                  Add songs…
                </button>
              }
            >
              Add audio files or a folder. Files are referenced in place without copying, then
              assigned to one or more stations. Identical content reuses the same library entry.
            </EmptyState>
          ) : (
            <table className="data-table songs-table">
              <thead>
                <tr>
                  <th className="select-cell">
                    <input
                      ref={selectAllRef}
                      type="checkbox"
                      aria-label="Select all visible songs"
                      title="Select all visible songs"
                      checked={visiblePaths.length > 0 && visibleSelected === visiblePaths.length}
                      disabled={visiblePaths.length === 0}
                      onChange={toggleSelectAll}
                    />
                  </th>
                  {sortHeader('title', 'Title')}
                  {sortHeader('artist', 'Artist')}
                  {sortHeader('duration', 'Duration', 'num')}
                  {sortHeader('stations', 'Stations')}
                  {sortHeader('status', 'Status')}
                  <th>File</th>
                </tr>
              </thead>
              <tbody>
                {sortedSongs.map((song) => {
                  const checked = selectedPaths.has(song.relativePath);
                  const title = songTitle(song);
                  return (
                    <tr
                      key={song.relativePath}
                      className={`custom-row clickable ${checked ? 'checked-row' : ''}`}
                      onClick={() => toggleSelected(song.relativePath)}
                    >
                      <td
                        className="select-cell"
                        onClick={(event) => event.stopPropagation()}
                      >
                        <input
                          type="checkbox"
                          aria-label={`Select ${title}`}
                          checked={checked}
                          onChange={() => toggleSelected(song.relativePath)}
                        />
                      </td>
                      <td>
                        <div className="cell-title">{title}</div>
                        {song.warnings.length > 0 ? (
                          <div className="cell-sub tiny warn-text">
                            {song.warnings.join(' · ')}
                          </div>
                        ) : null}
                      </td>
                      <td>{songArtist(song)}</td>
                      <td className="num">{formatDuration(songDuration(song))}</td>
                      <td>
                        {song.stations.length === 0 ? (
                          <span className="badge amber">Unassigned</span>
                        ) : (
                          <div className="station-chip-row">
                            {song.stations.map((folder) => (
                              <span
                                key={folder}
                                className="station-chip"
                                title={folder}
                              >
                                {stationNames.get(folder) ?? folder}
                              </span>
                            ))}
                          </div>
                        )}
                        <button
                          type="button"
                          className="btn tiny ghost edit-stations-btn"
                          onClick={(event) => {
                            event.stopPropagation();
                            openStationEditor(song);
                          }}
                        >
                          Edit stations
                        </button>
                      </td>
                      <td>
                        <span className={songStatusClass(song.status)}>
                          {songStatusLabel(song.status)}
                        </span>
                        {song.statusDetail && song.status !== 'error' ? (
                          <div className="cell-sub tiny muted">{song.statusDetail}</div>
                        ) : null}
                        {song.statusDetail && song.status === 'error' ? (
                          <div className="cell-sub tiny danger-text">{song.statusDetail}</div>
                        ) : null}
                      </td>
                      <td className="mono tiny muted">{song.filename}</td>
                    </tr>
                  );
                })}
                {sortedSongs.length === 0 ? (
                  <tr>
                    <td colSpan={7}>
                      <div className="table-empty">
                        <p>No songs match the current filter.</p>
                      </div>
                    </td>
                  </tr>
                ) : null}
              </tbody>
            </table>
          )}
        </div>
      </div>
      )}

      {editingSong ? (
        <div
          className="modal-backdrop"
          role="presentation"
          onMouseDown={() => setEditingSong(null)}
        >
          <div
            className="modal wide assign-modal"
            role="dialog"
            aria-modal="true"
            aria-label="Assign stations"
            onMouseDown={(event) => event.stopPropagation()}
          >
            <div className="card-head">
              <div>
                <h3>Stations for {songTitle(editingSong)}</h3>
                <span className="mono tiny muted break">{editingSong.relativePath}</span>
              </div>
              <button
                type="button"
                className="btn small"
                onClick={() => setEditingSong(null)}
                disabled={editBusy}
              >
                Close
              </button>
            </div>
            <p className="small muted">
              Check each station that should play this song. The same song can belong to several
              stations, including hidden venue stations.
            </p>
            <div className="assign-station-grid">
              {stationOptions.map((station) => (
                <label key={station.folder} className="checkbox-row assign-station-row">
                  <input
                    type="checkbox"
                    checked={editStations.has(station.folder)}
                    onChange={() => toggleEditStation(station.folder)}
                    disabled={editBusy}
                  />
                  <span>
                    <strong>{station.name}</strong>
                    <span className="small muted block mono">
                      {station.folder}
                      {station.kind !== 'music' ? ` · ${station.kind}` : ''}
                    </span>
                  </span>
                </label>
              ))}
            </div>
            <div className="modal-actions">
              <button
                type="button"
                className="btn danger ghost"
                onClick={() => void removeAllStations()}
                disabled={editBusy || editingSong.stations.length === 0}
                title="Remove this song from every assigned station"
              >
                Remove from all stations
              </button>
              <button
                type="button"
                className="btn primary"
                onClick={() => void saveStationEditor()}
                disabled={editBusy}
              >
                {editBusy ? <Spinner label="Saving…" /> : 'Save assignments'}
              </button>
            </div>
          </div>
        </div>
      ) : null}

      <ConfirmDialog
        open={confirmBulk === 'clear'}
        title={`Remove station assignments from ${selectedPaths.size} song${selectedPaths.size === 1 ? '' : 's'}?`}
        confirmLabel="Remove assignments"
        danger
        busy={bulkBusy}
        onCancel={() => setConfirmBulk(null)}
        onConfirm={() => void bulkClearAssignments()}
      >
        <p>
          The selected songs stay in the library and keep their metadata, but they will no longer
          be assigned to any station or included in builds until assigned again.
        </p>
      </ConfirmDialog>

      <ConfirmDialog
        open={confirmBulk === 'remove'}
        title={`Move ${selectedPaths.size} song${selectedPaths.size === 1 ? '' : 's'} to trash?`}
        confirmLabel="Move to trash"
        danger
        busy={bulkBusy}
        onCancel={() => setConfirmBulk(null)}
        onConfirm={() => void bulkRemoveSelected()}
      >
        <p>
          Station assignments and library entries are removed. Managed files in the library folder
          move to the data folder&apos;s trash. Imported source references are detached only; your
          original files are never deleted.
        </p>
      </ConfirmDialog>

      <ConfirmDialog
        open={confirmBulk === 'meta'}
        title={`Delete metadata for ${selectedPaths.size} song${selectedPaths.size === 1 ? '' : 's'}?`}
        confirmLabel="Delete metadata"
        danger
        busy={bulkBusy}
        onCancel={() => setConfirmBulk(null)}
        onConfirm={() => void bulkDeleteMetaSelected()}
      >
        <p>
          Only the metadata sidecar files are removed. Audio files and station assignments are
          kept. The next analyze or build regenerates metadata.
        </p>
      </ConfirmDialog>
    </div>
  );
}
