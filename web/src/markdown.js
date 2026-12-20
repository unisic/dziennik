/**
 * The Markdown of the blog's posts, as a tree that Markdown.svelte draws element by element: no text reaches the page
 * as HTML. Blocks: headings (#), paragraphs, lists (- * + and 1.), quotes (>), code (```), rules (---). In the text:
 * **bold**, *italic* or _italic_, `code`, links [text](https://…) to the web, an e-mail (mailto:) or a page of the app
 * (#/…), bare http(s) addresses, and a line break at a line ending in two spaces or a backslash. Anything else, HTML
 * included, stays text.
 */

const FENCE = /^\s*```/;
const HEADING = /^\s{0,3}(#{1,6})\s+(.*?)(?:\s+#+)?\s*$/;
const RULE = /^\s{0,3}([-*_])(?:\s*\1){2,}\s*$/;
const QUOTE = /^\s{0,3}>/;
const ITEM = /^\s{0,3}([-*+]|\d{1,9}[.)])\s+/;

const starts = (line) => FENCE.test(line) || HEADING.test(line) || RULE.test(line) || QUOTE.test(line) || ITEM.test(line);

export function blocks(md) {
  const lines = md.replace(/\r\n?/g, '\n').split('\n');
  const out = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    let m;
    if (!line.trim()) {
      i++;
    } else if (FENCE.test(line)) {
      const code = [];
      for (i++; i < lines.length && !FENCE.test(lines[i]); i++) code.push(lines[i]);
      i++;
      out.push({ type: 'code', text: code.join('\n') });
    } else if ((m = HEADING.exec(line))) {
      out.push({ type: 'h', level: Math.min(m[1].length, 3), spans: spans(m[2]) });
      i++;
    } else if (RULE.test(line)) {
      out.push({ type: 'hr' });
      i++;
    } else if (QUOTE.test(line)) {
      const quoted = [];
      for (; i < lines.length && QUOTE.test(lines[i]); i++) quoted.push(lines[i].replace(/^\s{0,3}>\s?/, ''));
      out.push({ type: 'quote', blocks: blocks(quoted.join('\n')) });
    } else if ((m = ITEM.exec(line))) {
      const ordered = /\d/.test(m[1]);
      const items = [];
      // An item goes on over the lines under it until a blank line, another item or another block.
      for (; i < lines.length && lines[i].trim(); i++) {
        const item = ITEM.exec(lines[i]);
        if (item && /\d/.test(item[1]) === ordered) items.push(lines[i].slice(item[0].length));
        else if (!item && !starts(lines[i])) items[items.length - 1] += `\n${lines[i].trim()}`;
        else break;
      }
      out.push({ type: ordered ? 'ol' : 'ul', start: ordered ? parseInt(m[1], 10) : 1, items: items.map(spans) });
    } else {
      const para = [];
      for (; i < lines.length && lines[i].trim() && !(para.length && starts(lines[i])); i++) para.push(lines[i].replace(/^\s+/, ''));
      out.push({ type: 'p', spans: spans(para.join('\n')) });
    }
  }
  return out;
}

const SAFE = String.raw`https?:\/\/[^\s)]+|mailto:[^\s)]+|#\/[^\s)]*`;
const INLINE = new RegExp(
  [
    String.raw`(\x60+)(.+?)\1(?!\x60)`,
    String.raw`\*\*(.+?)\*\*`,
    String.raw`(?<![\p{L}\p{N}_])__(.+?)__(?![\p{L}\p{N}_])`,
    String.raw`\*(?!\s)(.+?)(?<!\s)\*`,
    String.raw`(?<![\p{L}\p{N}_])_(?!\s)(.+?)(?<!\s)_(?![\p{L}\p{N}_])`,
    String.raw`\[([^\]]+)\]\((${SAFE})\)`,
    String.raw`(https?:\/\/[^\s<]*[^\s<.,:;"')\]!?])`,
  ].join('|'),
  'gsu',
);

/** Text with its line breaks: a hard one after two spaces or a backslash, else a space, as in Markdown. */
function text(s) {
  return s.split(/(?: {2,}|\\)\n/).flatMap((part, i) => [...(i ? [{ type: 'br' }] : []), { type: 'text', text: part.replace(/\n/g, ' ') }]);
}

export function spans(s) {
  const out = [];
  let last = 0;
  for (const m of s.matchAll(INLINE)) {
    if (m.index > last) out.push(...text(s.slice(last, m.index)));
    if (m[1]) out.push({ type: 'code', text: m[2].replace(/\n/g, ' ') });
    else if (m[3] ?? m[4]) out.push({ type: 'b', spans: spans(m[3] ?? m[4]) });
    else if (m[5] ?? m[6]) out.push({ type: 'i', spans: spans(m[5] ?? m[6]) });
    else if (m[7]) out.push({ type: 'a', href: m[8], spans: spans(m[7]) });
    else out.push({ type: 'a', href: m[9], spans: [{ type: 'text', text: m[9] }] });
    last = m.index + m[0].length;
  }
  if (last < s.length) out.push(...text(s.slice(last)));
  return out;
}
