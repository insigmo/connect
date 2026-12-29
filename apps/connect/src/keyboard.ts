/**
 * Keeps the page above the keyboard of an iPhone, whose webview lays it over the
 * page and moves the page up instead of making it smaller. Android makes the
 * webview smaller, and computers have no such keyboard, so nothing happens there.
 */
export function stayAboveKeyboard(view: VisualViewport | null = window.visualViewport): void {
  if (!view) return;
  const root = document.documentElement;
  const fit = () => {
    // Someone who magnifies the page also sees less of it. `window.innerHeight`
    // is of no use here: on an iPhone it gets smaller together with the view.
    const covered = view.scale === 1 ? Math.max(0, Math.round(root.clientHeight - view.height)) : 0;
    root.style.setProperty('--covered', `${covered}px`);
    root.toggleAttribute('data-keyboard', covered > 0);
    // Either the view or the whole page was moved, and `pageTop` knows of both.
    if (covered > 0 && view.pageTop > 0) window.scrollTo(0, 0);
  };
  view.addEventListener('resize', fit);
  view.addEventListener('scroll', fit);
  window.addEventListener('scroll', fit);
}
