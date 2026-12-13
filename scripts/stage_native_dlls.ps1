<#
.SYNOPSIS
Downloads and SHA-256-verifies Windows x64 onnxruntime.dll and non-V8 pdfium.dll into src-tauri/resources/.
#>
$ErrorActionPreference = 'Stop'

$RepoRoot = Split-Path -Parent $PSScriptRoot
$ResourcesDir = Join-Path $RepoRoot 'src-tauri\resources'
New-Item -ItemType Directory -Force -Path $ResourcesDir | Out-Null

$Artifacts = @(
    @{
        Name       = 'onnxruntime-win-x64-1.32.0.zip'
        Url        = 'https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/onnxruntime-win-x64-1.32.0.zip'
        Sha256     = 'aaa1d04fcf86bd31e84b90bc0cbde80e632bd0720dcc5d8ba05c4fe45c09d127'
        Kind       = 'zip'
        DllTargets = @('onnxruntime.dll', 'onnxruntime_providers_shared.dll')
    },
    @{
        Name       = 'pdfium-win-x64.tgz'
        Url        = 'https://github.com/bblanchon/pdfium-binaries/releases/download/chromium/8206/pdfium-win-x64.tgz'
        Sha256     = '6b24b1d1247e2471ef90042546ec8500bffc3d6948b03c367bc148e87dd45489'
        Kind       = 'tgz'
        DllTargets = @('pdfium.dll')
    }
)

$RequiredDlls = @('onnxruntime.dll', 'onnxruntime_providers_shared.dll', 'pdfium.dll')
$NeedDownload = $false
foreach ($dllName in $RequiredDlls) {
    if (-not (Test-Path (Join-Path $ResourcesDir $dllName))) {
        $NeedDownload = $true
        break
    }
}

if (-not $NeedDownload) {
    Write-Output "Native DLLs already staged in $ResourcesDir"
    Get-ChildItem $ResourcesDir -Filter '*.dll' | ForEach-Object {
        $h = (Get-FileHash -Algorithm SHA256 $_.FullName).Hash.ToLowerInvariant()
        Write-Output ("  {0} ({1} bytes) sha256:{2}" -f $_.Name, $_.Length, $h)
    }
    exit 0
}

$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("aksara_dlls_" + [System.Guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force -Path $TempDir | Out-Null

try {
    foreach ($art in $Artifacts) {
        $ArchivePath = Join-Path $TempDir $art.Name
        Write-Output "Downloading $($art.Name)..."
        Invoke-WebRequest -Uri $art.Url -OutFile $ArchivePath -UseBasicParsing

        $ActualHash = (Get-FileHash -Algorithm SHA256 $ArchivePath).Hash.ToLowerInvariant()
        if ($ActualHash -ne $art.Sha256.ToLowerInvariant()) {
            throw "SHA-256 mismatch for $($art.Name): expected $($art.Sha256), got $ActualHash"
        }
        Write-Output "Verified SHA-256 for $($art.Name): $ActualHash"

        $ExtractDir = Join-Path $TempDir ($art.Name + '_ext')
        New-Item -ItemType Directory -Force -Path $ExtractDir | Out-Null
        if ($art.Kind -eq 'zip') {
            Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force
        } else {
            & tar -xzf $ArchivePath -C $ExtractDir
            if ($LASTEXITCODE -ne 0) {
                throw "tar extraction failed for $($art.Name) with exit code $LASTEXITCODE"
            }
        }

        foreach ($dllName in $art.DllTargets) {
            $Found = Get-ChildItem -Path $ExtractDir -Recurse -File -Filter $dllName | Select-Object -First 1
            if ($Found) {
                $Dest = Join-Path $ResourcesDir $dllName
                Copy-Item -Path $Found.FullName -Destination $Dest -Force
                $DllHash = (Get-FileHash -Algorithm SHA256 $Dest).Hash.ToLowerInvariant()
                Write-Output "Staged $dllName ($($Found.Length) bytes) sha256:$DllHash"
            } elseif ($RequiredDlls -contains $dllName) {
                throw "Required DLL '$dllName' not found inside $($art.Name)"
            }
        }
    }
} finally {
    Remove-Item -Path $TempDir -Recurse -Force -ErrorAction SilentlyContinue
}
