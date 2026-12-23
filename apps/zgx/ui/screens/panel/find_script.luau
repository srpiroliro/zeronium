-- Find in page and quote highlighting, run by the browser tab (screens/panel/browser):
-- lights matches with the CSS Highlight API, supporting both exact single-node matches
-- and cross-node whitespace-normalized quote matches (for web citations).

return [==[
(() => {
  if (window.__zeroniumFind) return;
  const MOST = 2000;
  let ranges = [], current = -1, style = null;
  const supports = typeof Highlight !== 'undefined' && !!(window.CSS && CSS.highlights);
  const clear = () => {
    if (supports) { CSS.highlights.delete('zeronium-find'); CSS.highlights.delete('zeronium-find-current'); }
    ranges = []; current = -1;
  };
  const skip = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'TEXTAREA']);
  const visibleTextNodes = () => {
    const nodes = [];
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, {
      acceptNode: (n) => {
        const p = n.parentElement;
        if (!p || skip.has(p.tagName)) return NodeFilter.FILTER_REJECT;
        return NodeFilter.FILTER_ACCEPT;
      },
    });
    let n;
    while ((n = walker.nextNode())) nodes.push(n);
    return nodes;
  };
  const collect = (query) => {
    const q = query.toLowerCase(), out = [];
    const nodes = visibleTextNodes();
    for (const n of nodes) {
      if (out.length >= MOST) break;
      const text = n.data.toLowerCase();
      let i = 0;
      while ((i = text.indexOf(q, i)) !== -1 && out.length < MOST) {
        const r = new Range();
        r.setStart(n, i);
        r.setEnd(n, i + q.length);
        out.push(r);
        i += q.length;
      }
    }
    if (out.length > 0) return out;

    // Cross-node whitespace-normalized quote matching (handles quotes spanning <a>, <code>, <em>, etc.)
    const normQuery = query.replace(/[\u2018\u2019]/g, "'").replace(/[\u201C\u201D]/g, '"').replace(/\s+/g, ' ').trim().toLowerCase();
    if (normQuery.length < 4) return out;
    let flat = '';
    const map = [];
    let lastSpace = true;
    for (const n of nodes) {
      const s = n.data;
      for (let i = 0; i < s.length; i++) {
        let ch = s[i];
        if (ch === '\u2018' || ch === '\u2019') ch = "'";
        else if (ch === '\u201C' || ch === '\u201D') ch = '"';
        if (/\s/.test(ch)) {
          if (!lastSpace) {
            flat += ' ';
            map.push({ node: n, offset: i });
            lastSpace = true;
          }
        } else {
          flat += ch.toLowerCase();
          map.push({ node: n, offset: i });
          lastSpace = false;
        }
      }
    }
    let idx = flat.indexOf(normQuery);
    if (idx !== -1 && idx + normQuery.length - 1 < map.length) {
      const start = map[idx];
      const end = map[idx + normQuery.length - 1];
      try {
        const r = new Range();
        r.setStart(start.node, start.offset);
        r.setEnd(end.node, Math.min(end.offset + 1, end.node.data.length));
        out.push(r);
      } catch (_) {}
    }
    return out;
  };
  const paint = () => {
    if (!supports) return;
    const all = new Highlight(...ranges);
    all.priority = 0;
    CSS.highlights.set('zeronium-find', all);
    if (current >= 0) {
      const one = new Highlight(ranges[current]);
      one.priority = 1;
      CSS.highlights.set('zeronium-find-current', one);
    } else {
      CSS.highlights.delete('zeronium-find-current');
    }
  };
  const reveal = () => {
    const r = ranges[current];
    if (!r) return;
    const rect = r.getBoundingClientRect();
    if (rect.top < 0 || rect.bottom > innerHeight) {
      scrollBy({ top: rect.top - innerHeight / 2, behavior: 'smooth' });
    }
  };
  const answer = () => ({ count: ranges.length, current: ranges.length ? current + 1 : 0 });
  const api = {
    find(query, theme) {
      if (!style) {
        const t = theme || {};
        style = document.createElement('style');
        style.textContent = `::highlight(zeronium-find){background:${t.wash || 'rgba(146,119,176,.28)'};color:inherit}` +
          `::highlight(zeronium-find-current){background:${t.accent || '#9277b0'};color:${t.ink || '#fff'};text-decoration:underline}`;
        document.documentElement.appendChild(style);
      }
      clear();
      if (query) {
        ranges = collect(String(query));
        current = ranges.length ? 0 : -1;
      }
      paint();
      reveal();
      return answer();
    },
    step(by) {
      if (!ranges.length) return answer();
      current = (current + (by < 0 ? -1 : 1) + ranges.length) % ranges.length;
      paint();
      reveal();
      return answer();
    },
    clear() { clear(); return answer(); },
  };
  Object.defineProperty(window, '__zeroniumFind', { value: Object.freeze(api), configurable: false, writable: false });
})();
]==]
