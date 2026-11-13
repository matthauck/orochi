import { describe, expect, it } from 'vitest';
import { splitFences } from './usertext';

describe('splitFences', () => {
  it('leaves plain text alone', () => {
    expect(splitFences('hello\nworld')).toEqual([{ kind: 'text', text: 'hello\nworld' }]);
    expect(splitFences('use ``` inline')).toEqual([{ kind: 'text', text: 'use ``` inline' }]);
  });
  it('splits a fenced block with its language and trims the blank lines around it', () => {
    expect(splitFences('look at this:\n\n```rust\nfn main() {}\n\n  x\n```\n\nwhy?')).toEqual([
      { kind: 'text', text: 'look at this:' },
      { kind: 'code', lang: 'rust', code: 'fn main() {}\n\n  x' },
      { kind: 'text', text: 'why?' },
    ]);
  });
  it('treats an unclosed fence as code to the end', () => {
    expect(splitFences('```\nerror: boom\nat x')).toEqual([{ kind: 'code', lang: '', code: 'error: boom\nat x' }]);
  });
  it('handles several blocks and an empty one', () => {
    expect(splitFences('```\n```\na\n```sh\nls\n```')).toEqual([
      { kind: 'code', lang: '', code: '' },
      { kind: 'text', text: 'a' },
      { kind: 'code', lang: 'sh', code: 'ls' },
    ]);
  });
});
