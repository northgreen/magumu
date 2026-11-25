# Windows双产物打包；路径由PowerShell原样传递，不拼接shell命令
param([Parameter(Mandatory = $true)][string]$Destination)
$ErrorActionPreference = 'Stop'
$Root = Split-Path $PSScriptRoot -Parent
$Profile = if ($env:NEXT_AGENTS_PROFILE) {
    $env:NEXT_AGENTS_PROFILE
} else { 'release' }
if ($Profile -notin @('dev', 'release')) {
    throw 'NEXT_AGENTS_PROFILE只接受dev或release'
}
$Artifact = if ($Profile -eq 'dev') { 'debug' } else { 'release' }
# 安装目录相对调用者解析；后续切到仓库根只影响Cargo与相对target目录。
$Destination = $ExecutionContext.SessionState.Path.
    GetUnresolvedProviderPathFromPSPath($Destination)
# 所有Windows工作树共享命名锁，覆盖构建与复制，避免复制时被其他构建覆盖
$Mutex = [Threading.Mutex]::new($false, 'next-agents-integration-cargo')
$Locked = $false
$Stage = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
Push-Location $Root
try {
    try { $Locked = $Mutex.WaitOne() }
    catch [Threading.AbandonedMutexException] {
        # 异常表示前一持有者退出，本进程已经取得互斥锁
        $Locked = $true
    }
    $Target = if ($env:CARGO_TARGET_DIR) {
        $env:CARGO_TARGET_DIR
    } else { Join-Path $Root 'target' }
    foreach ($Entry in @('agent/src/lib.rs', 'tui/src/lib.rs',
        'app/src/lib.rs', 'app/src/main.rs',
        'diagram-worker/src/lib.rs', 'diagram-worker/src/main.rs')) {
        (Get-Item $Entry).LastWriteTimeUtc = [DateTime]::UtcNow
    }
    & cargo build --profile $Profile -p next-agents `
        -p next_diagram_worker --bins
    if ($LASTEXITCODE -ne 0) { throw '应用与图表worker构建失败' }
    & cargo run --profile $Profile -p next-agents -- config schema `
        --out (Join-Path $Stage 'schema/application.schema.json')
    if ($LASTEXITCODE -ne 0) { throw '应用Schema导出失败' }
    foreach ($Section in @('agent', 'theme', 'knowledge', 'keymap', 'startup')) {
        & cargo run --profile $Profile -p next-agents -- config schema `
            --component $Section `
            --out (Join-Path $Stage "schema/$Section.schema.json")
        if ($LASTEXITCODE -ne 0) { throw "配置Schema导出失败：$Section" }
    }
    & cargo run --profile $Profile -p next-agents -- config docs `
        --out (Join-Path $Stage 'reference')
    if ($LASTEXITCODE -ne 0) { throw '配置参考导出失败' }
    New-Item -ItemType Directory -Force -Path $Destination | Out-Null
    foreach ($Binary in @('next-agents.exe', 'next-diagram-worker.exe')) {
        Copy-Item -LiteralPath (Join-Path $Target "$Artifact/$Binary") `
            -Destination $Destination
    }
    Copy-Item -LiteralPath (Join-Path $Root 'app/config.example.json') `
        -Destination $Destination
    Copy-Item -LiteralPath (Join-Path $Stage 'schema') `
        -Destination $Destination -Recurse -Force
    Copy-Item -LiteralPath (Join-Path $Stage 'reference') `
        -Destination $Destination -Recurse -Force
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
Write-Output "应用、worker、Schema与配置参考已写入：$Destination"
