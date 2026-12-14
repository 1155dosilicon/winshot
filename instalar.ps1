#Requires -Version 5.1
<#
.SYNOPSIS
    Instala ou desinstala o winshot (captura de tela de uso único) no perfil do usuário atual,
    sem precisar de administrador.
.PARAMETER SemCompilar
    Usa o binário já pronto (ao lado do script ou em target\release\winshot.exe) sem compilar.
.PARAMETER Recompilar
    Ignora executáveis prontos e compila novamente com `cargo build --release`.
.PARAMETER SemPath
    Não adiciona a pasta de instalação ao PATH do usuário.
.PARAMETER SemAtalho
    Não cria atalho no Menu Iniciar do usuário.
.PARAMETER Desinstalar
    Remove o executável, o atalho, o registro em Aplicativos instalados e a entrada no PATH.
.PARAMETER RemoverConfig
    Usado com -Desinstalar para também apagar %LOCALAPPDATA%\winshot\config.toml.
#>
[CmdletBinding()]
param(
    [switch]$SemCompilar,
    [switch]$Recompilar,
    [switch]$SemPath,
    [switch]$SemAtalho,
    [switch]$Desinstalar,
    [switch]$RemoverConfig
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ($SemCompilar -and $Recompilar) {
    throw 'Não use -SemCompilar e -Recompilar ao mesmo tempo.'
}

$InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\winshot'
$InstalledExe = Join-Path $InstallDir 'winshot.exe'
$InstalledScript = Join-Path $InstallDir 'instalar.ps1'
$ConfigDir = Join-Path $env:LOCALAPPDATA 'winshot'
$ShortcutPath = Join-Path ([Environment]::GetFolderPath('Programs')) 'winshot.lnk'
$UninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\1155dosilicon.winshot'

function Add-UserPathEntry {
    param([Parameter(Mandatory = $true)][string]$Directory)

    $current = [Environment]::GetEnvironmentVariable('Path', 'User')
    $entries = @()
    if (-not [string]::IsNullOrWhiteSpace($current)) {
        $entries = @($current -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    }

    $normalizedTarget = $Directory.TrimEnd('\').ToLowerInvariant()
    foreach ($entry in $entries) {
        if ($entry.TrimEnd('\').ToLowerInvariant() -eq $normalizedTarget) {
            return $false
        }
    }

    $newEntries = @($entries) + $Directory
    [Environment]::SetEnvironmentVariable('Path', ($newEntries -join ';'), 'User')
    $procEntries = @($env:Path -split ';' | Where-Object { $_.TrimEnd('\').ToLowerInvariant() -eq $normalizedTarget })
    if ($procEntries.Count -eq 0) {
        $env:Path = "$env:Path;$Directory"
    }
    return $true
}

function Remove-UserPathEntry {
    param([Parameter(Mandatory = $true)][string]$Directory)

    $current = [Environment]::GetEnvironmentVariable('Path', 'User')
    if ([string]::IsNullOrWhiteSpace($current)) {
        return $false
    }

    $normalizedTarget = $Directory.TrimEnd('\').ToLowerInvariant()
    $entries = @($current -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    $filtered = @($entries | Where-Object { $_.TrimEnd('\').ToLowerInvariant() -ne $normalizedTarget })
    if ($filtered.Count -eq $entries.Count) {
        return $false
    }

    [Environment]::SetEnvironmentVariable('Path', ($filtered -join ';'), 'User')
    return $true
}

function Stop-RunningWinShot {
    $running = @(Get-Process -Name 'winshot' -ErrorAction SilentlyContinue)
    if ($running.Count -gt 0) {
        $running | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 250
    }
}

function Notify-ShellChange {
    try {
        $sig = '[DllImport("shell32.dll")] public static extern void SHChangeNotify(int wEventId, uint uFlags, IntPtr dwItem1, IntPtr dwItem2);'
        $sh = Add-Type -MemberDefinition $sig -Name 'WinShotShellNotify' -Namespace 'WinShotInstall' -PassThru -ErrorAction SilentlyContinue
        if ($null -ne $sh) {
            $sh::SHChangeNotify(0x08000000, 0, [IntPtr]::Zero, [IntPtr]::Zero)
        }
    } catch {
        # Ignora se a notificação ao Explorer falhar
    }
}

if ($Desinstalar) {
    Write-Host 'Desinstalando winshot...' -ForegroundColor Cyan
    Set-Location -LiteralPath $env:TEMP
    Stop-RunningWinShot

    if (Test-Path -LiteralPath $ShortcutPath) {
        Remove-Item -LiteralPath $ShortcutPath -Force
        Write-Host "Atalho removido: $ShortcutPath"
    }

    if (Test-Path -LiteralPath $UninstallKey) {
        Remove-Item -LiteralPath $UninstallKey -Recurse -Force -ErrorAction SilentlyContinue
        Write-Host 'Removido de Aplicativos instalados.'
    }

    if (Remove-UserPathEntry -Directory $InstallDir) {
        Write-Host "Removido do PATH do usuário: $InstallDir"
    }

    if (Test-Path -LiteralPath $InstallDir) {
        Remove-Item -LiteralPath $InstallDir -Recurse -Force
        Write-Host "Pasta removida: $InstallDir"
    }

    if ($RemoverConfig) {
        if (Test-Path -LiteralPath $ConfigDir) {
            Remove-Item -LiteralPath $ConfigDir -Recurse -Force
            Write-Host "Configuração removida: $ConfigDir"
        }
    } elseif (Test-Path -LiteralPath $ConfigDir) {
        Write-Host "Configuração preservada em $ConfigDir (use -RemoverConfig para apagar)."
    }

    Notify-ShellChange
    Write-Host 'Desinstalação concluída.' -ForegroundColor Green
    exit 0
}

$ScriptDir = $PSScriptRoot
$BundledExe = Join-Path $ScriptDir 'winshot.exe'
$TargetExe = Join-Path $ScriptDir 'target\release\winshot.exe'
$CargoToml = Join-Path $ScriptDir 'Cargo.toml'
$SourceExe = $null

if (-not $Recompilar -and (Test-Path -LiteralPath $BundledExe)) {
    Write-Host 'Usando winshot.exe pronto do pacote.' -ForegroundColor Cyan
    $SourceExe = $BundledExe
} elseif (-not $Recompilar -and (Test-Path -LiteralPath $TargetExe)) {
    Write-Host 'Usando winshot.exe já compilado em target\release.' -ForegroundColor Cyan
    $SourceExe = $TargetExe
} elseif (-not $SemCompilar) {
    if (-not (Test-Path -LiteralPath $CargoToml)) {
        throw "winshot.exe não encontrado ao lado do script ('$BundledExe') nem há Cargo.toml para compilar. Baixe o pacote completo em Releases."
    }
    if ($null -eq (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw 'cargo não encontrado no PATH. Baixe o pacote pronto na página de Releases ou instale o Rust.'
    }
    Write-Host 'Compilando winshot em modo release...' -ForegroundColor Cyan
    $logBuild = Join-Path $env:TEMP 'winshot_build.log'
    $procBuild = Start-Process -FilePath 'cargo' `
        -ArgumentList @('build', '--release') `
        -WorkingDirectory $ScriptDir `
        -NoNewWindow `
        -Wait `
        -PassThru `
        -RedirectStandardError $logBuild
    if ($procBuild.ExitCode -ne 0 -or -not (Test-Path -LiteralPath $TargetExe)) {
        if (Test-Path -LiteralPath $logBuild) {
            Get-Content -LiteralPath $logBuild -Tail 25
        }
        throw "cargo build --release falhou com código $($procBuild.ExitCode)."
    }
    $SourceExe = $TargetExe
} else {
    throw "Binário release não encontrado em '$BundledExe' nem em '$TargetExe'. Execute sem -SemCompilar."
}

Stop-RunningWinShot

New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
Copy-Item -LiteralPath $SourceExe -Destination $InstalledExe -Force
if ($PSCommandPath -and ($PSCommandPath.ToLowerInvariant() -ne $InstalledScript.ToLowerInvariant())) {
    Copy-Item -LiteralPath $PSCommandPath -Destination $InstalledScript -Force
}
Write-Host "Executável standalone instalado em: $InstalledExe" -ForegroundColor Green

if (-not $SemPath) {
    if (Add-UserPathEntry -Directory $InstallDir) {
        Write-Host "Adicionado ao PATH do usuário: $InstallDir"
    } else {
        Write-Host "PATH do usuário já contém: $InstallDir"
    }
}

if (-not $SemAtalho) {
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($ShortcutPath)
    $shortcut.TargetPath = $InstalledExe
    $shortcut.WorkingDirectory = $InstallDir
    $shortcut.IconLocation = "$InstalledExe,0"
    $shortcut.Description = 'winshot - Captura de tela para Windows'
    $shortcut.Save()
    Write-Host "Atalho criado no Menu Iniciar: $ShortcutPath"
}

$exeInfo = Get-Item -LiteralPath $InstalledExe
$versao = $exeInfo.VersionInfo.ProductVersion
if ([string]::IsNullOrWhiteSpace($versao)) { $versao = '0.1.0' }
$tamanhoKb = [int][Math]::Ceiling($exeInfo.Length / 1KB)
$cmdDesinst = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$InstalledScript`" -Desinstalar"
New-Item -Path $UninstallKey -Force | Out-Null
Set-ItemProperty -LiteralPath $UninstallKey -Name 'DisplayName' -Value 'winshot'
Set-ItemProperty -LiteralPath $UninstallKey -Name 'DisplayVersion' -Value $versao
Set-ItemProperty -LiteralPath $UninstallKey -Name 'Publisher' -Value '1155dosilicon'
Set-ItemProperty -LiteralPath $UninstallKey -Name 'DisplayIcon' -Value "`"$InstalledExe`",0"
Set-ItemProperty -LiteralPath $UninstallKey -Name 'InstallLocation' -Value $InstallDir
Set-ItemProperty -LiteralPath $UninstallKey -Name 'UninstallString' -Value $cmdDesinst
Set-ItemProperty -LiteralPath $UninstallKey -Name 'QuietUninstallString' -Value $cmdDesinst
Set-ItemProperty -LiteralPath $UninstallKey -Name 'EstimatedSize' -Type DWord -Value $tamanhoKb
Set-ItemProperty -LiteralPath $UninstallKey -Name 'NoModify' -Type DWord -Value 1
Set-ItemProperty -LiteralPath $UninstallKey -Name 'NoRepair' -Type DWord -Value 1
Write-Host 'Registrado em Configurações -> Aplicativos.'

Notify-ShellChange

Write-Host ''
Write-Host 'Instalação concluída com sucesso!' -ForegroundColor Green
Write-Host "  Binário : $InstalledExe"
Write-Host '  Uso     : winshot | winshot --tela | winshot --janela'
