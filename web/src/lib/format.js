const UNITS = ['B', 'KB', 'MB', 'GB', 'TB'];

/** Bytes as a short decimal size, matching the command line: 1 KB = 1000 bytes. */
export function size(bytes) {
  let v = bytes;
  let i = 0;
  while (v >= 1000 && i < UNITS.length - 1) {
    v /= 1000;
    i++;
  }
  return `${i === 0 ? v : v.toFixed(1)} ${UNITS[i]}`;
}

export const speed = (bytesPerSec) => `${size(Math.round(bytesPerSec))}/s`;

/** Seconds as "2 h 5 min", "3 min 20 s" or "12 s"; an em dash when unknown. */
export function duration(seconds) {
  if (!Number.isFinite(seconds)) return '—';
  const s = Math.ceil(seconds);
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min ${s % 60} s`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ${Math.floor((s % 3600) / 60)} min`;
  return `${Math.floor(s / 86400)} d ${Math.floor((s % 86400) / 3600)} h`;
}

/** Seconds left at the current speed; Infinity when unknown. */
export function eta(job) {
  return job.total != null && job.speed > 0 ? (job.total - job.downloaded) / job.speed : Infinity;
}

/** Download progress from 0 to 100, or null when the size is unknown. */
export function percent(job) {
  if (job.status === 'done') return 100;
  if (job.total == null) return null;
  return job.total === 0 ? 0 : (job.downloaded / job.total) * 100;
}

/** File name in the last URL path segment, or '' when there is none. */
export function nameFromUrl(url) {
  if (!URL.canParse(url)) return '';
  const last = new URL(url).pathname.split('/').pop();
  try {
    return decodeURIComponent(last);
  } catch {
    return last;
  }
}

export const isHttpUrl = (s) => URL.canParse(s) && /^https?:$/.test(new URL(s).protocol);

/** Short file type for the list badge. */
export function fileType(name) {
  const ext = /[^.]\.([a-z0-9]{1,4})$/i.exec(name)?.[1];
  return ext ? ext.toUpperCase() : 'FILE';
}

export const host = (url) => (URL.canParse(url) ? new URL(url).host : url);
