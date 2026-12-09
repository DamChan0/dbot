// Svelte action: marks elements outside the viewport (or clipped by a scroller) with
// `data-off`, so their CSS can pause ambient animations nobody can see.
let io;

export function inView(node) {
  io ??= new IntersectionObserver((entries) => {
    for (const e of entries) e.target.toggleAttribute('data-off', !e.isIntersecting);
  });
  io.observe(node);
  return { destroy: () => io.unobserve(node) };
}
