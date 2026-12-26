<script lang="ts">
  import { deckName } from '../a11y';
  import Button from '../controls/Button.svelte';
  import { acceptCueSuggestion, dismissCueSuggestion, type DeckInfo } from '../ipc';
  import { nextSuggestion } from './suggestions';

  interface Props {
    deck: number;
    info: DeckInfo | null;
  }

  let { deck, info }: Props = $props();

  const next = $derived(nextSuggestion(info));
  const who = $derived(deckName(deck));

  function answer(send: typeof acceptCueSuggestion): void {
    if (!next) return;
    send(deck, next.trackId, next.frame).catch((error: unknown) =>
      console.error(`openmixer: deck ${deck} cue suggestion`, error),
    );
  }
</script>

{#if next}
  <div class="suggestion" role="group" aria-label={`${who} suggested cue`}>
    <span class="what">
      Vocal at <b class="num">{next.time}</b>
      {#if next.more > 0}<span class="more num">+{next.more}</span>{/if}
    </span>
    <Button
      disabled={!next.hasPad}
      label={`Add ${who} suggested cue at ${next.time}`}
      title={next.hasPad ? 'Save on the first empty hot cue pad' : 'All eight pads are full'}
      onpress={() => answer(acceptCueSuggestion)}
    >
      Add cue
    </Button>
    <Button
      label={`Dismiss ${who} suggested cue at ${next.time}`}
      title="Do not suggest this one again"
      onpress={() => answer(dismissCueSuggestion)}
    >
      Dismiss
    </Button>
  </div>
{/if}

<style>
  .suggestion {
    display: flex;
    align-items: center;
    gap: var(--om-inner-gap);
    min-width: 0;
    padding-bottom: var(--om-inner-gap);
  }

  /* The same broken line as the overview's mark for it. */
  .what {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    padding-left: var(--om-inner-gap);
    border-left: var(--om-cue-marker-width) dashed var(--om-vocal-region);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .more {
    color: var(--om-text-muted);
  }
</style>
