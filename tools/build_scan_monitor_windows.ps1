param(
    [string]$NativeDirectory,
    [string]$HostBinary,
    [string]$OutputDirectory
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$target = Join-Path $repo 'rust/target'
$ui = Join-Path $repo 'apps/scan-monitor'
$tauri = Join-Path $ui 'src-tauri'
if (-not $NativeDirectory) { $NativeDirectory = Join-Path $target 'native' }
if (-not $OutputDirectory) { $OutputDirectory = Join-Path $target 'scan-monitor-windows' }
$NativeDirectory = (Resolve-Path -LiteralPath $NativeDirectory).Path
$OutputDirectory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
if (Test-Path -LiteralPath $OutputDirectory) { throw "出力先には新しいフォルダを指定してください: $OutputDirectory" }
$dlls = 'libxml2.dll', 'sqlite3.dll'
foreach ($dll in $dlls) {
    if (-not (Test-Path -LiteralPath (Join-Path $NativeDirectory $dll) -PathType Leaf)) {
        throw "依存DLLが見つかりません: $dll"
    }
}

if (-not $HostBinary) {
    $previousLib = $env:LIB
    try {
        $env:LIB = "$NativeDirectory;$previousLib"
        & cargo build --locked --manifest-path (Join-Path $repo 'rust/Cargo.toml') --target-dir $target --release -p gx3sim
        if ($LASTEXITCODE) { throw 'gx3sim.exe のビルドに失敗しました' }
    } finally { $env:LIB = $previousLib }
    $HostBinary = Join-Path $target 'release/gx3sim.exe'
}
$HostBinary = (Resolve-Path -LiteralPath $HostBinary).Path
Push-Location $ui
try {
    & node 'node_modules/vite/bin/vite.js' build
    if ($LASTEXITCODE) { throw 'SCAN-MONITOR画面のビルドに失敗しました' }
} finally { Pop-Location }

$triple = & rustc -vV | ForEach-Object { if ($_ -match '^host: (.+)$') { $Matches[1] } }
if ($LASTEXITCODE -or $triple -notlike '*-pc-windows-msvc') { throw 'WindowsのRust MSVCツールチェーンを使用してください' }
$sidecars = Join-Path $tauri 'binaries'
[System.IO.Directory]::CreateDirectory($sidecars) | Out-Null
$sidecar = Join-Path $sidecars "gx3sim-$triple.exe"
if ($HostBinary -ne $sidecar) { Copy-Item -LiteralPath $HostBinary -Destination $sidecar }
$desktopTarget = Join-Path $target 'scan-monitor-desktop'
& cargo build --locked --manifest-path (Join-Path $tauri 'Cargo.toml') --target-dir $desktopTarget
if ($LASTEXITCODE) { throw 'Windowsデスクトップ版のビルドに失敗しました' }

$outputParent = [System.IO.Path]::GetDirectoryName($OutputDirectory)
$stage = Join-Path $outputParent ('scan-monitor-package-' + [Guid]::NewGuid().ToString('N'))
[System.IO.Directory]::CreateDirectory($stage) | Out-Null
Copy-Item -LiteralPath (Join-Path $desktopTarget 'debug/scan-monitor-desktop.exe') -Destination (Join-Path $stage 'SCAN-monitor.exe')
Copy-Item -LiteralPath $HostBinary -Destination (Join-Path $stage 'gx3sim.exe')
foreach ($dll in $dlls) { Copy-Item -LiteralPath (Join-Path $NativeDirectory $dll) -Destination $stage }
Copy-Item -LiteralPath (Join-Path $ui 'dist') -Destination (Join-Path $stage 'ui') -Recurse
if ([System.IO.Path]::GetDirectoryName($stage) -ne $outputParent) { throw 'ステージング先が不正です' }
[System.IO.Directory]::Move($stage, $OutputDirectory)
Join-Path $OutputDirectory 'SCAN-monitor.exe'
