# Beachcomber Documentation Style Rubric

## All pages

### Terminology
- Use canonical terms from `website/docs/reference/glossary.md` verbatim.
- Use one term per concept across the entire documentation.
- Avoid words that collide with another domain meaning in the docs.

*(Glossary term styling and hover tooltips are applied automatically per `##` section by `remarkGlossary` — write glossary terms as normal plain text.)*

### Causal progression (no look-ahead)
- Check `sidebar_position` and `sidebars.ts` before editing to see which concepts earlier pages already cover.
- Treat every page as strictly causal from top to bottom: at any line, only concepts already introduced above it or on earlier pages exist.
- Introduce only one logical step or change at a time across both prose and examples (a single structural anatomy introducing related tree terms together counts as one step).
- Do not tack unshown flags, features, or alternatives onto a step.
- Do not introduce syntax, facets, or flags in prose unless the section's examples actually use them.
- Reuse the same example subject across consecutive steps whenever possible.
- Do not drop unexplained concepts into parenthetical asides (a form of look-ahead error); either explain them properly or defer them to the page that covers them.
- Keep ordering consistent across a page: summary tables, prose, lists, and examples should present items in the same order.
- When splitting a continuous shell session across multiple code blocks, start each follow-up block with a read showing the state carried over from the previous block.
- Do not repeat two examples that demonstrate the same output shape.
- Do not include namespaces, fields, or setup in an opening block if the page never uses them.
- Do not re-explain concepts already covered on an earlier page; link to them instead.

### Verification
- Verify every built-in provider, field, type, CLI flag, and output against `defaults/`, `src/`, or a live `comb` run.
- Pick a built-in provider whose real-world usage naturally fits the operation being demonstrated.
- Label user-created namespaces explicitly as custom rather than implying they are built-in.
- Never reference private or non-public repositories.
- Use `${XDG_CONFIG_HOME:-~/.config}` and `${XDG_CACHE_HOME:-~/.cache}` instead of hardcoded `~/.config` or `~/.cache` paths.
- Use `comb_*` naming for shell functions and helpers.

### Structure and prose
- Give every section an `##` heading, including the opening section under `# Title`.
- Bridge a page's opening `##` heading from terms the reader already knows rather than a new term introduced on that page.
- Ensure every term in a heading is already introduced earlier or defined in that section's body.
- Match each file's filename to its page title (dropping leading articles like `the-` is allowed; `index.md` is exempt).
- Show, don't tell: prefer runnable CLI or config examples over tables or lengthy prose when demonstrating behaviour.
- Introduce each new feature or syntax by stating the situation where you need it before showing the syntax.
- Lead with a mainline example where the feature produces a real result; put empty or outlier cases in a follow-up step or `###` subsection.
- When a shell example returns empty output, follow it with a trailing `$` prompt so the empty result is unambiguous.
- Omit summary table columns that duplicate what the sections below already show (such as an `Example` column).
- Fold short reinforcing examples or clarifications into a callout instead of creating a standalone `##` section.
- Use `:::info` for forward pointers and brief introductions to concepts covered on later pages.
- Do not add a `:::info` callout that only points to the immediately following page; the end-of-page `**Next:**` link already handles that.
- Use `:::note` for clarifications, edge cases, and syntax details about the current section.
- Use `:::tip` for optional shortcuts, best practices, and performance advice.
- Use `:::warning` for gotchas, destructive actions, and behaviour that can surprise or break callers.
- Place every callout at the end of the exact section whose concept it extends.
- Write complete grammatical sentences.
- Limit each paragraph or bullet to one idea.

## Page-type rules

### Concepts (`concepts/`)
- Teach one mental-model layer per page in `sidebar_position` order.
- Cover the full breadth of the page's topic with representative examples rather than making it an extension of the previous page's feature.
- Isolate mid-page forward pointers to later concept pages inside a callout (end-of-page `**Next:**` transitions stay in main prose).
- When a concept page introduces a broad surface area, end with a `:::info` callout pointing to its full reference page.

### Guides and Integrations (`custom-providers/`, `integrations/`)
- Scope each page to one concrete task or tool integration.
- Start with the simplest working example.
- Place optional complexity (such as colours or advanced tuning) in secondary tabs or later steps.
- Link to `concepts/` instead of re-explaining how comb works.

### Recipes (`recipes/`)
- Open directly by stating what the recipe produces and which comb feature it demonstrates.
- Include the runnable config and usage example.

### Reference (`reference/`, `ecosystem/`, `providers/`)
- Optimize for direct lookup (signatures, defaults, availability, exit codes).
- Link back to `concepts/` for architectural explanations instead of handwaving inline.
- Keep historical migration and rename notes out of current reference sections.
- Place migration and rename notes in a dedicated bottom table or changelog.
