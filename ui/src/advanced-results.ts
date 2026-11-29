// Plain-language summaries of Advanced mode command results. The raw JSON
// stays available under "Full output"; this is what most people need to
// know: did it work, and if not, what's wrong.
import { plural } from "./component-pages";


export type ItemStatus = "pass" | "warn" | "fail";
export type SummaryItem = { status?: ItemStatus; text: string };
export type Summary = {
  headline: string;
  kind: "success" | "warning" | "error";
  items: SummaryItem[];
  /** Only rehearsed (a wizard dry run): nothing was changed, so not done. */
  dryRun?: boolean;
};

type Json = Record<string, unknown>;

const MAX_ITEMS = 25;

function isObject(v: unknown): v is Json {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function str(v: unknown): string {
  return typeof v === "string" ? v : v === null || v === undefined ? "" : String(v);
}

function pathItems(r: Json): SummaryItem[] {
  const out: SummaryItem[] = [];
  for (const [key, label] of [
    ["report_path", "Report"],
    ["backup_dir", "Backup folder"],
    ["package_dir", "Config package"],
    ["plan_path", "Plan"],
    ["catalog_path", "Catalog"],
    ["cutover_plan", "Cutover plan"],
    ["assembly_profile", "Assembly profile"],
    ["report_dir", "Report folder"],
  ] as const) {
    if (typeof r[key] === "string" && r[key]) out.push({ text: `${label}: ${r[key]}` });
  }
  return out;
}

function capped(items: SummaryItem[]): SummaryItem[] {
  if (items.length <= MAX_ITEMS) return items;
  return [...items.slice(0, MAX_ITEMS), { text: `…and ${items.length - MAX_ITEMS} more (see Full output)` }];
}

function severity(raw: string): ItemStatus | undefined {
  const s = raw.toLowerCase();
  if (s.includes("block") || s.includes("fail") || s === "error") return "fail";
  if (s.includes("warn") || s.includes("review")) return "warn";
  if (s === "ok" || s === "pass" || s === "passed") return "pass";
  return undefined;
}

function audit(r: Json): Summary {
  const blockers = (r.blockers as unknown[] | undefined)?.map(str) ?? [];
  const findings = (r.findings as Json[] | undefined) ?? [];
  const items: SummaryItem[] = [
    ...blockers.map((b) => ({ status: "fail" as const, text: `Blocker: ${b}` })),
    ...findings
      .filter((f) => str(f.severity).toLowerCase() !== "info")
      .map((f) => ({ status: severity(str(f.severity)), text: `${str(f.area)}: ${str(f.message)}` })),
  ];
  return {
    headline: blockers.length
      ? `${plural(blockers.length, "blocker")} found. Fix ${blockers.length === 1 ? "it" : "them"} before backing up or staging.`
      : `No blockers. ${plural(findings.length, "finding")} recorded.`,
    kind: blockers.length ? "error" : "success",
    items: capped([...items, ...pathItems(r)]),
  };
}

function gates(r: Json): Summary {
  const decision = str(r.decision);
  const checks = (r.checks as Json[] | undefined) ?? [];
  const failing = checks.filter((c) => severity(str(c.status)) !== "pass");
  const kind = decision === "GO" ? "success" : decision === "NO_GO" ? "error" : "warning";
  return {
    headline: `Decision: ${decision || "unknown"}. ${checks.length - failing.length} of ${plural(checks.length, "check")} passed.`,
    kind,
    items: capped([
      ...failing.map((c) => ({ status: severity(str(c.status)) ?? "warn", text: `${str(c.name)}: ${str(c.detail)}` })),
      ...pathItems(r),
    ]),
  };
}

function ports(rows: Json[]): Summary {
  const items = rows.map((p) => ({
    status: (p.free ? "pass" : "warn") as ItemStatus,
    text: `${str(p.port)} ${str(p.label)}: ${p.free ? "free" : "in use"}`,
  }));
  return { headline: `${rows.filter((p) => !p.free).length} of ${plural(rows.length, "port")} in use.`, kind: "success", items };
}

/** A summary of any command's result, best effort. */
export function summarize(result: unknown): Summary {
  if (typeof result === "string") {
    const [first, ...rest] = result.split(/\r?\n/);
    const warnings = rest.filter((l) => l.startsWith("Warning: "));
    return {
      headline: first || "Done.",
      kind: warnings.length ? "warning" : "success",
      items: warnings.map((w) => ({ status: "warn", text: w.replace(/^Warning: /, "") })),
    };
  }
  if (Array.isArray(result)) {
    if (result.length && isObject(result[0]) && "port" in result[0] && "free" in result[0]) {
      return ports(result as Json[]);
    }
    return { headline: `${plural(result.length, "item")}.`, kind: "success", items: [] };
  }
  if (!isObject(result)) return { headline: "Done.", kind: "success", items: [] };
  const r = result;

  // Detect & audit together.
  if (isObject(r.audit)) {
    const s = audit(r.audit);
    const root = isObject(r.install) ? str(r.install.root) : "";
    return root ? { ...s, items: [{ text: `XAMPP found at ${root}` }, ...s.items] } : s;
  }
  if (Array.isArray(r.findings) && Array.isArray(r.blockers)) return audit(r);
  if (typeof r.decision === "string" && Array.isArray(r.checks)) return gates(r);

  // Cutover wizard step.
  if (isObject(r.step_report)) {
    const rep = r.step_report;
    const dry = rep.dry_run === true;
    const planned = ((rep.planned_commands as unknown[] | undefined) ?? []).map(str);
    if (dry) {
      return {
        headline: `Dry run only, nothing was changed. ${str(rep.summary)}`.trim(),
        kind: "warning",
        dryRun: true,
        items: planned.map((c) => ({ text: `Would run: ${c}` })),
      };
    }
    return { headline: str(rep.summary) || "Step finished.", kind: "success", items: pathItems(rep) };
  }

  // Backup verification.
  if (Array.isArray(r.database_checks) && Array.isArray(r.errors)) {
    const errors = (r.errors as unknown[]).map(str);
    const dbs = r.database_checks as Json[];
    return {
      headline: str(r.summary) || (errors.length ? "Verification failed." : "Backup verified."),
      kind: errors.length ? "error" : "success",
      items: capped([
        ...errors.map((e) => ({ status: "fail" as const, text: e })),
        ...dbs.filter((d) => !d.ok).map((d) => ({ status: "fail" as const, text: `${str(d.name)}: ${str(d.detail)}` })),
        {
          text:
            r.check_kind === "quick"
              ? `Quick check: backed-up files unchanged since the last full verification${
                  r.last_full_verification ? ` (${str(r.last_full_verification)})` : ""
                }. Not a fresh hash of every file; run Verify for that.`
              : `Full check: every backed-up file was hashed${
                  r.last_full_verification ? ` (${str(r.last_full_verification)})` : ""
                }.`,
        },
        ...((r.caveats as unknown[] | undefined) ?? []).map((c) => ({ text: str(c) })),
        ...pathItems(r),
      ]),
    };
  }

  // Test stack validation.
  if (typeof r.passed === "boolean" && Array.isArray(r.problems)) {
    const problems = (r.problems as unknown[]).map(str);
    return {
      headline: r.passed ? "Configuration is valid." : `${plural(problems.length, "problem")} found.`,
      kind: r.passed ? "success" : "error",
      items: capped([...problems.map((p) => ({ status: "fail" as const, text: p })), ...pathItems(r)]),
    };
  }

  // Staging.
  if (typeof r.version === "string" && typeof r.stage_root === "string") {
    const warnings = ((r.warnings as unknown[] | undefined) ?? []).map(str);
    const verifySummary = str(r.verify_summary);
    const partialBackup = verifySummary.includes("PARTIAL");
    return {
      headline: `Staged XAMPP ${r.version} at ${r.stage_root}.`,
      kind: warnings.length || partialBackup ? "warning" : "success",
      items: [
        ...(partialBackup
          ? [
              {
                status: "warn" as const,
                text: "The latest backup is partial. Staging does not fix missing database exports; cutover promote still requires a fully verified backup and cold datadir snapshot.",
              },
            ]
          : []),
        ...warnings.map((w) => ({ status: "warn" as const, text: w })),
        ...(verifySummary ? [{ text: `Backup check: ${verifySummary}` }] : []),
      ],
    };
  }

  // Backup run.
  if (typeof r.failed_exports === "number") {
    const failed = r.failed_exports as number;
    return {
      headline: str(r.summary) || "Backup finished.",
      kind: failed > 0 ? "warning" : "success",
      items: [
        ...(failed > 0
          ? [
              { status: "warn" as const, text: `${plural(failed, "database export")} failed` },
              {
                status: "warn" as const,
                text: "latest-backup.json was not updated until every export succeeds (or Allow partial backup is enabled).",
              },
            ]
          : []),
        ...pathItems(r),
        ...(typeof r.restore_guide === "string" && r.restore_guide
          ? [{ text: `To restore from this backup, follow ${r.restore_guide}. The app has no restore command.` }]
          : []),
      ],
    };
  }

  // Apache smoke test.
  if (typeof r.body_matches === "boolean") {
    return {
      headline: r.body_matches ? `The test web server answered at ${str(r.url)}.` : "The test web server gave the wrong answer.",
      kind: r.body_matches ? "success" : "error",
      items: [],
    };
  }

  // WordPress configure DB / prepare HTTP.
  if (typeof r.site === "string" && typeof r.approved === "boolean") {
    return {
      headline: r.approved ? `Applied changes to ${r.site}.` : `Preview for ${r.site}: nothing was changed.`,
      kind: "success",
      items: pathItems(r),
    };
  }

  if (typeof r.summary === "string") return { headline: r.summary, kind: "success", items: pathItems(r) };
  const paths = pathItems(r);
  return { headline: "Done.", kind: "success", items: paths };
}
