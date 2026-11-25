// A PR reference typed or pasted by the user (same forms the daemon's `POST /api/prs/watch` takes).

export interface PrLink {
  /** null for the `owner/repo#n` form. */
  host: string | null;
  owner: string;
  repo: string;
  number: number;
}

const NAME = /^[A-Za-z0-9._-]+$/;

/** `https://<host>/<owner>/<repo>/pull/<n>[/…]` or `<owner>/<repo>#<n>`, else null. */
export function parsePrLink(raw: string): PrLink | null {
  const s = raw.trim();
  const url = /^https?:\/\/([^/\s]+)\/([^/\s]+)\/([^/\s]+)\/pull\/(\d+)(?:[/?#]\S*)?$/i.exec(s);
  const short = url ? null : /^([^/\s#]+)\/([^/\s#]+)#(\d+)$/.exec(s);
  const m = url ?? short;
  if (!m) return null;
  const [owner, repo, num] = url ? [m[2], m[3], m[4]] : [m[1], m[2], m[3]];
  const number = Number(num);
  if (!NAME.test(owner) || !NAME.test(repo) || !(number > 0)) return null;
  return { host: url ? m[1].toLowerCase() : null, owner, repo, number };
}
