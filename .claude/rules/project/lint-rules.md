---
paths:
    - scripts/lint.sh
---

# Adding a lint rule

Add new rules by copying an existing block and bumping the number.

**When to add a lint rule** — only patterns likely to recur. Use these gates:

- *Plausible regression*: a future contributor (or AI) would naturally reach
  for the wrong pattern (it autocompletes, it's the obvious helper, etc.).
- *Silent failure*: the wrong pattern doesn't produce a compile/test error,
  and the bug surfaces only later — wrong number on a rare popup, broken
  visual at a rare width, regression after some other change.
- *Single canonical pattern*: there's one right way to do it that's
  expressible as a substring / regex check.
- *Low false-positive rate*: legitimate exceptions are few and easily
  allowlisted.

If a pattern fails any gate (one-shot mistake, compiler/test catches it,
many legitimate variants, or noisy in practice), prefer a doc comment next
to the canonical site or trust review — don't add a lint.
