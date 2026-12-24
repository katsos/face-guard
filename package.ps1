# Checks everything, then builds release\Face-Guard-Setup-<version>.exe. Needs Inno Setup 6.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location $PSScriptRoot
$iscc = "$env:LOCALAPPDATA\Programs", ${env:ProgramFiles(x86)}, $env:ProgramFiles | ForEach-Object { "$_\Inno Setup 6\ISCC.exe" } | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup 6 is missing: winget install JRSoftware.InnoSetup' }
# Keep this computer's folder names, and so its user name, out of the program.
$cargoHome = $env:CARGO_HOME ?? "$HOME\.cargo"
$env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$cargoHome=cargo", "--remap-path-prefix=$PSScriptRoot=face-guard" -join [char]0x1f
cargo clippy --release --all-targets --locked -- -D warnings
cargo test --release --locked
cargo build --release --locked

$meta = cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
$used = cargo tree --prefix none -e normal --locked --target x86_64-pc-windows-msvc --format '{p}' | ForEach-Object { ($_ -split ' ')[0..1] -join ' ' } | Sort-Object -Unique
$version = ($meta.packages | Where-Object name -eq 'face-guard').version
$setup = "release\Face-Guard-Setup-$version.exe"
New-Item -ItemType Directory -Force release | Out-Null

$text = @("Face Guard $version`n", (Get-Content LICENSE -Raw), "`n===== Habit Guard (detection design) =====`n", (Get-Content LICENSE-HABIT-GUARD -Raw))
$text += Get-ChildItem models -Recurse -File | Where-Object Extension -ne '.onnx' | ForEach-Object { "`n===== models: $($_.Name) =====`n"; Get-Content $_ -Raw }
foreach ($p in $meta.packages | Sort-Object name) {
    if ($p.name -eq 'face-guard' -or "$($p.name) v$($p.version)" -notin $used) { continue }
    $text += "`n===== $($p.name) $($p.version): $($p.license) =====`n"
    $files = Get-ChildItem (Split-Path $p.manifest_path) -File | Where-Object Name -match '^(LICEN[SC]E|COPYING|NOTICE)'
    if (-not $files) { $text += "No licence file in the package. Source: $($p.repository)" }
    $text += $files | ForEach-Object { Get-Content $_ -Raw }
}
$text -join "`n" | Set-Content release\LICENSES.txt
if (Select-String -Path target\release\face-guard.exe -SimpleMatch $env:USERNAME -Quiet) { throw 'The user name is in the program' }
& $iscc /Qp "/DAppVersion=$version" face-guard.iss
Get-FileHash $setup | ForEach-Object { "$($_.Hash)  Face-Guard-Setup-$version.exe" } | Tee-Object "$setup.sha256"
