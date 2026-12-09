// Markdown-lite for lead replies: paragraphs, fenced code, lists, `code`, **bold**.
// Returns plain data (no HTML strings), so nothing is ever injected with {@html}.

const INLINE = /(`[^`\n]+`|\*\*[^*\n]+\*\*)/;

/** "a `b` **c**" → [{k:'t',s:'a '},{k:'code',s:'b'},…] */
export function inline(src) {
  return src
    .split(INLINE)
    .filter(Boolean)
    .map((s) =>
      s.startsWith('`') ? { k: 'code', s: s.slice(1, -1) } : s.startsWith('**') ? { k: 'b', s: s.slice(2, -2) } : { k: 't', s },
    );
}

const BULLET = /^\s*[-*]\s+(.*)$/;
const NUMBER = /^\s*\d+[.)]\s+(.*)$/;

/** Blocks: {k:'p'|'code'|'ul'|'ol', ...}. */
export function parse(src) {
  const blocks = [];
  const lines = src.replace(/\r\n?/g, '\n').split('\n');
  let para = [];
  let i = 0;
  const flush = () => {
    if (para.length) blocks.push({ k: 'p', parts: inline(para.join('\n')) });
    para = [];
  };
  while (i < lines.length) {
    const line = lines[i];
    if (line.trimStart().startsWith('```')) {
      flush();
      const code = [];
      i++;
      while (i < lines.length && !lines[i].trimStart().startsWith('```')) code.push(lines[i++]);
      i++; // closing fence (or end of text)
      blocks.push({ k: 'code', text: code.join('\n') });
      continue;
    }
    const m = BULLET.exec(line) ?? NUMBER.exec(line);
    if (m) {
      flush();
      const k = BULLET.test(line) ? 'ul' : 'ol';
      const re = k === 'ul' ? BULLET : NUMBER;
      const items = [];
      while (i < lines.length && re.test(lines[i])) items.push(inline(re.exec(lines[i++])[1]));
      blocks.push({ k, items });
      continue;
    }
    if (!line.trim()) flush();
    else para.push(line.replace(/^#{1,6}\s+/, ''));
    i++;
  }
  flush();
  return blocks;
}
