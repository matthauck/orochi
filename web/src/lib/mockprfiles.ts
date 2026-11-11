// Mock PR diffs for `GET /api/prs/.../diff` (docs/api-inbox.md): small hand-written ones and a big
// synthetic one (many files, one 700-line file) so the files view can be exercised at scale.

import { CONFIG_V0, CONFIG_V1 } from './mockdata';
import { diffFile } from './mockdiff';
import type { DiffFile } from './types';

const lang = (path: string): string | null => {
  const ext = path.split('.').pop() ?? '';
  return ({ rs: 'rust', ts: 'typescript', md: 'markdown', toml: 'toml', tf: null, svelte: 'svelte', json: 'json', yml: 'yaml' } as Record<string, string | null>)[ext] ?? null;
};

/** Numbered pseudo source lines; `edit` maps a 1-based line to its replacement (null = delete). */
function lines(n: number, prefix: string, edit: Record<number, string | null> = {}, adds: Record<number, string[]> = {}): string {
  const out: string[] = [];
  for (let i = 1; i <= n; i++) {
    if (adds[i]) out.push(...adds[i]);
    if (i in edit) {
      if (edit[i] !== null) out.push(edit[i]!);
    } else out.push(`${prefix} line ${i}: ${i % 7 === 0 ? 'fn helper() {}' : 'let value = compute(input);'}`);
  }
  return out.join('\n');
}

function pair(path: string, o: string | undefined, n: string | undefined): DiffFile | null {
  return diffFile(path, o, n, lang(path));
}

/** docs PR (#482): two review threads point at docs/api.md lines 214 and 230. */
function docsFiles(): DiffFile[] {
  const edits: Record<number, string> = {};
  for (let i = 208; i <= 232; i++) edits[i] = i === 214 ? '  curl -H "Authorization: Bearer $TOKEN" https://orochi.local/api/tasks' : `docs line ${i}: updated example ${i}`;
  edits[230] = '  "title": "retreive the task list",';
  return [
    pair('docs/api.md', lines(260, 'docs'), lines(260, 'docs', edits)),
    pair('docs/examples/tasks.md', undefined, '# Tasks API examples\n\n```sh\ncurl -s localhost:7878/api/tasks\n```\n'),
  ].filter(Boolean) as DiffFile[];
}

function configFiles(): DiffFile[] {
  return [
    pair('crates/orochi-core/src/config.rs', CONFIG_V0, CONFIG_V1),
    pair('crates/orochi-core/src/lib.rs', lines(30, 'lib'), lines(30, 'lib', { 12: 'pub mod config;' }, { 12: ['pub mod paths;'] })),
  ].filter(Boolean) as DiffFile[];
}

function ciFiles(): DiffFile[] {
  return [
    pair('crates/orochi-daemon/src/scheduler.rs', lines(80, 'sched'), lines(80, 'sched', { 40: '    wait_idle(&sessions).await;', 41: null, 42: '    assert!(sessions.is_idle());' })),
    pair('crates/orochi-daemon/tests/scheduler.rs', undefined, lines(24, 'test')),
  ].filter(Boolean) as DiffFile[];
}

function renameAndBinary(): DiffFile[] {
  const renamed: DiffFile = {
    ...(pair('src/store/session.ts', lines(40, 'store'), lines(40, 'store', { 10: 'export class SessionStore {' })) as DiffFile),
    old_path: 'src/store/sessions.ts',
    status: 'renamed',
  };
  const bin: DiffFile = { path: 'docs/diagram.png', old_path: null, status: 'added', language: null, binary: true, additions: 0, deletions: 0, hunks: [] };
  return [renamed, bin];
}

/** Big PR (#501): 44 files, one with ~700 lines and many hunks. */
function bigFiles(): DiffFile[] {
  const out: DiffFile[] = [];
  const bigEdits: Record<number, string | null> = {};
  for (let i = 12; i < 700; i += 17) bigEdits[i] = `uploader line ${i}: retry(backoff.next()).await?;`;
  out.push(pair('src/uploader/retry.rs', lines(700, 'uploader'), lines(700, 'uploader', bigEdits)) as DiffFile);
  for (let f = 1; f <= 43; f++) {
    const dir = ['src/uploader', 'src/transport', 'tests', 'src/config'][f % 4];
    const path = `${dir}/part_${String(f).padStart(2, '0')}.${f % 5 === 0 ? 'ts' : 'rs'}`;
    const n = 30 + (f % 6) * 12;
    if (f % 11 === 0) out.push(pair(path, undefined, lines(n, `new${f}`)) as DiffFile);
    else if (f % 13 === 0) out.push(pair(path, lines(n, `old${f}`), undefined) as DiffFile);
    else out.push(pair(path, lines(n, `p${f}`), lines(n, `p${f}`, { [5 + (f % 9)]: `p${f} line changed: use_backoff(${f});`, [20 + (f % 5)]: null })) as DiffFile);
  }
  return out.filter(Boolean);
}

const generic = (): DiffFile[] => [pair('README.md', lines(20, 'readme'), lines(20, 'readme', { 5: 'readme line 5: now with more words' })) as DiffFile];

export function mockPrFiles(number: number): { files: DiffFile[]; truncated: boolean } {
  const files = ({ 482: docsFiles, 77: ciFiles, 512: configFiles, 501: bigFiles, 497: renameAndBinary, 520: configFiles } as Record<number, () => DiffFile[]>)[number]?.() ?? generic();
  return { files, truncated: false };
}
