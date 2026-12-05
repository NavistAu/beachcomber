# beachcomber's scanline fixture

Copied from beachcomber `feat/one-tree` at `efe4754` (`10-scanline.toml` and the
`model` rows of `cells.json` re-recorded for the effort tag, as beachcomber's
README says; scanline later re-recorded `cache_hit`/`cache_churn` (now in the
`muted` colour, not dim) in
`10-scanline.toml`, those rows of `cells.json` and the two quota-bar `model` rows `A/W/model/22` and
`R/W/model/22` for the new model layout),
`libbeachcomber/tests/fixtures/scanline/` — its README there says how each
file was recorded.

- `10-scanline.toml` — the drop-in scanline generates (phase-6 plan §5.4).
  `tests/materialise_test.rs` holds `materialise::generate` to it byte for
  byte.
- `states.json`, `cells.json` — six states, the twelve widgets at three
  width sets, and the cells each row draws: 216 rows, two pinned to what
  phase 6 draws on purpose. `tests/one_tree_fixture_test.rs` draws every row
  through scanline's own path.

`the_vendored_fixture_is_beachcombers` (`tests/materialise_test.rs`) checks
these copies against the original whenever the `beachcomber` symlink is
there.
