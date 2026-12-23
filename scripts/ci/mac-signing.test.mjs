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

const identity = 'Developer ID Application: Example, Inc. (ABC1234567)';
const fingerprint = '0123456789ABCDEF'.repeat(2) + '01234567';
const row = '  1) ' + fingerprint + ' "' + identity + '"';

function resolveIdentity(listing, failure = false) {
    // Run only the workflow's selection step with a fake keychain and no credentials.
    const start = shell.indexOf('resolve_identity()');
    const end = shell.indexOf('unset APPLE_SIGNING_IDENTITY', start);
    assert.ok(start > 0 && end > start);
    return spawnSync('bash', ['-c', [
        'set -euo pipefail',
        'kc="fixture keychain"',
        'security() { [[ "$*" == "find-identity -v -p codesigning $kc" ]] || return 1; printf "%s\\n" "$LISTING"; return "$STATUS"; }',
        shell.slice(start, end),
        'echo "$signing_fingerprint"'
    ].join('\n')], {env: {APPLE_SIGNING_IDENTITY:identity, LISTING:listing, STATUS:failure ? '1' : '0'}, encoding:'utf8'});
}

test('select only the exact valid Developer ID from the imported keychain', () => {
    const result = resolveIdentity(row.replace('Example', 'Other') + '\n' + row + '\n  2 valid identities found');
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout.trim(), fingerprint);
    assert.ok(shell.includes('--keychain "$kc" --sign "$signing_fingerprint"'));
    assert.ok(!shell.includes('--sign "$APPLE_SIGNING_IDENTITY"'));
});

for (const [reason, listing, failure] of [
    ['missing', '0 valid identities found'],
    ['wrong team', row.replace('ABC1234567', 'ABC1234568')],
    ['partial name', row.replace('Example', 'Example Holdings')],
    ['invalid hash', row.replace(fingerprint, 'bad')],
    ['expired', row + ' (CSSMERR_TP_CERT_EXPIRED)'],
    ['ambiguous', row + '\n' + row.replace(fingerprint, 'A'.repeat(40))],
    ['lookup failure', row, true]
]) {
    test('reject signing identity without disclosing it — ' + reason, () => {
        const result = resolveIdentity(listing, failure);
        assert.equal(result.status, 1);
        assert.match(result.stderr, /::error::/);
        assert.ok(!(result.stdout + result.stderr).includes(identity));
        assert.ok(!(result.stdout + result.stderr).includes(fingerprint));
    });
}
