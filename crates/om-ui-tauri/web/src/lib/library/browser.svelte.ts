import { libraryView, onLibraryBrowsed, type LibraryView, type RowWindow } from './ipc';
import { ReplyGuard } from './search';

/** How often the browser asks again while it is open: analysis finishes and scans land on their own. */
export const POLL_MS = 400;

/** The rows asked for before the table has measured itself. */
const FIRST_WINDOW: RowWindow = { first: 0, count: 30 };

/**
 * The browser's state: the last view the shell answered, and the window of rows it was asked for.
 * Every action sends the window and applies the answer; an answer older than the newest request
 * is dropped, so a slow reply never overwrites a newer one.
 */
export class LibraryBrowser {
  view: LibraryView | null = $state.raw(null);
  /** Why the last request failed, in words; the next answer clears it. */
  problem: string | null = $state(null);
  /** Why the last action failed, kept past the polls until an action succeeds. */
  failure: string | null = $state(null);
  private pending = 0;
  /** A controller moved while a request was unanswered: ask once more when it is. */
  private again = false;
  private window: RowWindow = FIRST_WINDOW;
  private guard = new ReplyGuard();

  /** The rows to ask for now. */
  get rows(): RowWindow {
    return this.window;
  }

  /** The table scrolled or resized: ask for these rows. */
  show(window: RowWindow): void {
    if (window.first === this.window.first && window.count === this.window.count) return;
    this.window = window;
    void this.refresh();
  }

  /** Drops replies already in flight, e.g. a search for text the user has since changed. */
  invalidate(): void {
    this.guard.invalidate();
  }

  /** Asks again; resolves once the answer is applied. */
  refresh(): Promise<void> {
    return this.send(async (w) => [null, await libraryView(w)], false).then(() => undefined);
  }

  /** Runs one action with the current window and applies its answer. */
  async run(call: (window: RowWindow) => Promise<LibraryView>): Promise<void> {
    await this.send(async (w) => [null, await call(w)], true);
  }

  /** Like `run`, for an action whose answer carries more than the view. */
  runWith<T>(call: (window: RowWindow) => Promise<[T, LibraryView]>): Promise<T | null> {
    return this.send(call, true);
  }

  /**
   * Follows the library until the returned call is made. A tick is skipped while a request is
   * unanswered: asking again would drop that answer, and slow replies would then never show.
   */
  start(): () => void {
    void this.refresh();
    const timer = setInterval(() => {
      if (this.pending === 0) void this.refresh();
    }, POLL_MS);
    // Without the event (no shell, as in tests) the poll still follows.
    const browsed = onLibraryBrowsed(() => this.hurry()).catch(() => null);
    return () => {
      clearInterval(timer);
      void browsed.then((stop) => stop?.());
    };
  }

  /** Asks as soon as nothing is in flight, without dropping the answer on its way. */
  private hurry(): void {
    if (this.pending === 0) void this.refresh();
    else this.again = true;
  }

  private async send<T>(call: (window: RowWindow) => Promise<[T, LibraryView]>, action: boolean): Promise<T | null> {
    const request = this.guard.next();
    this.pending += 1;
    try {
      const [extra, view] = await call(this.window);
      if (action) this.failure = null;
      if (this.guard.accept(request)) this.apply(view);
      return extra;
    } catch (error) {
      // A failed action is worth saying even when a newer request has overtaken it.
      if (action) this.failure = String(error);
      if (this.guard.accept(request)) this.problem = String(error);
      return null;
    } finally {
      this.pending -= 1;
      if (this.again && this.pending === 0) {
        this.again = false;
        void this.refresh();
      }
    }
  }

  private apply(view: LibraryView): void {
    this.problem = null;
    this.view = view;
  }
}
