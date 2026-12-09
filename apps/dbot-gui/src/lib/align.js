// Every frame of a running animation repaints the whole window (software compositing),
// so cost scales with the number of distinct frame instants, not with animations.
// All repeating animations use stepped timing on a shared 0.4s grid; this pins their
// start to the timeline origin so the steps of different animations coincide.
export function alignAnimations() {
  let raf = 0;
  const run = () => {
    raf = 0;
    for (const a of document.getAnimations()) {
      if (a.playState === 'running' && a.startTime !== 0 && a.effect?.getTiming().iterations === Infinity) {
        a.startTime = 0;
      }
    }
  };
  new MutationObserver(() => (raf ||= requestAnimationFrame(run))).observe(document.documentElement, {
    subtree: true,
    childList: true,
    attributes: true,
    attributeFilter: ['class', 'data-off'],
  });
}
