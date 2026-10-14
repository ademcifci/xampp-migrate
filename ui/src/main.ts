import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";

type AppSettings = {
  work_root: string;
  xampp_root: string | null;
  staged_version: string;
  rollback_root: string;
  allow_partial_backup: boolean;
  backup_databases: string[];
  backup_exclude_databases: string[];
  skip_file_copy: boolean;
  stage_archive_path: string;
  skip_stage_backup_check: boolean;
  service_backup_names: string[];
  preserve_promote_acls: boolean;
  allow_production_cutover: boolean;
  allow_production_readonly_access: boolean;
};

type KnownRelease = {
  version: string;
  zip_name: string;
  download_url: string;
  expected_sha256: string;
};

type DiscoveredRelease = {
  version: string;
  zip_name: string;
  download_url: string;
  size_bytes: number | null;
  sourceforge_md5: string | null;
};

type WizardStepDesc = {
  id: string;
  title: string;
  touches_production: boolean;
  reads_production: boolean;
  default_mode: string;
};

type WizardSession = {
  current_step: string;
  history: { step: string; outcome: string }[];
};

function splitCsv(value: string): string[] {
  return value
    .split(",")
    .map((s) => s.trim())
    .filter((s) => s.length > 0);
}

function joinCsv(values: string[] | undefined): string {
  return (values ?? []).join(", ");
}

const input = (id: string) => document.getElementById(id) as HTMLInputElement;
const $ = (id: string) => document.getElementById(id)!;
const output = $("output");
const statusEl = $("status");

function log(data: unknown) {
  const text =
    typeof data === "string" ? data : JSON.stringify(data, null, 2);
  output.textContent = text;
}

function setBusy(busy: boolean, label = "") {
  statusEl.textContent = busy ? label || "Working…" : "";
  document.querySelectorAll("button").forEach((b) => {
    if (b.classList.contains("tab")) return;
    (b as HTMLButtonElement).disabled = busy;
  });
}

function readForm(): AppSettings {
  const xampp = input("xampp-root").value.trim();
  return {
    work_root: input("work-root").value.trim(),
    xampp_root: xampp.length ? xampp : null,
    staged_version: input("staged-version").value.trim() || "8.2.12",
    rollback_root: input("rollback-root").value.trim(),
    allow_partial_backup: (document.getElementById("allow-partial-backup") as HTMLInputElement).checked,
    backup_databases: splitCsv(input("backup-databases").value),
    backup_exclude_databases: splitCsv(input("backup-exclude-databases").value),
    skip_file_copy: (document.getElementById("skip-file-copy") as HTMLInputElement).checked,
    stage_archive_path: input("stage-archive-path").value.trim(),
    skip_stage_backup_check: (document.getElementById("skip-stage-backup-check") as HTMLInputElement)
      .checked,
    service_backup_names: splitCsv(input("service-backup-names").value),
    preserve_promote_acls: (document.getElementById("preserve-promote-acls") as HTMLInputElement)
      .checked,
    allow_production_cutover: (document.getElementById("allow-production-cutover") as HTMLInputElement)
      .checked,
    allow_production_readonly_access: (
      document.getElementById("allow-production-readonly") as HTMLInputElement
    ).checked,
  };
}

function stagedVersionSelect(): HTMLSelectElement {
  return document.getElementById("staged-version") as HTMLSelectElement;
}

// Loads the version dropdown either from what's already pinned locally
// (fast, offline — used on startup) or the live SourceForge list (explicit
// "Refresh online" click). Versions/labels built here are always Rust-side
// values already constrained to digit/dot characters (see release.rs's
// version regex), so interpolating them into option text is safe — never
// file- or user-derived text.
async function loadVersionOptions(online: boolean) {
  const pinned = await invoke<KnownRelease[]>("list_known_releases");
  const pinnedVersions = new Set(pinned.map((p) => p.version));
  const rows = online
    ? (await invoke<DiscoveredRelease[]>("list_available_releases_online")).map((d) => ({
        version: d.version,
        label: pinnedVersions.has(d.version) ? d.version : `${d.version} (not pinned)`,
      }))
    : pinned.map((p) => ({ version: p.version, label: p.version }));

  const select = stagedVersionSelect();
  const current = select.value;
  select.innerHTML = rows
    .map((r) => `<option value="${r.version}">${r.label}</option>`)
    .join("");
  if (rows.some((r) => r.version === current)) {
    select.value = current;
  }
}

function setStagedVersion(version: string) {
  const select = stagedVersionSelect();
  if (!Array.from(select.options).some((o) => o.value === version)) {
    const opt = document.createElement("option");
    opt.value = version;
    opt.textContent = version;
    select.appendChild(opt);
  }
  select.value = version;
}

function writeForm(s: AppSettings) {
  input("work-root").value = s.work_root;
  input("xampp-root").value = s.xampp_root ?? "";
  setStagedVersion(s.staged_version);
  input("rollback-root").value = s.rollback_root;
  (document.getElementById("allow-partial-backup") as HTMLInputElement).checked =
    s.allow_partial_backup ?? false;
  input("backup-databases").value = joinCsv(s.backup_databases);
  input("backup-exclude-databases").value = joinCsv(s.backup_exclude_databases);
  (document.getElementById("skip-file-copy") as HTMLInputElement).checked = s.skip_file_copy ?? false;
  input("stage-archive-path").value = s.stage_archive_path ?? "";
  (document.getElementById("skip-stage-backup-check") as HTMLInputElement).checked =
    s.skip_stage_backup_check ?? false;
  input("service-backup-names").value = joinCsv(s.service_backup_names);
  (document.getElementById("preserve-promote-acls") as HTMLInputElement).checked =
    s.preserve_promote_acls ?? false;
  (document.getElementById("allow-production-cutover") as HTMLInputElement).checked =
    s.allow_production_cutover ?? false;
  (document.getElementById("allow-production-readonly") as HTMLInputElement).checked =
    s.allow_production_readonly_access ?? false;
}

async function renderWizardSteps(session: WizardSession | null) {
  const steps = await invoke<WizardStepDesc[]>("cutover_wizard_list_steps");
  const list = document.getElementById("wizard-steps")!;
  const completed = new Set(
    (session?.history ?? [])
      .filter((h) => h.outcome === "completed" || h.outcome === "dry_run")
      .map((h) => h.step),
  );
  const current = session?.current_step ?? "";
  // innerHTML here is safe only because every interpolated field (title, cls, mode)
  // comes from the fixed Rust WizardStepId enum, never from file/user-derived data.
  // If this ever renders scanned site names, wp-config values, or log lines, switch
  // to textContent/DOM nodes instead.
  list.innerHTML = steps
    .map((s) => {
      const cls = [
        s.id === current ? "current" : "",
        completed.has(s.id) ? "done" : "",
      ]
        .filter(Boolean)
        .join(" ");
      const mode =
        s.default_mode === "dry_run"
          ? " (dry run)"
          : s.reads_production
            ? " (reads production)"
            : s.touches_production
              ? " (writes production)"
              : "";
      return `<li class="${cls}">${s.title}${mode}</li>`;
    })
    .join("");
}

async function refreshWizardSession() {
  const session = await invoke<WizardSession | null>("cutover_wizard_get_session");
  await renderWizardSteps(session);
  return session;
}

function backupPath(): string | null {
  const v = input("backup-path").value.trim();
  return v.length ? v : null;
}

function dbPassword(): string | null {
  const v = input("db-password").value.trim();
  return v.length ? v : null;
}

function wpSite(): string {
  return input("wp-site").value.trim();
}

function wpApprove(): boolean {
  return (document.getElementById("wp-approve") as HTMLInputElement).checked;
}

function stageForce(): boolean {
  return (document.getElementById("stage-force") as HTMLInputElement).checked;
}

function wpLiveScan(): boolean {
  return (document.getElementById("wp-live-scan") as HTMLInputElement).checked;
}

async function saveSettings() {
  await invoke("set_settings", { settings: readForm() });
}

async function refreshLatestBackupPath() {
  const path = await invoke<string | null>("run_latest_backup_path");
  if (path) input("backup-path").value = path;
}

async function confirmApply(message: string): Promise<boolean> {
  return await ask(message, {
    title: "Apply changes?",
    kind: "warning",
    okLabel: "Apply",
    cancelLabel: "Cancel",
  });
}

async function runAction(label: string, fn: () => Promise<unknown>) {
  setBusy(true, label);
  try {
    await saveSettings();
    const result = await fn();
    log(result);
    return result;
  } catch (e) {
    log(String(e));
  } finally {
    setBusy(false);
  }
}

function initTabs() {
  const tabs = document.querySelectorAll<HTMLButtonElement>(".tab");
  const panels = document.querySelectorAll<HTMLElement>(".tab-panel");

  tabs.forEach((tab) => {
    tab.addEventListener("click", () => {
      const id = tab.dataset.tab!;
      tabs.forEach((t) => t.classList.toggle("active", t === tab));
      panels.forEach((p) => {
        const on = p.id === `panel-${id}`;
        p.hidden = !on;
        p.classList.toggle("active", on);
      });
    });
  });
}

function initBrowse() {
  document.querySelectorAll<HTMLButtonElement>(".browse").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const target = btn.dataset.target!;
      const picked = await invoke<string | null>("pick_folder");
      if (picked) input(target).value = picked;
    });
  });
  document.querySelectorAll<HTMLButtonElement>(".pick-zip").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const target = btn.dataset.target!;
      const picked = await invoke<string | null>("pick_zip_file");
      if (picked) input(target).value = picked;
    });
  });
}

async function loadSettings() {
  await loadVersionOptions(false).catch(() => undefined);
  const s = await invoke<AppSettings>("get_settings");
  writeForm(s);
  await refreshLatestBackupPath().catch(() => undefined);
}

$("save-settings").addEventListener("click", async () => {
  await runAction("Saving…", async () => {
    await saveSettings();
    return "Settings saved to work root.";
  });
});

$("btn-detect").addEventListener("click", () =>
  runAction("Detecting…", () => invoke("detect_install")),
);
$("btn-audit").addEventListener("click", () =>
  runAction("Running audit…", () => invoke("run_audit_cmd")),
);
$("btn-migration-plan").addEventListener("click", () =>
  runAction("Writing plan…", async () => ({ plan_path: await invoke<string>("run_plan_cmd") })),
);
$("btn-phases").addEventListener("click", () =>
  runAction("Loading phases…", () => invoke("list_phases")),
);
$("btn-ports").addEventListener("click", () =>
  runAction("Checking ports…", () => invoke("run_port_check")),
);
$("btn-use-latest-backup").addEventListener("click", () =>
  runAction("Resolving latest backup…", async () => {
    await refreshLatestBackupPath();
    return { backup_path: input("backup-path").value };
  }),
);

$("btn-backup").addEventListener("click", () =>
  runAction("Backup in progress…", async () => {
    try {
      const result = await invoke<{ backup_dir?: string }>("run_backup_cmd", {
        dbPassword: dbPassword(),
      });
      if (result?.backup_dir) input("backup-path").value = result.backup_dir;
      return result;
    } finally {
      // run_backup_cmd now rejects when a DB export failed and
      // allow_partial_backup is off — the backup folder still exists
      // (just incomplete), so populate backup-path either way instead of
      // only on the success path.
      await refreshLatestBackupPath().catch(() => undefined);
    }
  }),
);
$("btn-verify").addEventListener("click", () =>
  runAction("Verifying…", () =>
    invoke("run_verify_cmd", { backupPath: backupPath() }),
  ),
);
$("btn-stage").addEventListener("click", () =>
  runAction("Staging (download/extract)…", () =>
    invoke("run_stage_cmd", { backupPath: backupPath(), force: stageForce() }),
  ),
);
$("btn-refresh-versions").addEventListener("click", () =>
  runAction("Fetching live version list from SourceForge…", async () => {
    await loadVersionOptions(true);
    return "Version list refreshed. Versions marked \"(not pinned)\" need Pin before Stage will trust them.";
  }),
);
$("btn-pin-version").addEventListener("click", async () => {
  const version = stagedVersionSelect().value;
  if (!version) return;
  const ok = await confirmApply(
    `Download XAMPP ${version} and pin its hash so Stage will trust it? This downloads the ZIP (~150-250 MB) and verifies it against SourceForge before trusting it.`,
  );
  if (!ok) return;
  await runAction(`Pinning ${version}…`, async () => {
    const result = await invoke<{ sourceforge_md5_matched?: boolean }>("pin_release_cmd", {
      version,
      approve: true,
    });
    await loadVersionOptions(true);
    // SHA256 (computed locally from the actual download) is still the real
    // trust anchor either way — this is weaker than a cross-checked pin,
    // not unsafe, but easy to miss buried in the rest of the JSON result.
    if (result?.sourceforge_md5_matched === false) {
      return {
        warning: `No MD5 published in the SourceForge feed for ${version} to cross-check against — pinned on SHA256 alone.`,
        ...result,
      };
    }
    return result;
  });
});
$("btn-prepare").addEventListener("click", () =>
  runAction("Comparing install vs staged…", () =>
    invoke("run_prepare_cmd", { backupPath: backupPath() }),
  ),
);
$("btn-config-package").addEventListener("click", () =>
  runAction("Building config package…", async () => ({
    package_dir: await invoke<string>("run_config_package"),
  })),
);
$("btn-service-backup").addEventListener("click", () =>
  runAction("Backing up services…", () => invoke("run_service_backup")),
);
$("btn-list-services").addEventListener("click", () =>
  runAction("Listing services…", () => invoke("list_xampp_services")),
);

$("btn-isolate").addEventListener("click", () =>
  runAction("Isolating…", () => invoke("run_isolate_cmd")),
);
$("btn-validate").addEventListener("click", () =>
  runAction("Validating…", () => invoke("run_validate_cmd")),
);
$("btn-db-init").addEventListener("click", () =>
  runAction("Initializing test DB…", () => invoke("run_db_init_cmd")),
);
$("btn-db-start").addEventListener("click", () =>
  runAction("Starting test MariaDB…", () => invoke("run_db_start_cmd")),
);
$("btn-db-stop").addEventListener("click", () =>
  runAction("Stopping test MariaDB…", async () => {
    await invoke("run_db_stop_cmd");
    return "Stop signal sent.";
  }),
);
$("btn-db-import").addEventListener("click", () =>
  runAction("Importing SQL (may take a while)…", () =>
    invoke("run_db_import_cmd", {
      backupPath: backupPath(),
      dbPassword: dbPassword(),
    }),
  ),
);
$("btn-apache-smoke").addEventListener("click", () =>
  runAction("Apache smoke test…", () => invoke("run_apache_smoke_cmd")),
);

$("btn-wp-scan").addEventListener("click", () =>
  runAction("Scanning WordPress…", () =>
    invoke("run_wordpress_scan", { live: wpLiveScan() }),
  ),
);
$("btn-wp-catalog").addEventListener("click", () =>
  runAction("Writing catalog…", async () => ({
    catalog_path: await invoke<string>("run_wordpress_init_catalog"),
  })),
);
$("btn-wp-readiness").addEventListener("click", () =>
  runAction("Checking readiness…", () => {
    const site = wpSite();
    return invoke("run_wordpress_readiness", {
      site: site.length ? site : null,
      dbPassword: dbPassword(),
    });
  }),
);
$("btn-wp-configure-db").addEventListener("click", async () => {
  if (wpApprove()) {
    const ok = await confirmApply(
      "This will create a DB user and update wp-config.php on the staged site. Continue?",
    );
    if (!ok) return;
  }
  runAction(wpApprove() ? "Configuring DB (apply)…" : "Configure DB (preview)…", () =>
    invoke("run_wordpress_configure_db", {
      site: wpSite(),
      approve: wpApprove(),
      dbPassword: dbPassword(),
    }),
  );
});
$("btn-wp-prepare-http").addEventListener("click", async () => {
  if (wpApprove()) {
    const ok = await confirmApply(
      "This will update staged WordPress URLs and rollout guard files. Continue?",
    );
    if (!ok) return;
  }
  runAction(wpApprove() ? "Preparing HTTP (apply)…" : "Prepare HTTP (preview)…", () =>
    invoke("run_wordpress_prepare_http", {
      site: wpSite(),
      approve: wpApprove(),
    }),
  );
});

$("btn-rehearse").addEventListener("click", () =>
  runAction("Rehearsing…", () => invoke("run_rehearsal_cmd")),
);
$("btn-gates").addEventListener("click", () =>
  runAction("Running gates…", () => invoke("run_cutover_gates")),
);
$("btn-plan").addEventListener("click", () =>
  runAction("Building cutover plan…", async () => ({
    cutover_plan: await invoke<string>("run_cutover_plan"),
  })),
);
$("btn-wizard-start").addEventListener("click", () =>
  runAction("Starting wizard session…", async () => {
    const session = await invoke("cutover_wizard_start");
    await renderWizardSteps(session as WizardSession);
    return session;
  }),
);
$("btn-wizard-refresh").addEventListener("click", () =>
  runAction("Refreshing…", () => refreshWizardSession()),
);
$("btn-wizard-run").addEventListener("click", async () => {
  const session = await invoke<WizardSession | null>("cutover_wizard_get_session");
  const steps = await invoke<WizardStepDesc[]>("cutover_wizard_list_steps");
  const current = steps.find((s) => s.id === session?.current_step);
  // default_mode is computed server-side from the real settings flag AND
  // env var (XAMPP_MIGRATE_ALLOW_PRODUCTION_WRITES/_READS) together — the
  // same check the step itself enforces — so this reflects what will
  // actually happen, not just whether the step *could* touch production.
  // Confirming "this writes to production" on a step that's actually
  // about to dry-run (env var unset) was a confusing false alarm; skipping
  // the confirm on a step that's really about to go live was the opposite,
  // worse problem.
  if (current?.default_mode === "live") {
    const verb = current.touches_production ? "writes to" : "reads from";
    const ok = await confirmApply(
      `This step ("${current.title}") ${verb} production. Continue?`,
    );
    if (!ok) return;
  }
  await runAction("Running wizard step…", async () => {
    const result = await invoke("cutover_wizard_run_current");
    await refreshWizardSession();
    return result;
  });
});
$("btn-wizard-profile").addEventListener("click", () =>
  runAction("Writing profile…", async () => ({
    assembly_profile: await invoke<string>("cutover_wizard_write_profile"),
  })),
);
$("btn-wizard-rollback").addEventListener("click", async () => {
  const ok = await confirmApply(
    "This stops production services and restores the pre-cutover tree, undoing a promoted cutover. Continue?",
  );
  if (!ok) return;
  await runAction("Rolling back production…", async () => {
    const result = await invoke("cutover_wizard_rollback_production");
    await refreshWizardSession();
    return result;
  });
});

$("btn-cutover-why-blocked").addEventListener("click", () =>
  runAction("Checking cutover policy…", async () => {
    try {
      await invoke("run_cutover_execute", { approve: false });
      return "Unexpected: cutover execute returned OK";
    } catch (e) {
      return { policy: String(e) };
    }
  }),
);

initTabs();
initBrowse();
loadSettings()
  .then(() => refreshWizardSession())
  .catch((e) => log(String(e)));
