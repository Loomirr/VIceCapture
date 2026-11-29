# Embedded in the Windows executable. The destination is supplied by VIce Capture.
$ErrorActionPreference = 'Stop'
$url = 'https://github.com/NVIDIAGameWorks/rtx-remix/releases/download/remix-1.6.1/rtx-remix-for-x64-games-release-remix-1.6.1.zip'
$zipHash = '7dd1d44492a609050e44b0e3581cec31135d1ed88b4a91123b4faae91955716a'
$dllHash = '2bc19bc09a7b89dd44f73e2ac0108fcc586e2154bdd0830f242f4f040e28789f'
$name = 'nvngx_dlssnr.dll'

try {
    $dir = $env:VICE_CAPTURE_SETUP_DIR
    $installed = Join-Path $dir $name
    if ([IO.File]::Exists($installed) -and (Get-FileHash -LiteralPath $installed).Hash -eq $dllHash) {
        exit 0
    }
    $stage = Join-Path $dir ([guid]::NewGuid().ToString('N'))
    [void][IO.Directory]::CreateDirectory($stage)
    $archive = Join-Path $stage 'remix.zip'
    $model = Join-Path $stage $name
    $backup = Join-Path $stage 'previous.dll'
    try {
        $curl = Join-Path ([Environment]::SystemDirectory) 'curl.exe'
        & $curl --fail --location --proto '=https' --proto-redir '=https' --silent --show-error --max-time 900 --output $archive $url
        if ($LASTEXITCODE -ne 0) { throw 'Download failed. Check the network connection and retry.' }
        if ((Get-FileHash -LiteralPath $archive).Hash -ne $zipHash) { throw 'The NVIDIA archive failed verification.' }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $zip = [IO.Compression.ZipFile]::OpenRead($archive)
        try {
            $entry = $zip.GetEntry($name)
            if ($null -eq $entry -or $entry.Length -ne 266424944) { throw 'The expected x64 model is missing.' }
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $model)
        } finally { $zip.Dispose() }
        if ((Get-FileHash -LiteralPath $model).Hash -ne $dllHash) { throw 'The NVIDIA model failed verification.' }
        try {
            if ([IO.File]::Exists($installed)) {
                [IO.File]::Replace($model, $installed, $backup)
            } else {
                [IO.File]::Move($model, $installed)
            }
        } catch [IO.IOException] {
            # A second player can complete setup at the same time.
            if (!(Test-Path -LiteralPath $installed) -or (Get-FileHash -LiteralPath $installed).Hash -ne $dllHash) { throw }
        }
    } finally {
        foreach ($file in @($archive, $model, $backup)) { [IO.File]::Delete($file) }
        [IO.Directory]::Delete($stage)
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
