import type { BuildInfo, BuildsStatus } from './types';

function gb(bytes: number): string {
  return bytes >= 2 ** 30 ? `${(bytes / 2 ** 30).toFixed(1)} GB` : `${Math.round(bytes / 2 ** 20)} MB`;
}

/** The header chip for the memory gate: only while builds wait for memory or are paused (docs/build-resources.md, part 4). `task` is the first such build's task, to open on click. */
export function buildsChip(
  s: BuildsStatus | null,
  title: (taskId: string) => string | undefined,
): { text: string; tip: string; tone: 'warn' | 'error'; task: string | null } | null {
  if (!s) return null;
  const waiting = s.builds.filter((b) => b.state === 'queued');
  const paused = s.builds.filter((b) => b.state === 'paused');
  if (waiting.length === 0 && paused.length === 0) return null;
  const parts: string[] = [];
  if (waiting.length) parts.push(`${waiting.length} waiting for memory`);
  if (paused.length) parts.push(`${paused.length} paused`);
  const line = (b: BuildInfo) => {
    const t = b.task_id ? title(b.task_id) : undefined;
    const est = b.estimate_bytes ? `, needs ~${gb(b.estimate_bytes)}` : '';
    return `${b.state === 'paused' ? 'paused' : 'waiting'}: ${b.command}${t ? ` (${t})` : ''}${est}`;
  };
  const held: string[] = [];
  if (s.reserved_memory_bytes) held.push(`${gb(s.reserved_memory_bytes)} reserved for running builds`);
  if (s.keep_free_memory_bytes) held.push(`${gb(s.keep_free_memory_bytes)} always kept free`);
  const tip = [
    `${gb(s.available_memory_bytes)} of ${gb(s.total_memory_bytes)} free${s.pressure !== 'normal' ? `, pressure ${s.pressure}` : ''}.`,
    ...(held.length ? [`Of that, ${held.join(' and ')}.`] : []),
    ...paused.map(line),
    ...waiting.map(line),
  ].join('\n');
  const first = [...paused, ...waiting].find((b) => b.task_id);
  return { text: `Builds: ${parts.join(', ')}`, tip, tone: paused.length ? 'error' : 'warn', task: first?.task_id ?? null };
}
