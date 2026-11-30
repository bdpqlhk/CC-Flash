import assert from 'node:assert/strict';
import { dirname, basename, join } from 'node:path';
import test from 'node:test';
import { androidApk } from './android-apk.mjs';

const root = 'src-tauri/gen/android/app/build/outputs/apk';

// Model directories by path; files are just names and never have contents.
function fixture(listings) {
  const dirs = new Map(Object.entries(listings).map(([dir, names]) => [join(root, dir), [...names]]));
  const removed = [];
  const fs = {
    readdirSync(path, options) {
      assert.equal(options.withFileTypes, true);
      const names = dirs.get(join(path));
      if (!names) throw Object.assign(new Error(`Missing ${path}`), { code: 'ENOENT' });
      return names.map(name => ({
        name,
        isDirectory: () => dirs.has(join(path, name)),
        isFile: () => !dirs.has(join(path, name)),
      }));
    },
    unlinkSync(path) {
      const names = dirs.get(dirname(path));
      const index = names.indexOf(basename(path));
      assert.notEqual(index, -1);
      names.splice(index, 1);
      removed.push(path);
    },
  };
  return { run: (action, variant) => androidApk(action, variant, fs), removed };
}

for (const variant of ['debug', 'release']) {
  const other = variant === 'release' ? 'debug' : 'release';
  test(`clean removes only stale ${variant} APKs across flat and flavored outputs`, () => {
    const apk = `app-${variant}.apk`;
    const otherApk = `app-${other}.apk`;
    const { run, removed } = fixture({
      '.': [variant, other, 'demo', apk],
      [variant]: [apk, 'output-metadata.json'],
      [other]: [otherApk],
      demo: [variant, other, apk],
      [`demo/${variant}`]: ['old-unsigned.apk'],
      [`demo/${other}`]: [otherApk],
    });
    run('clean', variant);
    assert.deepEqual(removed.sort(), [join(root, variant, apk), join(root, 'demo', variant, 'old-unsigned.apk')].sort());
    assert.throws(() => run('select', variant), new RegExp(`Expected one ${variant} APK, found 0`));
  });

  for (const flavor of ['', 'demo']) {
    test(`select finds the ${variant} APK in ${flavor || 'unflavored'} output`, () => {
      const apk = `app-${flavor ? `${flavor}-` : ''}${variant}.apk`;
      const { run } = fixture({
        '.': flavor ? [flavor] : [variant, other],
        ...(flavor && { [flavor]: [variant, other] }),
        [join(flavor, variant)]: ['output-metadata.json', apk],
        [join(flavor, other)]: [`app-${other}.apk`],
      });
      assert.equal(run('select', variant), join(root, flavor, variant, apk));
    });
  }
}

test('select rejects ambiguous release APKs from different flavors', () => {
  const { run } = fixture({
    '.': ['demo', 'full'],
    demo: ['release'],
    full: ['release'],
    'demo/release': ['app-demo-release.apk'],
    'full/release': ['app-full-release.apk'],
  });
  assert.throws(() => run('select', 'release'), /Expected one release APK, found 2/);
});

test('a missing output root is clean but has nothing to select', () => {
  const { run, removed } = fixture({});
  run('clean', 'release');
  assert.deepEqual(removed, []);
  assert.throws(() => run('select', 'release'), /Expected one release APK, found 0/);
});

for (const name of ['app-release-unsigned.apk', 'app-unsigned-release.apk', 'app-debug.apk']) {
  test(`select rejects ${name} even when alone in release`, () => {
    const { run } = fixture({ '.': ['release'], release: [name] });
    assert.throws(() => run('select', 'release'), { message: `Unexpected release APK: ${join(root, 'release', name)}` });
  });
}
