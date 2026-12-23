// Alternate launches of one packaged application. The per-turn watchdog lives in desktop-journeys.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { evaluate } from './desktop-journeys.mjs';

const plan = ['continuity','quality','Chicago','continuity','Chicago','quality','continuity','Chicago','smoke'];

export function verifiedRun(report, status, suite, hash, model, records) {
    return status === 0 && report?.pass === true && report.status === 0 && !report.error && !report.signal &&
        report.driver === 'native-cli' && report.suite === suite && report.executableSha256 === hash &&
        report.models?.length === 1 && report.models[0] === model &&
        Array.isArray(records) && records.every(r => r?.model === model) && evaluate(suite,records).pass;
}

export function complete(runs, seconds) {
    return Number.isFinite(seconds) && seconds >= 1800 && runs.length >= 3 &&
        runs.every((r,i) => r.pass === true && r.suite === plan[i % plan.length] && !!r.evidence) &&
        new Set(runs.map(r => r.evidence)).size === runs.length;
}

async function run(bin, model, expectedHash) {
    if (!bin || !model || !/^[a-f0-9]{64}$/.test(expectedHash ?? ''))
        throw Error('Expected a packaged executable, exact model ID and executable SHA-256');
    const hash = createHash('sha256');
    for await (const chunk of createReadStream(bin)) hash.update(chunk);
    if (hash.digest('hex') !== expectedHash) throw Error('Executable SHA-256 mismatch before launch');

    const folder = mkdtempSync(join(tmpdir(), 'plugable-endurance-'));
    const driver = fileURLToPath(new URL('./desktop-journeys.mjs', import.meta.url));
    const start = performance.now();
    const runs = [];
    const result = { scenario:'SOAK-01', driver:'native-cli', executableSha256:expectedHash,
        model, started:new Date().toISOString(), retries:0, runs, durationSeconds:0, pass:false };
    const save = () => writeFileSync(join(folder, 'report.json'), JSON.stringify(result,null,2));
    console.log('Endurance evidence directory',folder);
    save();
    while (!complete(runs, result.durationSeconds)) {
        const suite = plan[runs.length % plan.length];
        const proc = spawnSync(process.execPath,[driver,resolve(bin),suite,model],{encoding:'utf8'});
        const evidence = proc.stdout?.match(/^Evidence directory (.+)$/m)?.[1];
        let report, records;
        if (evidence) {
            try {
                report = JSON.parse(readFileSync(join(evidence,'report.json'),'utf8'));
                records = readFileSync(join(evidence,'replies.jsonl'),'utf8').trim().split('\n').map(line => JSON.parse(line));
            }
            catch { /* A killed driver leaves an incomplete run. */ }
        }
        const pass = verifiedRun(report, proc.status, suite, expectedHash, model, records);
        const row = {suite, evidence, status:proc.status, signal:proc.signal, pass,
            correct:pass ? evaluate(suite,records).matches.filter(m => m.correct).length : undefined,
            error:pass ? undefined : report?.error ?? 'Check native report, model, exit status and executable hash.'};
        runs.push(row);
        result.durationSeconds = Math.floor((performance.now()-start)/1000);
        save();
        console.log(row);
        if (!pass || runs.slice(0,-1).some(r => r.evidence === evidence)) {
            process.exitCode = 1;
            return;
        }
    }
    Object.assign(result,{pass:true, crashes:0, stalls:0});
    save();
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
    await run(...process.argv.slice(2));
}
