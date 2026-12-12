# Identity

`DESIGN.md` is the design system of record: palette, type, layout, copy, and the terminal rules. This
page lists the values that code and icons use, so a reader can find them without the full document.
If a value here disagrees with `DESIGN.md`, `DESIGN.md` wins and this page is wrong.

## Palette

Hex values from the `palette` block at the top of `DESIGN.md`.

| Name | Hex | Used for |
|---|---|---|
| ground | `#141B17` | the page |
| surface | `#19221D` | header bar, panels, menus |
| raised | `#202B25` | hover, current tab, command chip |
| well | `#0F1512` | logs and configuration text; the only surface darker than the ground |
| line | `#2A3730` | row dividers, panel borders |
| line-2 | `#37473E` | button, stepper and segmented-control borders |
| ink | `#DDF0D8` | primary text |
| ink-2 | `#A9BEAC` | secondary text |
| ink-3 | `#8A9F90` | hints, ids, units, axis labels |
| log-dim | `#76897B` | dim lines inside a log well |
| sage | `#A8D5A2` | the only accent: focus ring, primary button, held-thread marks |
| sage-ink | `#10190F` | text on a sage fill |
| run | `#8FD08A` | work in progress |
| pass | `#B9E4B0` | a finished pass |
| wait | `#E9CF8A` | a wait and its reason |
| pre | `#E8B08C` | work paused to make room (preempted) |
| fail | `#E08C84` | a failure |
| cushion | `#86C3BA` | memory |
| idle | `#2C3C33` | a thread or track with nothing on it |

## Terminal colours

From "The Terminal Colour Rule" in `DESIGN.md`. Each state has a palette index, a glyph, and a
16-colour fallback (`crates/airspace-term/src/palette.rs`). With `NO_COLOR` set, the glyph alone must carry the state.

| State | Palette index | Colour | Glyph |
|---|---|---|---|
| passed | 151 | green | `✓` |
| running, busy | 114 | bright green | `▶` `■` |
| waiting | 222 | yellow | `…` |
| preempted | 216 | magenta | `↺` |
| failed | 174 | red | `✗` |
| idle | 65 | bright black | `·` |
| memory cushion | 109 | cyan | `┃` |
| labels | 245 | bright black, plain | none |

In the terminal board, used memory is `█` drawn as the running role (114) and free memory is `░`
drawn as the idle role (65), per `crates/airspace-term/src/board.rs`.

## Icon files

`packaging/icons/` holds the application icon at three sizes, 16, 32 and 128 px. Each size has a
version for dark backgrounds (no suffix; sage and pale-ink strokes) and a `-light` version for light
backgrounds (dark greens). Each is an SVG with a matching PNG.

- `airspace-16.svg`, `airspace-32.svg`, `airspace-128.svg` and their `.png` files
- `airspace-16-light.svg`, `airspace-32-light.svg`, `airspace-128-light.svg` and their `.png` files
- `packaging/icons/render.sh` regenerates each PNG from its SVG with ImageMagick (`magick`).

`tests/identity/icons-test.sh` checks that each of the 12 files exists, that each PNG header is the
expected width and height, that each SVG has the matching `viewBox` and `width`/`height`, and that no
SVG contains an unresolved CSS `var(`. Run it directly with `sh tests/identity/icons-test.sh`.
