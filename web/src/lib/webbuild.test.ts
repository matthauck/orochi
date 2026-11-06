import { describe, expect, it } from 'vitest';
import { checkWebBuild } from './webbuild';

describe('checkWebBuild', () => {
  it('remembers the first build, reloads on a change, ignores missing ids', () => {
    expect(checkWebBuild(null, 'a')).toEqual({ seen: 'a', reload: false });
    expect(checkWebBuild('a', 'a')).toEqual({ seen: 'a', reload: false });
    expect(checkWebBuild('a', 'b')).toEqual({ seen: 'b', reload: true });
    expect(checkWebBuild('a', undefined)).toEqual({ seen: 'a', reload: false });
  });
});
