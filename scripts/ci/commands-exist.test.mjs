// Three buttons once called backend commands that did nothing, and Stop called one that did not exist. Neither is a
// type error, and the browser tests' stand-in backend answers any name, so compare the two sides here.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';

const invoked = (source) => [...source.matchAll(/\binvoke(?:<[^()]*>)?\(\s*['"]([a-z0-9_]+)['"]/g)].map((m) => m[1]);

test('every command the interface calls is registered in the backend', () => {
    const lib = readFileSync('src-tauri/src/lib.rs', 'utf8');
    const list = lib.slice(lib.indexOf('generate_handler!['));
    const registered = new Set(list.slice(0, list.indexOf('])')).match(/[a-z0-9_]+/g));
    const calls = new Set(readdirSync('src', { recursive: true }).map(String).filter((f) => /\.tsx?$/.test(f) && !/\.test\./.test(f))
        .flatMap((f) => invoked(readFileSync(join('src', f), 'utf8'))));
    assert.ok(calls.size > 50, `only ${calls.size} calls found; has the way commands are called changed?`);
    assert.deepEqual([...calls].filter((c) => !registered.has(c)), []);
});

test('a call is found with a type, without one, and across lines', () => {
    assert.deepEqual(invoked(`invoke('a_b'); invoke<string | null>("c"); await invoke<{x: number}[]>(\n 'd', {})`), ['a_b', 'c', 'd']);
});
