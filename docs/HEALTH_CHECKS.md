# Health checks (production baseline and post-cutover)

## What is probed

`health_targets(production_root, work_root)` builds URLs from:

1. `http://localhost` or `http://localhost:<Listen-port>` from production `httpd.conf`
2. Each **top-level** folder under `htdocs` that looks like a site (`index.php`, `index.html`, `index.htm`, or `wp-config.php` in that folder), both without a Host override and with `Host: localhost`.
3. Named virtual hosts and their concrete aliases, using their `<VirtualHost>` address and port and `SSLEngine` protocol. Included configuration is expanded in place so included names retain their enclosing bindings.

Automatic discovery is bounded to **40** site folders and **30** virtual-host endpoint/name combinations. Wildcard names and hostname-based bindings that cannot be mapped to an IP are not guessed; configure explicit probes for those layouts. Wildcard/unspecified bindings use loopback; explicit IPv4/IPv6 bindings retain their address. This is a bounded config scan, not Apache's complete configuration interpreter.

MariaDB is checked with a TCP handshake on its configured address and port (default **3306**).

### Extra probes (`cutover-wizard/health-probes.json`)

The automatic upgrade and wizard can add URLs beyond the auto-discovered set. Format:

```json
{
  "probes": [
    { "url": "http://127.0.0.1/", "host_header": "shop.example.test" },
    { "url": "http://127.0.0.1/my-site/", "body_contains": "wp-content" }
  ]
}
```

Legacy `{ "urls": ["http://..."] }` is still read. Optional `body_contains` requires a 2xx/3xx response whose body includes that substring (first 256 KiB).

An existing probe file that cannot be read or parsed blocks operational health capture, including PHP, MariaDB, and phpMyAdmin switches, before services are stopped or live folders are swapped. A missing file is supported. A later phpMyAdmin capture that encounters a damaged file fails the check and follows the selected rollback policy.

Explicit probes take precedence over automatically generated defaults for the same URL and Host header. Multiple distinct content requirements are retained and compared separately. Rechecks preserve the captured requirements, including when the baseline is saved and reloaded.

**Save probe URLs** in the wizard replaces the listed URLs: removing a URL removes all its saved Host/content variants; keeping it preserves every variant and its metadata. Clearing the list removes all extra probes. Automatic upgrade's additional addresses augment existing probes, so leaving that form empty does not erase checks configured separately.

Direct HTTPS requests retain certificate validation. Local HTTP-to-HTTPS redirects use the existing local redirect policy, which permits self-signed certificates for the followed local request. A direct HTTPS target that cannot validate its certificate is recorded as failed, rather than checked as plain HTTP on another port. For a self-signed site, an explicit HTTP entry that redirects to its HTTPS page can use that existing policy.

Relative redirect locations resolve against the application's Host authority. Named-host probes keep that routing identity when following the redirect through the physical local endpoint, including non-default ports. Absolute redirects to another allowed authority use the destination's identity. Only one local redirect is followed; existing timeouts and body limits still apply.

## Baseline and regression

- **Capture health baseline** (while production is still live) saves `cutover-wizard/health-baseline.json`, with the wizard session that captured it and the capture time. Stop production services requires this step to have run live in the session. It is refused once the promote has changed production, or while production's services are stopped for the upgrade.
- **Health check** after services start re-probes the same URLs and compares to the baseline. It refuses a baseline from another session, one saved by an older version (no session recorded; capture it again before the next stop), or one captured after production was last stopped. After a promote, Start production services must have run live since the promote.
- A **regression** is any of these:
  - a URL that answered 2xx/3xx in the baseline doesn't now;
  - a redirect now goes somewhere else, or the local page it leads to stopped loading;
  - a page that loaded cleanly now **shows a PHP fatal or parse error**, even with HTTP 200;
  - MariaDB answered before and doesn't now.

  A page that was already failing in the baseline (including one already showing a PHP error) isn't compared.

The same comparison drives the PHP update's and the phpMyAdmin update's automatic rollback, not only the full upgrade.

### PHP errors behind an HTTP 200

XAMPP ships `display_errors = On`. With that setting, PHP prints a fatal error into the page and still answers **200**, so the status alone can't tell. For every 2xx page the probe also reads the body (the first 256 KiB) and records `php_error` when it finds PHP's error text:

- `<b>Fatal error</b>:` or `<b>Parse error</b>:` (`html_errors` on, PHP's default for the web server);
- `Fatal error:` or `Parse error:` at the start of a line (`html_errors` off, and Xdebug's text mode);
- `PHP Fatal error:` or `PHP Parse error:` (log-style output);
- Xdebug's error table, `( ! )</span> Fatal error:` or `( ! )</span> Parse error:` (Xdebug 3's default `develop` mode).

Warnings, notices and deprecations don't count; they don't stop the page. An error after the first 256 KiB of a page isn't seen. Baselines saved before 2.0.9 have no `php_error` value and still load; their pages are compared by status only.

If the baseline captured **no** successful HTTP URLs, the summary warns that auto-rollback on site checks may not be meaningful.

## Automatic upgrade rollback

On page 9:

- **Put it back automatically** — after the point of no return, failures (including health regressions) can trigger rollback.
- **Include site check failures when putting it back automatically** — when off, a failed after-upgrade site check leaves the new install in place; you roll back manually if needed. Swap/validate/start failures still use auto-rollback when the first box is ticked.

## Advanced wizard

The same health steps exist in the cutover wizard; rollback policy is manual (use **Rollback production**).
