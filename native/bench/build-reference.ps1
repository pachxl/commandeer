param(
    [string]$OutputDirectory = (Join-Path $env:TEMP 'commandeer-gpui-reference-91a4244')
)

$ErrorActionPreference = 'Stop'
$reference = '91a4244d12e8d848e37d8a95c43da8074b35bc8a'
$identity = 'dev.commandeer.gpui-reference-91a4244'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).Path
$modules = (Resolve-Path -LiteralPath (Join-Path $root 'node_modules')).Path
$source = Join-Path $OutputDirectory 'source'
$archive = Join-Path $OutputDirectory 'reference.zip'
$fixture = Join-Path $OutputDirectory 'fixtures'
$scripts = Join-Path $fixture 'scripts'
$files = Join-Path $fixture 'files'
$profile = Join-Path ([Environment]::GetFolderPath('ApplicationData')) $identity
$utf8 = New-Object Text.UTF8Encoding $false

New-Item -ItemType Directory -Path $source,$profile,$scripts,$files -Force | Out-Null
git -C $root archive --format=zip --output=$archive $reference
if ($LASTEXITCODE -ne 0) { throw "Could not archive the Windows reference at $reference." }
Expand-Archive -LiteralPath $archive -DestinationPath $source -Force

$linkedModules = Join-Path $source 'node_modules'
if (-not (Test-Path -LiteralPath $linkedModules)) {
    New-Item -ItemType Junction -Path $linkedModules -Target $modules | Out-Null
}
$config = [ordered]@{
    scripts_dir = [IO.Path]::GetFullPath($scripts)
    search_paths = @([IO.Path]::GetFullPath($files))
    theme = 'Tokyo Night'
    ui_style = 'Default'
    auto_update = $false
}
[IO.File]::WriteAllText((Join-Path $profile 'config.json'), ($config | ConvertTo-Json), $utf8)
[IO.File]::WriteAllText((Join-Path $profile '.identifier-migrated-v1'), 'Synthetic reference profile.', $utf8)
[IO.File]::WriteAllText((Join-Path $files 'Reference document.txt'), 'Synthetic data for Windows GPUI parity.', $utf8)

$backendPath = Join-Path $source 'src-tauri/src/lib.rs'
$backend = [IO.File]::ReadAllText($backendPath)
$backend = $backend.Replace(
    'let _ = app.deep_link().register("commandeer");',
    '// Reference build leaves the installed protocol registration alone.'
).Replace(
    'commands::clipboard::start_monitor(app.app_handle().clone(), clipboard_db);',
    '// Reference build does not record the desktop clipboard.'
)
[IO.File]::WriteAllText($backendPath, $backend, $utf8)

$tauriPath = Join-Path $source 'src-tauri/tauri.conf.json'
$configSource = [IO.File]::ReadAllText($tauriPath)
$configSource = $configSource.Replace('"identifier": "dev.commandeer"', ('"identifier": "' + $identity + '"'))
[IO.File]::WriteAllText($tauriPath, $configSource, $utf8)

Push-Location -LiteralPath $source
try {
    npm run tauri build -- --no-bundle
    if ($LASTEXITCODE -ne 0) { throw 'The isolated reference release did not build.' }
} finally {
    Pop-Location
}
