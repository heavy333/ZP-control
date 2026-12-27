[CmdletBinding()]
param(
    [switch]$Test,
    [switch]$Installer,
    [string]$InnoCompiler = 'ISCC.exe',
    [string]$FFmpegArchive
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Build = Join-Path $Root 'build'
$Features = @()
$Output = Join-Path $Build 'ZP control'
if ($Installer) {
    $Features = @('--features', 'installed')
    $Output = Join-Path $Build 'installed\ZP control'
    $InnoCompiler = (Get-Command $InnoCompiler -CommandType Application -ErrorAction Stop).Source
}
$Media = Join-Path $Output 'media'
$Archive = 'ffmpeg-9.1-essentials_build.zip'
$Digest = 'b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd'
$Url = "https://github.com/GyanD/codexffmpeg/releases/download/9.1/$Archive"

if ($env:OS -ne 'Windows_NT') { throw 'Use an x64 Windows host to build the desktop app.' }
$HostTarget = ((rustc -vV | Select-String '^host: ').Line -replace '^host: ', '').Trim()
if ($HostTarget -notin 'x86_64-pc-windows-msvc', 'x86_64-pc-windows-gnu') {
    throw 'Select an x64 Windows Rust toolchain. See wiki/Building.md.'
}
if ($env:CARGO_BUILD_TARGET -and $env:CARGO_BUILD_TARGET -ne $HostTarget) {
    throw 'Clear CARGO_BUILD_TARGET before building for this PC.'
}
if ($FFmpegArchive) {
    $FFmpegArchive = (Get-Item -LiteralPath $FFmpegArchive).FullName
} else {
    $FFmpegArchive = Join-Path $Build $Archive
    if (!(Test-Path -LiteralPath $FFmpegArchive)) {
        New-Item -ItemType Directory -Force -Path $Build | Out-Null
        $ProgressPreference = 'SilentlyContinue'
        Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile "$FFmpegArchive.part"
        if ((Get-FileHash -LiteralPath "$FFmpegArchive.part").Hash -ne $Digest) {
            throw 'Unexpected FFmpeg archive checksum. The download will not be used.'
        }
        Move-Item -LiteralPath "$FFmpegArchive.part" -Destination $FFmpegArchive
    }
}
if ((Get-FileHash -LiteralPath $FFmpegArchive).Hash -ne $Digest) {
    throw "Expected the original archive from $Url"
}

$SavedPath = $env:PATH
Push-Location -LiteralPath $Root
try {
    $Metadata = cargo metadata @Features --format-version 1 --locked --filter-platform $HostTarget | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Could not resolve Cargo dependencies.' }
    $WebView = $Metadata.packages | Where-Object name -eq 'webview2-com-sys'
    $Loader = Join-Path (Split-Path -Parent $WebView.manifest_path) 'x64\WebView2Loader.dll'
    New-Item -ItemType Directory -Force -Path $Media | Out-Null
    Copy-Item -LiteralPath $Loader -Destination $Output -Force

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $Zip = [System.IO.Compression.ZipFile]::OpenRead($FFmpegArchive)
    try {
        foreach ($File in 'bin/ffmpeg.exe', 'bin/ffprobe.exe', 'LICENSE', 'README.txt') {
            $Entry = $Zip.GetEntry("ffmpeg-9.1-essentials_build/$File")
            if (!$Entry) { throw "Missing $File in FFmpeg package." }
            $Path = Join-Path $Media $Entry.Name
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($Entry, $Path, $true)
        }
    } finally { $Zip.Dispose() }

    $env:PATH = "$Media;$Output;$SavedPath"
    if ($Test) {
        cargo test @Features --locked -- --test-threads=1
        if ($LASTEXITCODE) { throw 'Rust tests failed.' }
    }
    $Messages = cargo build @Features --release --locked --message-format json-render-diagnostics
    if ($LASTEXITCODE) { throw 'Rust build failed.' }
    $Binary = $Messages | ForEach-Object { $_ | ConvertFrom-Json } |
        Where-Object { $_.target.name -eq 'zipline-desktop' -and $_.executable } |
        Select-Object -ExpandProperty executable -Last 1
    if (!$Binary) { throw 'Cargo did not report a desktop executable.' }
    Copy-Item -LiteralPath $Binary -Destination (Join-Path $Output 'ZP control.exe') -Force
    Copy-Item -LiteralPath 'LICENSE.txt', 'resources\Read me.txt' -Destination $Output -Force
    Copy-Item -LiteralPath 'resources\licenses' -Destination $Output -Recurse -Force
    Write-Host "Built $Output\ZP control.exe"
    if ($Installer) {
        $Version = ($Metadata.packages | Where-Object name -eq 'zipline-desktop').version
        if ($Version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') { throw 'Expected a stable version.' }
        & $InnoCompiler '--no-ide-signtools' "--define=AppVersion=$Version" 'ZPControl.Setup\ZPControl.iss'
        if ($LASTEXITCODE) { throw 'Inno Setup failed.' }
        Write-Host "Built $Build\ZP-control-Setup.exe"
    }
} finally {
    $env:PATH = $SavedPath
    Pop-Location
}
