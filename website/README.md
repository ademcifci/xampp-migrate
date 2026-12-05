# XAMPP Toolbox launch site

Static marketing and download page for [GitHub Pages](https://pages.github.com/). Source lives in `website/` so it does not collide with the repo’s Markdown `docs/` folder.

## Local preview

```powershell
npx --yes serve website
```

Open the URL shown (usually `http://localhost:3000`).

## Publish on GitHub Pages

1. In the repository on GitHub: **Settings → Pages**.
2. Under **Build and deployment**, set **Source** to **GitHub Actions** (required before the first deploy; the workflow uses `enablement: true` on later runs).
3. Merge or push `.github/workflows/pages.yml` to `main`. The workflow deploys the `website/` folder on each push that touches it.

The site URL will be:

`https://<user-or-org>.github.io/xampp-migrate/`

(Replace with your fork’s owner/name if different.)

## Before each release

Update `website/release-downloads.json` and matching copy in `index.html`:

- `version`, `msi_filename` (exact name on the GitHub release — may use dots instead of spaces in `XAMPP Toolbox_…`)
- Hero eyebrow (`v3.5.3`)
- MSI `href` under `releases/download/v<version>/…`
- SHA-256 values from the root `release-hashes.json` for that version

After publishing a release, the **website** CI job curls the MSI URL; it fails if the asset name does not match.

### Refresh screenshots

Captures are committed under `assets/screenshots/`. Regenerate from the mocked UI tests, then sync:

```powershell
npm run build
node ui-tests/log-viewer.mjs
npm run test:ui   # includes carry-review screenshots
powershell -NoProfile -ExecutionPolicy Bypass -File website\scripts\sync-screenshots.ps1
```

### Accessibility checks

Colour pairs for the launch site are listed in `.contrast-palette.json`. Verify with the Intopia contrast script (from your intopia-web-accessibility skill):

```powershell
node <path-to-intopia-skill>\scripts\check-colour-contrast.js website\.contrast-palette.json
```