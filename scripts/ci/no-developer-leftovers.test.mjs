// What reached testers in rc1 to rc3: a Mac path in a Windows screen, a server that runs through `cargo`,
// 232 MB of test files in the installer. Each check fails the build before anyone installs it.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { join } from 'node:path';

const root = fileURLToPath(new URL('../../', import.meta.url));
const read = (p) => readFileSync(join(root, p), 'utf8');
const screens = readdirSync(join(root, 'src'), { recursive: true })
  .map((p) => 'src/' + String(p).replaceAll('\\', '/'))
  .filter((p) => /\.tsx?$/.test(p) && !/\.test\.tsx?$/.test(p));
const withoutComments = (code) => code.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|\s)\/\/.*$/gm, '$1');

test('the installers carry the sample store and no other data file', () => {
  const resources = ['', '.windows', '.macos', '.linux'].flatMap((os) =>
    Object.keys(JSON.parse(read(`src-tauri/tauri${os}.conf.json`)).bundle.resources ?? {}));
  assert.deepEqual([...new Set(resources)].sort(), ['../sample-data/*', 'binaries/*', 'foundry-libs/*', 'windows-redist/*']);
  assert.deepEqual(readdirSync(join(root, 'sample-data')).filter((f) => !f.startsWith('.')), ['sample-store.db']);
});

test('no screen shows a path or a tool from a developer computer', () => {
  for (const file of screens) {
    const found = withoutComments(read(file)).match(/\/opt\/homebrew|\/Users\/|\/home\/\w+\/|\bcargo\b/);
    assert.equal(found, null, `${file} contains ${found?.[0]}`);
  }
});

test('every screen that can show an error offers the support details', () => {
  // These use red for a delete button, a confirmation or a developer-only preview, not for a failure.
  const notFailures = new Set(['src/components/Sidebar.tsx', 'src/components/ToolCallApproval.tsx',
    'src/components/settings/cards/FoundryModelCard.tsx', 'src/components/settings/tabs/FilesTab.tsx',
    'src/components/settings/preview/StateMachinePreview.tsx']);
  const missing = screens.filter((file) => {
    const code = read(file);
    return !notFailures.has(file) && /(?<!hover:)bg-red-50(?!0)|role="alert"/.test(code) && !code.includes('<SupportCopyButton');
  });
  assert.deepEqual(missing, []);
});
