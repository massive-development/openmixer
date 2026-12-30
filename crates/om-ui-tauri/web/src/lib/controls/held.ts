/** At most one press held at a time, so a release is never lost or sent twice. */
export class PressHold<K> {
  private key: K | null = null;

  constructor(
    private readonly down: (key: K) => void,
    private readonly up: (key: K) => void,
  ) {}

  press(key: K): void {
    if (this.key === key) return;
    this.release();
    this.key = key;
    this.down(key);
  }

  /** Releases what is held; with `key`, only if that is the one. */
  release(key?: K): void {
    const held = this.key;
    if (held === null || (key !== undefined && key !== held)) return;
    this.key = null;
    this.up(held);
  }
}
