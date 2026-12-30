/**
 * Follows a canvas losing and regaining its WebGL context (a driver reset, a suspend). Without
 * `preventDefault` on the loss the browser never restores it. Returns the call that stops watching.
 */
export function watchContext(canvas: EventTarget, lost: () => void, restored: () => void): () => void {
  const onLost = (event: Event): void => {
    event.preventDefault();
    lost();
  };
  canvas.addEventListener('webglcontextlost', onLost);
  canvas.addEventListener('webglcontextrestored', restored);
  return () => {
    canvas.removeEventListener('webglcontextlost', onLost);
    canvas.removeEventListener('webglcontextrestored', restored);
  };
}
