param([Parameter(Mandatory)][string]$AppDirectory)

$ErrorActionPreference = 'Stop'
$AppDirectory = (Resolve-Path -LiteralPath $AppDirectory).Path
$appExe = Join-Path $AppDirectory 'SCAN-monitor.exe'
$hostExe = Join-Path $AppDirectory 'gx3sim.exe'
$sample = Get-Item -LiteralPath (Join-Path $AppDirectory 'samples/contact-coil.gx3')
$statePath = Join-Path (Split-Path $AppDirectory) "portable-test-$([Guid]::NewGuid().ToString('N')).gx3state"
$netstat = Join-Path $env:SystemRoot 'System32/netstat.exe'
$process = $null
$hostProcess = $null

function Start-Desktop {
    $start = [Diagnostics.ProcessStartInfo]::new($appExe)
    $start.UseShellExecute = $false
    $start.WorkingDirectory = $AppDirectory
    $start.Environment['PATH'] = "$env:SystemRoot\System32;$env:SystemRoot"
    foreach ($key in 'CARGO_HOME','RUSTUP_HOME','NODE_PATH','PYTHONHOME','PYTHONPATH','GX3_ST_FB_WORKSPACE') {
        $start.Environment.Remove($key) | Out-Null
    }
    $before = @(Get-Process -Name gx3sim -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Id)
    $script:process = [Diagnostics.Process]::Start($start)
    for ($attempt = 0; $attempt -lt 120; $attempt++) {
        if ($process.HasExited) { throw "Desktop exited with status $($process.ExitCode)" }
        $hostProcess = Get-Process -Name gx3sim -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -eq $hostExe -and $_.Id -notin $before } | Select-Object -First 1
        if ($hostProcess) {
            $listener = & $netstat -ano -p TCP | Select-String -Pattern "\b127\.0\.0\.1:(\d+)\s+0\.0\.0\.0:0\s+LISTENING\s+$($hostProcess.Id)\s*$" |
                Select-Object -First 1
            $process.Refresh()
            if ($listener -and $process.MainWindowHandle -ne [IntPtr]::Zero) {
                foreach ($pattern in '^(lib)?xml2\.dll$','^sqlite3\.dll$') {
                    $module = $hostProcess.Modules | Where-Object ModuleName -Match $pattern
                    if (-not $module -or (Split-Path $module.FileName) -ne $AppDirectory) {
                        throw "Host did not load its packaged library: $pattern"
                    }
                }
                $port = $listener.Matches[0].Groups[1].Value
                $script:hostProcess = $hostProcess
                Wait-Page $port
                return "http://127.0.0.1:$port"
            }
        }
        Start-Sleep -Milliseconds 350
    }
    throw 'The desktop window and its loopback host did not start'
}

# The window handle exists before WebView2 is ready, and the app handles nothing else, not even its own exit, until
# then. The first start on a machine can take longer than the limit in Stop-Desktop, so wait for the page to connect.
function Wait-Page([string]$Port) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.Elapsed.TotalSeconds -lt 60) {
        if ($process.HasExited) { throw "Desktop exited with status $($process.ExitCode) before its page connected" }
        $clients = & $netstat -ano -p TCP |
            Select-String -Pattern "\s127\.0\.0\.1:\d+\s+127\.0\.0\.1:$Port\s+ESTABLISHED\s+(\d+)\s*$" |
            ForEach-Object { [int]$_.Matches[0].Groups[1].Value }
        if ($clients | Where-Object { (Get-Process -Id $_ -ErrorAction SilentlyContinue).Name -eq 'msedgewebview2' }) {
            Write-Host "Page connected $($timer.ElapsedMilliseconds) ms after the window appeared"
            return
        }
        Start-Sleep -Milliseconds 200
    }
    throw 'The desktop window appeared, but its page did not connect to the host within 60 seconds'
}

function Read-Run([string]$Origin) {
    Invoke-RestMethod -Uri "$Origin/api/v1/runs/1" -TimeoutSec 5
}

function Open-Sample([string]$Origin) {
    Invoke-RestMethod -Method Post -Headers @{Origin=$Origin} -Uri "$Origin/api/v1/projects" -Form @{
        project = $sample
        scan_ms = '10'
        initial = 'zero'
        watch = 'M0,M1'
    } -TimeoutSec 10 | Out-Null
    for ($attempt = 0; $attempt -lt 50; $attempt++) {
        $run = Read-Run $Origin
        if ($run.state -eq 'paused') { return $run }
        if ($run.diagnostic) { throw $run.diagnostic }
        Start-Sleep -Milliseconds 100
    }
    throw 'Sample did not reach the paused state'
}

function Step-Scan([string]$Origin, $Run) {
    $body = @{generation=$Run.generation; expected_cursor=$Run.cursor; op_id=[Guid]::NewGuid().ToString(); action='step'}
    Invoke-RestMethod -Method Post -Uri "$Origin/api/v1/runs/1/commands" -Headers @{Origin=$Origin} -ContentType 'application/json' -Body ($body | ConvertTo-Json -Compress) -TimeoutSec 5
}

function Snapshot($Run) {
    if (-not $Run.frame) { throw 'Expected a completed scan' }
    $m0 = @($Run.frame.points | Where-Object name -eq M0)
    $m1 = @($Run.frame.points | Where-Object name -eq M1)
    if ($m0.Count -ne 1 -or $m1.Count -ne 1) { throw 'Expected both monitored points' }
    '{0},{1},{2},{3}' -f $Run.frame.end,$Run.frame.virtual_time_ns,$m0[0].value,$m1[0].value
}

function Stop-Desktop([string]$Origin) {
    Invoke-WebRequest -Method Post -Uri "$Origin/api/v1/shutdown" -Headers @{Origin=$Origin} -ContentType 'application/json' -Body '{}' -TimeoutSec 5 | Out-Null
    $timer = [Diagnostics.Stopwatch]::StartNew()
    if (-not $process.WaitForExit(10000)) {
        $state = if ($hostProcess.HasExited) { 'its host has exited' } else { 'its host is still running' }
        throw "Desktop did not exit within 10 seconds of the shutdown request: $state"
    }
    if ($process.ExitCode -ne 0) { throw "Desktop exited with status $($process.ExitCode) after the shutdown request" }
    Write-Host "Desktop exited $($timer.ElapsedMilliseconds) ms after the shutdown request"
}

try {
    $savedPath = $env:PATH
    try {
        $env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
        if (Get-Command rustc.exe,cargo.exe,node.exe,python.exe,python3.exe -CommandType Application -ErrorAction SilentlyContinue) {
            throw 'A development runtime is available on the isolated PATH'
        }
    } finally {
        $env:PATH = $savedPath
    }
    $origin = Start-Desktop
    $firstPid = $process.Id
    $html = Invoke-WebRequest -Uri "$origin/" -TimeoutSec 5
    if ($html.Content -notmatch '<script\b[^>]*\bsrc="/assets/') { throw 'Desktop did not serve the bundled UI' }
    $run = Open-Sample $origin
    $run = Step-Scan $origin $run
    if ((Snapshot $run) -ne '0,0,False,False') { throw "Unexpected first scan $(Snapshot $run)" }
    $run = Step-Scan $origin $run
    $before = Snapshot $run
    if ($before -ne '1,10000000,False,False') { throw "Unexpected second scan $before" }
    $request = @{generation=$run.generation;expected_cursor=$run.cursor;save_and_exit=$false}
    Invoke-WebRequest -Method Post -Uri "$origin/api/v1/runs/1/checkpoint" -Headers @{Origin=$origin} -ContentType 'application/json' -Body ($request | ConvertTo-Json -Compress) -OutFile $statePath -TimeoutSec 5
    Stop-Desktop $origin

    $origin = Start-Desktop
    if ($process.Id -eq $firstPid) { throw 'The app did not restart in a new process' }
    $run = Open-Sample $origin
    $resume = Invoke-RestMethod -Method Put -Uri "$origin/api/v1/runs/1/checkpoint?generation=$($run.generation)" -Headers @{Origin=$origin} -ContentType 'application/octet-stream' -InFile $statePath -TimeoutSec 5
    if ((Snapshot $resume) -ne $before) { throw "Saved and resumed scans differ: $before and $(Snapshot $resume)" }
    $next = Snapshot (Step-Scan $origin $resume)
    if ($next -ne '2,20000000,False,False') { throw "Unexpected scan after resuming: $next" }
    Stop-Desktop $origin
    Write-Output "Desktop ZIP startup, single scan, file save and new-process resume passed. Saved: $before. Next: $next."
} finally {
    if ($process -and -not $process.HasExited) { $process.Kill() }
    if (Test-Path -LiteralPath $statePath) { Remove-Item -LiteralPath $statePath }
}
