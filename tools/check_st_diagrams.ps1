param(
    [Parameter(Mandatory)]
    [string]$Simulator
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$binary = (Resolve-Path -LiteralPath $Simulator).Path
$root = Join-Path $PSScriptRoot '../samples/st-diagrams'
$companion = Join-Path $root 'companion.gx3'
$generated = Join-Path ([IO.Path]::GetTempPath()) "gx3-st-$([guid]::NewGuid()).xml"

foreach ($name in 'permit', 'conditional', 'else', 'branches') {
    $directory = Join-Path $root $name
    $xml = Join-Path $directory 'generated.xml'
    $case = Join-Path $directory 'case.json'
    $standard = Join-Path $directory 'converted.gx3'
    try {
        & $binary --generate-st-diagrams (Join-Path $directory 'input.st') $generated 10 20
        if ($LASTEXITCODE -ne 0 -or (Get-FileHash -LiteralPath $xml).Hash -ne (Get-FileHash -LiteralPath $generated).Hash) {
            throw "$name did not regenerate the expected PLCopen XML"
        }
        $output = & $binary --compare-plcopen $generated $standard $companion $case
        if ($LASTEXITCODE -ne 0) {
            $output | Write-Host
            throw "$name failed the PLCopen XML and GX3 comparison"
        }
        $result = $output | Out-String | ConvertFrom-Json
        $expected = Get-Content -LiteralPath $case -Raw | ConvertFrom-Json
        if ($result.status -ne 'matched' -or $result.ends.Count -ne $expected.scans) {
            throw "$name did not match the expected scans"
        }
        Write-Host "$name matched $($result.ends.Count) scans"
    } finally {
        Remove-Item -LiteralPath $generated -ErrorAction SilentlyContinue
    }
}
