# Builds the programs and bundles them into an installer, in data\dist.
#   .\package.ps1                 for this type of processor (x64)
#   .\package.ps1 -Target arm64
param([ValidateSet('x64', 'arm64')][string]$Target = 'x64', [string]$Output = "$PSScriptRoot\data\dist")
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
$triple = @{ x64 = 'x86_64-pc-windows-msvc'; arm64 = 'aarch64-pc-windows-msvc' }[$Target]

# The programs must not contain the paths of whoever builds them. This variable
# replaces .cargo\config.toml, so what it says is repeated here.
$cargo = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
$rustup = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { "$env:USERPROFILE\.rustup" }
$env:CARGO_ENCODED_RUSTFLAGS = @('-Ctarget-feature=+crt-static', '-Clink-arg=/PDBALTPATH:%_PDB%',
  "--remap-path-prefix=$PSScriptRoot=buscador", "--remap-path-prefix=$cargo=cargo",
  "--remap-path-prefix=$rustup=rust") -join [char]0x1f

function Invoke-Cargo { cargo build --locked --profile dist --target $triple @args; if ($LASTEXITCODE) { throw 'build failed' } }
$built = "$PSScriptRoot\target\$triple\dist"
$programs = "$PSScriptRoot\target\$triple\programs"
New-Item -ItemType Directory -Force $Output, $programs | Out-Null

# With no programs inside, the installer is the uninstaller.
Remove-Item Env:BUSCADOR_PROGRAMS -ErrorAction SilentlyContinue
Invoke-Cargo -p buscador-service -p buscador-ui -p buscador-content -p buscador-setup
Copy-Item "$built\buscador-service.exe", "$built\buscador-window.exe", "$built\buscador-reader.exe" $programs
Copy-Item "$built\buscador-setup.exe" "$programs\uninstall.exe"

$env:BUSCADOR_PROGRAMS = $programs
try { Invoke-Cargo -p buscador-setup } finally { Remove-Item Env:BUSCADOR_PROGRAMS, Env:CARGO_ENCODED_RUSTFLAGS }
$final = "$Output\buscador-setup-$Target.exe"
Copy-Item "$built\buscador-setup.exe" $final
Get-Item $final | Select-Object Name, Length
