---
paths:
    - scripts/demo-assets.sh
    - scripts/demo_data.py
    - scripts/demo-screens.tape
    - docs/assets/**
---

# Screenshots

`docs/assets/*.png` is the one leak surface no lint reaches — a screenshot is
pixels. Regenerate only via `scripts/demo-assets.sh`, which points `HOME` at a
synthetic fixture built by `scripts/demo_data.py`; capturing against the real
`~/.claude` puts project names into a public image. Never press `s` (AI
summary) during a capture — it shells out and pulls real paths into the frame.
