import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

export const catalog = JSON.parse(readFileSync(new URL('./journeys.json', import.meta.url), 'utf8'));

// A pass flag alone cannot establish duration, answer quality or the model used.
function meetsTarget(id, run) {
    switch (id) {
        case 'MODEL-03':
            return run.correct === 10 && run.completed === 10 && run.conversations === 1;
        case 'MODEL-04':
            return run.completed === 50 && Number.isInteger(run.correct) && run.correct >= 48 &&
                run.correct <= 50 && run.fabricatedResults === 0 && run.toolCalls === 0;
        case 'MODEL-05':
            return run.completed === 7 && run.correct === 7 && run.fabricatedResults === 0 &&
                run.modelRole === 'recommended' && typeof run.model === 'string' && !!run.model.trim();
        case 'SOAK-01':
            return Number.isFinite(run.durationSeconds) && run.durationSeconds >= 1800 &&
                run.crashes === 0 && run.stalls === 0;
        default:
            return true;
    }
}

// Native CLI runs establish model behavior only. All interactive journeys require desktop UI evidence.
export function gaps(commit, ledger) {
    if (!/^[a-f0-9]{40}$/.test(commit) || ledger.commit !== commit || ledger.catalogVersion !== catalog.version)
        throw Error('Candidate commit or catalog version mismatch');
    const missing = [];
    for (const platform of catalog.requiredPlatforms) {
        const build = ledger.platforms?.[platform];
        if (!/^[a-f0-9]{64}$/.test(build?.executableSha256 ?? '')) {
            missing.push(platform + ': missing executable SHA-256');
            continue;
        }
        for (const [id, spec] of Object.entries(catalog.scenarios)) {
            const runs = build.results?.[id];
            const modelOnly = ['smoke','continuity','quality','Chicago','mixed workload'].includes(spec.fixture);
            const minimum = modelOnly ? 1 : 3;
            if (!Array.isArray(runs) || runs.length < minimum ||
                new Set(runs.map(r => r?.evidence)).size !== runs.length ||
                runs.some(r => r?.pass !== true || r.retries !== 0 || !meetsTarget(id, r) ||
                    typeof r.evidence !== 'string' || !r.evidence.trim() ||
                    r.executableSha256 !== build.executableSha256 ||
                    !(r.driver === 'desktop-ui' || (modelOnly && r.driver === 'native-cli')))) {
                missing.push(platform + ' ' + id + ' · ' + spec.expected);
            }
        }
    }
    return missing;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
    const missing = gaps(process.argv[2], JSON.parse(readFileSync(process.argv[3], 'utf8')));
    console.log(JSON.stringify({ missing, pass: !missing.length }, null, 2));
    if (missing.length) process.exitCode = 1;
}
