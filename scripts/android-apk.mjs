import * as fs from 'node:fs';
import { basename, join } from 'node:path';
import { pathToFileURL } from 'node:url';

const root = 'src-tauri/gen/android/app/build/outputs/apk';
export function androidApk(action, variant, { readdirSync, unlinkSync } = fs) {
  if (!['clean', 'select'].includes(action) || !['debug', 'release'].includes(variant)) {
    throw new Error('Usage: node scripts/android-apk.mjs clean|select debug|release');
  }

  // AGP uses apk/<buildType>/ or apk/<flavor>/<buildType>/.
  const files = [];
  function walk(dir, inVariant) {
    let entries;
    try {
      entries = readdirSync(dir, { withFileTypes: true });
    } catch (error) {
      if (dir === root && error.code === 'ENOENT') return;
      throw error;
    }
    for (const entry of entries) {
      const path = join(dir, entry.name);
      if (entry.isDirectory()) {
        if (entry.name !== (variant === 'release' ? 'debug' : 'release')) {
          walk(path, inVariant || entry.name === variant);
        }
      } else if (inVariant && entry.name.endsWith('.apk')) {
        if (!entry.isFile()) throw new Error(`Not a regular APK: ${path}`);
        files.push(path);
      }
    }
  }
  walk(root, false);

  if (action === 'clean') {
    for (const path of files) unlinkSync(path);
    return;
  }
  if (files.length !== 1) {
    throw new Error(`Expected one ${variant} APK, found ${files.length}: ${files.join(', ')}`);
  }
  const [apk] = files;
  if (!apk.endsWith(`-${variant}.apk`) || basename(apk).includes('unsigned')) {
    throw new Error(`Unexpected ${variant} APK: ${apk}`);
  }
  return apk;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [action, variant] = process.argv.slice(2);
  const apk = androidApk(action, variant);
  if (apk) console.log(apk);
}
