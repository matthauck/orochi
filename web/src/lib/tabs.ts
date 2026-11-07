/** Tabs of the task pane. `pr` only exists for a task with a linked pull request. */
export type Tab = 'transcript' | 'diff' | 'pr';

/** Coerce anything unknown to the transcript. */
export const asTab = (t: unknown): Tab => (t === 'diff' || t === 'pr' ? t : 'transcript');
