import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { getToken, initFromUrl, resetTokensForTest, setToken } from './api';

const g = globalThis as { __OROCHI_TOKEN__?: unknown };

function at(url: string) {
  history.replaceState(null, '', url);
}

describe('session token lives in memory only', () => {
  beforeEach(() => {
    resetTokensForTest();
    delete g.__OROCHI_TOKEN__;
    localStorage.clear();
    at('/');
  });
  afterEach(() => at('/'));

  it('has no token by default', () => {
    initFromUrl();
    expect(getToken()).toBeNull();
  });

  it('?token= is used, stripped from the URL, and never stored', () => {
    at('/?token=abc&x=1#/t');
    initFromUrl();
    expect(getToken()).toBe('abc');
    expect(location.search).toBe('?x=1');
    expect(location.hash).toBe('#/t');
    expect(localStorage.length).toBe(0);
  });

  it('window.__OROCHI_TOKEN__ beats ?token=', () => {
    g.__OROCHI_TOKEN__ = 'injected';
    at('/?token=fromurl');
    initFromUrl();
    expect(getToken()).toBe('injected');
  });

  it('an empty or non-string global is ignored', () => {
    g.__OROCHI_TOKEN__ = '';
    expect(getToken()).toBeNull();
    g.__OROCHI_TOKEN__ = 5;
    expect(getToken()).toBeNull();
  });

  it('removes an orochi.token left in localStorage and does not read it', () => {
    localStorage.setItem('orochi.token', 'old');
    initFromUrl();
    expect(localStorage.getItem('orochi.token')).toBeNull();
    expect(getToken()).toBeNull();
  });

  it('a pasted token stays in memory', () => {
    initFromUrl();
    setToken('pasted');
    expect(getToken()).toBe('pasted');
    expect(localStorage.length).toBe(0);
  });
});
