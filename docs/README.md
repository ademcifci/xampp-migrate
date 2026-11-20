# Documentation index

This folder holds the current guides and a long trail of dated reviews, fix plans and handoffs. The dated files are history. They are kept because other documents link to them, and their status lines are not kept up to date.

## Current

| Need | Read |
| --- | --- |
| Build a release | [README.md § Release build procedure](../README.md#release-build-procedure-required) and [CLAUDE.md](../CLAUDE.md) |
| Latest readiness audit | [PRODUCTION-READINESS-AUDIT-2026-11-20-pass3.md](PRODUCTION-READINESS-AUDIT-2026-11-20-pass3.md) (earlier passes: [first](PRODUCTION-READINESS-AUDIT-2026-11-20.md), [second](PRODUCTION-READINESS-AUDIT-2026-11-20-pass2.md)) |
| What must be proven before a release | [PRODUCTION-LAUNCH-GATE.md](PRODUCTION-LAUNCH-GATE.md). The qualification checklist at the end is still open. |
| Using the app | [GUI.md](GUI.md), [OPERATOR.md](OPERATOR.md) |
| Updating one component | [PHP_ONLY_MODE_PLAN.md](PHP_ONLY_MODE_PLAN.md), [MARIADB_ONLY_MODE_PLAN.md](MARIADB_ONLY_MODE_PLAN.md), [PHPMYADMIN_UPDATE_MODE_PLAN.md](PHPMYADMIN_UPDATE_MODE_PLAN.md), [PHPMYADMIN_UPDATE_GUIDE.md](PHPMYADMIN_UPDATE_GUIDE.md) |
| Local domains and HTTPS | [LOCAL_DOMAINS_PLAN.md](LOCAL_DOMAINS_PLAN.md), [LOCAL_HTTPS_PLAN.md](LOCAL_HTTPS_PLAN.md) |
| Cutover and rollback | [CUTOVER_WIZARD.md](CUTOVER_WIZARD.md), [MIGRATION-SAFETY.md](MIGRATION-SAFETY.md), [HEALTH_CHECKS.md](HEALTH_CHECKS.md) |
| Troubleshooting | [DIAGNOSTICS.md](DIAGNOSTICS.md) |

## Local site access (like stock XAMPP)

A site inside `htdocs` is open to other devices on the network, as in stock XAMPP. A site in any other folder is reachable from this computer only until the operator ticks "Let other devices on the network open this site" (CLI: `--allow-network`). `--local-only` restricts a site inside `htdocs`.

## History

Everything else here (`REVIEW-*`, `FIX-PLAN-*`, `PASS6-*`, `NEXT-SESSION-*`, `PRODUCTION-READINESS-*` before 2026-11-20, and the `audit-*`, `results-*`, `review-*` and `ux-*` folders) records what was found or decided at the time. Treat a status line in them as a snapshot, not as the current state.
