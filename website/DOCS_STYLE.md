# Beachcomber Documentation Style Rubric

Every page under `website/docs/` should meet these standards before release:

1. **Plain, complete sentences.** No telegraphic or spec-comment prose (*"A path may start `~/` (`~user` is an error) and may not be empty. Any other key is an error."*). Write direct technical English that reads smoothly on the first pass.
2. **One idea per paragraph or bullet.** Never mash unrelated rules (path syntax, unknown-key rejection, deprecated key renames) into one dense paragraph. Use short bullets or focused subsections.
3. **Keep current reference docs free of migration trivia.** Do not interrupt reference sections with inline *"Removed keys name their replacement..."* or *"As of 0.11..."* remarks. Put rename/migration notes in a dedicated collapsible/bottom note or changelog.
4. **Define or link concepts before using them.** Avoid unexplained internal jargon (`Source` vs `Provider`, `facet`, `leaf`, `decay`, `memo`) on first mention; link to the defining page or give a one-line gloss.
5. **Progressive complexity.** Introduce one new concept per step in guides and examples; default to the simplest working version (e.g. plain/no-colour tab) with advanced variants in secondary tabs or later sections.
6. **Scannable tables.** Keep standard table cells concise (1–2 short clauses). For rich per-item reference entries, use the 2-row striped `<ItemTable>` / `<Item>` component or subsections.
7. **Accurate, verified CLI & config examples.** Use current flags (`-S`/`--strict`, `-F`/`-FF`, `comb persist`, `comb let`, daemon-managed XDG `init.*`), consistent `comb_*` naming (never `bc_*`), and zero broken links or anchors (`onBrokenAnchors: 'throw'`).
