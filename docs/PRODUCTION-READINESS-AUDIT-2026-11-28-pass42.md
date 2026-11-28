# Production readiness audit, pass 42

**Status: source reviewed and canonical release gate passed; Windows VM qualification pending.**

The review covers XAMPP Toolbox 3.1.0 on `feature/v3-components` after `9e36f39`, which recorded the 3.0.0 release built from `ed6a00c`. It covers the Servers inventory, single and batch controls, desktop job and refresh behavior, CLI results, and the shared Windows inventory, process and install registry changes. The review applied the repository's accepted risks. No reviewer started or stopped a service or wrote to `D:\xampp`. [Repository instructions](../AGENTS.md) · [Accepted risks](ACCEPTED-RISKS.md) · [Servers plan](SERVERS_AND_MAILPIT_PLAN.md)

## Findings addressed during review

| Severity | Finding | Source correction |
| --- | --- | --- |
| Medium | A settings save could complete between the GUI action's folder check and its job reservation. The action could then run against a folder the operator had just changed. | The backend revalidates the selected install and work folders under the same job reservation that protects settings changes. |
| Medium | The initial Tomcat restart precheck would initialize connectors while the running server still held their ports. An ordinary restart could fail before reaching shutdown. | Restart checks the proposed XML, Java compatibility for the installed Tomcat line, bootstrap files, ports, and record write access without binding another Tomcat. It then stops the verified instance and starts the next one. |
| Medium | Detached Tomcat could interpret an unreadable ownership record as absence, treat an unreadable process after a shutdown as an exit, or report a start ready from the shutdown port alone. | Record and process errors remain distinct from absence. Startup verifies the owner of the shutdown listener and every configured application listener. Stop checks the record, image, PID creation time, Catalina paths and listener owner before sending the launch-time shutdown command to loopback. |
| Medium | Turning off a detached server from one work folder could be bypassed by starting it from another. Mailpit could also fall back to detached start when its recorded task was disabled. | Turning off Tomcat or Mailpit registers the owning work folder. Start and Restart consult power records in registered work folders for the selected installation. A disabled recorded Mailpit task refuses launch. An otherwise verified Stop remains available. |
| Medium | Selecting a second installation with the same work folder could replace the shutdown record of a still-running detached Tomcat. | The recorded process is checked before selecting a replacement record. A live record from another installation is preserved, and the refusal names its installation. |
| Low | Hiding the window during an action could discard its eventual outcome. A failed poll could leave old controls enabled. | Action results survive visibility changes. Entry and read failure disable stale controls, and keyed row elements preserve focus on ordinary refresh. |

Related source. [Desktop commands](../src-tauri/src/servers_commands.rs) · [Servers actions and inventory](../src/modules.rs) · [Detached Tomcat](../src/modules_tomcat.rs) · [Install registry](../src/install_registry.rs) · [Servers UI](../ui/src/servers.ts)

## Control coverage

- Apache and MariaDB use their matching Windows services for Start. Apache checks the registered service's configuration before Restart stops anything. Windows listener ownership is checked against the verified service process, including Apache's worker processes.
- For standalone MariaDB, the action checks the local listener and exact installation binary before sending credentials. It verifies the server-reported data directory and port, then rechecks the listener and process creation time before requesting clean shutdown. The password is passed through the existing private client defaults file for the lifetime of the client process.
- Detached Tomcat controls apply to instances started by Toolbox and recovered through its private launch record. If a manually launched JVM occupies a configured port without verified ownership, its state is unknown and shutdown must use its own controls.
- Mailpit Restart checks elevation before stopping when an enabled task is configured. It revalidates the task before launching through it and checks that one owned process holds both configured ports. Mercury and FileZilla link to their existing power and migration workflows. Start all and Stop all follow the defined order and report individual results. The CLI preserves the JSON report on stdout and returns a nonzero status for a failed outcome.

Related source and focused regression cases. [Windows TCP inventory](../src/modules_tcp.rs) · [Action tests](../src/modules_action_tests.rs) · [CLI](../src/main.rs) · [UI smoke suite](../ui-tests/smoke.mjs)

## Verification and release qualification

The canonical release script completed with exit 0 from clean source commit `83f4b643315f4476b92cae8d3cadfc2a1e63f74c`. It passed 1,539 library tests (17 ignored), workspace integration and GUI tests, Clippy, the UI build, dependency checks, packaging regression and the full Playwright smoke. The first attempt stopped on an obsolete chooser-count assertion; the reviewed correction preceded the successful full retry. Logs are `.local-work/servers31-release.log` and `.local-work/servers31-release-retry.log`.

The build regenerated `release-hashes.json` with `dirty: false` and `msi_payload_matches_exe: true`. All five recorded release artifact hashes were independently recomputed and matched; the release GUI hash also matched `target/release/xampp-toolbox-gui.exe`. The build records its setup's embedded MSI input hash as equal to the standalone MSI; this verification did not independently extract the setup. Release status was CURRENT before this documentation update. A native smoke run on a scratch, vendor-only Tomcat installation verified an owned HTTP 200 response, a new PID after Restart, and clean Stop with the test PIDs and ports gone. The 3.0.0 Windows VM qualification also remains outstanding.

On a clean Windows VM, install the canonical MSI and exercise standard-user and elevated views, real Apache and MariaDB service transitions, custom local ports, standalone MariaDB shutdown with authentication, Mailpit's real Task Scheduler path and Local Service permissions, and Tomcat detached start, clean restart, exit and rediscovery after closing Toolbox. Confirm that external service changes appear on refresh and that foreign listeners and manually launched JVMs do not become controls for a different install. [Release build procedure](../README.md#release-build-procedure-required)
