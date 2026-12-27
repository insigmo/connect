/**
 * Runs inside a page. Returns what is wrong with it: text with too little
 * contrast, controls without a name, small targets, or content that is wider
 * than the window.
 */
export function checkPage() {
  const problems = [];
  const parse = (color) => {
    const [r, g, b, a = 1] = color.match(/[\d.]+/g).map(Number);
    return { r, g, b, a };
  };
  const over = (top, below) => ({
    r: top.r * top.a + below.r * (1 - top.a),
    g: top.g * top.a + below.g * (1 - top.a),
    b: top.b * top.a + below.b * (1 - top.a),
    a: 1,
  });
  const luminance = ({ r, g, b }) => {
    const [x, y, z] = [r, g, b].map((value) => {
      const part = value / 255;
      return part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * x + 0.7152 * y + 0.0722 * z;
  };
  const backgroundOf = (element) => {
    const layers = [];
    for (let at = element; at; at = at.parentElement) {
      const color = parse(getComputedStyle(at).backgroundColor);
      if (color.a > 0) layers.push(color);
      if (color.a === 1) break;
    }
    return layers.reverse().reduce((below, top) => over(top, below), { r: 255, g: 255, b: 255, a: 1 });
  };
  const label = (element) =>
    `<${element.tagName.toLowerCase()} class="${element.getAttribute('class') ?? ''}"> ${(element.textContent ?? '').trim().slice(0, 40)}`;

  // Only the top layer matters while a dialog is open.
  const root = document.querySelector('dialog[open]') ?? document.body;
  const isVisible = (element) => {
    const { width, height } = element.getBoundingClientRect();
    return width > 1 && height > 1 && element.checkVisibility({ opacityProperty: true, visibilityProperty: true });
  };

  for (const element of root.querySelectorAll('*')) {
    const hasText = [...element.childNodes].some((node) => node.nodeType === 3 && node.textContent.trim());
    if (!hasText || !isVisible(element) || element.closest('.vh')) continue;
    const style = getComputedStyle(element);
    const background = backgroundOf(element);
    const [a, b] = [luminance(over(parse(style.color), background)), luminance(background)];
    const contrast = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
    const size = Number.parseFloat(style.fontSize);
    const isLarge = size >= 24 || (size >= 18.66 && Number(style.fontWeight) >= 700);
    if (contrast < (isLarge ? 3 : 4.5)) problems.push(`contrast ${contrast.toFixed(2)}: ${label(element)}`);
  }

  for (const control of root.querySelectorAll('button, input, textarea, select, [role=tab]')) {
    if (!isVisible(control)) continue;
    const name =
      control.getAttribute('aria-label') ||
      control.textContent.trim() ||
      [...(control.labels ?? [])].map((other) => other.textContent.trim()).join('');
    if (!name) problems.push(`no name: ${label(control)}`);
    // A click on its label works as well.
    const target = (control.type === 'checkbox' && control.closest('label')) || control;
    const { width, height } = target.getBoundingClientRect();
    const isInText = control.matches('.link-in-text, .cover, .quote, h1 button');
    if (!isInText && (width < 44 || height < 44)) {
      problems.push(`target ${Math.round(width)}×${Math.round(height)}: ${label(control)}`);
    }
  }

  // A long name ends in dots, although the element that holds it is wider.
  const isCut = (element) => getComputedStyle(element.parentElement).textOverflow === 'ellipsis';
  for (const element of root.querySelectorAll('*')) {
    const { right, left, width } = element.getBoundingClientRect();
    if (width > 1 && isVisible(element) && !element.closest('svg, .vh') && !isCut(element) && (right > innerWidth + 1 || left < -1)) {
      problems.push(`outside of the window: ${label(element)}`);
    }
  }
  return problems;
}
