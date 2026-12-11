---
paths:
    - src/aggregator/**
    - src/infrastructure/cache.rs
    - src/main_tests.rs
    - src/test_helpers.rs
    - scripts/hooks/pre-push
---

# Fresh-vs-cached agreement and aggregation properties

The fresh-parse ↔ cache-rebuild agreement check (the cache passes through its
on-disk shape between the two walks) runs at three intensities so
the per-commit gate stays fast without losing real-data coverage: **commit** —
`fresh_and_cached_walks_agree_on_sampled_real_files` samples a few quiet real
`~/.claude` files, fast, no-ops on CI; **push** — the pre-push hook runs the
`#[ignore]`d `test_fresh_and_cached_walks_agree_on_real_data`: every per-slice
field equal over every real file not written recently, identity-checked after
both walks so a file that moved mid-run makes the result inconclusive instead
of a false pass; **CI** — `fresh_and_cached_walks_agree_on_fixture`
(deterministic 2-file fixture, also pins absolute values), since CI has no real data. No
real `~/.claude` content is ever committed.

How the folds move with their input — a day split, the project filters, a
reordering, the day / week / month tables — is pinned by property tests over
`test_helpers::walk_usage_rows` (`main_tests.rs::metamorphic`,
`cli.rs::bucket_prop`).
