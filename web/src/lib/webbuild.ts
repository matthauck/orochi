// The daemon reports the served web build in `hello`; a different one after a reconnect means
// the assets were reinstalled (e.g. `make update`), so the page reloads itself. Pure.

/** Returns the build to remember and whether to reload. The first build seen is just remembered. */
export function checkWebBuild(seen: string | null, next: string | undefined): { seen: string | null; reload: boolean } {
  if (!next) return { seen, reload: false };
  if (seen === null) return { seen: next, reload: false };
  return { seen: next, reload: seen !== next };
}
