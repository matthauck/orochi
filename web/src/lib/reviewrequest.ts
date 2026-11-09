// Dropping a review request on the forge: which actions a PR offers, and the confirm wording. Pure.

import type { PrView } from './types';

/** What the PR page / inbox row offers: decline when I'm personally requested, one removal per team of mine. */
export interface ReviewRequestActions {
  decline: boolean;
  teams: string[];
}

export function reviewRequestActions(pr: Pick<PrView, 'review_requested' | 'my_requested_teams' | 'state'> | null | undefined): ReviewRequestActions {
  if (!pr || pr.state !== 'open') return { decline: false, teams: [] };
  return { decline: !!pr.review_requested, teams: [...(pr.my_requested_teams ?? [])] };
}

/** Confirm-dialog title/body for removing `team` (or me when null). */
export function removalCopy(team: string | null): { title: string; body: string; button: string } {
  return team
    ? {
        title: `Remove team/${team} from review?`,
        body: `It disappears from your teammates' inboxes too. The PR author can re-request it.`,
        button: `Remove team/${team}`,
      }
    : {
        title: 'Decline this review?',
        body: 'You are removed from the requested reviewers on GitHub. The PR author can re-request you.',
        button: 'Decline review',
      };
}
