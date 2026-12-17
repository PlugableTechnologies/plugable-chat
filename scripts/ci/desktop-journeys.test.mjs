import test from 'node:test';
import assert from 'node:assert/strict';
import { journeys, evaluate } from './desktop-journeys.mjs';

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
