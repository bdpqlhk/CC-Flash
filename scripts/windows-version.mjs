import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

export function versions(base, release = base) {
  const segment = '(?:0|[1-9][0-9]?)';
  if (!new RegExp(`^${segment}(?:\\.${segment}){2,3}$`, 'u').test(release) ||
      release.split('.').slice(0, 3).join('.') !== base) {
    throw new Error(`Invalid Windows release ${release} for Cargo ${base}`);
  }
  const [major, minor, patch, build = '0'] = release.split('.');
  return {
    release, base, fixed: `${base}.${build}`,
    // MSI ignores field four. Reserve patches >=100 for this encoding so NSIS
    // can still recognize old MSI versions (all release segments are 0..99).
    wix: `${major}.${minor}.${100 + Number(patch) * 100 + Number(build)}`,
    wixThreshold: `${major}.${minor}.100`,
  };
}

// The CLI ships its default installer inside the native binding, not as a
// separate .nsi. Reuse it rather than maintaining a fork of the entire UI.
// Fail closed if upgrading the CLI changes the reviewed template.
export function installer(v) {
  const suffix = { win32: '-msvc', linux: '-gnu' }[process.platform] ?? '';
  const platform = `${process.platform}-${process.arch}${suffix}`;
  const cli = readFileSync(createRequire(import.meta.url).resolve(`@tauri-apps/cli-${platform}`));
  const nl = cli.includes('Unicode true\r\nManifestDPIAware true\r\n') ? '\r\n' : '\n';
  const start = cli.indexOf(`Unicode true${nl}ManifestDPIAware true${nl}`);
  const last = `!insertmacro SetLnkAppUserModelId "$DESKTOP\\\${PRODUCTNAME}.lnk"${nl}FunctionEnd${nl}`;
  const end = cli.indexOf(last, start);
  const stock = cli.subarray(start, end + Buffer.byteLength(last)).toString().replaceAll('\r\n', '\n');
  if (createHash('sha256').update(stock).digest('hex') !==
      'd00089d3b1a2c4a30d7b6e098079100cb8f25e980f84d4515aca4597b95e967d') {
    throw new Error('Unrecognized Tauri NSIS template; review Windows version comparisons');
  }
  return stock
    .replace('!define VERSION "{{version}}"', `!define VERSION "${v.fixed}"`)
    .replace('!define VERSIONWITHBUILD "{{version_with_build}}"', `!define VERSIONWITHBUILD "${v.fixed}"`)
    .replaceAll(/nsis_tauri_utils::SemverCompare "\$\{VERSION\}" \$R0\n\s*Pop \$R0/g,
      `!insertmacro CompareCCFlashVersion "${v.wixThreshold}" "${v.wix}"`);
}

function main(mode) {
  const base = readFileSync('src-tauri/Cargo.toml', 'utf8').match(/^version = "([^"]+)"$/m)[1];
  if (mode === 'check-template') {
    // CI 预检(不写任何文件): cli 内置 NSIS 模板漂移时在 main CI 报错, 不拖到发版日
    installer(versions(base, base));
    console.log('NSIS template OK');
    return;
  }
  const v = versions(base, process.env.CCFLASH_BUILD_VERSION);
  if (mode === 'expected') return console.log(v.fixed);
  if (mode !== 'prepare') throw new Error('Expected prepare, expected or check-template');
  const dir = resolve('target/windows-version');
  const template = installer(v);
  mkdirSync(dir, { recursive: true });
  writeFileSync(`${dir}/installer.nsi`, template);
  writeFileSync(`${dir}/config.json`, JSON.stringify({
    version: v.base,
    bundle: { windows: {
      wix: { version: v.wix },
      nsis: { template: `${dir}/installer.nsi`, installerHooks: resolve('scripts/windows-compare.nsh') },
    } },
  }));
  console.log(`Windows ${v.release}: PE/NSIS ${v.fixed}, MSI ${v.wix}`);
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) main(process.argv[2]);
