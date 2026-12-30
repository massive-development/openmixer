<script lang="ts">
  import { onMount } from 'svelte';
  import { themeCss, videoChange, videoOutputFrame, videoSettings } from './lib/ipc';
  import { applyThemeCss } from './lib/theme';
  import { decodeVideoPacket, type VideoPacket } from './lib/videoPacket';
  import { singleFlight } from './lib/settings/video';

  /** The pointer hides this long after it last moved. */
  const HIDE_POINTER_MS = 2000;

  let canvas: HTMLCanvasElement;
  let blank = $state(true);
  let hidePointer = $state(false);
  let shown = 0;
  /** A webview with WebCodecs draws I420 itself, so large frames can arrive in that smaller form. */
  const planar = typeof VideoFrame === 'function';

  const pull = singleFlight(async () => {
    const packet = decodeVideoPacket(await videoOutputFrame(shown, planar));
    if (!packet) return;
    shown = packet.frame;
    blank = packet.width === 0;
    if (packet.width === 0) return;
    if (canvas.width !== packet.width) canvas.width = packet.width;
    if (canvas.height !== packet.height) canvas.height = packet.height;
    draw(packet);
  });

  function draw({ pixels, width, height, frame, planar }: VideoPacket): void {
    const context = canvas.getContext('2d');
    if (!context) return;
    if (!planar) {
      context.putImageData(new ImageData(pixels, width, height), 0, 0);
      return;
    }
    const picture = new VideoFrame(pixels, {
      format: 'I420',
      codedWidth: width,
      codedHeight: height,
      timestamp: frame,
      colorSpace: { matrix: 'bt709', primaries: 'bt709', transfer: 'bt709', fullRange: false },
    });
    context.drawImage(picture, 0, 0);
    picture.close();
  }

  /** Stored like the Settings checkbox, which also moves the window. */
  async function setFullscreen(value?: boolean): Promise<void> {
    const current = (await videoSettings()).outputFullscreen;
    const next = value ?? !current;
    if (next !== current) await videoChange({ field: 'outputFullscreen', value: next });
  }

  function onKey(event: KeyboardEvent): void {
    if (event.key === 'Escape') void setFullscreen(false);
    else if (event.key.toLowerCase() === 'f') void setFullscreen();
  }

  onMount(() => {
    themeCss().then(
      (css) => applyThemeCss(document, css),
      (error: unknown) => console.error('openmixer: no theme', error),
    );
    let frame = requestAnimationFrame(function loop() {
      pull().catch((error: unknown) => console.error('openmixer: video output', error));
      frame = requestAnimationFrame(loop);
    });
    let timer = setTimeout(() => (hidePointer = true), HIDE_POINTER_MS);
    const onMove = (): void => {
      hidePointer = false;
      clearTimeout(timer);
      timer = setTimeout(() => (hidePointer = true), HIDE_POINTER_MS);
    };
    window.addEventListener('pointermove', onMove);
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
      window.removeEventListener('pointermove', onMove);
    };
  });
</script>

<svelte:window onkeydown={onKey} />

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="matte" class:still={hidePointer} ondblclick={() => void setFullscreen()}>
  <canvas bind:this={canvas} class:blank aria-label="Mixed video output"></canvas>
</div>

<style>
  .matte {
    position: fixed;
    inset: 0;
    background: var(--om-video-matte);
  }

  .still {
    cursor: none;
  }

  canvas {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: contain;
  }

  .blank {
    visibility: hidden;
  }
</style>
