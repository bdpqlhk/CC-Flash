import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { versions, installer } from './windows-version.mjs';

test('Windows fixed versions are exact, and MSI orders revisions using three fields', () => {
  const releases = ['1.2.9', '1.2.9.1', '1.2.9.10', '1.2.9.99', '1.2.10', '1.3.0', '99.99.99.99'];
  const rows = releases.map(r => versions(r.split('.').slice(0, 3).join('.'), r));
  assert.deepEqual(rows.map(v => v.fixed), [
    '1.2.9.0', '1.2.9.1', '1.2.9.10', '1.2.9.99', '1.2.10.0', '1.3.0.0', '99.99.99.99',
  ]);
  assert.deepEqual(rows.map(v => v.wix), [
    '1.2.1000', '1.2.1001', '1.2.1010', '1.2.1099', '1.2.1100', '1.3.100', '99.99.10099',
  ]);
  assert.equal(versions('1.2.3').fixed, versions('1.2.3', '1.2.3.0').fixed);
});

test('rejects malformed, out-of-range and mismatched releases', () => {
  for (const tag of ['', '1.2', '1.2.30.1', '1.2.3.100', '1.2.3.01', '1.2.3+1', '1.2.3.1\n']) {
    assert.throws(() => versions('1.2.3', tag));
  }
});

test('reviewed stock template uses the exact version for PE, registry and both upgrade paths', () => {
  const t = installer(versions('1.2.9', '1.2.9.10'));
  for (const line of ['!define VERSION "1.2.9.10"', '!define VERSIONWITHBUILD "1.2.9.10"',
    'VIProductVersion "${VERSIONWITHBUILD}"', 'VIAddVersionKey "FileVersion" "${VERSION}"',
    'WriteRegStr SHCTX "${UNINSTKEY}" "DisplayVersion" "${VERSION}"']) assert.ok(t.includes(line), line);
  assert.equal(t.split('!insertmacro CompareCCFlashVersion "1.2.100" "1.2.1010"').length - 1, 2);
  assert.ok(!t.includes('::SemverCompare'));
});

test('both installer paths supply the WiX lookup result to the numeric comparison', () => {
  const t = installer(versions('1.3.0'));
  assert.match(t, /!include WordFunc\.nsh[\s\S]*?!include "\{\{installer_hooks\}\}"/);
  for (const section of t.split('!insertmacro CompareCCFlashVersion').slice(0, -1)) {
    assert.match(section, /Call FindWixInstall[\s\S]*?ReadRegStr \$R0 HKLM "\$R6" "DisplayVersion"/);
  }
  const hook = readFileSync(new URL('./windows-compare.nsh', import.meta.url), 'utf8');
  assert.match(hook, /\$\{If\} \$R6 != ""\s+\$\{VersionCompare\}/);
  assert.doesNotMatch(hook, /^\s*[^;\s].*\$WixMode/m);
});
