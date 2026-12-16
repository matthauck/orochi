import type { BazelPoolStatus } from './types';

/** The header chip for the shared Bazel pool: only when a repo enables it and the local executor is missing, installing or failing (docs/build-resources.md). */
export function bazelPoolChip(s: BazelPoolStatus | null): { text: string; tip: string; tone: 'warn' | 'error' | 'busy'; install: boolean } | null {
  if (!s || s.mode !== 'local' || s.repos.length === 0) return null;
  switch (s.state) {
    case 'not_installed':
      return {
        text: 'Bazel pool: install',
        tip: `A repo uses the shared Bazel pool, but its executor (NativeLink ${s.install_version}) is not installed on the host, so builds run without it. Click to install it, or run \`orochi install\` on the host.`,
        tone: 'warn',
        install: true,
      };
    case 'installing':
      return { text: 'Bazel pool: installing…', tip: s.message ?? 'Installing the executor', tone: 'busy', install: false };
    case 'failed':
      return { text: 'Bazel pool failed', tip: `The executor is not running (retrying): ${s.message ?? 'unknown error'}`, tone: 'error', install: false };
    default:
      return null;
  }
}
