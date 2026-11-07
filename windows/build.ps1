$ErrorActionPreference='Stop'
Set-Location $PSScriptRoot
$cargo=Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
$rustc=Join-Path $env:USERPROFILE '.cargo\bin\rustc.exe'
if(!(Test-Path $cargo)){throw 'Install the Rust stable x86_64-pc-windows-gnu toolchain first.'}
$sysroot=& $rustc --print sysroot
New-Item -ItemType Directory -Force tools | Out-Null
Copy-Item -LiteralPath (Join-Path $sysroot 'lib\rustlib\x86_64-pc-windows-gnu\bin\rust-lld.exe') -Destination 'tools\ld.lld.exe' -Force
if(Test-Path '.build-cargo\registry'){$env:CARGO_HOME=Join-Path $PWD '.build-cargo'}
$env:CARGO_TARGET_DIR=Join-Path $PWD 'target-delivery'
& $cargo test --locked -- --test-threads=1
if($LASTEXITCODE -ne 0){throw 'Tests failed'}
& $cargo clippy --locked --all-targets -- -D warnings
if($LASTEXITCODE -ne 0){throw 'Clippy failed'}
& $cargo build --release --locked
if($LASTEXITCODE -ne 0){throw 'Build failed'}
python (Join-Path $PSScriptRoot 'scripts\embed-icon.py') (Join-Path $PSScriptRoot 'target-delivery\release\zel-find.exe')
if($LASTEXITCODE -ne 0){throw 'Icon embedding failed'}
Write-Output 'Built target-delivery\release\zel-find.exe and zelfind-cli.exe. Existing running apps were not changed.'
