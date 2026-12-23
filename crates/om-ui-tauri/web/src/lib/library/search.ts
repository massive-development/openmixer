/** How long the search box waits after the last keystroke before asking the shell. */
export const SEARCH_DEBOUNCE_MS = 120;

/**
 * Debounces search typing: each keystroke replaces the pending call, and `flush` runs at once
 * (Enter or leaving the box). `cancel` drops a pending call without running it (Escape, naming).
 */
export class SearchScheduler {
  private timer: ReturnType<typeof setTimeout> | null = null;

  constructor(
    private readonly delayMs: number,
    private readonly run: (text: string) => void,
  ) {}

  /** True while a scheduled call has not run yet. */
  get pending(): boolean {
    return this.timer !== null;
  }

  /** Schedules `text`, replacing any call still waiting. */
  schedule(text: string): void {
    this.cancel();
    this.timer = setTimeout(() => {
      this.timer = null;
      this.run(text);
    }, this.delayMs);
  }

  /** Drops the waiting call and runs `text` now. */
  flush(text: string): void {
    this.cancel();
    this.run(text);
  }

  /** Drops the waiting call. */
  cancel(): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }
}

/**
 * Latest-reply-only guard: every request takes a token, and a reply is applied only when its token
 * is still the newest. `invalidate` drops replies already in flight when new input makes them stale.
 */
export class ReplyGuard {
  private latest = 0;

  /** Starts a request and returns its token. */
  next(): number {
    return ++this.latest;
  }

  /** Whether `token` is still the newest request. */
  accept(token: number): boolean {
    return token === this.latest;
  }

  /** Makes every request in flight stale. */
  invalidate(): void {
    this.latest++;
  }
}
