#!/usr/bin/env node
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

function planner(...args) {
  const python = process.platform === 'win32' ? 'python' : 'python3';
  return execFileSync(python, [fileURLToPath(new URL('./release_plan.py', import.meta.url)), ...args]);
}

export function resultsFromJunit(xml) {
  const python = process.platform === 'win32' ? 'python' : 'python3';
  return JSON.parse(execFileSync(python, [fileURLToPath(new URL('./release_plan.py', import.meta.url)), 'junit'], { input: xml }));
}
if (process.argv[1] === fileURLToPath(import.meta.url)) {
  try {
    process.stdout.write(planner('record', ...process.argv.slice(2)));
  } catch (error) {
    if (error.stdout) process.stdout.write(error.stdout);
    process.exitCode = 1;
  }
}
