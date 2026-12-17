import test from 'node:test';
import assert from 'node:assert/strict';
import { journeys, evaluate, drive } from './desktop-journeys.mjs';

const fixture = suite => journeys[suite].map(([question,reply],prompt_index) => ({
    question, reply, prompt_index, model:'fixture', outcome:'ok', chat_id:suite === 'continuity' ? 'same' : String(prompt_index), tool_calls:[]
}));
test('quality requires complete records, correct answers and no unexpected tools', () => {
    const rows = fixture('quality');
    assert.equal(rows.length,50);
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
        const results = {};
        for (const id of Object.keys(catalog.scenarios))
            results[id] = [1,2,3].map(run => ({
                executableSha256, pass:true, retries:0, evidence:platform + id + run, driver:'desktop-ui'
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
});

test('Chicago requires all seven answers and supporting numeric values from a successful SQL tool', () => {
    const rows = fixture('Chicago');
    assert.equal(rows.length, 7);
    for (const row of rows) {
        row.reply = row.reply.join(' ');
        row.tool_calls = [{ tool:'sql_select', is_error:false, result_summary:row.reply }];
    }
    assert.equal(evaluate('Chicago', rows).pass,true);
    rows[0].reply = '227,299';
    assert.equal(evaluate('Chicago', rows).pass,true);
    rows[1].reply = 'theft battery criminal damage';
    assert.equal(evaluate('Chicago',rows).pass,false);
    rows[1].reply = rows[1].tool_calls[0].result_summary;
    rows[4].tool_calls[0].result_summary = '1407';
    assert.equal(evaluate('Chicago',rows).pass,false);
    rows[4].tool_calls = [];
    assert.equal(evaluate('Chicago',rows).pass,false);
});

test('a stalled native process fails after the last completed turn', async () => {
    const file = new URL('./journeys.json', import.meta.url);
    const result = await drive(process.execPath,['-e','setInterval(() => {}, 1000)'],process.env,file,
        {startupMs:5000,turnMs:50,pollMs:10});
    assert.match(result.error.message, /Timed out waiting for turn/);
    assert.notEqual(result.status,0);
});
