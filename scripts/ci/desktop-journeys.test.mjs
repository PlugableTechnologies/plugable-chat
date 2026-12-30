import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { journeys, evaluate, drive, launchArgs, containsRequest } from './desktop-journeys.mjs';

test('native log checks reject prompts and structured chat requests without echoing them', () => {
    assert.equal(containsRequest('[gpu] provider registered','continuity'),false);
    assert.equal(containsRequest('Core: ' + journeys.continuity[2][0],'continuity'),true);
    assert.equal(containsRequest('Data:{"OpenAICreateRequest":{}}','Store'),true);
});

const fixture = suite => journeys[suite].map(([question,reply],prompt_index) => ({
    question, reply: reply ?? 'Any answer', prompt_index, model:'fixture', duration_ms:100, outcome:'ok', chat_id:suite === 'continuity' ? 'same' : String(prompt_index), tool_calls:[]
}));
test('a late answer between watchdog polls remains correct but fails the journey', () => {
    const rows = fixture('smoke');
    rows[0].duration_ms = 180000;
    assert.equal(evaluate('smoke',rows).pass,true);
    for (const duration of [180001, undefined, -1]) {
        rows[0].duration_ms = duration;
        const {pass,matches} = evaluate('smoke',rows);
        assert.equal(matches[0].correct,true);
        assert.equal(pass,false);
    }
});

test('quality requires complete records, correct answers and no unexpected tools', () => {
    const rows = fixture('quality');
    assert.equal(rows.length,58);
    assert.equal(evaluate('quality',rows).pass,true);
    assert.equal(evaluate('quality',rows.slice(1)).pass,false);
    rows[0].reply = rows[1].reply = 'incorrect';
    assert.equal(evaluate('quality',rows).pass,true);
    rows[2].reply = 'incorrect';
    assert.equal(evaluate('quality',rows).pass,false);
    const tools = fixture('quality');
    tools[2].tool_calls = [{tool:'unexpected'}];
    assert.equal(evaluate('quality',tools).pass,false);
});
test('ordinary questions, which the Mac thinks about first, must each get an answer', () => {
    const open = journeys.quality.filter(([,expected]) => expected === null);
    assert.ok(open.length >= 8);
    for (const [question] of open) assert.doesNotMatch(question, /\b(only|just|one word|digits|no explanation|no spaces)\b/i);
    const rows = fixture('quality');
    for (const change of [{outcome:'engine_error'}, {reply:''}]) {
        const failed = rows.map((r,i) => i === rows.length - 1 ? {...r,...change} : r);
        assert.equal(evaluate('quality',failed).pass,false);
    }
});
test('continuity requires the same chat and successful outcomes', () => {
    const rows = fixture('continuity');
    assert.equal(rows.length,10);
    assert.equal(evaluate('continuity',rows).pass,true);
    rows[8].chat_id = 'other';
    assert.equal(evaluate('continuity',rows).pass,false);
    rows[8].chat_id = 'same';
    rows[7].outcome = 'timeout';
    assert.equal(evaluate('continuity',rows).pass,false);
});

import { catalog, gaps } from './check-journeys.mjs';

test('the installed journey ledger rejects omissions, retries, duplicate evidence, wrong builds and browser simulations', () => {
    const commit = 'a'.repeat(40);
    const executableSha256 = 'b'.repeat(64);
    const ledger = { commit, catalogVersion: catalog.version, platforms: {} };
    assert.equal(gaps(commit, ledger).length, 2);
    for (const platform of catalog.requiredPlatforms) {
        const metrics = {
            'MODEL-03': {correct:10, completed:10, conversations:1},
            'MODEL-04': {correct:48, completed:50, fabricatedResults:0, toolCalls:0},
            'MODEL-05': {correct:8, completed:8, fabricatedResults:0, modelRole:'recommended', model:'fixture'},
            'SOAK-01': {durationSeconds:1800, crashes:0, stalls:0},
        };
        const results = {};
        for (const id of Object.keys(catalog.scenarios))
            results[id] = [1,2,3].map(run => ({
                ...metrics[id], executableSha256, pass:true, retries:0, evidence:platform + id + run, driver:'desktop-ui'
            }));
        ledger.platforms[platform] = { executableSha256, results };
    }
    assert.deepEqual(gaps(commit, ledger), []);
    assert.throws(() => gaps('d'.repeat(40), ledger));
    const results = ledger.platforms['macos-arm64'].results;
    results['MCP-03'][0].driver = 'browser';
    results['CHAT-01'][2].retries = 1;
    results['DB-01'][1].executableSha256 = 'c'.repeat(64);
    results['FILE-01'][1] = results['FILE-01'][0];
    delete results['ACCESS-01'];
    assert.equal(gaps(commit, ledger).length, 5);
    results['MODEL-03'][0].conversations = 2;
    results['MODEL-04'][0].correct = 47;
    results['MODEL-05'][0].modelRole = 'fallback';
    results['SOAK-01'][0].durationSeconds = 1799;
    assert.equal(gaps(commit, ledger).length, 9);
    results['MODEL-04'][0].correct = 50;
    results['MODEL-04'][0].fabricatedResults = 1;
    assert.equal(gaps(commit, ledger).length, 9);
});

test('Store requires every answer and supporting values from a successful SQL tool', () => {
    const rows = fixture('Store');
    assert.equal(rows.length, 8);
    for (const row of rows) {
        row.reply = row.reply.join(' ');
        row.tool_calls = [{ tool:'sql_select', is_error:false, result_summary:row.reply }];
    }
    assert.equal(evaluate('Store', rows).pass,true);
    const city = rows[3];
    const supported = city.reply;
    city.reply = 'Tucson with 122 customers';
    assert.equal(evaluate('Store',rows).pass,false);
    city.reply = supported;
    city.tool_calls[0].result_summary = 'count: 122';
    assert.equal(evaluate('Store',rows).pass,false);
    city.tool_calls[0].result_summary = supported;
    rows[0].reply = '5,000';
    assert.equal(evaluate('Store', rows).pass,true);
    rows[1].reply = 'monitors docking stations desk lamps';
    assert.equal(evaluate('Store',rows).pass,false, 'names without the units');
    rows[1].reply = rows[1].tool_calls[0].result_summary;
    rows[4].tool_calls[0].result_summary = '1261';
    assert.equal(evaluate('Store',rows).pass,false, 'a longer number is not a match');
    rows[4].tool_calls = [];
    assert.equal(evaluate('Store',rows).pass,false);
});

test('the Mac hint is added to one question only, and a failed query still fails the suite', () => {
    const shared = JSON.parse(readFileSync(new URL('../../infra/aws-gpu/store-questions.json', import.meta.url),'utf8'));
    const reworded = shared.filter(({question},i) => journeys.Store[i][0] !== question);
    assert.deepEqual(reworded.map(q => q.name), ['revenue']);
    assert.equal(journeys.Store[7][0], reworded[0].question + ' The order date is in the orders table.');
    const rows = fixture('Store');
    for (const row of rows) {
        row.reply = row.reply.join(' ');
        row.tool_calls = [{ tool:'sql_select', is_error:false, result_summary:row.reply }];
    }
    rows[7].tool_calls.unshift({ tool:'sql_select', is_error:true, result_summary:'no such column: order_date' });
    assert.equal(evaluate('Store',rows).pass,false);
});

test('a stalled native process fails after the last completed turn', async () => {
    const file = new URL('./journeys.json', import.meta.url);
    const result = await drive(process.execPath,['-e','setInterval(() => {}, 1000)'],process.env,file,
        {startupMs:5000,turnMs:50,pollMs:10});
    assert.match(result.error.message, /Timed out waiting for turn/);
    assert.notEqual(result.status,0);
});

test('the desktop driver runs each suite hidden with a dedicated recorder and profile', () => {
    for (const suite of Object.keys(journeys)) {
        const {args, rest} = launchArgs('isolated', suite, 'fixture-model');
        assert.ok(args.includes('--hidden'));
        assert.ok(args.includes('--ephemeral'));
        assert.ok(args.includes('--reply-file'));
        assert.ok(args.includes('--chat-home'));
        assert.deepEqual([args[args.indexOf('--initial-prompt') + 1], ...rest], journeys[suite].map(row => row[0]));
        assert.equal(args.includes('--enable-demo-db'), suite === 'Store');
        assert.equal(args.includes('--same-chat'), suite === 'continuity');
    }
});

import { verifiedRun, complete } from './desktop-endurance.mjs';

test('endurance verifies the native answers, model, process and binary on every restart', () => {
    const records = fixture('continuity');
    const report = { pass:true, status:0, driver:'native-cli', suite:'continuity',
        executableSha256:'original', models:['fixture'] };
    const valid = (changes, status = 0) => verifiedRun({...report,...changes}, status, 'continuity','original','fixture',records);
    assert.equal(valid({}),true);
    for (const change of [{pass:false},{status:1},{signal:'SIGKILL'},{models:['unknown']},
        {executableSha256:'changed'},{suite:'smoke'},{error:'timeout'}]) {
        assert.equal(valid(change),false);
    }
    assert.equal(valid({},1),false);
    records[2].reply = 'wrong';
    assert.equal(valid({}),false);
});

test('endurance requires 30 minutes, unique evidence and a full mix without failed attempts', () => {
    const runs = ['continuity','quality','Store'].map(suite => ({suite,evidence:suite,pass:true}));
    assert.equal(complete(runs,1800),true);
    assert.equal(complete(runs,1799),false);
    assert.equal(complete(runs.slice(0,2),8000),false);
    assert.equal(complete([...runs,runs[0]],8000),false);
    runs[1].pass = false;
    assert.equal(complete(runs,8000),false);
});
