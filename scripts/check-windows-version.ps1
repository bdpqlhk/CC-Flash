$ErrorActionPreference = 'Stop'
$expected = node scripts/windows-version.mjs expected
if ($LASTEXITCODE -ne 0) { throw 'Invalid Windows version' }
$base = $expected.Substring(0, $expected.LastIndexOf('.'))
$out = 'src-tauri/target/release'
$setup = @(Get-ChildItem "$out/bundle/nsis" -File -Filter "CC-Flash_${base}_*-setup.exe")
if ($setup.Count -ne 1) { throw "Expected one NSIS installer for $base, found $($setup.Count)" }
foreach ($file in @((Get-Item "$out/CC-Flash.exe"), $setup[0])) {
    $v = $file.VersionInfo
    foreach ($kind in 'File', 'Product') {
        $actual = ($v."${kind}MajorPart", $v."${kind}MinorPart", $v."${kind}BuildPart", $v."${kind}PrivatePart") -join '.'
        if ($actual -cne $expected) { throw "$($file.Name) ${kind}Version: $actual != $expected" }
    }
}
Write-Host "Application and NSIS installer: exact PE version $expected"
