// The guides tell people which words to click. A renamed button leaves them stuck, so every bold name in a guide must
// still be in the app's own source. Names that belong to Windows, macOS or another program are listed below.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';

const NOT_OURS = new Set(['Digital Signatures', 'More info', 'Run anyway', 'Installed apps', 'Windows Security', 'App & browser control', 'Extract All',
    'Do not install anything else first', // emphasis, not a name
]);
const files = (dir, end) => readdirSync(dir, { recursive: true }).map((f) => join(dir, String(f))).filter((f) => end.test(f) && !/\.test\./.test(f));
const source = [...files('src', /\.tsx?$/), ...files('src-tauri/src', /\.rs$/), ...files('src-tauri/windows', /\.nsh$/)]
    .map((f) => readFileSync(f, 'utf8')).join('\n').replace(/&apos;/g, "'").toLowerCase();

/** Bold text that is a name to click: not a sentence, a step title ("A5. ...") or a run-in heading ending in punctuation. */
export function clickNames(markdown) {
    return [...markdown.matchAll(/\*\*([^*\n]+)\*\*/g)].map((m) => m[1].trim())
        .filter((t) => !/^[A-D]\d+\./.test(t) && !/[.?!:,]$/.test(t) && t !== '...' && t !== '+')
        .flatMap((t) => t.split(' > ')).map((t) => t.trim()).filter((t) => t && t !== '+' && !NOT_OURS.has(t));
}

for (const guide of ['docs/user-guide.md', 'docs/testing-guide.md']) {
    test(`every name to click in ${guide} is in the app`, () => {
        const missing = [...new Set(clickNames(readFileSync(guide, 'utf8')))].filter((n) => !source.includes(n.toLowerCase()));
        assert.deepEqual(missing, []);
    });
}

test('a name the app does not have is caught', () => {
    assert.deepEqual(clickNames('**A5. Store.** Click **Sources > Open SQLite file**, then **No such button**.'), ['Sources', 'Open SQLite file', 'No such button']);
    assert.ok(!source.includes('no such button'));
});
