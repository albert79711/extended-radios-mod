import type { ComponentStatus, ProvenanceStatus, SongStatus } from './types';

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  const units = ['B', 'KiB', 'MiB', 'GiB'];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 100 || unit === 0 ? value.toFixed(0) : value.toFixed(1)} ${units[unit]}`;
}

export function formatDuration(seconds: number | null | undefined): string {
  if (seconds == null || !Number.isFinite(seconds) || seconds < 0) return '—';
  const total = Math.round(seconds);
  const minutes = Math.floor(total / 60);
  const secs = total % 60;
  return `${minutes}:${secs.toString().padStart(2, '0')}`;
}

export function durationSecondsFromMs(ms: number | null | undefined): number | null {
  if (ms == null || !Number.isFinite(ms) || ms < 0) return null;
  return ms / 1000;
}

export function formatDate(iso: string | null | undefined): string {
  if (!iso) return '—';
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  return date.toLocaleString();
}

export function formatTimeMs(ms: number | null | undefined): string {
  if (ms == null) return '—';
  const date = new Date(ms);
  if (Number.isNaN(date.getTime())) return '—';
  return date.toLocaleString();
}

export function basename(path: string | null | undefined): string {
  if (!path) return '';
  const normalized = path.replace(/\\/g, '/').replace(/\/+$/, '');
  const index = normalized.lastIndexOf('/');
  return index >= 0 ? normalized.slice(index + 1) : normalized;
}

export function dirname(path: string): string {
  const normalized = path.replace(/\\/g, '/').replace(/\/+$/, '');
  const index = normalized.lastIndexOf('/');
  return index > 0 ? normalized.slice(0, index) : normalized;
}

export function joinPath(base: string, name: string): string {
  if (!base) return name;
  const separator = base.includes('\\') && !base.includes('/') ? '\\' : '/';
  return `${base.replace(/[\\/]+$/, '')}${separator}${name.replace(/^[\\/]+/, '')}`;
}

export function stemFromFilename(filename: string): string {
  const index = filename.lastIndexOf('.');
  return (index > 0 ? filename.slice(0, index) : filename).replace(/_/g, ' ');
}

export function titleCaseKind(kind: string): string {
  if (!kind) return 'Station';
  if (kind === 'premixed') return 'Premixed';
  return kind.charAt(0).toUpperCase() + kind.slice(1);
}

export function kindGroup(kind: string): string {
  if (kind === 'music') return 'Music stations';
  if (kind === 'premixed') return 'Premixed stations';
  if (kind === 'venue') return 'Hidden venue stations';
  if (kind === 'talk') return 'Talk stations';
  return 'Other stations';
}

export function kindOrder(kind: string): number {
  if (kind === 'music') return 0;
  if (kind === 'premixed') return 1;
  if (kind === 'venue') return 2;
  if (kind === 'talk') return 3;
  return 4;
}

export function provenanceClass(status: ProvenanceStatus): string {
  switch (status) {
    case 'NativeSlotVerified':
      return 'badge green';
    case 'NativeMember':
      return 'badge teal';
    case 'PublicCredit':
      return 'badge indigo';
    case 'CatalogOnly':
      return 'badge slate';
    case 'NativeUnknown':
      return 'badge amber';
    default:
      return 'badge slate';
  }
}

export function songStatusLabel(status: SongStatus): string {
  switch (status) {
    case 'new':
      return 'New';
    case 'needsAnalysis':
      return 'Needs analysis';
    case 'prepared':
      return 'Prepared';
    case 'built':
      return 'Built';
    case 'installed':
      return 'Installed';
    case 'error':
      return 'Error';
    default:
      return status;
  }
}

export function songStatusClass(status: SongStatus): string {
  switch (status) {
    case 'installed':
      return 'badge green';
    case 'built':
      return 'badge teal';
    case 'prepared':
      return 'badge indigo';
    case 'needsAnalysis':
      return 'badge amber';
    case 'error':
      return 'badge red';
    case 'new':
    default:
      return 'badge slate';
  }
}

export function componentStatusLabel(status: ComponentStatus): string {
  switch (status) {
    case 'installed':
      return 'Installed';
    case 'ready':
      return 'Ready';
    case 'missing':
      return 'Missing';
    case 'needsUpdate':
      return 'Needs update';
    case 'available':
    default:
      return 'Available';
  }
}

export function componentStatusClass(status: ComponentStatus): string {
  switch (status) {
    case 'installed':
    case 'ready':
      return 'badge green';
    case 'needsUpdate':
      return 'badge amber';
    case 'missing':
    default:
      return 'badge slate';
  }
}

export function planActionClass(action: string): string {
  switch (action) {
    case 'prepare':
      return 'badge indigo';
    case 'refreshMeta':
      return 'badge amber';
    case 'reuse':
      return 'badge slate';
    case 'error':
      return 'badge red';
    default:
      return 'badge slate';
  }
}

export function toggleInList(list: string[], value: string): string[] {
  return list.includes(value) ? list.filter((item) => item !== value) : [...list, value];
}
