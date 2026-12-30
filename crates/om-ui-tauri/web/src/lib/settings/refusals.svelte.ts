/**
 * Counts refused edits. A settings page draws its controls inside `{#key refusals.count}`: a select,
 * box or field keeps what was picked or typed when the stored value behind it did not change, so
 * after a refusal the controls are drawn again from the page.
 */
export class Refusals {
  count = $state(0);

  add(): void {
    this.count += 1;
  }
}
