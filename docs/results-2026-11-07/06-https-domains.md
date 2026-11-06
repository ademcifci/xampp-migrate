# HTTPS, domains, hosts and local configuration transactions — 2026-11-07

Reviewed application commit `a610a00`. No application changes, real XAMPP/service/hosts access, trust-store changes, or vendor-program execution. Two isolated executable checks use the existing compiled library, rcgen, rustls, dummy files, and a fake ApacheControl. Their source/output are `https-repro.rs` / `https-repro.log` in this audit directory; clean rerun exited 0. Previously recorded full gates were not rerun.

## Files read

Read all **production** code in `src/local_https/{mod,apache_conf,cert,store}.rs`, `src/local_sites/{mod,conf,hosts}.rs`, `src/local_config.rs`, `src-tauri/src/{https_commands,sites_commands}.rs`, and all of `ui/src/{https,sites}.ts`. Tests were read enough to trace the fixes and omissions below; local_config's embedded test module and cert's embedded test module were read in full.

Supporting code read in part: `src/main.rs:2544–2742,2781–2941`, `src-tauri/src/commands.rs:63–80`, `src/production_backup.rs:1–253`, `src/safety_io.rs:193–218,300–339`, `ui/index.html:650–694`, `src/install_registry.rs:246–262`, and relevant UI smoke test names. Complete generic backup/atomic IO/service/elevation/registry code remains assigned to other reviewers. No VM result is implied by a source reference.

## Findings

### HTTPS7-1 — High, CONFIRMED source trace: removing HTTPS can still delete certificates used by included configs

`src/local_https/mod.rs:1352–1399` scans only files ending `.conf` below `<root>/apache/conf`. It does not follow Apache's Include/IncludeOptional graph and skips every other filename extension (`:1372–1376`). `remove` calls this limited scan (`:1487`), tests and restarts Apache **while the certificate files still exist** (`:1503–1506`), then deletes them (`:1507`) and commits successful removal (`:1511–1513`). No subsequent `httpd -t` checks the state after deletion.

**Concrete scenario:** a currently loaded `apache/conf/extra/custom-tls.inc`, or `D:/project-config/tls.conf` included from httpd.conf, contains an unmarked HTTPS vhost referencing Toolbox's server.crt/server.key. The main Include line does not itself mention the certificate folder. Removing Toolbox HTTPS restores the standard marked vhost; the limited scanner misses the included file; config test/restart passes; certificates are deleted and success returned. The next Apache restart fails because the loaded certificate paths no longer exist, taking all of that Apache's sites down. [Apache's Include documentation](https://httpd.apache.org/docs/2.4/mod/core.html#include) permits file paths, directories and wildcards; `.conf` and containment below apache/conf are not requirements.

**Why missed:** prior HTTPS #1's regression, `unmarked_lines_using_the_certificate_block_removal_before_any_change`, tests only `apache/conf/extra/my-shop-ssl.conf` and relative certificate references. The fix closed that location/extension, not every loaded-config cause. The coordinator independently re-read this source trace. A real Windows next-restart test was not run.

**Smallest robust fix:** move/rename the certificate directory aside under the existing transaction **before** testing the restored config, and only permanently delete after the dependency-free config passes (restore directory on refusal). Alternatively obtain/validate the complete loaded Include graph and fail closed for uninspectable configs. Add a `.inc` under conf, an external included `.conf`, a nested Include, and variables/macros in paths; assert refusal before stopping Apache or deleting any file.

### HTTPS7-2 — High, CONFIRMED and reproduced with fake Apache: rollback/recovery deletes its journal before restarting Apache

`src/local_config.rs:95–101` restores files, calls `close()` at `:98`, then checks config, **stops Apache**, and starts it. For rollback, close is `Transaction::commit` (`:206–214`), which deletes `local-config-pending.json` (`:198–201`) and prunes snapshots. Launch recovery likewise deletes the record at `:278–280` before the restart.

**Concrete scenario:** an HTTPS/domain apply fails and enters transaction rollback, or launch recovery restores an interrupted change. The files restore successfully; the record disappears; the rollback's stop succeeds. Kill the app/process before the subsequent start. Apache stays stopped with no pending record, no saved restart obligation and no launch recovery prompt for this operation. A crash before the restart is the failure itself; no simultaneous unrelated fault is needed. The same hole exists if restoring the saved files succeeds while Apache was already stopped by the original failed change, and the app dies immediately after close.

**Reproduction:** the fixture creates a normal transaction with a fake ApacheControl. Its stop records a stopped state and checks pending(work), then deliberately unwinds before start. Output:

```text
rollback pending at fake stop: false
after simulated interruption: fake stopped=true, pending=false
```

No service was stopped. This proves the durable-state ordering; actual Windows service execution is still a VM check. The coordinator independently re-read the ordering.

**Why missed:** prior HTTPS #4 intentionally closed file recovery even when a handled restart failed, to avoid permanently wedging file recovery. `a_failed_restart_after_restoring_closes_the_change_and_says_apache_is_down` explicitly asserts no pending record **after** a returned failure, but does not model process death between journal deletion and restart. The test fake's stop is also a no-op (`local_config.rs:359–360`).

**Smallest fix:** persist a separate files-restored/restart-pending phase, keeping the restart obligation until start succeeds or a handled error explicitly transfers it to the operator. Preserve idempotent restart recovery without requiring already-restored files to stay pending. Add injected interruption after record transition, after stop, and before start for both rollback and restore_pending.

### HTTPS7-3 — High, CONFIRMED Toolbox acceptance + offline TLS verification; Windows trust outcome PLAUSIBLE: a planted CA constrained only to loopback IP can still vouch for public DNS

`src/local_https/cert.rs:284–306` checks each present NameConstraints subtree and accepts any nonempty list whose individual DNS/IP values are local. It never requires constraints for **both DNS and IP address forms**, so an authority with **only** exact loopback IP `127.0.0.1/32` passes the check. A DNS-name constraint is then absent. RFC 5280 applies constraints by name form, so IP-only constraints do not limit DNS names. [RFC 5280 §4.2.1.10](https://www.rfc-editor.org/rfc/rfc5280#section-4.2.1.10).

**Concrete scenario within the existing documented threat model:** a program that can write work-root/local-https.json supplies a self-signed CA with the expected organization, CA flag, and a critical NameConstraints extension permitting only loopback IP, retaining its signing key. An elevated user clicks Trust for every account. `HttpsState::authority_to_trust` (`mod.rs:73–84`) accepts it; `trust_with` passes it to add (`:1175`); the public add callback is the Root-store write (`:1122–1127`). That CA can issue a leaf for a public DNS site, because there is no DNS constraint. Replacing the organization string is trivial and is already the planting threat that the recent release fix's comments/tests say it handles.

**Reproduction without any store/network operation:** the isolated fixture builds exactly that IP-only CA using rcgen, calls `check_tool_authority(..., Trust)`, signs a server-auth leaf for `public-example.com` with its retained key, and validates the leaf offline using rustls WebPkiServerVerifier with that CA as root. Output:

```text
IP-only CA accepted by Toolbox: Ok(())
offline TLS verification of public DNS leaf: Ok(ServerCertVerified(()))
```

Thus actual Toolbox acceptance and a real TLS validator's acceptance of the public-name leaf are reproduced. The Windows all-users Root-store path is source traced, not executed, and Windows/browser policy behavior is explicitly **unqualified**. The inverse omission (DNS-only local constraint, no IP constraints) also needs coverage; arbitrary other certificate usages are not assessed here.

**Why missed:** `only_this_tools_local_authorities_pass_the_check` tests mixed DNS+IPv4+IPv6 good constraints, an explicitly public DNS constraint, an explicitly public IP, and a wholly unconstrained CA. `a_planted_authority_limited_to_a_whole_domain_is_never_trusted` tests bad DNS values, not an absent DNS **type**. This is another cause of the recently fixed planted-authority symptom.

**Smallest defensible fix:** require a deliberately complete, validated trust profile covering DNS plus IPv4/IPv6 regardless of which SANs are on the issued leaf, and reject a profile missing any required form. Also assess whether writable-file semantic checks alone establish sufficient provenance/usage restrictions before a Root-store write; protected identity state or proof of a newly generated/approved certificate is stronger. Add explicit IP-only and DNS-only planted CA regressions and verify a public DNS/IP leaf cannot validate. Windows/browser checks must use an isolated VM, not this host's Root store.

### HTTPS7-4 — Medium, CONFIRMED unprotected snapshot writer; cross-user disclosure conditional on inherited ACL: snapshots copy the protected HTTPS private key using ordinary permissions

`local_config::paths` includes all three HTTPS certificate files (`local_config.rs:104–120` -> `local_https/mod.rs:628–635`); Transaction::begin saves them through `ProductionBackup::take` (`local_config.rs:175–176`). `src/production_backup.rs:172–175` writes **every** snapshot blob using ordinary `atomic_write`, including the server private key. By comparison, actual key creation uses `atomic_write_private` (`local_https/mod.rs:917–920`), restore detects private-key originals and uses that writer (`production_backup.rs:209–210`), and the private writer's stated contract explicitly removes inherited permissions (`safety_io.rs:193–199,319–322`).

**Scenario:** work root inherits read access for another signed-in Windows user (for example a shared developer work volume). Renew/add/remove Local HTTPS or any domains transaction while an old key exists. The protected key is copied to a `production-snapshots/.../file-NNNN` created under the work folder's inherited ACL, so that other user can read the key while the operation runs. A crash or failed rollback retains it longer. Snapshot pruning after successful completion does not protect it during the transaction.

The writer omission and byte flow are source-confirmed; actual access by another Windows account was not attempted. The coordinator independently re-read the omission; the backup reviewer owns the same supporting file, so count this once.

**Why missed:** the later private-key fix addressed apply/carry/restore writers, but not snapshot **creation**. `snapshots_with_the_private_key_dont_outlive_their_change` tests cleanup counts, and its fixture creates no server.key at all (`local_config.rs:381–391`).

**Smallest fix:** select atomic_write_private for snapshot blobs whose original path is a private key, or restrict the entire snapshot directory before writing any captured data. Test the snapshot blob's DACL, including before completion and after interruption, with the real key path shape and fake bytes.

### HTTPS7-5 — Medium, CONFIRMED: GUI cannot reach pending trust cleanup after the install is removed

The library and `https_remove` IPC correctly allow pending trust-only removal without an install (`local_https/mod.rs:1433–1434`; `https_commands.rs:127–133`). However, `https_status` first calls `parts_https_root` (`https_commands.rs:14–18,24–28`), which calls `explicit_xampp_root_setting`. That helper refuses a missing/non-XAMPP folder (`src-tauri/src/commands.rs:63–80`) **before pending state is shown**. `ui/src/https.ts:379–399` catches the IPC error before renderOverview can expose the current certificate. On a fresh app launch, `https-current`, including Remove, remains hidden (`ui/index.html:668–676`).

**Scenario:** Remove restored Apache's config, but Windows trust removal was declined/denied; pending state was retained. The user later moves/deletes the old install and opens the app to finish trust cleanup. The backend special case is ready, but the only visible GUI action that invokes it is unavailable. CLI `https remove --approve` can still complete it, so this is a GUI workflow blocker, not an unrecoverable trust record.

**Why missed:** prior HTTPS #11 was marked fixed across library, GUI and CLI. `pending_trust_cleanup_finishes_after_the_install_is_gone` exercises the library callback only. UI smoke “pending trust cleanup keeps Remove available” supplies a successful mocked status with an existing root; it does not exercise actual failed root resolution at the IPC boundary.

**Smallest fix:** load/render pending removal state before requiring a current install; offer a trust-only cleanup UI that does not demand the deleted root or configure authorization for install writes. Add the command-to-UI missing-install case, including AllUsers elevation and alternate-account CurrentUser refusal.

### HTTPS7-6 — Low, CONFIRMED: several successful trust routes discard retired-authority cleanup errors

`local_https::trust` discards the second element of trust_reporting_cleanup (`mod.rs:1110–1111`), and GUI `https_trust` uses this lossy wrapper (`https_commands.rs:111–113`). `ui/src/https.ts:612–632` then reports Done/Windows trusts it without a cleanup warning. Domain-add backend preserves `old_authority_error` in the certificate report (`local_sites/mod.rs:771–775`), but its TS AddReport type omits that field (`ui/src/sites.ts:48–54`), and completion UI only tests `trusted`/`trust_error` (`:466–473`). CLI HTTPS Apply likewise never prints its report.old_authority_error (`src/main.rs:2681–2697`), although CLI Trust does (`:2699–2704`).

**Scenario:** new authority is trusted but removal of an earlier one is declined/denied. These routes say success and omit the retained-old-authority warning. State retains retired_authorities for retry, so the implementation does not lose the identity; the user-facing cleanup result is incomplete. The direct HTTPS Apply GUI already displays this warning (`ui/src/https.ts:565`), demonstrating inconsistent route coverage.

**Why missed:** HTTPS #12's helper regression checks the tuple returned by trust_with, not all command/UI/CLI consumers. **Fix:** return and render cleanup diagnostics consistently; include it in site-add notes and HTTPS CLI Apply. Test each command boundary rather than just helper state.

### HTTPS7-7 — Low, CONFIRMED: inline hosts comments are mistaken for live mappings

`src/local_sites/hosts.rs:371–385` existing_entry splits the whole non-comment line into whitespace tokens and never strips the inline `#` suffix. `local_sites::check` makes its result a Blocker (`mod.rs:441–445`). Actual hosts editing correctly strips inline comments (`hosts.rs:268–274`), so the supposedly shared preflight predicate is stricter for comments than the actual write.

**Scenario:** hosts has `127.0.0.1 localhost # shop.test` as a note. Adding shop.test is refused as already mapped, although its name is only in a comment. No mutation occurs. **Why missed:** `finds_other_entries_for_a_name` tests full-line comments, not inline comments. **Fix:** tokenize only the portion before `#`; add inline-comment preflight coverage.

## Coverage map

OK cites the traced mechanism; vendor/Windows behavior remains VM qualification. NC means NOT CHECKED and gives the limit.

| Write path | A: interruption | B: resources | C: baseline | D: messy installs | E: fallbacks | F: authorization/isolation | G: written content | H: messages/UI |
|---|---|---|---|---|---|---|---|---|
| HTTPS apply/renew | ISSUE HTTPS7-2 on rollback; OK mod.rs:882–887,956–967 snapshots/intent/state | OK local_config.rs:63–80 baseline; NC full-disk/locked-key fault injection | OK mod.rs:946–952 config/served certificate; baseline local_config.rs:167 | OK mod.rs:867,1287–1300 keeps local-site SAN names; ISSUE HTTPS7-1 for later Remove | OK mod.rs:248–272 checked config reads; :859 checked state | ISSUE HTTPS7-3 trust; OK mod.rs:834–858 service/write opt-in, locks, registry; NC typed confirmation library-only (see below) | OK apache_conf.rs:194–262,290–329 marked line restoration; ISSUE HTTPS7-4 snapshots | ISSUE HTTPS7-6 CLI cleanup; GUI direct apply keeps cleanup warning ui/https.ts:565 |
| Trust/re-trust / change trust scope | OK mod.rs:1166–1178 scope change saved before store add, identity retained if add/save fails | OK mod.rs:1163–1165 elevation; NC store refusal/crash runtime | ISSUE HTTPS7-3 | OK mod.rs:1123–1134 current desktop account guard | OK mod.rs:1181–1184 old cleanup remains recorded | ISSUE HTTPS7-3; OK authority check :1175 before callback | ISSUE HTTPS7-3 profile completeness | ISSUE HTTPS7-6 |
| HTTPS remove (install files) | ISSUE HTTPS7-2 rollback; OK mod.rs:1488–1519 transaction | OK mod.rs:1453–1459 elevation, :1487 dependency check; ISSUE HTTPS7-1 coverage | ISSUE HTTPS7-1 checks before delete; OK local_config.rs:167 running baseline | ISSUE HTTPS7-1 arbitrary included configs | OK mod.rs:1429 checked state, :1507–1509 only NotFound ignored | OK mod.rs:1446–1451 state root match, :1462–1464 registry/open upgrade | ISSUE HTTPS7-1; ISSUE HTTPS7-4 backup confidentiality | ISSUE HTTPS7-5 cleanup reachability; OK mod.rs:1531–1536 pending error text |
| Pending trust cleanup | OK mod.rs:1213–1221 remove even when saved trusted=false; archive before deleting active state | OK mod.rs:1311–1318 identity/elevation; NC real policy and user prompt | OK mod.rs:1215 cert identity check | ISSUE HTTPS7-5 GUI after deleted install; library :1433 works | OK mod.rs:1330–1338 cleanup error stays recorded | OK mod.rs:1311–1318 trust-only scope checks | OK mod.rs:1217–1221 archive serialization | ISSUE HTTPS7-5 |
| Domain add, HTTP | ISSUE HTTPS7-2 rollback; OK local_sites/mod.rs:704–705,751–766 | OK hosts.rs:43–54 readonly refusal, local_config.rs:167 baseline; NC ACL-denial/disk-full VM injection | OK local_sites/mod.rs:901–908 config and site response | ISSUE HTTPS7-7; OK :323–345 protected roots, :467–519 junction/outside policy | OK :358–359 checked state, :873–880 read hosts before writes | OK :663–693 root/work/hosts locks+registry; NC library-only typed confirmation | OK conf.rs:37–43 rejects quotes, hosts.rs:184–220 marker-boundary editing; ISSUE HTTPS7-4 snapshot ACL | OK local_sites/mod.rs:793–800 resolver warnings; ISSUE HTTPS7-2 crash |
| Domain add, HTTPS | ISSUE HTTPS7-2; OK nested intent ownership local_config.rs:163–187,198–202 | OK local_sites/mod.rs:542–544 certificate blocker; NC second restart/service failure VM | OK local_sites/mod.rs:927–968 verifies vhost listing+TLS | OK :718–721 covers existing HTTPS site names | OK :739–741 checked authority decode before writes | ISSUE HTTPS7-3 trust; OK nested apply no early trust mod.rs:974 | ISSUE HTTPS7-4; OK :723–734 passes new names into certificate setup | ISSUE HTTPS7-6 site-add cleanup warning |
| Domain remove | ISSUE HTTPS7-2 rollback; OK :1022–1046 transaction/state commit | OK :1021 hosts readonly guard; NC disk-full/ACL after precheck | OK local_config.rs:167 baseline, :901–905 config/restart | OK :1003–1017 root/domain ownership | OK :990,1000 checked state | OK :994–1020 elevation/service/control/registry; NC library-only typed confirmation | OK :1024,1027–1039 regenerates owned state/config; hosts owner merge :879 | OK :1043–1047 reports rollback outcome; ISSUE HTTPS7-2 crash |
| Hosts owned block write/migration | OK production_backup.rs:123–148 owner-only restore attempt with aggregate errors | OK hosts.rs:43–54 readonly preflight; NC real antivirus/ACL/replacement behavior | OK hosts.rs:151–175 refuses malformed markers | ISSUE HTTPS7-7; OK :62–140 checked encoding/exact no-BOM UTF16 handling | OK :268–274 comment stripping in actual write | OK :225–281 install-specific hash block, cross-owner conflicts | OK :193–205 preserves non-owned lines; :284–331 recovery merges only own names | OK :276–278 explicit conflict refusal; DNS warning local_sites:845–851 |
| Local config recover / rollback | ISSUE HTTPS7-2 | OK production_backup.rs:116–148 attempts Apache/state first, hosts last; NC volume disconnect | OK local_config.rs:99 config test after restored files | OK :259–275 different root/unsafe snapshot refuse | OK local_config.rs:26 unreadable pending means pending | OK :258–277 snapshot directory and allowed original targets; locks held by callers https_commands.rs:63–69 | ISSUE HTTPS7-4 snapshots; OK restore uses private writer production_backup.rs:209 | ISSUE HTTPS7-2 no pending prompt after crash; handled failure guidance :45–49 |
| HTTPS carry into preview | NC: outer wizard owns partial-preview validity; no production mutation | NC disk-full/locks fault injection | OK local_https/mod.rs:646–648 confirms certificate in use | NC customized SSL vhost-name matching :674–700 can omit a differing vendor default; wizard config review assigned elsewhere | OK :687 checked read_conf | NC outer wizard root/work authorization | OK :655–660 private key protected in preview | NC outer wizard completeness reporting |
| Domain carry into preview | NC: outer wizard owns partial preview | NC disk/locks | OK local_sites/mod.rs:90–95 checks active include/source file | NC custom include spellings/quote variants | OK :90 checked read_conf, :98 read errors propagate | NC outer wizard authorization | OK :103 copy owned sites, :104 marker Include | NC outer wizard reporting |

Authorization boundary note: GUI and CLI apply/add/remove enforce typed folder before the library (`https_commands.rs:92`, `sites_commands.rs:79`, main.rs:2646,2875,2921). The libraries themselves take an allow_production_writes boolean passed to apache_control, rather than accepting/rechecking typed text (`local_https/mod.rs:834`, local_sites/mod.rs:665,995). This is the existing trusted-caller boundary, not a newly demonstrated GUI/CLI bypass. Do not claim the stricter “typed text enforced in every library” audit requirement has been met.

## Prior findings re-checked

| Previous HTTPS ID | Current source and tests | Other causes / remaining limit |
|---|---|---|
| #1 certificate dependency deletion | mod.rs:1352–1409,1487; `unmarked_lines_using_the_certificate_block_removal_before_any_change` | HTTPS7-1 remains for external/non-.conf Include targets. |
| #2 ANSI/UTF16 guessing | hosts.rs:62–140; `an_even_length_ansi_hosts_file_is_refused_not_read_as_utf16`, `a_utf16le_file_without_a_bom_keeps_its_exact_bytes` | Explicit UTF8/UTF16 handling/source read; Windows hosts parsing VM still needed. |
| #3 hosts failure prevents config restore | production_backup.rs:116–148 attempts files before hosts, aggregates; hosts.rs:43 readonly guard | `a_read_only_hosts_file_never_stops_the_apache_files_being_restored`; ACL-denial/full-drive causes still require VM. |
| #4 baseline/recovery wedge | local_config.rs:63–80,95–101; `a_broken_baseline_or_a_stopped_apache_refuses_before_any_change`, `a_failed_restart_after_restoring_closes_the_change_and_says_apache_is_down` | HTTPS7-2 crash ordering. Current stopped/pending baseline is deliberately unsupported/refused. |
| #5 alternate-account CurrentUser | mod.rs:1123–1134,1140–1144,1311–1318,1524–1527 desktop-account gate | `current_user_changes_need_the_signed_in_account` located via progress; elevation implementation not fully reread here. Actual alternate credentials VM required. |
| #6 renewal drops local-domain SANs | mod.rs:1239–1271,1287–1300 and apply :867 | `a_renewal_must_keep_the_names_https_local_domains_use`; a wildcard that covers a site but is not exact is conservatively refused, not a confidentiality finding. |
| #7 conflict only after mutation | local_sites/mod.rs:441–455 before transaction; hosts edit :879 | `a_hosts_line_for_the_name_blocks_the_check_before_anything_changes`; HTTPS7-7 inline comments remain. |
| #8 protected folders published | local_sites/mod.rs:323–345,467–519; conf.rs:48–57 outside canonical htdocs uses Require local | `xampps_own_folders_and_the_work_folder_are_never_sites`, `a_folder_outside_htdocs_is_served_to_this_computer_only`; actual symlink retargeting after check is an external actor/VM limit. |
| #9 DNS | local_sites/mod.rs:793–800,817–853 flush+resolve/warn | `an_added_name_windows_doesnt_resolve_here_is_a_warning`; resolver/negative-cache/UTF16 behavior not VM-tested. |
| #10 junction project folder | local_sites/mod.rs:473–487 allows lexical-under with protected-target checks; conf.rs:91 canonical local-only decision | `a_junction_under_htdocs_to_a_project_elsewhere_is_supported_but_not_to_xampps_folders`; Windows link qualification still required. |
| #11 install gone blocks cleanup | mod.rs:1305–1346,1433–1434; https_commands.rs:127–133; main.rs:2715–2716 | Library test `pending_trust_cleanup_finishes_after_the_install_is_gone`; GUI missing-install route remains HTTPS7-5. |
| #12 old-authority removal decline | mod.rs:1175–1184,1187–1204 preserves cleanup separately | `a_declined_old_authority_removal_still_reports_the_new_one_as_trusted`; HTTPS7-6 multiple consumers still discard it. |
| #13 damaged authority skipped | mod.rs:77–90,1193–1198,1215 | `a_damaged_authority_record_never_counts_as_removed`; HTTPS7-3 checks semantic profile incompletely, a different cause. |
| #14 retained key snapshots | local_config.rs:286–334 prunes except current pending | `snapshots_with_the_private_key_dont_outlive_their_change`; snapshot **permissions** omitted, HTTPS7-4. Cleanup failure logs only, preserves correct committed result. |
| #15 custom hosts for production | local_sites/mod.rs:647–656 | `only_a_test_instance_may_use_another_hosts_file`; check-only accepts arbitrary path but actual mutation refuses for real install. |
| #16 HTTPS host coverage | local_https/mod.rs:746–781; local_sites/mod.rs:522–544 | `a_hosts_line_for_the_name_blocks_the_check_before_anything_changes` includes eligible/ineligible HTTPS host cases. |
| #17 expiry | mod.rs:199–215,307–311; UI https.ts:343–344 | `a_certificate_close_to_expiry_or_expired_is_pointed_out`. |
| #18 typed public name | mod.rs:796–818,832–833; ui/https.ts:118–125,413–423 | `only_local_names_can_be_certified`, `local_names`, UI smoke one-word/public names; HTTPS7-3 is independent CA type omission. |
| #19 unreadable Apache configs | mod.rs:258–272; local_sites :358–359,387–390,880,888 | `an_unreadable_or_undecodable_apache_config_is_never_read_as_empty`; no empty-read success in these mutation guards. Status-only best-effort remains. |
| #20 root recovery message | local_config.rs:259–275 | `corrupt_snapshot_or_different_install_never_mutates_production` names recorded root and refuses before restore. |
| #21 store inspection | store.rs:57–60,160–175 opens readonly and returns open errors | `adds_finds_and_removes_in_a_private_store` does not qualify AllUsers read ACL/error behavior; no real store operations run here. |
| #22 public/HSTS domain names | apache_conf.rs:93–104; local_sites/mod.rs:414–421 | `a_hosts_line_for_the_name_blocks_the_check_before_anything_changes` refuses shop.com/dev/app before writes. |
| Later planted-authority release fixes | cert.rs:211–315, mod.rs:77–84,1175,1198 | `only_this_tools_local_authorities_pass_the_check`, `a_planted_authority_limited_to_a_whole_domain_is_never_trusted`, `a_planted_authority_never_reaches_windows_trust`; HTTPS7-3 absent-name-type hole reproduced. |
| Later key-private writers | mod.rs:917–920,655–660; production_backup.rs:209–210 | `a_private_write_is_readable_only_by_system_admins_and_this_account` located; HTTPS7-4 take-time writer omitted. |

## Fallbacks judged acceptable / explicitly limited

- local_config.rs:26 `try_exists().unwrap_or(true)` fails closed; :221 inability to normalize during Drop only affects a thread-local recursion guard, while the durable pending record persists.
- local_config.rs:294 corrupt pending JSON prevents pruning; :314 ignores remove error only after checking path.exists at :315 and reports survivors; :331–334 logs cleanup failure after the change outcome is established.
- local_https/mod.rs:99–100 load_state best-effort is used for status/convenience; actual apply/remove/trust use checked_state :859,1429,1443,1155. Domain add check explicitly reads both checked states first (:358–359).
- local_https/mod.rs:233–235 normalized Option comparison can equate two failures, but caller root is already explicit probable-XAMPP and actual mutation operations normalize/lock independently; no reachable wrong-root bypass established here. Library root/state parity still needs the general authorization reviewer.
- local_https/mod.rs:410–412 absent httpd config yields missing-module/include blockers, not apply permission.
- local_https/mod.rs:872 computer-name fallback only changes certificate display label.
- local_https/mod.rs:891 absent previous state means no retired authorities; :929 failed relative path computation produces no matching chosen starts, followed by actual route verification in standalone apply.
- local_https/mod.rs:986–988 saved state is reloaded after failed trust to show the durable outcome; it does not turn a failed store add into trusted success without a saved flag.
- local_https/mod.rs:993 fallback URL host is cosmetic; route verification may have no verified DNS for nested domain apply, which performs its own checks afterward.
- local_https/mod.rs:1508 only missing cert directory is ignored; other deletion errors roll back. The missing-dependency flaw is HTTPS7-1.
- local_https/mod.rs:706–741 rollback_after_apply has best-effort trust removal and discarded authority errors, but rg found no production caller. This is not credited as active recovery protection.
- local_sites/mod.rs:69–76 sites_for's empty-state fallback is preceded by checked-state reads for mutations (:358–359,990–1000); status-only omission/error display remains limited.
- local_sites/mod.rs:214 missing port/read information is display-only; actual check/add calls ports()? (:360,783,868) and fails on unavailable HTTP Listen.
- local_sites/mod.rs:333 undecidable folder containment refuses; conf.rs:62 path-check failure gives Require local rather than exposing outside content to all interfaces.
- local_sites/mod.rs:477 optional normalized target only affects warning detail after the mandatory overlap checks.
- local_sites/mod.rs:551,939 default HTTPS port is on a path where actual add requires ports.https; check :556–561 blocks absent HTTPS.
- local_sites/mod.rs:566–573 WordPress old-address fallback is warning text. .htaccess optional read :585 only affects a suggestion, not a service/certificate safety gate.
- local_sites/mod.rs:818–823 flushdns is best effort, followed by resolver warning :796–800,845–851; no silent “DNS verified” claim.
- hosts.rs:71–74 unwrap follows a verified UTF8 parse of the same bytes; :81–84 failed speculative UTF16 decode still refuses afterward. hosts.rs:253,271,320 missing comment-free token text means no name, never alters an unrelated line.
- apache_conf.rs:139,230 empty directive defaults only classify empty lines; :369 unparsable vhost-map location cannot create a successful checked route. :460 parse failure yields no HTTPS port and an apply blocker.
- cert.rs:133 timestamp fallback is unreachable for now plus 397 days within chrono's supported range; no certificate-trust decision uses that display fallback.
- UI get_elevation_status catch(false) (`https.ts:498`, `sites.ts:334`) shows elevation needed; actual backend independently checks. UI async plan/check sequence counters prevent old read responses overriding newer ones (`https.ts:283–315`, `sites.ts:288–318`), but authorization/UI consumers still have HTTPS7-5/6.

Not credited as safe: cert.rs:284–306 missing constrained types; journal closure at local_config.rs:98; successful Apply cleanup wrapper at mod.rs:1111; existing_entry's inline-comment tokens. These are findings above.

## Untested failure branches

- Actual apply/add/remove orchestrations do not have a fully injected end-to-end matrix for config-write, key-write, config-test, service-stop, service-start, TLS verification, management-state save and commit failures. Local_config fake tests cover many transaction mechanisms, but not each vendor boundary.
- Stop/start interruption **after** journal closure (now reproduced with a fake; real Windows VM still needed).
- Loaded Include graph outside standard names/extensions, nested includes, `${Define}` path substitutions, TLS certs referenced through normalized `..`/junction aliases, or custom ServerRoot. Limited scanner currently cannot claim complete dependency coverage.
- Single-name-form CA profiles (now reproduced offline), malformed/duplicate constraints extensions, root certificate policy behavior in Windows and browsers. No live Root-store test was run.
- Private key snapshot DACL at creation/interruption, and failure of snapshot pruning. Existing named snapshot-lifetime test has no key blob.
- Deleted-install command/UI trust-cleanup reachability, AllUsers -> CurrentUser scope change with old-store cleanup denied, alternate-account desktop check and scoping under remote/fast-user-switch sessions.
- Hosts inline comments in preflight; actual ACL denial despite readonly=false; antivirus lock after the precheck; whole-drive IO failure during atomic replacement/recovery; UTF8 BOM and real Windows hosts interpretation of UTF16; DNS/VPN/proxy behavior.
- Failed trust state save after successful store add; crash during retired-authority cleanup between deletion and saved list update. Identical deletion is intended to be retryable, but real store and disk-failure qualification is still required.

## VM checks to add

1. Certificate dependency in included `.inc` below conf and `.conf` outside conf: Remove must refuse before deleting; test the **next** Apache start too.
2. Interrupt rollback/recovery immediately after its stop and before start: next launch must report restart required and offer recovery even though all files are already restored.
3. Isolated VM only: IP-only forged tool-org CA whose key is retained must never reach AllUsers Root; verify public DNS leaf is refused. Test DNS-only CA/public IPv4 and IPv6 leaves, and certificate purpose limits. No host-store changes were performed in this audit.
4. Two Windows users, work folder readable by both: renewal/domain change must not create a readable key snapshot for the other user; test interruption as well as successful cleanup.
5. Leave removal pending, delete/move the install, restart app: visible trust-only cleanup must work and still enforce the right account/elevation.
6. Deny/decline prior-authority removal after new authority add through each GUI/CLI route: retain identity and display the cleanup warning.
7. readonly hosts, ACL-denied hosts, invalid/ANSI/UTF16 hosts, inline comments, and another install updating its own block before recovery; prove unrelated bytes/entries survive.
8. Existing broken/stopped/pending Apache refuses before changes; stop timeout, start failure, locked SSL key, full work/install drive and drive disconnect all report actual Apache state and preserve needed recovery evidence.
9. Junction project folders, retargeted links, non-ASCII XAMPP/project paths, custom ports, DNS negative cache and alternate-credential elevation.

## Unfinished

All requested production source/UI files were read in full. VM/browser/store/service tests above were not executed. General safety_io/production_backup/service/elevation implementations were read only where relevant to these traces and need their assigned reviewers. HTTPS7-1/2/4 have independent coordinator source re-checks; HTTPS7-3 has offline TLS proof but requires independent coordinator review and Windows qualification before a Windows-effect claim. The report makes no production-readiness clearance.
