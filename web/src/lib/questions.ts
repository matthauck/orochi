// Claude's AskUserQuestion tool: parsing its input and building the answers the daemon passes
// back as `updatedInput.answers` (docs/api.md, "Questions"). Pure.

export const ASK_USER_QUESTION = 'AskUserQuestion';

export interface QuestionOption {
  label: string;
  description: string;
}

export interface Question {
  question: string;
  header: string;
  multiSelect: boolean;
  options: QuestionOption[];
}

/** One question's picks: option labels, plus "Other" (its own choice) and its free text. */
export interface Pick {
  labels: string[];
  other: string;
  /** "Other" is chosen: its text is (part of) the answer. */
  otherOn: boolean;
}

export const emptyPick = (): Pick => ({ labels: [], other: '', otherOn: false });

export const isQuestionTool = (tool: string) => tool === ASK_USER_QUESTION;

const str = (v: unknown) => (typeof v === 'string' ? v : '');

/** The questions of an AskUserQuestion input; malformed entries are skipped. */
export function parseQuestions(input: unknown): Question[] {
  const qs = (input as { questions?: unknown } | null)?.questions;
  if (!Array.isArray(qs)) return [];
  return qs
    .filter((q): q is Record<string, unknown> => !!q && typeof q === 'object' && !!str((q as Record<string, unknown>).question))
    .map((q) => ({
      question: str(q.question),
      header: str(q.header),
      multiSelect: q.multiSelect === true,
      options: (Array.isArray(q.options) ? q.options : [])
        .filter((o): o is Record<string, unknown> => !!o && typeof o === 'object' && !!str((o as Record<string, unknown>).label))
        .map((o) => ({ label: str(o.label), description: str(o.description) })),
    }));
}

/** Answers already given (on a resolved prompt), keyed by question text. */
export function givenAnswers(input: unknown): Record<string, string> {
  const a = (input as { answers?: unknown } | null)?.answers;
  if (!a || typeof a !== 'object') return {};
  return Object.fromEntries(Object.entries(a as Record<string, unknown>).filter(([, v]) => typeof v === 'string')) as Record<string, string>;
}

/** Toggle `label` in a pick: single-select replaces (and leaves "Other"), multi-select
 * toggles. The "Other" text is kept either way, so switching back does not lose it. */
export function togglePick(q: Question, p: Pick, label: string): Pick {
  if (!q.multiSelect) return { labels: p.labels[0] === label ? [] : [label], other: p.other, otherOn: false };
  const has = p.labels.includes(label);
  return { labels: has ? p.labels.filter((l) => l !== label) : [...p.labels, label], other: p.other, otherOn: p.otherOn };
}

/** Toggle the "Other" choice: in a single-select question it replaces the picked option. */
export function toggleOther(q: Question, p: Pick): Pick {
  const on = !p.otherOn;
  return { labels: on && !q.multiSelect ? [] : p.labels, other: p.other, otherOn: on };
}

/** Type the "Other" text: typing chooses "Other" (in a single-select question, instead of the
 * picked option). */
export function setOther(q: Question, p: Pick, text: string): Pick {
  if (!text.trim()) return { labels: p.labels, other: text, otherOn: p.otherOn };
  return { labels: q.multiSelect ? p.labels : [], other: text, otherOn: true };
}

/** One question's answer text, or '' when nothing is picked. Options keep the question's order. */
export function answerText(q: Question, p: Pick | undefined): string {
  if (!p) return '';
  const parts = q.options.map((o) => o.label).filter((l) => p.labels.includes(l));
  const other = p.otherOn ? p.other.trim() : '';
  if (other) parts.push(other);
  return parts.join(', ');
}

/** The answers to send, or null while some question is unanswered. */
export function buildAnswers(qs: Question[], picks: Pick[]): Record<string, string> | null {
  const out: Record<string, string> = {};
  for (let i = 0; i < qs.length; i++) {
    const a = answerText(qs[i], picks[i]);
    if (!a) return null;
    out[qs[i].question] = a;
  }
  return qs.length ? out : null;
}
