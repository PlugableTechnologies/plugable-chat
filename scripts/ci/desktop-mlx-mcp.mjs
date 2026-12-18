import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import assert from 'node:assert/strict';

const bin = resolve(process.argv[2]);
const work = mkdtempSync(join(tmpdir(), 'plugable-mlx-mcp-'));
console.log('Evidence directory', work);
const server = {
    id:'fixture', name:'Fixture', enabled:true, command:resolve('target/debug/mcp-test-server'),
    args:['--serve-ui','false','--open-ui','false','--print-prompt','false'],
    auto_approve_tools:true, defer_tools:false,
};
const cases = [
    ['Echo the exact message Juniper-417 using the echo tool. Reply only with the echoed value.', 'test_echo','Juniper-417'],
    ['Multiply 17 by 23 using the math tool. Reply only with the computed number.', 'test_math','391'],
];
const replies = join(work,'replies.jsonl');
const prompts = join(work,'questions.json');
writeFileSync(prompts,JSON.stringify(cases.slice(1).map(c=>c[0])));
const p = spawnSync(bin, ['--hidden','--ephemeral','--chat-home',join(work,'profile'),
    '--model','mlx-qwen3.5-4b','--initial-prompt',cases[0][0],'--prompts-file',prompts,
    '--reply-file',replies,'--exit-after-reply','--reply-timeout-secs','540',
    '--mcp-server',JSON.stringify(server),'--tools','fixture::test_echo,fixture::test_math',
    '--always-on-mcp-tools','fixture::test_echo,fixture::test_math','--tool-search','false'],
    {timeout:560000,killSignal:'SIGKILL',stdio:'ignore'});
assert.equal(p.status,0);
const records=readFileSync(replies,'utf8').trim().split('\n').map(s=>JSON.parse(s));
assert.equal(records.length,cases.length);
for (const [i,[question,tool,value]] of cases.entries()) {
    const r=records[i];
    assert.equal(r.question,question);
    assert.equal(r.model,'mlx-qwen3.5-4b');
    assert.equal(r.outcome,'ok');
    assert.equal(r.tool_calls.length,1);
    const [call]=r.tool_calls;
    assert.equal(call.server,'fixture');
    assert.equal(call.tool,tool);
    assert.deepEqual(call.arguments, i === 0 ? {message:'Juniper-417'} : {a:17,b:23,operation:'multiply'});
    assert.equal(call.is_error,false);
    assert.ok(call.result_summary.includes(value));
    assert.equal(r.reply.trim().replace(/\.$/,''),value);
    assert.ok(r.duration_ms<=180000);
}
console.log('Local MCP passed');
