# 06 Local HTTPS, Local domains, hosts file, config transaction and atomic I/O: reviewer report

This was a read-only review against `97baaa9`. One throwaway standard-library-only crate in the scratchpad confirmed two things:

- `std::fs::rename` onto a read-only target fails with code 5, and the target keeps its content.
- An even-length CP1252 hosts text (`# D\xe9veloppement local\r\n127.0.0.1 my.box2\r\n`) decodes as UTF-16LE without error.

## Findings

### #1 HIGH (CONFIRMED): HTTPS Remove deletes certificate files that unmarked config lines still use

- **Where:** `local_https/mod.rs:897-915` restores the config, runs `config_test`, stops and starts Apache, and only then runs `remove_dir_all(cert_dir)`. `apache_conf.rs:253-289` only restores lines directly after its markers. `mod.rs:837-856` checks dependencies in the sites file only.
- **What happens:** the user copies an HTTPS vhost without its marker comment, or the markers get stripped. `httpd -t` passes because the files still exist, Apache restarts, and then the files are deleted. The report says the settings are back. At the next service restart: "SSLCertificateFile does not exist", Apache won't start, and every site is down.
- **Fix:** rename `cert_dir` aside before `config_test`, or scan all SSL configs and `httpd.conf` for paths under `cert_dir`.

### #2 HIGH (decode CONFIRMED, Windows parsing PLAUSIBLE): an ANSI hosts file of even length is decoded as UTF-16LE and rewritten as UTF-16 with a BOM

- **Where:** `hosts.rs:50-56` (fallback without a BOM) and `:85-94` (writes back `FF FE`). `production_backup.rs:74-77` reads it as UTF-16 again on rollback.
- **What happens:** the text decodes to garbage, the line ending becomes `\n`, and our block is appended in UTF-16LE. Add still reports success, because `check_served` pins 127.0.0.1 (#9). After a rollback the file never goes back to the original bytes.
- **Fix:** without a BOM, accept UTF-16LE only when most odd-offset bytes are `0x00`. Otherwise refuse with "save as UTF-8".

### #3 MEDIUM (CONFIRMED): rollback and recovery write hosts before restoring the Apache files, and a read-only hosts file stops them half-way

- **Where:** `production_backup.rs:70-85` writes hosts with `?` before `.restore()`. `local_sites/mod.rs:577-580` writes the conf and `httpd.conf` before `write_hosts`. `safety_io.rs:237-241` treats read-only as not transient.
- **What happens:** with hosts set `+R` (Spybot, "hosts protection" guides), Add writes the conf and the Include, and the hosts write fails. Rollback fails on its own hosts write and never restores `httpd.conf`. An HTTPS add leaves its certificate and `httpd-ssl.conf` live. The intent is never cleared, so every retry and component update is blocked. The only message is "Access is denied".
- **Fix:** restore the non-hosts files first, collect errors instead of returning on the first, skip the hosts write when its text hasn't changed, and make read-only hosts a Blocker in `check()`.

### #4 MEDIUM (CONFIRMED; cause (c) PLAUSIBLE): rollback and recovery need `httpd -t` and a service start to succeed, with no baseline

- **Where:** `local_config.rs:123-130` and `185-189`. `mod.rs:653-656` and `local_sites/mod.rs:583-586` run no config test and no state check before `Transaction::begin`.
- **What happens:** the change becomes permanently pending and blocks every update when:
  - (a) the current config already fails `-t`;
  - (b) the service is disabled, or port 80/443 is held by IIS, VMware or Skype;
  - (c) httpd was started from `apache_start.bat` or the Control Panel;
  - (d) the stop is still pending after 60 s (`services.rs:637-662`).

  It also starts a service the user had deliberately stopped.
- **Fix:** test the baseline config and record the service state before `begin`, then refuse if either is bad. Clear the intent once the files are restored, report Apache separately, and don't start a service that was stopped.

### #5 MEDIUM (PLAUSIBLE; no account check CONFIRMED): with over-the-shoulder elevation, trust for "your Windows account" lands in the admin's store

- **Where:** `store.rs:209-216` uses the process's CurrentUser store. Related: `mod.rs:202`, `:677-683`, `:776-798`, and `store.rs:313-317` with `mod.rs:816`, where "not found" counts as removed.
- **What happens:**
  - Elevated Apply puts the CA in ADMIN's Root store, and the UI says "Trusted".
  - A non-elevated trust followed by an elevated Remove finds nothing, reports it removed, and the CA stays in the user's store.
- **Fix:** record the account SID and refuse CurrentUser operations when it differs from the session's user.

### #6 MEDIUM (CONFIRMED): CLI `https apply` without `--name` (renewal) drops the HTTPS local domains from the certificate

- **Where:** `main.rs:2105-2111`, `mod.rs:286-299` (reads only `SSL_CONFIGS`), `:572-699`. The GUI lets the user untick names without a warning (`https.ts:336-344`).
- **What happens:** the renewed certificate doesn't cover `shop.test`, but the shop.test vhost serves it.
- **Fix:** include the HTTPS sites' names, or refuse.

### #7 MEDIUM (CONFIRMED): the user's own hosts line for a domain is a Check warning, but Add refuses after reissuing the certificate and restarting Apache twice

- **Where:** `local_sites/mod.rs:309-316` (warning), `hosts.rs:194-198` (refusal), `local_sites/mod.rs:489-514` (`apply` runs first).
- **What happens:** the same predicate also breaks Remove of another site and recovery. The message says both "nothing was changed" and "restored".
- **Fix:** use the same predicate in `check()` as a Blocker, and run the hosts dry run before `apply`.

### #8 MEDIUM (CONFIRMED): "Allow outside htdocs" accepts the XAMPP root and its `apache/conf` and `mysql/data` folders

- **Where:** `local_sites/mod.rs:326-345`, `services.rs:373-375`, `conf.rs:46-51`.
- **What happens:** they're served with Indexes and `Require all granted`. Stock `Listen 80` binds every interface, so the LAN can read the keys, the passwords in `config.inc.php`, and the database files.
- **Fix:** refuse those folders, and use `Require local` outside htdocs.

### #9 MEDIUM (PLAUSIBLE): Add never resolves the name through Windows and never flushes DNS

- **Where:** `local_sites/mod.rs:600-639`. `hosts.rs:19-25` ignores `DataBasePath`.
- **What happens:** "Site added" is reported even when the name doesn't resolve.

### Low (CONFIRMED unless marked)

| # | Finding | Where |
|---|---|---|
| #10 | Junction project folders under htdocs are refused because the path is canonicalized. | `services.rs:370-382`, `safety_io.rs:37`, `local_sites/mod.rs:324-356` |
| #11 | Trust cleanup is impossible once the install is gone or renamed. `resolve_root` and `apache_control` run even when only `finish_removal` is needed. | `mod.rs:860-868`, `:155-169`, `https_commands.rs:10-14` |
| #12 | A declined removal of the old authority shows as "not trusted". | `mod.rs:676-683`, `:793-797`, `https.ts:534-540` |
| #13 | Bad `authority_der` hex silently skips trust removal. | `mod.rs:60-62` with `unwrap_or_default`, `store.rs:315-317`, `mod.rs:816-821` |
| #14 | Transaction snapshot folders (including a copy of `server.key`) are never deleted. | `production_backup.rs:90-127`, `local_config.rs:94` |
| #15 | CLI `--hosts-file` is accepted for a real install, so only the CLI can recover it. | `main.rs:2221-2238`, `local_sites/mod.rs:437-445`, `production_backup.rs:44-47` |
| #16 | An HTTPS domain needs the existing HTTPS host to answer only localhost-type names. | `local_sites/mod.rs:500-508`, `mod.rs:604-605`, `:543-546` |
| #17 | No warning before expiry (397 days), and every HTTPS add reissues the whole authority. | `cert.rs:15`, `mod.rs:341` |
| #18 | Names the user types are treated as local. | `https.ts:391`, `:343` |
| #19 | An unreadable or non-UTF-8 `httpd.conf`/`httpd-vhosts.conf` is read as "nothing there". | `mod.rs:179-181`, `:273-283`, `local_sites/mod.rs:573-574` |
| #20 | The "belongs to another installation" message doesn't name it. | `local_config.rs:174-183` |
| #21 (PLAUSIBLE) | LocalMachine `contains()` opens the store without the read-only flag. | `store.rs:281-284` |
| #22 | HSTS-preloaded TLDs (`.dev`, `.app`) get only a generic warning for HTTP-only sites. | `apache_conf.rs:71-82` |

**Why the tests miss all of these:** no Rust test runs `apply()`, `add()` or `remove()` end to end with a mock `ApacheControl`. The fixtures are clean UTF-8, writable and fully marked.

## Coverage rows

| Path | A | B | C | D | E | F | G | H |
|---|---|---|---|---|---|---|---|---|
| HTTPS apply | OK intent first (`local_config.rs:94-105`); ISSUE #4 | ISSUE #4; AV OK (`safety_io.rs:218-241`) | ISSUE #4 | ISSUE #5, #16, #19 | ISSUE #13 | OK (`switch.rs:146-166`; typed `https_commands.rs:70`, `main.rs:2105`) | OK (`apache_conf.rs:166-226`); ISSUE #6 | ISSUE #12 |
| HTTPS trust | OK (`mod.rs:787-797`, `814-816`) | OK (`store.rs:269-277`) | n/a | ISSUE #5 | OK | OK (`:784-786`) | OK | ISSUE #12 |
| HTTPS remove | ISSUE #1 | ISSUE #11 | ISSUE #1, #4 | ISSUE #1, #5, #11 | ISSUE #13 | OK (`:863`, `878-884`) | ISSUE #1 | ISSUE #1, #5 |
| Config recovery | ISSUE #3, #4 | ISSUE #3 | ISSUE #4 | ISSUE #15, #20 | OK (`local_config.rs:26`) | OK (`:174-183`; `production_backup.rs:44-47`) | OK (`hosts.rs:205-225`) | ISSUE #3 |
| Domains add | OK (`local_sites/mod.rs:487-522`); ISSUE #3 | ISSUE #3 | ISSUE #4, #9 | ISSUE #7, #8, #10, #16, #22 | ISSUE #19 | OK (`:437-445`, `:476`); ISSUE #15 | OK (`conf.rs:36-51`, `94-110`); ISSUE #2 | ISSUE #7, #9 |
| Domains remove | OK (`:684-698`); ISSUE #3 | ISSUE #3 | ISSUE #4 | ISSUE #7 | OK (`:666`) | OK | OK; ISSUE #2 | OK |
| Hosts edit | OK atomic | ISSUE #3 | n/a | ISSUE #2, #7 | OK | OK (`:441`) | ISSUE #2; markers OK (`hosts.rs:112-127`) | ISSUE #9 |
| Transaction + ProductionBackup | OK (`local_config.rs:94-105`); ISSUE #3 | OK (`production_backup.rs:97-105`) | ISSUE #4 | OK (`local_config.rs:86-113`) | OK | OK | ISSUE #14 | OK |
| `atomic_write` / `operation_lock` | OK (`safety_io.rs:185-213`) | ISSUE #3 | n/a | NOT CHECKED (mutex ACL; needs a VM) | OK | n/a | n/a | n/a |
| `carry_into_preview` | NOT CHECKED (wizard) | NOT CHECKED | n/a | ISSUE #19 (`mod.rs:489`) | OK | NOT CHECKED | OK | NOT CHECKED |

## Step 3

| Earlier finding | Fix | Other causes found |
|---|---|---|
| 11-02 #4, hosts end marker | `hosts.rs:112-127`, `136` | #2 |
| INDEPENDENT #3, hosts owners | `hosts.rs:172-225` | #7 |
| INDEPENDENT #5 | `mod.rs:663-664` | #3, #4 |
| INDEPENDENT #6, trust removal | `mod.rs:813-822` | #5, #13, #11 |
| 11-01 #1, hosts fallback | — | #2 |
| 11-01 #9, nested add | — | none found |
| Full audit #13 | typed folder in both command layers | #15 |

## Acceptable fallbacks

| Location | Reason |
|---|---|
| `mod.rs:70` | Status only. |
| `mod.rs:186`, `:608`, `:620`, `:643`, `:685`, `:714` | Fail closed or cosmetic. |
| `mod.rs:515`, `:522` | Dead code. |
| `cert.rs:117` | |
| `store.rs:282` | Display only; but see #21. |
| `local_config.rs:26`, `:136` | |
| `production_backup.rs:66-69` | |
| `local_sites/mod.rs:31`, `64-69`, `172-195`, `308`, `369`, `381`, `494`, `504`, `513`, `526` | |
| `hosts.rs:186`, `196`, `219` | |
| `safety_io.rs:210` | |
| UI: `https.ts:462`, `sites.ts:334`, `sites.ts:196`, `202`; `??` at `https.ts:411`, `457`, `486`, `579` | |

Not acceptable: `mod.rs:61` (#13), `mod.rs:273` (#19), `local_sites/mod.rs:573` (#19).

## Untested failure branches

- Orchestration of `apply()`, `add()` and `remove()`: `config_test`, stop and start failures, verify failures, save, commit, `remove_dir_all`.
- Rollback when the hosts write fails.
- Recovery when the restored config fails `-t`.
- `trust()` partial cleanup, and 1223.
- `restore()` with unmarked lines.
- ANSI hosts of even length, UTF-16 hosts without a BOM, and a user line for the same name.
- `atomic_write` onto a read-only file.
- The mutex across elevation.
- `carry_into_preview` failing part-way.
- A manifest with a custom hosts path.

## Files

- **Read in full:** `local_https/{mod,cert,store,apache_conf}.rs`, `local_sites/{mod,conf,hosts}.rs`, `local_config.rs`, `safety_io.rs`, `https_commands.rs`, `sites_commands.rs`, `https.ts`, `sites.ts`.
- **Read in part:**
  - `main.rs`: 181-290, 1843-1844, 2044-2265.
  - Supporting: `production_backup.rs` 1-180, `install_registry.rs` 1-200, `switch.rs` 135-167, `test_instance.rs` 287-306 and 380-450, `services.rs` 370-382 and 628-663, `elevation.rs`.

## VM checks

1. Over-the-shoulder elevation and trust (#5).
2. ANSI hosts file with `é`, and whether Windows parses UTF-16LE hosts (#2, #9).
3. `attrib +r` on hosts, then add a site (#3).
4. An unmarked vhost pointing at `server.crt`, then Remove, then restart (#1).
5. A config that already fails `-t`; a disabled service; `apache_start.bat`; IIS holding 443 (#4).
6. `https apply` without `--name` after an HTTPS site exists (#6).
7. DNS negative cache (#9).
8. Chrome, Edge and Firefox accept the name-constrained CA.
9. A non-ASCII root with mod_ssl.
10. The `Global\` mutex across elevation.
11. LocalMachine `contains()` when not elevated (#21).
12. A junction under htdocs (#10).
