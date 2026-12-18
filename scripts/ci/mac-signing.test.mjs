import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';

const workflow = readFileSync('.github/workflows/release.yml', 'utf8');
const mac = workflow.split('\n  build-macos:')[1].split('\n  build-linux:')[0];
const step = mac.split('Require Developer ID and notarize both app and image')[1].split('      - name:')[0];
const shell = step.split('run: |\n')[1].replace(/^          /gm, '');
const names = ['APPLE_CERTIFICATE', 'APPLE_CERTIFICATE_PASSWORD', 'APPLE_SIGNING_IDENTITY',
    'APPLE_API_ISSUER', 'APPLE_API_KEY', 'APPLE_API_PRIVATE_KEY'];

test('the protected Mac job signs nested code before sealing and verifying the shipped image', () => {
    assert.match(mac, /environment: release-signing/);
    assert.match(workflow.split('\n  publish:')[1], /environment: release-signing/);
    assert.doesNotMatch(mac, /APPLE_SIGNING_IDENTITY="-"|MACOS_SIGNING=ad-hoc/);
    let offset = -1;
    for (const marker of ['--stage-only', 'sign --options runtime "$nested"', 'sign --options runtime --entitlements',
        'notarize "$private/app.zip"', 'stapler staple "$app"', 'hdiutil create', 'sign "$dmg"',
        'notarize "$dmg"', 'stapler staple "$dmg"', 'stapler validate "$dmg"', 'hdiutil attach',
        'spctl --assess --type execute', 'continuity mlx-qwen3.5-4b', 'SHA256SUMS-macos.txt']) {
        const next = mac.indexOf(marker, offset + 1);
        assert.ok(next > offset, marker);
        offset = next;
    }
});

for (const missing of names) {
    test('missing ' + missing + ' blocks Apple signing', () => {
        assert.ok(step.includes(missing + ': ${{ secrets.' + missing + ' }}'));
        const env = Object.fromEntries(names.map(k => [k, k === missing ? '' : 'fixture']));
        // Only execute the guard. Never call system signing tools in this test.
        const guard = shell.split('export PATH=')[0];
        assert.ok(guard.length < shell.length);
        const r = spawnSync('bash', ['-c', guard], {env, encoding:'utf8'});
        assert.equal(r.status, 1);
        assert.ok(r.stdout.includes('Missing ' + missing + ' in release-signing'));
    });
}
