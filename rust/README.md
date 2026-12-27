# MTGA Draft Tool in Rust

The desktop app, ported from the Python code in `../src`. Targets: Linux/Sway
first, macOS second, no Windows.

```sh
cd rust
cargo run --release -p mtga_app
```

Checks:

```sh
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fmt --all --check
```

## Layout

- `crates/mtga_core`: library with the ported logic (no UI, no I/O beyond what a
  module's Python original does).
- `crates/mtga_app`: native `egui`/`eframe` desktop program. Log reading, dataset
  loading, downloads and deck building run on worker threads.
  - `live.rs`: the worker that owns the log scanner.
  - `session.rs`: a dataset plus the analysis of one draft snapshot. No UI types.
  - `resolver.rs`: names for cards the dataset lacks (Arena's database, then
    Scryfall).
  - `ui/core.rs`: the state panels share, and the `Action`s they request.
  - `ui/card_table.rs`: the table every view uses.

## Conventions

- **One Rust module per Python module**: `src/mana_cost.py` becomes
  `mtga_core::mana_cost`; `src/advisor/schema.py` becomes
  `mtga_core::advisor::schema`.
- **Keep Python names**, in snake_case (functions, constants keep their
  `SCREAMING_CASE`). Same argument order. Only rename when Rust forces it.
- **Port behaviour exactly**, edge cases included (missing keys, empty strings,
  `None`, tie-breaking order, rounding). When you must deviate, say so in the
  module's `//!` doc comment.
- **Port the tests.** For each module, grep `tests/` for its name and port the
  relevant cases into a `#[cfg(test)] mod tests` in the same file or into
  `crates/mtga_core/tests/`. Name each test after the Python one or cite it in a
  comment. Add edge-case tests where the Python has no coverage.
- **Done** means `cargo test`, `cargo clippy --all-targets -- -D warnings` and
  `cargo fmt --check` all pass.
- Keep dependencies minimal. Keep desktop dependencies out of `mtga_core`.
- Commits follow the repo `AGENTS.md` (Blaise's identity, signed, no AI
  attribution).

## Cards

Python passes cards around as dicts. Rust uses `mtga_core::card::Card`, a typed
struct that deserializes the same JSON (`card_ratings` entries of
`Sets/*_Data.json`, plus runtime fields like `count` and `text`).

- Fields that Python reads with `card.get(key, default)` are plain fields with
  that default (`null` counts as missing). Fields where "missing" differs from
  the default are `Option`s: `name`, `oracle_text`, `text`, `count`. Use the
  helpers `name_or_empty()`, `count_or_one()` and `rules_text()` instead of
  re-implementing the `get` calls.
- `colors`, `types`, `tags`... stay `Vec<String>`, as stored. `card::Color` is a
  typed WUBRG enum for new code (`Card::color_set()`).
- `deck_colors` is an `IndexMap<String, DeckColorStats>` (file order kept); the
  stats are `Option<f64>`.
- Unknown JSON fields land in `Card::extra` and are written back on serialize,
  so new data fields never break loading.
- `card::SetFile` loads a whole dataset file. To check the loader against real
  data: `MTGA_SETS_DIR=<copy of Sets> cargo test --test real_data -- --ignored`.

## Using the app

Without options it finds Arena's log, fetches the set list, refreshes the
official datasets and follows the draft. It only reads the Arena log.
`--offline` starts without network access; `--help` lists the rest.

### Data folder

| | Folder |
| --- | --- |
| Linux | `~/.config/mtga-draft-tool` |
| macOS | `~/Library/Application Support/mtga-draft-tool` |

`--data-dir` or `MTGA_DRAFT_TOOL_DIR` choose another one. On its first start the
app copies settings, datasets, tier lists, draft logs and saved sessions from
the Python app's `MTGA_Draft_Tool` folder. It never writes there, and refuses to
use it as its own folder, so both apps keep working. The copy happens once;
later changes in one app do not reach the other. File formats are the same.

### Practice draft

```sh
cargo run --release -p mtga_app -- --demo /path/to/BLB_PremierDraft_All_Data.json --seed 7
```

deals random packs from that dataset. Double-click a card to take it.

### Mini Mode on Sway

**Mini Mode** switches the window to a compact view. Started with `--overlay`,
the app opens in that view with its own Wayland app ID, which a Sway rule can
float:

```sway
for_window [app_id="^mtga-draft-tool-overlay$"] floating enable, sticky enable
```

The app ID is fixed when the window opens, so the rule does not apply when
switching to Mini Mode from the full window. "Always on top" has no effect on
Wayland; `sticky` keeps the window visible on every workspace.

## Differences from the Python app

- Its own data folder, see above.
- The live draft keeps being recorded, and stays saved for a restart, while a
  past draft is on screen. Recording also goes on after a restart mid-draft.
- No Tk `.tcl` theme files. The built-in themes keep their names.
- Columns are moved from the header's right-click menu instead of by dragging.
- Suggested decks appear together when all are ready, and tier lists do not
  affect them (nor did they in Python).
- Right-clicking a card always opens a menu; the card image shows on hover.
- Sealed Studio saves after every change, asks before generated decks replace
  yours, and keeps its pool's statistics when you load another set's dataset.
- No splash screen: the window opens at once and reports progress in the top bar.
- No check for a new application version. That check offers upstream's Python
  releases, which would replace this app.
- After a pick the pack view is empty until Arena sends the next pack, instead
  of showing the old pack with the pick marked.

## Development

### Check scanner replay parity

From the repository root, with the Python app's virtual environment:

```sh
.venv/bin/python rust/tools/compare_log_replay.py
```

This compares event, pack and pick, card IDs, pool, and recorded history after
every append. All public draft fixtures run by default, with split lines,
one-line and five-line batches, and the whole file. Pass specific fixture names
or use `--log /path/to/copied/Player.log --chunks 5` for a read-only input copy.
Each scanner writes to its own scratch folder. Do not commit personal logs.

### Check deck building parity

```sh
.venv/bin/python rust/tools/compare_decks.py /path/to/copied/BLB_PremierDraft_All_Data.json
```

deals seeded pools from a dataset and compares the suggested decks and Sealed
builds of both versions card by card.
