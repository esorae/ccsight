---
paths:
    - src/aggregator/**
    - src/ui/**
    - src/view_model/**
    - src/state.rs
---

# Aggregation conventions no lint checks

- **Per-day averages divide by `calendar_days`** (first activity through
  today), not by active days. Active days may be displayed
  (`Xd (Yd active)`) but never divide — idle days are part of the average.
- **Model keys come in two shapes**: `day_tokens_by_model` holds raw API
  ids, the aggregated maps hold normalized names. Correlating them runs the
  raw key through `crate::aggregator::normalize_model_name` first, or the
  lookup silently misses.
- **A filtered field has an `original_*` twin**: `apply_filter` rebuilds
  the view from it, so a new filtered field needs both.
