# Builds the release files into .\release: setup, portable zip and checksums.
# Needs Rust (MSVC).
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
Set-Location $root

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value

# Replace local paths that the compiler would otherwise embed in the binaries.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$env:RUSTFLAGS = "-C target-feature=+crt-static --remap-path-prefix=$cargoHome=cargo --remap-path-prefix=$root=glasscap"
$env:CARGO_TARGET_DIR = Join-Path $root 'target\dist-build'
# MinHook is C code: keep the PDB path out of the DLL as well.
$env:CARGO_PROFILE_RELEASE_DEBUG = 'false'
cargo build --release
if ($LASTEXITCODE) { throw 'cargo build failed' }
$bin = Join-Path $env:CARGO_TARGET_DIR 'x86_64-pc-windows-msvc\release'

$out = Join-Path $root 'release'
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory $out | Out-Null

# The setup carries the two programs just built.
$env:GLASSCAP_PAYLOAD = $bin
cargo build --release -p glasscap-setup
if ($LASTEXITCODE) { throw 'building the setup failed' }
Copy-Item "$bin\glasscap-setup.exe" "$out\glasscap-$version-setup.exe"

$portable = Join-Path $out 'portable\glasscap'
New-Item -ItemType Directory $portable | Out-Null
Copy-Item "$bin\glasscap.exe", "$bin\glasscap_hook.dll", README.md, THIRD-PARTY.md $portable
Copy-Item LICENSE (Join-Path $portable 'LICENSE.txt')
Compress-Archive -Path $portable -DestinationPath "$out\glasscap-$version-portable.zip"
Remove-Item -Recurse -Force (Join-Path $out 'portable')

Get-ChildItem $out -File | Sort-Object Name | ForEach-Object {
    "{0}  {1}" -f (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower(), $_.Name
} | Set-Content "$out\SHA256SUMS.txt" -Encoding ascii
Get-ChildItem $out | Select-Object Name, Length
