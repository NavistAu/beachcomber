# Beachcomber Documentation Style Rubric

Every page under `website/docs/` must pass every check below before review.

## 1. Strict terminology (match `reference/glossary.md`)

- Use the exact canonical terms with zero drift:
  - **state** — everything the daemon holds across all paths and facets.
  - **tree** — the resolved JSON-like view of **state** for a given **path**.
  - **key** — any lookup string passed to `comb` (`battery`, `battery.percent`, `battery:final.percent`). Never call a key a "path" or "address".
  - **namespace** — a top-level **node** (the only place a `:facet` attaches). Do not treat a namespace as a different kind of object from a node.
  - **facet** / **sub-facet** — optional `:` qualifier on a namespace (`:final`, `:cache`, `:comb:source:persist`).
  - **field** — everything below the namespace after `.` (or `[index]`).
  - **node** — an object in the tree containing child fields.
  - **leaf** — a single scalar value at the end of a key. Never say *"terminal leaf"* (ambiguous with terminal emulator).
  - **path** — strictly a filesystem directory or file. Never use "path" for dotted key names, and do not flip-flop between "directory" and "path" within a section.
  - **provider** / **Source** / **client template** / **memo** / **layer** / **prototype (`_`)** — only use once introduced in the progression; never leak later concepts (like `provider`) onto earlier tree-only pages.
- **Bold terms of art consistently** whenever using them as defined concepts.

## 2. Progressive, one-thing-at-a-time examples

- **Introduce one new thing per step.** Escalate step by step (e.g., leaf → node → `-f json` → `:facet`).
- **Reuse the same namespace across consecutive steps** so only one variable changes (`battery.percent` → `battery` → `battery -f json` → `battery:final.percent`).
- **Never show multiple examples of the same concept in one block.**
- **Drop unused examples:** if a namespace isn't used in subsequent examples on the page, remove it from the opening diagram/block.
- **Keep hierarchy order consistent** (top-down: namespace → node → leaf; never flip order mid-page).

## 3. Verified facts only

- **Verify every provider, field name, type, and CLI output** against `defaults/*.toml`, `src/`, or a live `comb` run. Never invent fictional namespaces (`team`), guess field types, or fabricate output formatting.
- **Never reference non-public projects** (e.g. `scanline`, `pulse`).
- **Use current CLI flags and XDG paths:** `-S`/`--strict`, `-F`/`-FF`, `-i`/`-e`, `comb persist`, `comb rm`, `comb let`, `${XDG_CONFIG_HOME:-~/.config}/beachcomber/...`, `${XDG_CACHE_HOME:-~/.cache}/beachcomber/...`, consistent `comb_*` naming (never `bc_*`).
- **Link MiniJinja built-in docs** whenever referencing Jinja's standard filters/functions.

## 4. Structure, headings, and callouts

- **Every section gets an `##` heading**, including the opening section under `# Title`, so the right-hand page TOC is complete.
- **No hanging terms in headings:** every term named in a heading must be introduced and explained in that section's body.
- **Callout placement:** use Docusaurus admonitions (`:::note`, `:::tip`, `:::warning`) for side-notes, placed at the **end of the exact section** whose concept they extend — never mid-example and never orphaned in an unrelated section.
- **Filenames match page titles** (e.g., `one-tree-of-values.md` for `# One tree of values`).
- **Zero broken links or anchors** (`onBrokenLinks: 'throw'` and `onBrokenAnchors: 'throw'`).

## 5. Plain English, zero handwaving

- **Plain, complete sentences; one idea per paragraph or bullet.** No telegraphic spec-comment prose, no cutesy prompt-slop intros, and no jargon bukkake.
- **Explain *why* before *how*.** Build core concepts step by step in `concepts/`, and have `reference/` link back to them instead of handwaving architecture inside table cells.
- **Keep current reference docs free of inline migration trivia** (*"Removed keys..."*, *"As of 0.11..."*); put rename/migration notes in a dedicated bottom table or changelog.
- **Scannable tables:** keep cells concise (1–2 clauses); use 2-row striped `<ItemTable>` / `<SubTable>` or subsections for rich descriptions.
