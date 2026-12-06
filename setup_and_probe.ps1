$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$Exe = Join-Path $Root "target\release\legion-fan.exe"
$DriversDir = Join-Path $Root "drivers"
$PawnIoSetup = Join-Path $DriversDir "PawnIO_setup.exe"
$PawnIoUrl = "https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe"

if (-not (Test-Path $Exe)) {
    Write-Host "Building release binary..." -ForegroundColor Cyan
    Push-Location $Root
    try {
        cargo build --release
    } finally {
        Pop-Location
    }
}

$pawnService = Get-Service -Name "PawnIO" -ErrorAction SilentlyContinue
if (-not $pawnService) {
    if (-not (Test-Path $PawnIoSetup)) {
        New-Item -ItemType Directory -Force -Path $DriversDir | Out-Null
        Write-Host "Downloading official PawnIO_setup.exe..." -ForegroundColor Yellow
        Invoke-WebRequest -Uri $PawnIoUrl -OutFile $PawnIoSetup
    }
    Write-Host "PawnIO driver not found. Launching official PawnIO_setup.exe..." -ForegroundColor Yellow
    Start-Process -FilePath $PawnIoSetup -Wait -Verb RunAs
}

Write-Host "Running read-only hardware probe (--probe) as Administrator..." -ForegroundColor Cyan
$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = "powershell.exe"
$psi.Arguments = "-NoExit -Command `"& '$Exe' --probe`""
$psi.Verb = "RunAs"
[System.Diagnostics.Process]::Start($psi) | Out-Null
