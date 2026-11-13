# Local HTTPS

**Status (2026-10-31):** built: library (`src/local_https/`), CLI (`xampp-toolbox https status|apply|trust|remove`), the app's fourth mode **Local HTTPS**, unit and Playwright tests. Tried end to end on a test instance made from the official XAMPP 8.2.12 zip. **Not yet tried:** adding to and removing from the real Trusted Root store (Windows shows its own dialog, so it can't run unattended; the store code is tested against a private store), and a real install's Apache service. Both are for the VM.

## 1. What it's for

`https://localhost` on XAMPP shows a certificate warning: XAMPP ships `conf/ssl.crt/server.crt`, a self-signed certificate for `localhost` with no subject alternative names, which expired in 2019. The usual fix (for example [this guide](https://jtowell.com.au/setting-up-a-self-signed-ssl-certificate-for-localhost-when-using-xampp-on-windows/)) is to edit `makecert.bat`, make a new self-signed certificate and import it into Trusted Root by hand. That has problems this tool avoids:

- The imported certificate's private key sits unencrypted in `apache\conf\ssl.key`. A self-signed certificate without `basicConstraints` can act as an authority, so anyone who copies the key can make certificates the computer trusts **for any website**.
- `127.0.0.1` goes in as a DNS name, which browsers ignore for IP addresses.
- Nothing undoes it, and it's redone by hand every year.

## 2. Decisions (2026-10-31)

| | Decision |
|---|---|
| Where | A fourth mode on the chooser, **Local HTTPS**. The chooser's heading is now "What do you want to do?". |
| Who trusts it | Chosen each time: **just my Windows account** (default; current user's Trusted Root, no administrator rights, Windows asks to confirm) or **every account** (local machine's Trusted Root, administrator). |
| Names | `localhost`, `127.0.0.1`, `::1`, plus the `ServerName`/`ServerAlias` names of Apache's virtual hosts. Names that can only be local (`*.localhost`, `.test`, `.local`, `.lan`, `.internal`, `.home.arpa`, `.invalid`, loopback addresses) are ticked; others can't be chosen, and Set up refuses them. A locally trusted certificate for a real site's name hides the real one. One-word names (`nas`) aren't local (since 2026-11-07): the authority's name limit for `nas` covers every name under it, a whole top-level domain; use `nas.lan`. Authorities that earlier versions issued for one-word names can still be removed, but aren't trusted again. Names can be added. |

## 3. Certificates (`cert.rs`)

- Each apply makes a **new local authority** (ECDSA P-256, `CA:TRUE, pathlen:0`, key usage certSign/cRLSign) with **name constraints** (critical) permitting only the chosen names (a `*.site.test` wildcard permits `site.test`; IPs as /32 and /128). It signs the server certificate and is then dropped: **its private key is never written anywhere**, so nothing else can ever be signed with it.
- The server certificate: ECDSA P-256, the chosen names as SANs (IPs as IP SANs), serverAuth, **397 days** (the longest browsers accept). Renewing is applying again: a new authority replaces the old one in Windows.
- **Browsers refuse a wildcard directly under a one-word name** (`*.localhost`, `*.test`); rustls rejects it as malformed (found in testing). Those names are refused with a suggestion to list the names instead, and a virtual host's `ServerAlias *.localhost` doesn't stop it getting the certificate (no certificate can cover those names, so it's no worse off).
- Files: `apache\conf\xampp-toolbox-https\server.crt`, `server.key`, and `local-authority.crt` (public; for importing on another device).

## 4. Apache (`apache_conf.rs`)

- Reads `conf/extra/httpd-ssl.conf` and `conf/extra/httpd-vhosts.conf`. Blocks if `httpd.conf` doesn't load `ssl_module` or include `httpd-ssl.conf`, or `httpd-ssl.conf` has no `Listen`.
- An HTTPS virtual host (`SSLEngine on`) gets the certificate when **every** name it answers to is covered (XAMPP's `www.example.com` placeholders don't count; a host with no name is the default, `localhost`). **Others are left alone**, so a real site's certificate on the same Apache is never replaced.
- In the hosts it changes, `SSLCertificateFile`/`SSLCertificateKeyFile` are replaced and `SSLCertificateChainFile` commented out. **Each changed line is kept, commented out, right above its replacement** (`# xampp-toolbox-https was: …`); hosts without their own lines get them (`# xampp-toolbox-https added`). Remove puts exactly those lines back, even if the rest of the file was edited since. Each line keeps its own line ending (files can mix CRLF and LF): a file comes back byte for byte.

## 5. Apply and remove (`mod.rs`)

**Apply:** check names and blockers → Apache control (test instance process, or the service with the production opt-in and administrator rights, as the PHP switch) → locks → choose hosts → make the certificate → back up the two configs and any previous certificate files (in memory) → write files and configs → `httpd -t` → restart Apache → **connect to `https://localhost:<port>/` on 127.0.0.1 trusting only the new authority** (proves Apache serves it and the names and constraints validate) → save `local-https.json` in the work folder → ask Windows to trust the authority → remove the previous authority (renewal). A failure before Windows is asked restores the backup and restarts Apache. If Windows' answer is No, Apache keeps the certificate and the page offers **Ask Windows again** (`https trust`).

**Remove:** restore the marked lines → `httpd -t` → restart (on failure the configs are put back as they were) → delete the certificate folder → remove the authority from Windows → archive `local-https.json` to `reports\`.

The app asks for the XAMPP folder typed exactly (as for the PHP switch); the CLI needs `--approve` and, for a real install, `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1` and administrator rights.

## 6. Testing

- Unit tests: certificate contents (name constraints present and critical, deduplicated), name rules, virtual host parsing and selection, point/restore round trips (CRLF, mixed endings, trailing spaces, no final newline, running twice), openssl output parsing, and add/find/remove in a **private** current-user store (`xampp-toolbox-test`, deleted afterwards; never Trusted Root).
- `test-instance create --ssl-port <port>` keeps HTTPS on `127.0.0.1:<port>`.
- End to end on a test instance of stock XAMPP 8.2.12 (HTTPS on 8443) with two extra hosts, `mysite.test` and `shop.com.au`, using `--no-trust`: the default host and `mysite.test` got the certificate (openssl `s_client` verified against the authority: OK), `shop.com.au` kept its own; the authority carried exactly the chosen names as constraints; renewal didn't add lines; remove restored both files byte for byte and Apache served the old certificate again. A failed check (the `*.localhost` case) restored the configs and restarted Apache.
- Playwright: `testHttps` (names, add/refuse a name, preview, administrator gate, typed folder, apply, trust again, remove).

## 7. Open

- **On the VM:** apply and remove for real (Apache service, Trusted Root with Windows' dialog, a browser showing the padlock), "every account" as administrator, and Firefox.
- Renewal reminder: the mode shows the expiry; the mode chooser could warn when it's close.
- Other config files with HTTPS hosts (only `httpd-ssl.conf` and `httpd-vhosts.conf` are read).

## 8. Accounts (audit 2026-11-12, A4-07)

- **Trust status.** "Your Windows account" is the account this process runs as. Elevated with another administrator's
  password, the app is not the signed-in desktop user, so changes to the account's trusted certificates are refused
  and the status line says it can't read that account's store (instead of showing a trusted certificate as not
  trusted). Choose "every account", or start the app as the signed-in account and approve the UAC prompt.
- **Private key.** `server.key` is readable only by SYSTEM, Administrators and the account that wrote it. Apache must
  run as LocalSystem (XAMPP's default for its service) or an administrator. A service changed to run as another
  account fails its start after Local HTTPS is applied; the change is then rolled back and Apache restarted with the
  previous settings. VM check: apply Local HTTPS with the Apache service under a non-administrator account.
