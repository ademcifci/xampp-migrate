# Local domains

**Status (2026-10-31):** built: library (`src/local_sites/`), CLI (`xampp-toolbox sites list|check|add|remove`), the app's fifth mode **Local domains**, unit and Playwright tests. Tried end to end on a test instance made from the official XAMPP 8.2.12 zip, with a scratch hosts file. **Not yet tried:** the real hosts file and a real install's Apache service (the VM).

## 1. What it does

Serves a folder at a name of its own: `D:\xampp\htdocs\mysite` at `http://mysite.test/` (and, optionally, `https://mysite.test/`) instead of `http://localhost/mysite/`. The folder isn't moved or changed, and its old address keeps working.

## 2. Decisions (2026-10-31)

| | Decision |
|---|---|
| Where | A fifth mode on the chooser, **Local domains**, separate from Local HTTPS. HTTPS for a site uses Local HTTPS's certificate, re-issued to include the name. |
| Suggested name | `<folder>.test`. Any name can be typed. A name that could be a real website's (not `.test`, `.localhost`, `.local`, `.lan`, `.internal`, `.home.arpa`) gets a warning: while it's set up, this computer opens the local folder instead of the real site. `.local` gets a warning (Windows' network device discovery makes it slow). |
| WordPress | **Warn only.** A folder with `wp-config.php` gets a warning with the WP-CLI commands to change `home`/`siteurl` and search-replace the old address. The database isn't touched. A `.htaccess` `RewriteBase` other than `/` gets a warning too. |

## 3. What changes

- **Apache:** the sites' virtual hosts go in `apache\conf\extra\xampp-toolbox-sites.conf`, a file this app owns and rewrites in full, included once from the end of `httpd.conf` (`# xampp-toolbox local domains: their virtual hosts` + `Include conf/extra/xampp-toolbox-sites.conf`). Each site gets a `*:<http port>` host and, with HTTPS, a `*:<https port>` host using Local HTTPS's `server.crt`/`server.key`, both with `<Directory>` granting access (`AllowOverride All`, so `.htaccess` works). Each host also sets a response header, `X-Xampp-Toolbox-Site: <name>` (inside `<IfModule headers_module>`), so the served-site check can tell its answer from another host's (2.0.12).
- **This computer only:** a site restricted to this computer gets `Require local` in its own hosts. If its folder is inside `htdocs` (a junction under `htdocs` included), the same folder is also served by the default host at `http://<this computer>/<folder>/`, which stock XAMPP opens to the network. So the file also restricts the folder itself, outside any virtual host: `<Directory "<folder>"> Require local </Directory>` (2.0.12). Before that, only the new name was restricted. The network default follows links: a junction under `htdocs` to a folder elsewhere starts as this computer only, as any folder outside `htdocs` does.
- **The default site:** once Apache has a name-based host on a port, unknown names (including `localhost`) go to the first one. If `httpd-vhosts.conf` has no host on the HTTP port, the file starts with a `localhost` host serving `htdocs`, so `http://localhost/` and `http://localhost/<folder>/` behave as before.
- **Hosts file:** `127.0.0.1` and `::1` for each name, in one block between `# xampp-toolbox local domains (begin)` and `(end)` markers. Nothing outside the block is touched; the file's line endings are kept. Needs administrator rights (so does restarting the Apache service).

## 4. Add and remove

**Add:** check (name valid and not `localhost`/an address/a wildcard; not already set up; no Apache host already claims it; folder exists; HTTPS possible) → with HTTPS, Local HTTPS re-issues the certificate for its names plus every HTTPS site's (its own served-certificate check is off here, since the new site isn't in Apache yet) → back up `httpd.conf`, the sites file and the hosts file → write all three → `httpd -t` → restart → **`httpd -S` must list the name in the sites file**, and Apache must answer `http://<name>/` (and `https://<name>/`, validated against Local HTTPS's authority), resolved to 127.0.0.1 so the check doesn't depend on the hosts file. The answer must carry the site's `X-Xampp-Toolbox-Site` header: a `<VirtualHost 127.0.0.1:80>` in `httpd-vhosts.conf`, or the same name in another included file, would otherwise answer instead and pass the check (2.0.12). Only when `httpd.conf` doesn't load `mod_headers` is an answer alone accepted → save `local-sites.json`. Any failure restores the three files and restarts Apache.

**Remove:** the same files rewritten without the site (the sites file and the include are removed with the last site), test, restart. The folder isn't touched; the certificate keeps the name until it's next issued (harmless).

## 5. Found while building

- **Local HTTPS's served-certificate check was wrong whenever Apache has `*:443` hosts:** it connected as `localhost`, but a `_default_:443` host loses to any `*:443` host, so `localhost` went to another site with another certificate. It now asks `httpd -S` where each chosen name goes and checks the names that land on a host using the new certificate; if none do, it says where they go instead.

## 6. Testing

- Unit tests: the hosts block (add, replace, remove byte for byte, other entries), the sites file (localhost first only when needed, HTTPS hosts only for HTTPS sites), the include (once, removable), ports, `httpd -S` parsing and routing (aliases, defaults, single-host ports).
- End to end on a stock XAMPP 8.2.12 test instance (HTTP 8183, HTTPS 8443) with a scratch hosts file: a clash with an existing host refused; `blog.test` (in `htdocs`, HTTPS) and `other.test` (a folder outside `htdocs`, HTTP) added; each served its folder; `blog.test`'s certificate verified against the authority; `http://localhost/` and `http://localhost/blog/` unchanged; both removed; `httpd.conf`, the hosts file, `httpd-ssl.conf` and `httpd-vhosts.conf` back byte for byte.
- Playwright: `testSites`.

## 7. Open

- **On the VM:** add and remove for real (hosts file, Apache service), with and without HTTPS, and a WordPress folder.
- VM acceptance for the edit and compatibility-path features described below.
- Hosts with their own `ServerName` on the HTTP port in other files than `httpd-vhosts.conf` aren't considered for the default-site decision.

## 8. Editing and compatibility paths (2026-11-14)

Each saved domain has an **Edit** action. It loads the domain, folder, HTTPS setting and compatibility paths. **Cancel edit** leaves the current site untouched. The preview compares the original and proposed settings, requires elevation and a freshly typed installation folder, then applies a single replacement transaction. It does not remove the old site first. Existing ownership checks, operation locks, configuration test, restart, served-site checks and durable recovery cover edits. Other domains and unrelated hosts mappings are preserved; failures restore the prior configuration and saved site state. Older records default to no compatibility paths.

The read-only static path check scans HTML, PHP source, CSS and JavaScript under the selected folder, without executing scripts. It looks for root-relative references that do not exist at their requested path but do match a file after removing an initial prefix. For example, `/dashboard/stylesheets/all.css` with a real `stylesheets/all.css` suggests `/dashboard/`. Findings include source filenames and example URLs. Nothing is selected automatically. The scan excludes hidden/dependency/cache/log directories and links, limits depth to four, and caps files, entries, bytes and reference checks. It reports inspection limits. WordPress URLs and `.htaccess` RewriteBase warnings remain in place; generated URLs, redirects and database/application base URLs need manual review.

Optional compatibility paths are edited one per line. They map only to the chosen site's own folder using scoped Apache `Alias` directives in both HTTP and HTTPS hosts. The homepage remains `/`; existing navigation links may still display the old prefix. No website files or databases are rewritten. Paths are restricted to simple slash-separated letters, digits, hyphens and underscores; traversal, config injection, duplicate/nested mappings and mappings hiding existing filesystem content are refused. The configuration renderer revalidates the syntax of persisted mappings whenever Local domains rebuilds the managed file. Whether a mapping hides a real folder is checked when that site is added or edited. For sites already saved, it's reported as a warning naming the site and path (2.0.12): before that, a folder one site gained later made every other site's add, edit or removal fail. Certificate renewal updates the shared certificate at its existing paths and leaves the managed domain/alias file in place.

Regression checks cover backward-compatible state loading, dashboard-style detection, config escaping/path validation, HTTP/HTTPS alias output, edit conflicts, restored files after configuration/restart failures, and the browser add/edit/cancel/confirmation/persistence/failure journey at desktop and smaller window sizes. These checks use disposable fixtures and a mocked browser backend; live service/MSI acceptance remains separate.
