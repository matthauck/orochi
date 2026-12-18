// Mock backend for the task report (docs/report.md): seeded items and the three endpoints.

import { ApiError } from './api';
import { composeResponses } from './report';
import type { OrochiEvent, ReportChoice, ReportItem, ReportStatus } from './types';

const ago = (s: number) => new Date(Date.now() - s * 1000).toISOString();

type Seed = Partial<ReportItem> & Pick<ReportItem, 'kind' | 'status' | 'title'>;

function seed(tid: string, list: Seed[]): ReportItem[] {
  return list.map((s, i) => {
    const at = ago((list.length - i) * 240);
    return { id: `RI-${tid}-${i + 1}`, task_id: tid, detail: null, severity: null, refs: [], superseded_by: null, source: null, response: null, created_at: at, updated_at: at, ...s };
  });
}

export function createMockReport(
  emit: (e: OrochiEvent) => void,
  send: (tid: string, text: string) => boolean,
  titleOf: (tid: string) => string | undefined,
) {
  const reports: Record<string, ReportItem[]> = {
    T3: seed('T3', [
      { kind: 'decision', status: 'superseded', title: 'Merge env overrides inside the TOML parser', superseded_by: 'RI-T3-2', detail: 'Turned out to couple parsing to the process environment.' },
      { kind: 'decision', status: 'settled', title: 'Apply env overrides after parsing, in one pass', detail: 'Keeps the parser pure and makes precedence easy to test: file < env < flags.', refs: ['src/config/loader.rs:40-72'] },
      { kind: 'decision', status: 'held', title: 'Unknown config keys warn instead of failing', detail: 'Old configs keep loading. The alternative is a hard error, which catches typos sooner.' },
      { kind: 'review', status: 'fixed', severity: 'important', title: 'Path expansion ignored a leading ~ on Windows', refs: ['src/config/loader.rs:88'] },
      { kind: 'review', status: 'held', title: 'Rename Loader::merge to Loader::layer?', detail: 'A reviewer finds "merge" vague. I kept it to match the docs; renaming touches 14 call sites.' },
      { kind: 'review', status: 'fixed', title: 'Fixed 4 nits: naming, doc typos, an unused import' },
      { kind: 'review', status: 'declined', title: 'Cache the parsed config across reloads', detail: 'Out of scope: reloads are rare and the parse takes under a millisecond.' },
      { kind: 'review', status: 'fixed', title: 'Missing test for an empty config file', refs: ['src/config.rs:120'] },
      { kind: 'follow_up', status: 'open', title: 'Drop the deprecated ORO_CONFIG_PATH variable', detail: 'Still read as a fallback; nothing in the repo sets it.' },
      { kind: 'follow_up', status: 'dismissed', title: 'Move config docs into the README' },
    ]),
  };

  const list = (tid: string) => (reports[tid] ??= []);
  const find = (tid: string, iid: string) => {
    const it = list(tid).find((x) => x.id === iid);
    if (!it) throw new ApiError(404, 'not_found', `report item ${iid} not found`);
    return it;
  };
  const CHOICES: Record<ReportItem['kind'], ReportChoice[]> = { review: ['accept', 'fix', 'decline'], decision: ['accept', 'change'], follow_up: [] };

  return {
    /** The item, for comments on it (throws 404 like the daemon). */
    itemOf: (tid: string, iid: string): ReportItem => find(tid, iid),
    async listReport(tid: string): Promise<ReportItem[]> {
      return list(tid).map((x) => ({ ...x }));
    },
    async patchReportItem(tid: string, iid: string, patch: { response?: { choice: ReportChoice; note?: string } | null; status?: ReportStatus }): Promise<ReportItem> {
      const it = find(tid, iid);
      if (it.source) throw new ApiError(409, 'conflict', 'this item is linked from a subtask; answer it in that task');
      if (patch.response === null) {
        if (it.response?.sent_at) throw new ApiError(409, 'conflict', 'that response was already sent');
        it.response = null;
      } else if (patch.response) {
        const { choice, note } = patch.response;
        if (!CHOICES[it.kind].includes(choice)) throw new ApiError(400, 'bad_request', `a ${it.kind} does not take ${choice}`);
        if (choice === 'change' && !note?.trim()) throw new ApiError(400, 'bad_request', 'say what to change in the note');
        it.response = { choice, note: note?.trim() || null, at: new Date().toISOString(), sent_at: null };
      }
      if (patch.status) {
        if (it.kind !== 'follow_up') throw new ApiError(400, 'bad_request', "only a follow-up's status is yours to set");
        it.status = patch.status;
      }
      it.updated_at = new Date().toISOString();
      emit({ type: 'report_item', item: { ...it } });
      return { ...it };
    },
    async sendReport(tid: string) {
      if (!titleOf(tid)) throw new ApiError(404, 'not_found', `task ${tid} not found`);
      const pending = list(tid).filter((x) => x.response && !x.response.sent_at);
      if (!pending.length) throw new ApiError(400, 'bad_request', 'no pending responses');
      const message_text = composeResponses(pending);
      const queued = send(tid, message_text);
      const at = new Date().toISOString();
      for (const it of pending) {
        it.response = { ...it.response!, sent_at: at };
        emit({ type: 'report_item', item: { ...it } });
      }
      return { message_text, item_ids: pending.map((x) => x.id), queued };
    },
  };
}
