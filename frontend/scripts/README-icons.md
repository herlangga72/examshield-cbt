# Icon subset

The app no longer loads Font Awesome from a CDN. `src/lib/assets/fa-subset.css`
and `src/lib/assets/fa-solid-subset.woff2` contain only the solid glyphs this
app uses. The CSS is imported from `src/app.css` and provides the `.fas`
base class plus one `.fa-*::before` rule per icon.

Adding an icon:

1. Use an icon name that exists in Font Awesome Free 6.0.0. Names added in 6.1
   or later (`fa-shield-halved`, `fa-webhook`, `fa-chart-simple`,
   `fa-mobile-screen`) are not available. Use `fa-shield`, `fa-link`,
   `fa-chart-column`, and `fa-mobile-screen-button` instead.
2. Add the class to a Svelte file.
3. Regenerate the subset, otherwise the glyph renders as a missing box.

Regeneration:

```bash
# One time, in a scratch virtualenv:
python3 -m venv /tmp/fa-venv
/tmp/fa-venv/bin/pip install fonttools brotli

# Source files (public, pinned to 6.0.0):
curl -sS -o /tmp/fa.css https://cdnjs.cloudflare.com/ajax/libs/font-awesome/6.0.0/css/all.min.css
curl -sS -o /tmp/fa.ttf https://cdnjs.cloudflare.com/ajax/libs/font-awesome/6.0.0/webfonts/fa-solid-900.ttf

# Collect every fa-* token in frontend/src, resolve its codepoint from
# /tmp/fa.css with a rule matching `.fa-<name>:before`, then run:
/tmp/fa-venv/bin/pyftsubset /tmp/fa.ttf \
  --output-file=src/lib/assets/fa-solid-subset.woff2 \
  --flavor=woff2 \
  --unicodes=U+F007,U+F013,... \
  --layout-features='*' \
  --no-hinting \
  --desubroutinize
```

Keep `src/lib/assets/fontawesome-6.0.0-license.txt` with the generated font.
