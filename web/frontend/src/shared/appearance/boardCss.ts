const targets = new Map([
  ['.board', ':is(.board-themed-surface,.board-preview-surface)'],
  ['.board-title', ':is([data-testid="board-title"],.board-preview-surface__topbar > strong)'],
  ['.column', ':is(.columns-strip--board-surface,.board-preview-columns) > :is(.column-card,.board-preview-column)'],
  ['.column-card__header', '.column-card__header'],
  ['.column-title', '.column-card__header :is(h3,strong)'],
  ['.card', '.card-tile'],
  ['.card-title', ':is(.card-tile__header,.card-tile) > strong'],
  ['.description', '.card-tile > p.muted'],
  ['.date', '.card-tile__footer > .badge--default'],
  ['.checklist', '.card-checklist-progress'],
  ['.count', '.card-checklist-progress__value'],
  ['.track', '.card-checklist-progress__track'],
  ['.progress', '.card-checklist-progress__track > span'],
]);

const properties = new Set(('background background-color color border border-width border-style border-color border-radius ' +
  'box-shadow text-shadow font font-family font-size font-weight font-style line-height letter-spacing word-spacing ' +
  'text-align text-transform text-decoration padding padding-inline padding-block gap').split(' '));

export const cssKey = (id: string) => 'p2pKanban.boardCss.v1.' + id;
export function readCss(id: string) {
  try { return localStorage.getItem(cssKey(id)) || ''; } catch { return ''; }
}

// Only emit known selectors. Never pass a source stylesheet to the browser.
export function compileCss(source: string, preview = false) {
  if (source.length > 16384) throw Error('Максимум 16 384 символа');
  const root = preview ? '[data-css-preview]' : '[data-testid="board-page"]';
  const input = source.replace(/\/\*[\s\S]*?\*\//g, match => match.replace(/[^\n]/g, ' '));
  const rule = /([^{}]+)\{([^{}]*)\}/y;
  let output = '';
  let offset = 0;
  while (offset < input.length) {
    if (/\s/.test(input[offset])) { offset++; continue; }
    const line = input.slice(0, offset).split('\n').length;
    rule.lastIndex = offset;
    const match = rule.exec(input);
    if (!match) throw Error('Строка ' + line + ' · проверьте скобки правила');
    offset = rule.lastIndex;
    const selectors = match[1].split(',').map(part => {
      const name = part.trim();
      const column = /^\.column:nth-child\(([1-9]\d{0,3})\)$/.exec(name);
      const target = column ? targets.get('.column') + ':nth-child(' + column[1] + ')' : targets.get(name);
      if (!target) throw Error('Строка ' + line + ' · неизвестный селектор ' + name);
      return root + ' ' + target;
    });
    let body = '';
    for (const item of match[2].split(';')) {
      if (!item.trim()) continue;
      const split = item.indexOf(':');
      const key = item.slice(0, split).trim().toLowerCase();
      const value = item.slice(split + 1).trim().replace(/!\s*important$/i, '').trimEnd();
      const simple = value.replace(/\b(?:rgba?|hsla?|linear-gradient|radial-gradient)\(/gi, '');
      if (split < 1 || !properties.has(key) || !/^[\p{L}\d\s#%.,'"_+)\-]+$/u.test(simple)
          || !CSS.supports(key, value)) {
        throw Error('Правило со строки ' + line + ' · проверьте ' + item.trim());
      }
      body += key + ':' + value + ' !important;';
    }
    output += selectors.join(',') + '{' + body + '}\n';
  }
  return output;
}

export function savedRules(id: string) {
  try { return compileCss(readCss(id)); } catch { return ''; }
}

export function previewCss(source: string, previous = '') {
  try {
    return { rules: compileCss(source, true), error: '' };
  } catch (e) {
    return { rules: previous, error: e instanceof Error ? e.message : String(e) };
  }
}
