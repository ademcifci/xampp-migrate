# Health checks (production baseline and post-cutover)

## What is probed

`health_targets(production_root)` builds URLs from:

1. `http://localhost` or `http://localhost:<Listen-port>` from production `httpd.conf`
2. One URL per **top-level** folder under `htdocs` that looks like a site (`index.php`, `index.html`, or `wp-config.php` in that folder)

Maximum **40** site URLs. Name-based virtual hosts are **not** probed unless they happen to match the default vhost.

MariaDB is checked with a TCP handshake on port **3306** (from production config).

### Extra probes (`cutover-wizard/health-probes.json`)

The automatic upgrade and wizard can add URLs beyond the auto-discovered set. Format:

```json
{
  "probes": [
    { "url": "http://127.0.0.1/my-site/" },
    { "url": "http://127.0.0.1/", "host_header": "shop.example.test" },
    { "url": "http://127.0.0.1/my-site/", "body_contains": "wp-content" }
  ]
}
```

Legacy `{ "urls": ["http://..."] }` is still read. Optional `body_contains` requires a 2xx/3xx response whose body includes that substring (first 256 KiB).

## Baseline and regression

- **Capture health baseline** (while production is still live) saves `cutover-wizard/health-baseline.json`.
- **Health check** after services start re-probes the same URLs and compares to the baseline.
- A **regression** is a URL that returned 2xx/3xx in the baseline but does not now, or DB was responding before and is not now.

If the baseline captured **no** successful HTTP URLs, the summary warns that auto-rollback on site checks may not be meaningful.

## Automatic upgrade rollback

On page 9:

- **Put it back automatically** — after the point of no return, failures (including health regressions) can trigger rollback.
- **Include site check failures when putting it back automatically** — when off, a failed after-upgrade site check leaves the new install in place; you roll back manually if needed. Swap/validate/start failures still use auto-rollback when the first box is ticked.

## Advanced wizard

The same health steps exist in the cutover wizard; rollback policy is manual (use **Rollback production**).
