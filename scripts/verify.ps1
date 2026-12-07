# Verifies the limiter against the bundled test app (D3D11/D3D12, Present/Present1).
# Build first:  cargo build --release --workspace
# The test windows are placed off screen.
param([string]$Dir = (Join-Path $PSScriptRoot '..\target\x86_64-pc-windows-msvc\release'))
$ErrorActionPreference = 'Stop'
$bin = $Dir
$cli = Join-Path $bin 'glasscap.exe'
$app = Join-Path $bin 'testapp.exe'

function Invoke-Cap([int]$ProcessId, [string[]]$Rest) {
    $log = New-TemporaryFile
    $p = Start-Process $cli -ArgumentList (@('--pid', $ProcessId) + $Rest) -Wait -PassThru -NoNewWindow -RedirectStandardOutput $log
    "    glasscap $Rest -> exit $($p.ExitCode): $(Get-Content $log)"
    Remove-Item $log
}

foreach ($case in @(@(), @('--present1'), @('--d3d12'), @('--d3d12', '--present1'))) {
    $out = New-TemporaryFile
    $proc = Start-Process $app -ArgumentList (@('--seconds', '19', '--offscreen') + $case) -PassThru -NoNewWindow -RedirectStandardOutput $out
    Start-Sleep -Seconds 4
    Invoke-Cap $proc.Id @('--fps', '30')
    Start-Sleep -Seconds 6
    Invoke-Cap $proc.Id @('--fps', '47.5')
    Start-Sleep -Seconds 6
    Invoke-Cap $proc.Id @('--off')
    $proc.WaitForExit()
    Get-Content $out
    Remove-Item $out
    ''
}
