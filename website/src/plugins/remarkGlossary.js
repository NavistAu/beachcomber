const path = require('path');
const glossary = require('../data/glossary.json');

// Build one combined regex sorted longest-first so multi-word terms ("client template")
// win over shorter substrings.
const patterns = [];
const lookup = new Map();

for (const entry of glossary) {
  for (const m of entry.matches) {
    patterns.push({ text: m, id: entry.id, caseSensitive: Boolean(entry.caseSensitive) });
    lookup.set(entry.caseSensitive ? `CS:${m}` : `CI:${m.toLowerCase()}`, entry.id);
  }
}

patterns.sort((a, b) => b.text.length - a.text.length);

function escapeRegex(s) {
  return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

const regexSource = `\\b(${patterns.map((p) => escapeRegex(p.text)).join('|')})\\b`;
const termRegex = new RegExp(regexSource, 'gi');

const SKIP_TYPES = new Set([
  'heading',
  'code',
  'inlineCode',
  'link',
  'linkReference',
  'definition',
  'html',
  'mdxJsxFlowElement',
  'mdxJsxTextElement',
  'mdxFlowExpression',
  'mdxTextExpression',
  'mdxjsEsm',
]);

function resolveId(matched) {
  if (lookup.has(`CS:${matched}`)) {
    return lookup.get(`CS:${matched}`);
  }
  return lookup.get(`CI:${matched.toLowerCase()}`) || null;
}

function remarkGlossary() {
  return (tree, file) => {
    const filePath = file && file.path ? path.normalize(file.path) : '';
    // Do not auto-decorate the glossary page itself.
    if (filePath.endsWith(path.join('reference', 'glossary.md'))) {
      return;
    }

    let seen = new Set();

    function walk(node) {
      if (!node || !Array.isArray(node.children)) {
        return;
      }

      const nextChildren = [];

      for (const child of node.children) {
        // Reset per ## section (or # title) so deep-linked sections get tooltips too.
        if (child.type === 'heading' && child.depth <= 2) {
          seen = new Set();
          nextChildren.push(child);
          continue;
        }

        if (SKIP_TYPES.has(child.type)) {
          nextChildren.push(child);
          continue;
        }

        if (child.type === 'text' && child.value) {
          termRegex.lastIndex = 0;
          let lastIndex = 0;
          let match;
          let replaced = false;

          while ((match = termRegex.exec(child.value)) !== null) {
            const matchedText = match[0];
            const id = resolveId(matchedText);
            if (!id || seen.has(id)) {
              continue;
            }
            seen.add(id);
            replaced = true;

            if (match.index > lastIndex) {
              nextChildren.push({
                type: 'text',
                value: child.value.slice(lastIndex, match.index),
              });
            }

            nextChildren.push({
              type: 'mdxJsxTextElement',
              name: 'GlossaryTerm',
              attributes: [
                {
                  type: 'mdxJsxAttribute',
                  name: 'id',
                  value: id,
                },
              ],
              children: [{ type: 'text', value: matchedText }],
            });

            lastIndex = match.index + matchedText.length;
          }

          if (replaced) {
            if (lastIndex < child.value.length) {
              nextChildren.push({
                type: 'text',
                value: child.value.slice(lastIndex),
              });
            }
            continue;
          }

          nextChildren.push(child);
          continue;
        }

        walk(child);
        nextChildren.push(child);
      }

      node.children = nextChildren;
    }

    walk(tree);
  };
}

module.exports = remarkGlossary;
