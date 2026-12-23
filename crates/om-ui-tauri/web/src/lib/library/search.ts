/** How long the search box waits after the last keystroke before asking the shell. */
export const SEARCH_DEBOUNCE_MS = 120;

/**
 * Debounces search typing: each keystroke replaces the pending call, and `flush` runs at once
 * (a direct caller that wants the query now). `cancel` drops a pending call without running it
 * (Escape, naming, unmount).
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

/**
 * The search box's session: debounces typing, commits on Enter, drops stale replies, and reports
 * whether results are busy so row actions can wait. Leaving the box does not flush ahead of a row
 * click (the click would then target a row index from the old result list); the timer still runs.
 */
export class SearchSession {
  private readonly scheduler: SearchScheduler;
  private generation = 0;
  private busy = false;

  constructor(
    delayMs: number,
    private readonly run: (text: string) => Promise<void>,
    private readonly invalidate: () => void,
    private readonly onChange: (busy: boolean) => void,
  ) {
    this.scheduler = new SearchScheduler(delayMs, (text) => void this.fire(text));
  }

  /** True while typing is waiting on the debounce or a query is in flight. */
  get isBusy(): boolean {
    return this.busy;
  }

  /** True when an action that relies on the current result rows can run now. */
  get idle(): boolean {
    return !this.busy;
  }

  /** Runs `action` only while no search is pending or in flight; returns whether it ran. */
  whenIdle(action: () => void): boolean {
    if (this.busy) return false;
    action();
    return true;
  }

  /** The user typed; drop old replies and schedule the query. */
  type(text: string): void {
    this.generation++;
    this.setBusy(true);
    this.invalidate();
    this.scheduler.schedule(text);
  }

  /** Enter: cancel the debounce and run now. */
  commit(text: string): void {
    this.generation++;
    this.scheduler.cancel();
    this.setBusy(true);
    this.invalidate();
    void this.fire(text);
  }

  /** Focus left the box: keep the debounce timer, never jump the queue of a row action. */
  blur(): void {}

  /** Escape, naming or a reset: drop the pending query and stale replies. */
  cancel(): void {
    this.generation++;
    this.scheduler.cancel();
    this.invalidate();
    this.setBusy(false);
  }

  /** The library view unmounted or hid: cancel the debounce and ignore replies in flight. */
  dispose(): void {
    this.cancel();
  }

  private async fire(text: string): Promise<void> {
    const token = this.generation;
    try {
      await this.run(text);
    } finally {
      if (token === this.generation && !this.scheduler.pending) this.setBusy(false);
    }
  }

  private setBusy(busy: boolean): void {
    if (this.busy === busy) return;
    this.busy = busy;
    this.onChange(busy);
  }
}

/** The search box's text and focus state after the playlist name box closes. */
export interface BoxState {
  typed: string;
  focused: boolean;
}

/**
 * Closes the name box back to the library query: the playlist name must not stay in the box or be
 * searched by the next Enter, and the card takes the keyboard again.
 */
export function boxAfterNaming(searchText: string): BoxState {
  return { typed: searchText, focused: false };
}
