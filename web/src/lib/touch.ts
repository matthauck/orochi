// Touch-only device (phone, tablet without a keyboard): no hover and a coarse pointer. Keyboard hints, which-key and
// the keybindings overlay are hidden there; the palette stays as the touch command menu. Read once at load.
export function detectTouchOnly(mm: ((q: string) => { matches: boolean }) | undefined): boolean {
  try {
    return !!mm && mm('(hover: none) and (pointer: coarse)').matches;
  } catch {
    return false;
  }
}

const touch = detectTouchOnly(typeof window !== 'undefined' && window.matchMedia ? (q) => window.matchMedia(q) : undefined);

export const touchOnly = (): boolean => touch;
