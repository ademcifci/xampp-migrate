// Writes THIRD-PARTY-NOTICES.txt: the license texts of every Rust crate built
// into the Windows binaries and every npm package bundled into the UI.
//
//   node scripts/third-party-notices.mjs           # (re)write the file
//   node scripts/third-party-notices.mjs --check   # exit 1 if it's out of date
//
// Fails if any component's license isn't on ALLOWED, so a new dependency
// with an incompatible license is caught at build time.
//
// Output is deterministic (sorted, no dates or local paths), so the file is
// committed and the release build only checks that it is current.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const outFile = join(root, "THIRD-PARTY-NOTICES.txt");
const standardTexts = join(root, "scripts", "license-texts");
const check = process.argv.includes("--check");

// Permissive licenses, plus MPL-2.0 (file-level copyleft; met by naming the
// component and where its source is, which this file does).
const ALLOWED = new Set([
  "0BSD", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "BSL-1.0", "CC0-1.0",
  "CDLA-Permissive-2.0", "ISC", "MIT", "MIT-0", "MPL-2.0", "Unicode-3.0",
  "Unicode-DFS-2016", "Unlicense", "Zlib", "LLVM-exception",
]);
const LICENSE_FILE = /^(licen[sc]e|copying|notice|copyright|unlicense)/i;

const normalize = (text) => text.replace(/\r\n?/g, "\n").replace(/\s+$/, "") + "\n";
const licenseIds = (expr) =>
  expr.replace(/[()]/g, " ").split(/\s+|\//).filter((t) => t && !["OR", "AND", "WITH"].includes(t));

function run(cmd, args) {
  const r = spawnSync(cmd, args, { cwd: root, encoding: "utf8", maxBuffer: 256 << 20 });
  if (r.status !== 0) {
    console.error(`${cmd} ${args.join(" ")} failed:\n${r.stderr}`);
    process.exit(1);
  }
  return r.stdout;
}

function licenseFiles(dir) {
  return readdirSync(dir, { withFileTypes: true })
    .filter((e) => e.isFile() && LICENSE_FILE.test(e.name) && !/\.spdx$/i.test(e.name))
    .map((e) => e.name)
    .sort()
    .map((name) => ({ name, text: normalize(readFileSync(join(dir, name), "utf8")) }));
}

// Rust: what the Windows build links, from the workspace members through
// normal and build dependencies (dev-dependencies don't ship).
const meta = JSON.parse(
  run("cargo", ["metadata", "--format-version", "1", "--locked", "--filter-platform", "x86_64-pc-windows-msvc"]),
);
const packages = new Map(meta.packages.map((p) => [p.id, p]));
const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
const members = new Set(meta.workspace_members);
const shipped = new Set();
const stack = [...members];
while (stack.length) {
  const id = stack.pop();
  if (shipped.has(id)) continue;
  shipped.add(id);
  for (const dep of nodes.get(id).deps) {
    if (dep.dep_kinds.some((k) => k.kind === null || k.kind === "build")) stack.push(dep.pkg);
  }
}
const components = [];
for (const id of shipped) {
  if (members.has(id)) continue;
  const p = packages.get(id);
  components.push({
    kind: "Rust crate",
    name: p.name,
    version: p.version,
    license: p.license ?? (p.license_file ? `see ${p.license_file}` : "UNKNOWN"),
    source: p.repository ?? `https://crates.io/crates/${p.name}/${p.version}`,
    authors: (p.authors ?? []).join(", "),
    files: licenseFiles(dirname(p.manifest_path)),
  });
}

// npm: the production dependencies Vite bundles into the UI.
const lock = JSON.parse(readFileSync(join(root, "package-lock.json"), "utf8"));
for (const [path, p] of Object.entries(lock.packages ?? {})) {
  if (!path.startsWith("node_modules/") || p.dev || p.devOptional) continue;
  const dir = join(root, ...path.split("/"));
  if (!existsSync(dir)) {
    console.error(`${path} isn't installed; run npm ci first`);
    process.exit(1);
  }
  const pkg = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
  components.push({
    kind: "npm package",
    name: pkg.name,
    version: pkg.version,
    license: typeof pkg.license === "string" ? pkg.license : "UNKNOWN",
    source: (typeof pkg.repository === "string" ? pkg.repository : pkg.repository?.url) ?? `https://www.npmjs.com/package/${pkg.name}`,
    authors: typeof pkg.author === "string" ? pkg.author : (pkg.author?.name ?? ""),
    files: licenseFiles(dir),
  });
}
// Copied-in assets that no package manager tracks: the Lucide icon paths in
// ui/index.html and ui/src/styles.css.
// shortcut: listed by hand, so a new copied asset needs a line here; automate if more than a couple appear.
components.push({
  kind: "Embedded icons",
  name: "Lucide",
  version: "(icon paths copied; no package)",
  license: "ISC AND MIT",
  source: "https://github.com/lucide-icons/lucide",
  authors: "Lucide Contributors",
  files: [{ name: "LICENSE", text: normalize(readFileSync(join(standardTexts, "Lucide-LICENSE.txt"), "utf8")) }],
});
// Ordinal comparison: localeCompare depends on the Node/ICU build, and the
// --check must give the same answer on any machine.
const ordinal = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
components.sort((a, b) => ordinal(a.name, b.name) || ordinal(a.version, b.version) || ordinal(a.kind, b.kind));

const refused = components.filter((c) => {
  const ids = licenseIds(c.license);
  return ids.length === 0 || ids.some((id) => !ALLOWED.has(id));
});
if (refused.length) {
  console.error("These components' licenses aren't on the allow-list in scripts/third-party-notices.mjs:");
  for (const c of refused) console.error(`  ${c.name} ${c.version}: ${c.license}`);
  console.error("Review each license, then add it to ALLOWED or drop the dependency.");
  process.exit(1);
}

// A component without its own license file gets the standard text of each
// license it names (with its authors as the copyright holders).
for (const c of components) {
  if (c.files.length) continue;
  for (const id of new Set(licenseIds(c.license))) {
    const file = join(standardTexts, `${id}.txt`);
    if (existsSync(file)) c.files.push({ name: `${id} (standard text)`, text: normalize(readFileSync(file, "utf8")) });
  }
  if (!c.files.length) {
    console.error(`${c.name} ${c.version} ships no license file and scripts/license-texts has no text for ${c.license}`);
    process.exit(1);
  }
}

// Identical texts (most Apache-2.0 copies) are printed once.
const texts = new Map();
for (const c of components) {
  c.refs = c.files.map((f) => {
    const hash = createHash("sha256").update(f.text).digest("hex");
    if (!texts.has(hash)) texts.set(hash, { id: `T${texts.size + 1}`, text: f.text, users: [] });
    const t = texts.get(hash);
    t.users.push(`${c.name} ${c.version} (${f.name})`);
    return t.id;
  });
}

const rule = "=".repeat(78);
let out = "";
out += "XAMPP Toolbox: third-party notices\n";
out += `${rule}\n\n`;
out += "XAMPP Toolbox is licensed under the MIT License (the LICENSE file below).\n";
out += "It is built with the open-source components listed here. Each one is used\n";
out += "under its own license, whose text follows the list. XAMPP itself, PHP,\n";
out += "MariaDB and phpMyAdmin are not part of XAMPP Toolbox: it downloads them\n";
out += "from their publishers when you ask it to.\n\n";
out += `${rule}\nXAMPP Toolbox (LICENSE)\n${rule}\n\n`;
out += normalize(readFileSync(join(root, "LICENSE"), "utf8"));
out += `\n${rule}\nComponents (${components.length})\n${rule}\n\n`;
for (const c of components) {
  out += `${c.name} ${c.version} (${c.kind})\n`;
  out += `  License: ${c.license}\n`;
  if (c.authors) out += `  Authors: ${c.authors}\n`;
  out += `  Source: ${c.source}\n`;
  out += `  License text: ${c.refs.join(", ")}\n\n`;
}
out += `${rule}\nLicense texts\n${rule}\n`;
for (const t of texts.values()) {
  out += `\n----- ${t.id}, used by: ${t.users.join("; ")}\n\n${t.text}`;
}

if (check) {
  const current = existsSync(outFile) ? normalize(readFileSync(outFile, "utf8")) : "";
  if (current !== normalize(out)) {
    console.error("THIRD-PARTY-NOTICES.txt is out of date: run `node scripts/third-party-notices.mjs` and commit the result.");
    process.exit(1);
  }
  console.log(`THIRD-PARTY-NOTICES.txt is current (${components.length} components, ${texts.size} license texts).`);
} else {
  writeFileSync(outFile, out);
  console.log(`Wrote THIRD-PARTY-NOTICES.txt (${components.length} components, ${texts.size} license texts).`);
}
