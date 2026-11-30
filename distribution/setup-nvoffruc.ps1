# Import the three x64 FRUC runtime files from the pinned NVEnc release.
param([string]$Archive, [string]$Destination = (Join-Path $PSScriptRoot 'runtime/fruc'))
$ErrorActionPreference = 'Stop'
$expected = @{
    'NvOFFRUC.dll' = '5A0B6701D30709E25E7E5B92CA46B18AAB1459160CECD4F629872369D85C8B0A'
    'NVEncNVOFFRUC.dll' = '5B19083BC1D3B6F84B680C94D9E9F90C2178FC833C53E4592C484C97E3827DD1'
    'cudart64_110.dll' = 'EDC35E7D0FA3F257BBEDFA7888911080C5696ACDD40B6187B6DD0173F20759AD'
}
$temp = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ('vice-fruc-' + [Guid]::NewGuid()))
try {
    if (-not $Archive) {
        $Archive = Join-Path $temp.FullName 'NVEncC_9.43_x64.7z'
        Invoke-WebRequest 'https://github.com/rigaya/NVEnc/releases/download/9.43/NVEncC_9.43_x64.7z' -OutFile $Archive
    }
    if ((Get-FileHash -LiteralPath $Archive).Hash -ne '28E46B2D4FC8BE124217195099A89652CBF19C3FFB5D1BCA8D44F45B0A7C5929') { throw 'Unexpected NVEnc archive hash' }
    $files = [string[]]$expected.Keys
    tar.exe -xf $Archive -C $temp.FullName @files
    if ($LASTEXITCODE -ne 0) {
        $seven = Join-Path $env:ProgramFiles '7-Zip/7z.exe'
        if (-not (Test-Path -LiteralPath $seven)) { throw 'Install 7-Zip to extract this archive on this version of Windows.' }
        & $seven x -y "-o$($temp.FullName)" $Archive @files
        if ($LASTEXITCODE -ne 0) { throw 'FRUC extraction failed' }
    }
    foreach ($file in $files) {
        if ((Get-FileHash -LiteralPath (Join-Path $temp.FullName $file)).Hash -ne $expected[$file]) { throw "Unexpected file hash for $file" }
    }
    New-Item -ItemType Directory -Force -Path $Destination | Out-Null
    foreach ($file in $files) { Copy-Item -LiteralPath (Join-Path $temp.FullName $file) -Destination $Destination -Force }
    Write-Host "Installed NVIDIA NvOFFRUC in $Destination"
} finally {
    foreach ($file in (@($expected.Keys) + 'NVEncC_9.43_x64.7z')) {
        $item = Join-Path $temp.FullName $file
        if (Test-Path -LiteralPath $item) { Remove-Item -LiteralPath $item }
    }
    if (-not (Get-ChildItem -LiteralPath $temp.FullName)) { Remove-Item -LiteralPath $temp.FullName }
}
