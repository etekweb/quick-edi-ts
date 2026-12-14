param(
    [string]$FFmpegZip = "$PSScriptRoot\.tools\ffmpeg.zip",
    [string]$MakeNSIS
)

$ErrorActionPreference = 'Stop'
if (-not $MakeNSIS) {
    $MakeNSIS = @(
        (Get-Command makensis.exe -ErrorAction SilentlyContinue).Source
        "${env:ProgramFiles(x86)}\NSIS\makensis.exe"
        "$PSScriptRoot\.tools\nsis-3.11\makensis.exe"
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
    if (-not $MakeNSIS) { throw 'Install NSIS 3 or pass -MakeNSIS with the path to makensis.exe.' }
}
$MakeNSIS = (Get-Command $MakeNSIS).Source
$FFmpegZip = (Resolve-Path -LiteralPath $FFmpegZip).Path

Push-Location $PSScriptRoot
try {
    $metadata = cargo metadata --no-deps --format-version 1 --locked | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Could not read Cargo metadata.' }
    $version = ($metadata.packages | Where-Object name -eq 'quick-edi-ts').version
    if ((rustc -vV) -notcontains 'host: x86_64-pc-windows-msvc') {
        throw 'Use the Windows x64 MSVC Rust toolchain.'
    }
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'Release build failed.' }

    New-Item -ItemType Directory -Force -Path dist | Out-Null
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [IO.Compression.ZipFile]::OpenRead($FFmpegZip)
    try {
        foreach ($file in 'bin/ffmpeg.exe', 'bin/ffprobe.exe', 'LICENSE', 'README.txt') {
            $entries = @($archive.Entries | Where-Object FullName -like "*/$file")
            if ($entries.Count -ne 1) { throw "Expected one $file in $FFmpegZip" }
            $destination = Join-Path "$PSScriptRoot\dist" $entries[0].Name
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entries[0], $destination, $true)
        }
    } finally {
        $archive.Dispose()
    }
    Copy-Item "$($metadata.target_directory)\release\quick-edi-ts.exe", 'README.md' -Destination dist
    & $MakeNSIS /V2 /WX "/DVERSION=$version" installer.nsi
    if ($LASTEXITCODE -ne 0) { throw 'NSIS build failed.' }
    Get-Item "dist\Quick-EdiTS-$version-x64-Setup.exe"
} finally {
    Pop-Location
}
