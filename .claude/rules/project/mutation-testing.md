---
paths:
    - scripts/mutants.sh
    - .cargo/mutants.toml
    - scripts/hooks/pre-push
---

# Mutation testing (manual)

Line coverage says a line ran, not that a test checked it. `scripts/mutants.sh`
(cargo-mutants) breaks one line at a time over the lines changed since
`origin/main`; a survivor is code no test checks. A run takes minutes, so it is
no gate or CI job: pre-push only reports how many mutants a push carries, and
`CCSIGHT_MUTANTS=1 git push` runs them there, a survivor stopping the push. A
manual run skips what the last run caught; the push runs `--fresh`, since a test
weakened since then would no longer catch them. Close a survivor with a property
test against a reference model built alongside the input
(`search.rs::a_query_parses_into_the_filters_its_tokens_name`); delete code no
input reaches, since a survivor there marks dead code, not a missing test; list
one that cannot change behaviour in `.cargo/mutants.toml` with its reason.
