/** Tabs of the task pane. `pr` only exists for a task with a linked pull request; `terminal` is the task's shell. */
export type Tab = 'transcript' | 'diff' | 'terminal' | 'pr';

/** Coerce anything unknown to the transcript. */
export const asTab = (t: unknown): Tab => (t === 'diff' || t === 'terminal' || t === 'pr' ? t : 'transcript');
