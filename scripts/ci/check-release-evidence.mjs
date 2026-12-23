#!/usr/bin/env node
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

function planner(...args) {
  const python = process.platform === 'win32' ? 'python' : 'python3';
  return execFileSync(python, [fileURLToPath(new URL('./release_plan.py', import.meta.url)), ...args]);
}

// Legacy summary audit only. The release gate requires the attempt ledger.
export const EVIDENCE_DIR = 'release-evidence';
export const SUITES = { gpu_matrix: 'GPU matrix', clean_host_cpu: 'Windows fresh-host CPU set' };
// Changes after the tested commit that cannot alter what ships.
const NEUTRAL = [/^release-evidence\//, /^docs\//, /^README\.md$/, /^\.github\/release-notes-template\.md$/];

/** Scenario names and tags from `Register "name" "issue" @("tag", ...)` lines of faults.ps1. */
export function registrations(faultsText) {
  const out = [];
  for (const m of faultsText.matchAll(/^Register "([^"]+)" "[^"]*" @\(([^)]*)\)/gm)) {
    out.push({ name: m[1], tags: [...m[2].matchAll(/"([^"]+)"/g)].map((t) => t[1]) });
  }
  return out;
}

/** The default scenario set clean-host.yml runs on a fresh windows-latest runner. */
export function cleanHostDefault(workflowText) {
  const m = workflowText.match(/default='(\[[^']*\])'/);
  return m ? JSON.parse(m[1]) : [];
}

/** Every scenario each suite must have passed, read from the files that define them so the two cannot drift apart. */
export function requiredScenarios(faultsText, workflowText) {
  const gpu = registrations(faultsText).filter((r) => r.tags.includes('gpu')).map((r) => r.name);
  return { gpu_matrix: gpu, clean_host_cpu: cleanHostDefault(workflowText) };
}

const HEX40 = /^[0-9a-f]{40}$/;
const HEX64 = /^[0-9a-f]{64}$/;

/**
 * @param evidence the parsed `release-evidence/<tag>.json`, or null when there is none
 * @param ctx { tag, headSha, required, now: Date, maxAgeDays, git: { isAncestor(a, b), changedFiles(a, b) } }
 */
export function problemsFor(evidence, ctx) {
  if (!evidence) return [`no ${EVIDENCE_DIR}/${ctx.tag}.json: record the GPU matrix and the fresh-host CPU set for this release first (scripts/ci/record-release-evidence.mjs)`];
  const problems = [];
  if (evidence.tag !== ctx.tag) problems.push(`the evidence is for tag "${evidence.tag}", not "${ctx.tag}"`);
  if (!HEX40.test(evidence.tested_commit ?? '')) {
    problems.push('the evidence names no tested_commit (a 40-character commit id)');
  } else if (!ctx.git.isAncestor(evidence.tested_commit, ctx.headSha)) {
    problems.push(`the tested commit ${evidence.tested_commit.slice(0, 8)} is not part of the tagged commit's history`);
  } else {
    const changed = ctx.git.changedFiles(evidence.tested_commit, ctx.headSha).filter((f) => !NEUTRAL.some((re) => re.test(f)));
    if (changed.length) problems.push(`code changed after the tested commit ${evidence.tested_commit.slice(0, 8)}: ${changed.slice(0, 5).join(', ')}${changed.length > 5 ? ` and ${changed.length - 5} more` : ''}; run the matrix again`);
  }

  for (const [key, label] of Object.entries(SUITES)) {
    const suite = evidence[key];
    if (!suite) {
      problems.push(`${label}: no recorded result`);
      continue;
    }
    const runAt = Date.parse(suite.run_at ?? '');
    if (Number.isNaN(runAt)) problems.push(`${label}: run_at is missing or not a date`);
    else if (runAt > ctx.now.getTime() + 3600_000) problems.push(`${label}: run_at is in the future`);
    if (!HEX64.test(suite.junit_sha256 ?? '')) problems.push(`${label}: no JUnit file hash recorded`);
    for (const name of ctx.required[key] ?? []) {
      const status = suite.results?.[name];
      if (status === undefined) problems.push(`${label}: scenario "${name}" has no result`);
      else if (status === 'skipped' && key === 'clean_host_cpu' && (ctx.required.gpu_matrix ?? []).includes(name) && evidence.gpu_matrix?.results?.[name] === 'passed') {
        // A hosted runner may lack what the scenario needs (crash-capture: Windows Error Reporting dumps). The same
        // scenario must then have passed in the GPU matrix, on a real Windows host.
      } else if (status !== 'passed') problems.push(`${label}: scenario "${name}" is "${status}", not passed`);
    }
  }
  return problems;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  try {
    process.stdout.write(planner('check', ...process.argv.slice(2)));
  } catch (error) {
    if (error.stdout) process.stdout.write(error.stdout);
    process.exitCode = 1;
  }
}
