/** Tabs of the task pane. */
export type Tab = 'transcript' | 'diff';

/** Coerce anything else (e.g. the removed 'pr' tab from an old session) to the transcript. */
export const asTab = (t: unknown): Tab => (t === 'diff' ? 'diff' : 'transcript');
