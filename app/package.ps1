# 与Unix入口共用发布清单，原样传递路径；不执行提权或shell字符串。
param([Parameter(Mandatory = $true)][string]$Destination)
$ErrorActionPreference = 'Stop'
$Root = Split-Path $PSScriptRoot -Parent
$Profile = if ($env:MAGUMU_PROFILE) {
    $env:MAGUMU_PROFILE
} else { 'release' }
if ($Profile -notin @('dev', 'release')) {
    throw 'MAGUMU_PROFILE只接受dev或release'
}
$Artifact = if ($Profile -eq 'dev') { 'debug' } else { 'release' }
$Destination = $ExecutionContext.SessionState.Path.
    GetUnresolvedProviderPathFromPSPath($Destination)
$Mutex = [Threading.Mutex]::new($false, 'magumu-integration-cargo')
$Locked = $false
$Stage = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
Push-Location $Root
try {
    try { $Locked = $Mutex.WaitOne() }
    catch [Threading.AbandonedMutexException] {
        $Locked = $true
    }
    $Common = & git rev-parse --path-format=absolute --git-common-dir
    if ($LASTEXITCODE -ne 0) { throw '无法解析共享仓库目录' }
    $Shared = [IO.Path]::GetFullPath((Join-Path (Split-Path $Common) 'target'))
    $Target = $Shared
    if ($env:CARGO_TARGET_DIR) {
        $Target = $env:CARGO_TARGET_DIR
        if (-not [IO.Path]::IsPathRooted($Target)) {
            $Target = Join-Path $Root $Target
        }
        $Target = [IO.Path]::GetFullPath($Target)
    }
    if ($Target -ne $Shared) { throw 'CARGO_TARGET_DIR必须使用唯一根target' }
    $Volume = [IO.DriveInfo]::new([IO.Path]::GetPathRoot($Root))
    if ($Volume.AvailableFreeSpace -lt 10GB) {
        throw '构建需要至少10 GiB可用空间'
    }
    $env:CARGO_TARGET_DIR = $Target
    $env:CARGO_BUILD_JOBS = '1'
    $Specification = Get-Content -LiteralPath `
        (Join-Path $Root 'app/distribution.json') -Raw | ConvertFrom-Json
    $PackageArguments = @()
    foreach ($Package in $Specification.packages) {
        $PackageArguments += @('-p', $Package)
    }
    foreach ($Entry in @('agent/src/lib.rs', 'tui/src/lib.rs',
        'app/src/lib.rs', 'app/src/main.rs',
        'diagram-worker/src/lib.rs', 'diagram-worker/src/main.rs',
        'language-lua/src/lib.rs', 'tool-presenter-module/src/lib.rs',
        'theme-module/src/lib.rs', 'syntax-engine/src/lib.rs',
        'syntax-module/src/lib.rs', 'vcs-provider/src/lib.rs',
        'vcs-module/src/lib.rs', 'document-reader/src/lib.rs',
        'document-formats/src/lib.rs', 'document-formats-module/src/lib.rs')) {
        (Get-Item -LiteralPath $Entry).LastWriteTimeUtc = [DateTime]::UtcNow
    }
    & cargo build --profile $Profile @PackageArguments
    if ($LASTEXITCODE -ne 0) { throw '官方发布物构建失败' }
    & cargo run --profile $Profile -p magumu -- config schema `
        --out (Join-Path $Stage 'schema/application.schema.json')
    if ($LASTEXITCODE -ne 0) { throw '应用Schema导出失败' }
    foreach ($Section in @('agent', 'theme', 'knowledge', 'keymap', 'startup', 'skills', 'documents')) {
        & cargo run --profile $Profile -p magumu -- config schema `
            --component $Section `
            --out (Join-Path $Stage "schema/$Section.schema.json")
        if ($LASTEXITCODE -ne 0) { throw "配置Schema导出失败：$Section" }
    }
    & cargo run --profile $Profile -p magumu -- config docs `
        --out (Join-Path $Stage 'reference')
    if ($LASTEXITCODE -ne 0) { throw '配置参考导出失败' }
    $Python = if (Get-Command python3 -ErrorAction SilentlyContinue) {
        'python3'
    } else { 'python' }
    & $Python (Join-Path $Root 'app/release_inventory.py') package `
        --root $Root --artifacts (Join-Path $Target $Artifact) `
        --generated $Stage --destination $Destination
    if ($LASTEXITCODE -ne 0) { throw '官方清单装配或发布校验失败' }
} finally {
    try {
        if (Test-Path -LiteralPath $Stage) {
            Remove-Item -LiteralPath $Stage -Recurse -Force
        }
    } finally {
        Pop-Location
        if ($Locked) { $Mutex.ReleaseMutex() }
        $Mutex.Dispose()
    }
}
Write-Output "官方发布物与校验清单已写入：$Destination"
