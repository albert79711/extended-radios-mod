import { useEffect, useMemo, useState } from 'react';
import { api, errorMessage } from '../api';
import type { BootstrapInfo, SharedStockStation, SharedStockSong, StockSharingView } from '../types';
import { durationSecondsFromMs, formatDuration, provenanceClass } from '../utils';
import { Banner, EmptyState, Spinner } from './ui';

type ToastKind = 'success' | 'error' | 'info';
type SortKey = 'title' | 'artist' | 'duration' | 'stations';
type SortDir = 'asc' | 'desc';

interface StockSharingPanelProps {
  boot: BootstrapInfo;
  onRefreshBootstrap: () => Promise<void>;
  onToast: (kind: ToastKind, message: string) => void;
}

function stationChipClass(station: SharedStockStation): string {
  if (!station.known) return 'station-chip hidden-chip';
  if (station.kind === 'venue') return 'station-chip venue-chip';
  if (station.kind === 'premixed') return 'station-chip premixed-chip';
  return 'station-chip';
}

export function StockSharingPanel({
  boot,
  onRefreshBootstrap,
  onToast,
}: StockSharingPanelProps) {
  const [sharing, setSharing] = useState<StockSharingView | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [verifyBusy, setVerifyBusy] = useState(false);
  const [tick, setTick] = useState(0);
  const [search, setSearch] = useState('');
  const [includeHidden, setIncludeHidden] = useState(true);
  const [showUnnamed, setShowUnnamed] = useState(false);
  const [sortKey, setSortKey] = useState<SortKey>('title');
  const [sortDir, setSortDir] = useState<SortDir>('asc');

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    api
      .getStockSharing()
      .then((result) => {
        if (cancelled) return;
        setSharing(result);
        setError(null);
      })
      .catch((err) => {
        if (cancelled) return;
        setError(errorMessage(err));
        setSharing(null);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [tick]);

  const verifyStock = async () => {
    if (!boot.config.stockDir && !boot.config.gameDir) {
      onToast(
        'error',
        'Set a game folder or decoded stock folder in Settings before verifying stock.',
      );
      return;
    }
    setVerifyBusy(true);
    try {
      const status = await api.verifyStock({ refresh: Boolean(sharing?.verified) });
      const summary = status.summary;
      onToast(
        'success',
        summary
          ? `Stock verified: ${summary.nativeSlotVerifiedCount} verified slots, ${summary.nativeMemberCount} native members.`
          : 'Stock verification complete.',
      );
      setTick((value) => value + 1);
      await onRefreshBootstrap();
    } catch (err) {
      onToast('error', errorMessage(err));
    } finally {
      setVerifyBusy(false);
    }
  };

  const visibleSongs = useMemo(() => {
    if (!sharing) return [];
    const query = search.trim().toLowerCase();
    const rows: { song: SharedStockSong; stations: SharedStockStation[] }[] = [];
    for (const song of sharing.songs) {
      if (!song.named && !showUnnamed) continue;
      const stations = includeHidden ? song.stations : song.stations.filter((s) => s.known);
      if (stations.length < 2) continue;
      if (query) {
        const stationText = stations
          .map((station) => `${station.name} ${station.folder} ${station.hash ?? ''}`)
          .join(' ');
        const haystack = [
          song.title,
          song.artist,
          song.bankName ?? '',
          song.awc ?? '',
          song.slotKey,
          song.provenanceLabel,
          stationText,
        ]
          .join(' ')
          .toLowerCase();
        if (!haystack.includes(query)) continue;
      }
      rows.push({ song, stations });
    }
    const direction = sortDir === 'asc' ? 1 : -1;
    const text = (value: string | null | undefined) => (value ?? '').toLocaleLowerCase();
    rows.sort((a, b) => {
      let result = 0;
      if (sortKey === 'duration') {
        const av = a.song.durationMs ?? null;
        const bv = b.song.durationMs ?? null;
        if (av == null && bv == null) result = 0;
        else if (av == null) return 1;
        else if (bv == null) return -1;
        else result = av - bv;
      } else if (sortKey === 'artist') {
        result = text(a.song.artist).localeCompare(text(b.song.artist));
      } else if (sortKey === 'stations') {
        result = a.stations.length - b.stations.length;
        if (result === 0) {
          result = text(a.song.title).localeCompare(text(b.song.title));
        }
      } else {
        result = text(a.song.title).localeCompare(text(b.song.title));
      }
      return result !== 0 ? result * direction : a.song.slotKey.localeCompare(b.song.slotKey);
    });
    return rows;
  }, [sharing, search, includeHidden, showUnnamed, sortKey, sortDir]);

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
      aria-sort={sortKey === key ? (sortDir === 'asc' ? 'ascending' : 'descending') : 'none'}
    >
      <button type="button" className="sort-header" onClick={() => toggleSort(key)}>
        {label}
        <span className="sort-arrow" aria-hidden="true">
          {sortKey === key ? (sortDir === 'asc' ? '▲' : '▼') : '↕'}
        </span>
      </button>
    </th>
  );

  return (
    <div className="card songs-card stock-sharing-card">
      <div className="library-header">
        <div className="library-title-row">
          <div>
            <div className="title-row">
              <h1>Stock sharing</h1>
              {sharing?.verified ? (
                <>
                  <span className="badge teal">{sharing.namedCount} named shared</span>
                  {sharing.unnamedCount > 0 ? (
                    <span className="badge slate">{sharing.unnamedCount} unnamed</span>
                  ) : null}
                  <span className="badge slate">cached native scan</span>
                </>
              ) : null}
            </div>
            <div className="muted small">
              Read from the cached native stock verification report. Shows stock slots that appear
              in more than one station pool.
              {sharing?.generatedAt ? ` · ${new Date(sharing.generatedAt).toLocaleString()}` : ''}
            </div>
          </div>
          <div className="library-header-actions">
            <button
              type="button"
              className="btn primary"
              onClick={() => void verifyStock()}
              disabled={verifyBusy}
            >
              {verifyBusy
                ? <Spinner label="Verifying…" />
                : sharing?.verified
                  ? 'Refresh native scan'
                  : 'Verify stock'}
            </button>
          </div>
        </div>
      </div>

      {error ? (
        <div className="songs-banner-wrap">
          <Banner tone="error" title="Stock sharing could not be loaded">
            {error}
          </Banner>
        </div>
      ) : null}

      <div className="library-toolbar">
        <input
          className="search-input table-search"
          type="search"
          placeholder="Filter by song, artist, station, AWC or slot…"
          value={search}
          onChange={(event) => setSearch(event.target.value)}
        />
        <label className="inline-check small">
          <input
            type="checkbox"
            checked={includeHidden}
            onChange={(event) => setIncludeHidden(event.target.checked)}
          />
          Include hidden stations
        </label>
        {sharing && sharing.unnamedCount > 0 ? (
          <label className="inline-check small">
            <input
              type="checkbox"
              checked={showUnnamed}
              onChange={(event) => setShowUnnamed(event.target.checked)}
            />
            Show unnamed segments ({sharing.unnamedCount})
          </label>
        ) : null}
        {loading ? <Spinner label="Reading cached scan…" /> : null}
        <div className="row-actions">
          <button
            type="button"
            className="btn small"
            onClick={() => setTick((value) => value + 1)}
            disabled={loading}
          >
            Reload cached
          </button>
        </div>
      </div>

      {sharing && !sharing.verified ? (
        <div className="songs-empty-wrap">
          <EmptyState
            title="No cached native stock scan yet"
            actions={
              <button
                type="button"
                className="btn primary"
                onClick={() => void verifyStock()}
                disabled={verifyBusy}
              >
                {verifyBusy ? <Spinner label="Verifying…" /> : 'Verify stock'}
              </button>
            }
          >
            Run stock verification once. The Songs page then reads the cached report and lists
            which stock songs are shared by more than one station.
          </EmptyState>
        </div>
      ) : sharing ? (
        <div className="library-table-wrap songs-table-wrap">
          {visibleSongs.length === 0 ? (
            <EmptyState
              title="No shared stock songs match this view"
              actions={
                !showUnnamed && sharing.unnamedCount > 0 ? (
                  <button
                    type="button"
                    className="btn small"
                    onClick={() => setShowUnnamed(true)}
                  >
                    Show unnamed segments
                  </button>
                ) : !includeHidden ? (
                  <button
                    type="button"
                    className="btn small"
                    onClick={() => setIncludeHidden(true)}
                  >
                    Include hidden stations
                  </button>
                ) : undefined
              }
            >
              {sharing.songs.length === 0
                ? 'The cached report has no shared stock recordings.'
                : 'Try another search or enable hidden stations / unnamed segments.'}
            </EmptyState>
          ) : (
            <table className="data-table songs-table stock-sharing-table">
              <thead>
                <tr>
                  {sortHeader('title', 'Title')}
                  {sortHeader('artist', 'Artist')}
                  {sortHeader('duration', 'Duration', 'num')}
                  {sortHeader('stations', 'Shared stations')}
                  <th>AWC / slot</th>
                  <th>Provenance</th>
                </tr>
              </thead>
              <tbody>
                {visibleSongs.map(({ song, stations }) => (
                  <tr key={song.slotKey}>
                    <td>
                      <div className="cell-title">{song.title}</div>
                      {song.bankName ? (
                        <div className="cell-sub mono tiny">{song.bankName}</div>
                      ) : null}
                    </td>
                    <td>{song.artist}</td>
                    <td className="num">
                      {song.durationMs != null
                        ? formatDuration(durationSecondsFromMs(song.durationMs))
                        : '—'}
                    </td>
                    <td>
                      <div className="station-chip-row">
                        {stations.map((station) => (
                          <span
                            key={station.folder}
                            className={stationChipClass(station)}
                            title={
                              station.hash
                                ? `${station.kind} · ${station.hash}`
                                : station.kind
                            }
                          >
                            {station.name}
                          </span>
                        ))}
                      </div>
                    </td>
                    <td>
                      <div className="mono tiny">{song.awc ?? '—'}</div>
                      <div className="mono tiny muted">{song.slotKey}</div>
                    </td>
                    <td>
                      <span
                        className={
                          song.provenance
                            ? provenanceClass(song.provenance)
                            : 'badge slate'
                        }
                      >
                        {song.provenanceLabel}
                      </span>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      ) : loading ? (
        <div className="loading-block">
          <Spinner label="Reading cached scan…" />
        </div>
      ) : null}
    </div>
  );
}
