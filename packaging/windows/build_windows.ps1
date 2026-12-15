# Локальная сборка Windows-релиза: приложение (release), SFX-стабы
# (профили sfxfull/sfxlite), установщик AuraArc_<ver>.Installer.exe.
# Таргет — x86_64-pc-windows-gnu через llvm-mingw (как в CI не используется,
# там windows-latest/msvc; локально нужен gnu из-за тулчейна).
$ErrorActionPreference = 'Stop'

$Root = (Resolve-Path "$PSScriptRoot\..\..").Path
$OutDir = "$Root\release\windows"
$Stage = "$Root\target\installer-payload"
New-Item -ItemType Directory -Force $OutDir, $Stage | Out-Null

$Llm = "C:\Users\ByteBudda\.toolchain\llvm-mingw\bin"
if (Test-Path $Llm) { $env:PATH = "$Llm;" + $env:PATH }

$Version = ((Select-String -Path "$Root\Cargo.toml" -Pattern '^version' |
    Select-Object -First 1).Line -replace '.*= *"', '' -replace '"', '').Trim()
Write-Host "== AuraArc $Version (Windows gnu) =="

function Run-Cargo {
    param([string[]]$ArgsList)
    Write-Host ">> cargo $($ArgsList -join ' ')"
    & "C:\Users\ByteBudda\.cargo\bin\cargo.exe" @ArgsList
    if ($LASTEXITCODE -ne 0) { throw "cargo failed: $LASTEXITCODE" }
}

$T = 'x86_64-pc-windows-gnu'
Run-Cargo @('build', '--release', '-p', 'auraarc-app', '--target', $T)
Run-Cargo @('build', '--profile', 'sfxfull', '-p', 'auraarc-sfx', '--target', $T)
Run-Cargo @('build', '--profile', 'sfxlite', '-p', 'auraarc-sfx-lite', '--target', $T)

$Rel = "$Root\target\$T\release"
$Full = "$Root\target\$T\sfxfull\auraarc-sfx.exe"
$Lite = "$Root\target\$T\sfxlite\auraarc-sfx-lite.exe"

Copy-Item "$Rel\AuraArc.exe" "$Stage\AuraArc.exe" -Force
Copy-Item $Full "$Stage\auraarc-sfx.exe" -Force
Copy-Item $Lite "$Stage\auraarc-sfx-lite.exe" -Force
Copy-Item $Full "$OutDir\auraarc-sfx-$Version.exe" -Force
Copy-Item $Lite "$OutDir\auraarc-sfx-lite-$Version.exe" -Force

Run-Cargo @('run', '--release', '-p', 'auraarc-core', '--example', 'mk_installer',
    '--target', $T, '--', $Full, $Stage, "$OutDir\AuraArc_$Version.Installer.exe",
    "$Root\packaging\windows\installer.bmp", "$Root\License.md")

Write-Host "== done =="
Get-ChildItem $OutDir -Filter "*$Version*" | ForEach-Object {
    Write-Host ("{0}  {1:N0}" -f $_.Name, $_.Length)
}
Write-Host "BUILD_WINDOWS_OK"
