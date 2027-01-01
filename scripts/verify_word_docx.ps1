<#
.SYNOPSIS
Generates Word verification DOCX fixtures via Cargo and validates them in Microsoft Word COM automation.
#>
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$RepoRoot = Split-Path -Parent $PSScriptRoot
$ManifestPath = Join-Path $RepoRoot 'src-tauri\Cargo.toml'
$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("aksara_word_verify_" + [System.Guid]::NewGuid().ToString('N').Substring(0, 8))

function Release-ComObjectSafe {
    param($ComObject)

    if ($null -ne $ComObject -and [System.Runtime.InteropServices.Marshal]::IsComObject($ComObject)) {
        [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($ComObject) | Out-Null
    }
}

function Get-NewAutomationWordPids {
    param([int[]] $PreExistingPids)

    $candidates = @(
        Get-Process -Name 'WINWORD' -ErrorAction SilentlyContinue |
            Where-Object { $PreExistingPids -notcontains [int]$_.Id }
    )
    if ($candidates.Count -eq 0) {
        return @()
    }

    $cimByPid = @{}
    foreach ($proc in @(Get-CimInstance Win32_Process -Filter "Name='WINWORD.EXE'" -ErrorAction SilentlyContinue)) {
        $cimByPid[[int]$proc.ProcessId] = $proc.CommandLine
    }

    $result = @()
    foreach ($proc in $candidates) {
        $procId = [int]$proc.Id
        if ($cimByPid.ContainsKey($procId) -and -not [string]::IsNullOrEmpty($cimByPid[$procId])) {
            if ($cimByPid[$procId] -match '/Automation') {
                $result += $procId
            }
        } else {
            $result += $procId
        }
    }
    return @($result)
}

function Assert-True {
    param(
        [Parameter(Mandatory = $true)] [bool] $Condition,
        [Parameter(Mandatory = $true)] [string] $Message
    )
    if (-not $Condition) {
        throw "Verification assertion failed: $Message"
    }
}

function Get-TableCellMap {
    param([Parameter(Mandatory = $true)] $Table)

    $map = @{}
    $range = $null
    $cells = $null
    try {
        $range = $Table.Range
        $cells = $range.Cells
        $cellCount = $cells.Count
        for ($i = 1; $i -le $cellCount; $i++) {
            $cell = $null
            $cellRange = $null
            try {
                $cell = $cells.Item($i)
                $cellRange = $cell.Range
                $text = ($cellRange.Text -replace '[\r\a]+$', '')
                $key = "$($cell.RowIndex),$($cell.ColumnIndex)"
                $map[$key] = $text
            }
            finally {
                Release-ComObjectSafe $cellRange
                Release-ComObjectSafe $cell
                $cellRange = $null
                $cell = $null
            }
        }
    }
    finally {
        Release-ComObjectSafe $cells
        Release-ComObjectSafe $range
        $cells = $null
        $range = $null
    }
    return $map
}

function Invoke-WithWordDocument {
    param(
        [Parameter(Mandatory = $true)] $Word,
        [Parameter(Mandatory = $true)] [string] $DocPath,
        [Parameter(Mandatory = $true)] [scriptblock] $Action
    )

    $docs = $null
    $doc = $null
    try {
        $docs = $Word.Documents
        $doc = $docs.OpenNoRepairDialog($DocPath, $false, $true, $false)
        & $Action $doc
    }
    finally {
        if ($null -ne $doc) {
            $saveChanges = 0
            $doc.Close([ref]$saveChanges)
            Release-ComObjectSafe $doc
            $doc = $null
        }
        Release-ComObjectSafe $docs
        $docs = $null
    }
}

function Get-DocContentText {
    param([Parameter(Mandatory = $true)] $Doc)

    $content = $null
    try {
        $content = $Doc.Content
        return $content.Text
    }
    finally {
        Release-ComObjectSafe $content
        $content = $null
    }
}

function Test-MultipageDocx {
    param(
        [Parameter(Mandatory = $true)] $Word,
        [Parameter(Mandatory = $true)] [string] $DocPath
    )

    Invoke-WithWordDocument -Word $Word -DocPath $DocPath -Action {
        param($doc)
        $omaths = $null
        try {
            $content1 = Get-DocContentText -Doc $doc
            $dividerChar = [string][char]0x2015
            foreach ($expected in @(
                'Main Title',
                'Sub Section',
                'Detail Level',
                'cli.main',
                '[image: diagram]',
                'Supervised by Region Admin.',
                'Final page paragraph.',
                $dividerChar
            )) {
                Assert-True ($content1.Contains($expected)) "01_multipage_features.docx missing '$expected'"
            }
            $omaths = $doc.OMaths
            Assert-True ($omaths.Count -eq 2) "01_multipage_features.docx expected 2 OMaths, got $($omaths.Count)"
        }
        finally {
            Release-ComObjectSafe $omaths
            $omaths = $null
        }
    }
}

function Test-OtslMergedTablesDocx {
    param(
        [Parameter(Mandatory = $true)] $Word,
        [Parameter(Mandatory = $true)] [string] $DocPath
    )

    Invoke-WithWordDocument -Word $Word -DocPath $DocPath -Action {
        param($doc)
        $tables = $null
        $t1 = $null
        $t1Rows = $null
        $t1Cols = $null
        $t2 = $null
        $t2Rows = $null
        $t2Cols = $null
        try {
            $tables = $doc.Tables
            Assert-True ($tables.Count -eq 2) "02_otsl_merged_tables.docx expected 2 tables, got $($tables.Count)"

            $t1 = $tables.Item(1)
            $t1Rows = $t1.Rows
            $t1Cols = $t1.Columns
            Assert-True ($t1Rows.Count -eq 4) "peserta table expected 4 rows, got $($t1Rows.Count)"
            Assert-True ($t1Cols.Count -eq 6) "peserta table expected 6 columns, got $($t1Cols.Count)"
            Assert-True ($t1Cols.Count -le 63) "peserta table exceeded 63 columns"
            $m1 = Get-TableCellMap -Table $t1
            Assert-True ($m1['1,1'] -eq 'No') "peserta(1,1) expected 'No', got '$($m1['1,1'])'"
            Assert-True ($m1['1,3'] -eq 'Jumlah') "peserta(1,3) expected 'Jumlah', got '$($m1['1,3'])'"
            Assert-True ($m1['2,3'] -eq 'Lk') "peserta(2,3) expected 'Lk', got '$($m1['2,3'])'"
            Assert-True ($m1['2,4'] -eq 'Pr') "peserta(2,4) expected 'Pr', got '$($m1['2,4'])'"

            $t2 = $tables.Item(2)
            $t2Rows = $t2.Rows
            $t2Cols = $t2.Columns
            Assert-True ($t2Rows.Count -eq 17) "komponen table expected 17 rows, got $($t2Rows.Count)"
            Assert-True ($t2Cols.Count -eq 7) "komponen table expected 7 columns, got $($t2Cols.Count)"
            Assert-True ($t2Cols.Count -le 63) "komponen table exceeded 63 columns"
            $m2 = Get-TableCellMap -Table $t2
            Assert-True ($m2['1,1'] -eq 'No') "komponen(1,1) expected 'No', got '$($m2['1,1'])'"
            Assert-True ($m2['1,3'] -eq 'Hasil Monitoring') "komponen(1,3) expected 'Hasil Monitoring', got '$($m2['1,3'])'"
            Assert-True ($m2['2,3'] -eq 'Ada Lengkap') "komponen(2,3) expected 'Ada Lengkap', got '$($m2['2,3'])'"
        }
        finally {
            Release-ComObjectSafe $t2Cols
            Release-ComObjectSafe $t2Rows
            Release-ComObjectSafe $t2
            Release-ComObjectSafe $t1Cols
            Release-ComObjectSafe $t1Rows
            Release-ComObjectSafe $t1
            Release-ComObjectSafe $tables
            $t2Cols = $null
            $t2Rows = $null
            $t2 = $null
            $t1Cols = $null
            $t1Rows = $null
            $t1 = $null
            $tables = $null
        }
    }
}

function Test-ClampedWideHostileDocx {
    param(
        [Parameter(Mandatory = $true)] $Word,
        [Parameter(Mandatory = $true)] [string] $DocPath
    )

    Invoke-WithWordDocument -Word $Word -DocPath $DocPath -Action {
        param($doc)
        $tables = $null
        $t2 = $null
        try {
            $tables = $doc.Tables
            $tableCount = $tables.Count
            Assert-True ($tableCount -eq 2) "03_clamped_wide_hostile.docx expected 2 tables, got $tableCount"
            for ($i = 1; $i -le $tableCount; $i++) {
                $tbl = $null
                $cols = $null
                try {
                    $tbl = $tables.Item($i)
                    $cols = $tbl.Columns
                    Assert-True ($cols.Count -le 63) "clamped table exceeded 63 columns ($($cols.Count))"
                }
                finally {
                    Release-ComObjectSafe $cols
                    Release-ComObjectSafe $tbl
                    $cols = $null
                    $tbl = $null
                }
            }

            $content3 = Get-DocContentText -Doc $doc
            Assert-True ($content3.Contains('[Table truncated: 2 columns omitted to fit document limits]')) "03_clamped_wide_hostile.docx missing 2-col truncation notice"
            Assert-True ($content3.Contains('[Table truncated: 938 columns omitted to fit document limits]')) "03_clamped_wide_hostile.docx missing hostile colspan truncation notice"

            $t2 = $tables.Item(2)
            $m3 = Get-TableCellMap -Table $t2
            Assert-True ($m3['1,1'] -eq 'Header') "hostile(1,1) expected 'Header', got '$($m3['1,1'])'"
            Assert-True ($m3['2,1'] -eq 'Tall') "hostile(2,1) expected 'Tall', got '$($m3['2,1'])'"
            Assert-True ($m3['3,2'] -eq 'Wide') "hostile(3,2) expected 'Wide', got '$($m3['3,2'])'"
        }
        finally {
            Release-ComObjectSafe $t2
            Release-ComObjectSafe $tables
            $t2 = $null
            $tables = $null
        }
    }
}

function Test-OmmlMathDocx {
    param(
        [Parameter(Mandatory = $true)] $Word,
        [Parameter(Mandatory = $true)] [string] $DocPath
    )

    Invoke-WithWordDocument -Word $Word -DocPath $DocPath -Action {
        param($doc)
        $omaths = $null
        $tables = $null
        try {
            $omaths = $doc.OMaths
            Assert-True ($omaths.Count -eq 3) "04_omml_math_and_currency.docx expected 3 OMaths, got $($omaths.Count)"

            $tables = $doc.Tables
            Assert-True ($tables.Count -eq 1) "04_omml_math_and_currency.docx expected 1 table, got $($tables.Count)"

            $content4 = Get-DocContentText -Doc $doc
            Assert-True ($content4.Contains('$5.50-$10.00')) '04_omml_math_and_currency.docx missing $5.50-$10.00'
            Assert-True ($content4.Contains('$1,000-$2,000')) '04_omml_math_and_currency.docx missing $1,000-$2,000'
        }
        finally {
            Release-ComObjectSafe $tables
            Release-ComObjectSafe $omaths
            $tables = $null
            $omaths = $null
        }
    }
}

function Test-V230RichFeaturesDocx {
    param(
        [Parameter(Mandatory = $true)] $Word,
        [Parameter(Mandatory = $true)] [string] $DocPath
    )

    Invoke-WithWordDocument -Word $Word -DocPath $DocPath -Action {
        param($doc)
        $sections = $null
        $section1 = $null
        $pageSetup = $null
        $hyperlinks = $null
        $inlineShapes = $null
        $omaths = $null
        $paragraphs = $null
        $firstPara = $null
        try {
            $sections = $doc.Sections
            $section1 = $sections.Item(1)
            $pageSetup = $section1.PageSetup
            Assert-True ([Math]::Abs([double]$pageSetup.PageWidth - 595.3) -lt 0.2) "05_v230_rich_features.docx expected A4 PageWidth ~595.3pt, got $($pageSetup.PageWidth)"
            Assert-True ([Math]::Abs([double]$pageSetup.PageHeight - 841.9) -lt 0.2) "05_v230_rich_features.docx expected A4 PageHeight ~841.9pt, got $($pageSetup.PageHeight)"

            $hyperlinks = $doc.Hyperlinks
            Assert-True ($hyperlinks.Count -eq 1) "05_v230_rich_features.docx expected 1 Hyperlink, got $($hyperlinks.Count)"

            $inlineShapes = $doc.InlineShapes
            Assert-True ($inlineShapes.Count -eq 2) "05_v230_rich_features.docx expected 2 InlineShapes, got $($inlineShapes.Count)"

            $omaths = $doc.OMaths
            Assert-True ($omaths.Count -eq 2) "05_v230_rich_features.docx expected 2 OMaths, got $($omaths.Count)"

            $paragraphs = $doc.Paragraphs
            $firstPara = $paragraphs.Item(1)
            Assert-True ($firstPara.Alignment -eq 1) "05_v230_rich_features.docx expected centered first paragraph (Alignment=1), got $($firstPara.Alignment)"
        }
        finally {
            Release-ComObjectSafe $firstPara
            Release-ComObjectSafe $paragraphs
            Release-ComObjectSafe $omaths
            Release-ComObjectSafe $inlineShapes
            Release-ComObjectSafe $hyperlinks
            Release-ComObjectSafe $pageSetup
            Release-ComObjectSafe $section1
            Release-ComObjectSafe $sections
            $firstPara = $null
            $paragraphs = $null
            $omaths = $null
            $inlineShapes = $null
            $hyperlinks = $null
            $pageSetup = $null
            $section1 = $null
            $sections = $null
        }
    }
}

$prevFixturesDir = $env:AKSARASIGHT_WORD_FIXTURES_DIR
$word = $null
$preWordPids = @()
$newWordPids = @()

try {
    New-Item -ItemType Directory -Force -Path $TempDir | Out-Null
    $env:AKSARASIGHT_WORD_FIXTURES_DIR = $TempDir

    & cargo test --manifest-path $ManifestPath --test docx_word_verify -- --nocapture
    if ($LASTEXITCODE -ne 0) {
        throw "cargo test docx_word_verify failed with exit code $LASTEXITCODE"
    }

    $preWordPids = @(
        Get-Process -Name 'WINWORD' -ErrorAction SilentlyContinue |
            Select-Object -ExpandProperty Id
    )

    $word = New-Object -ComObject Word.Application
    $newWordPids = @(Get-NewAutomationWordPids -PreExistingPids $preWordPids)

    $word.Visible = $false
    $word.DisplayAlerts = 0
    $word.AutomationSecurity = 3

    $f1 = (Resolve-Path (Join-Path $TempDir '01_multipage_features.docx')).Path
    Test-MultipageDocx -Word $word -DocPath $f1

    $f2 = (Resolve-Path (Join-Path $TempDir '02_otsl_merged_tables.docx')).Path
    Test-OtslMergedTablesDocx -Word $word -DocPath $f2

    $f3 = (Resolve-Path (Join-Path $TempDir '03_clamped_wide_hostile.docx')).Path
    Test-ClampedWideHostileDocx -Word $word -DocPath $f3

    $f4 = (Resolve-Path (Join-Path $TempDir '04_omml_math_and_currency.docx')).Path
    Test-OmmlMathDocx -Word $word -DocPath $f4

    $f5 = (Resolve-Path (Join-Path $TempDir '05_v230_rich_features.docx')).Path
    Test-V230RichFeaturesDocx -Word $word -DocPath $f5

    Write-Output 'PASS: All 5 DOCX fixtures opened cleanly in Word COM without repair dialogs and passed structural checks.'
}
finally {
    if ($null -ne $word) {
        $newWordPids = @($newWordPids + @(Get-NewAutomationWordPids -PreExistingPids $preWordPids) | Sort-Object -Unique)

        # Finalize any transient COM enumerator RCWs created inside helper scopes before calling Quit.
        [GC]::Collect()
        [GC]::WaitForPendingFinalizers()
        [GC]::Collect()
        [GC]::WaitForPendingFinalizers()

        $saveChanges = 0
        $word.Quit([ref]$saveChanges)
        Release-ComObjectSafe $word
        $word = $null

        [GC]::Collect()
        [GC]::WaitForPendingFinalizers()
        [GC]::Collect()
        [GC]::WaitForPendingFinalizers()
    }

    if ($newWordPids.Count -gt 0) {
        $deadline = (Get-Date).AddSeconds(5)
        $alive = @()
        do {
            $alive = @(
                Get-Process -Id $newWordPids -ErrorAction SilentlyContinue |
                    Select-Object -ExpandProperty Id
            )
            if ($alive.Count -eq 0) {
                break
            }
            Start-Sleep -Milliseconds 100
        } while ((Get-Date) -lt $deadline)

        if ($alive.Count -gt 0) {
            throw "Spawned WINWORD.EXE process(es) did not exit after COM cleanup: $($alive -join ', ')"
        }
    }

    if ($null -eq $prevFixturesDir) {
        Remove-Item Env:AKSARASIGHT_WORD_FIXTURES_DIR -ErrorAction SilentlyContinue
    } else {
        $env:AKSARASIGHT_WORD_FIXTURES_DIR = $prevFixturesDir
    }
    if (Test-Path $TempDir) {
        Remove-Item -Path $TempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
