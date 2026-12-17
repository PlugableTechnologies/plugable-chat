import test from 'node:test';
import assert from 'node:assert/strict';
import { parseSource } from './source-import.ts';

const parse = (server: unknown) => parseSource(JSON.stringify({ mcpServers: { Sample: server } }), []);
test('MCP import preserves spaces and never splits local arguments', () => {
    const source = parse({ command: 'My Program', args: ['two words'] });
    assert.equal(source.command, 'My Program');
    assert.deepEqual(source.args, ['two words']);
});
test('remote connections use HTTPS except for local fixtures', () => {
    assert.equal(parse({ url: 'https://example.org/mcp' }).transport.type, 'http');
    assert.equal(parse({ url: 'http://localhost/mcp' }).transport.type, 'http');
    for (const url of ['http://example.org', 'file:///private', 'invalid', 'https://u:p@example.org', 'https://example.org/?secret=x'])
        assert.throws(() => parse({ url }));
});
test('ambiguous, malformed and secret-bearing imports fail before testing', () => {
    for (const server of [{}, { command: 'x', args: [1] }, { command: 'x', env: {} },
        { url: 'https://example.org', command: 'x' }, { command: 'x', auto_approve_tools: true }])
        assert.throws(() => parse(server));
    assert.throws(() => parseSource('{"mcpServers":{"A":{},"B":{}}}', []));
    assert.throws(() => parseSource('{"mcpServers":{"A":{"command":"x"}}}', [' a ']));
});
