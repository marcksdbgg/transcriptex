# Instalador de transcriptex para Windows (PowerShell 5+).
#
#   irm https://github.com/marcksdbgg/transcriptex/releases/latest/download/install.ps1 | iex
#
# Variables opcionales: $env:TRANSCRIPTEX_VARIANT = cpu|vulkan|cuda, $env:TRANSCRIPTEX_VERSION = v1.0.0,
# $env:TRANSCRIPTEX_INSTALL_DIR, $env:TRANSCRIPTEX_NO_SETUP = 1
$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$Repo = 'marcksdbgg/transcriptex'
$Target = 'x86_64-pc-windows-msvc'
$Dir = if ($env:TRANSCRIPTEX_INSTALL_DIR) { $env:TRANSCRIPTEX_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\transcriptex' }
$Version = if ($env:TRANSCRIPTEX_VERSION) { $env:TRANSCRIPTEX_VERSION } else { 'latest' }
$Base = if ($Version -eq 'latest') { "https://github.com/$Repo/releases/latest/download" } else { "https://github.com/$Repo/releases/download/$Version" }

function Detect-Variant {
    $nvidia = Get-Command nvidia-smi -ErrorAction SilentlyContinue
    $cublas = Get-ChildItem -Path ($env:PATH -split ';') -Filter 'cublas64_12.dll' -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($nvidia -and $cublas) { return 'cuda' }
    if (Test-Path (Join-Path $env:WINDIR 'System32\vulkan-1.dll')) { return 'vulkan' }
    return 'cpu'
}
$Variant = if ($env:TRANSCRIPTEX_VARIANT) { $env:TRANSCRIPTEX_VARIANT } else { Detect-Variant }

$Tmp = Join-Path ([IO.Path]::GetTempPath()) ("transcriptex-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $Tmp | Out-Null

function Install-Variant($v) {
    $name = "transcriptex-$Target-$v"
    Write-Host "  Descargando $name ..."
    $zip = Join-Path $Tmp "$name.zip"
    try { Invoke-WebRequest -UseBasicParsing "$Base/$name.zip" -OutFile $zip } catch { return $false }
    try {
        $sums = (Invoke-WebRequest -UseBasicParsing "$Base/SHA256SUMS").Content -split "`n"
        $expected = ($sums | Where-Object { $_ -match " $name.zip$" }) -replace ' .*$', ''
        $actual = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
        if ($expected -and $expected.Trim() -ne $actual) { throw "checksum inválido para $name" }
    } catch [System.Net.WebException] { }
    Expand-Archive $zip -DestinationPath $Tmp -Force
    New-Item -ItemType Directory -Force -Path $Dir | Out-Null
    $new = Join-Path $Dir 'transcriptex.new.exe'
    Copy-Item (Join-Path $Tmp "$name\transcriptex.exe") $new -Force
    & $new --version *> $null
    if ($LASTEXITCODE -eq 0) {
        Move-Item $new (Join-Path $Dir 'transcriptex.exe') -Force
        return $true
    }
    Remove-Item $new -Force
    return $false
}

if (-not (Install-Variant $Variant)) {
    if ($Variant -eq 'cpu') { throw 'No se pudo instalar transcriptex' }
    Write-Host "  La variante $Variant no arranca en esta PC; se instala la variante cpu."
    if (-not (Install-Variant 'cpu')) { throw 'No se pudo instalar transcriptex' }
    $Variant = 'cpu'
}
Remove-Item $Tmp -Recurse -Force

$UserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if (-not ($UserPath -split ';' | Where-Object { $_ -eq $Dir })) {
    [Environment]::SetEnvironmentVariable('Path', "$UserPath;$Dir", 'User')
    $env:Path = "$env:Path;$Dir"
    Write-Host "  Se agregó $Dir al PATH del usuario (abre una terminal nueva)."
}
$exe = Join-Path $Dir 'transcriptex.exe'
Write-Host "  Instalado: $(& $exe --version) ($Variant) en $exe"
if ($env:TRANSCRIPTEX_NO_SETUP -ne '1') {
    Write-Host '  Preparando herramientas y modelo (transcriptex setup)...'
    & $exe setup
}
