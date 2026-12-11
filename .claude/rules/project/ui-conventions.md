---
paths:
    - src/ui/**
    - src/handlers/**
    - src/view_model/**
---

# UI conventions no lint checks

## Scrollable views

A new scrollable view needs all three, or mouse scroll fights the draw:

- **Clamp only when fully hidden**: the draw moves `scroll` to the selected
  item only when no line of it is visible; a partly visible item keeps the
  user's scroll.
- **Pick the selection by direction**: when the viewport pushes the
  selection out, scrolling up takes `rposition(start <= scroll)`, scrolling
  down `position(start >= scroll)`. One lookup for both loops back on an
  item taller than the view.
- **Clamp to content in the draw**: `scroll.min(total_lines.saturating_sub(visible))`,
  computed where the final line count is known.

Check with wheel, PageUp/PageDown, and a selected item taller than the view.

## Panel vs detail popup

- A dashboard panel shows only the columns needed to scan it; a new metric
  goes into the detail popup unless it replaces a panel column.
- Panel titles are short, popup titles descriptive; the popup name contains
  or extends the panel name. The asymmetry is deliberate.
- Breakdowns under a popup row sit inline on one line (`.ts(60)  .tsx(25)`),
  wrapping only at the width.

## Categories

Unknown items are listed one by one under their raw identifier, ranked with
the known categories by count in one list and drawn dimmer — never folded
into an `Other` row, which hides what they are.

## Keybinds

A global key (`/`, filter, project…) goes into every tab's `help_bar`; a
tab-only key goes into that tab's bar only. `rg help_bar src/ui/` lists them.
