import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";
import ts from "typescript";

const main = fs.readFileSync("ui/src/main.ts", "utf8");
const definition = main.match(/function dbPassword\(\): string \| null \{[\s\S]*?\n\}/)[0];
const actual = vm.runInNewContext(`${definition.replace(": string | null", "")}; dbPassword()`, {
  input: () => ({value: " fixture password "})
});
assert.equal(actual, "fixture password");
console.log("Advanced GUI removes credential boundary spaces:", actual !== " fixture password ");

const source = fs.readFileSync("ui/src/advanced-results.ts", "utf8");
const {outputText} = ts.transpileModule(source, {compilerOptions: {module: ts.ModuleKind.CommonJS}});
const moduleExports = {};
vm.runInNewContext(outputText, {exports: moduleExports});
const summary = moduleExports.summarize({step_report: {dry_run: true, summary: "Dry run: nothing changed", planned_commands: ["fixture"]}});
assert.equal(summary.kind, "success");
console.log("Wizard dry run categorized as success:", summary.kind === "success");
