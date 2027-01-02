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
.PARAMETER Tecla
    Faz Print Screen e Win+Shift+S abrirem o winshot (desliga esses atalhos nativos e o Win+S).
.PARAMETER RemoverTecla
    Desfaz o -Tecla e devolve os atalhos ao Windows.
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
    [switch]$Tecla,
    [switch]$RemoverTecla,
    [switch]$Desinstalar,
    [switch]$RemoverConfig
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ($SemCompilar -and $Recompilar) {
    throw 'Não use -SemCompilar e -Recompilar ao mesmo tempo.'
}

if ($Tecla -and ($RemoverTecla -or $Desinstalar)) {
    throw 'Não use -Tecla junto com -RemoverTecla ou -Desinstalar.'
}

$InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\winshot'
$InstalledExe = Join-Path $InstallDir 'winshot.exe'
$InstalledScript = Join-Path $InstallDir 'instalar.ps1'
$ConfigDir = Join-Path $env:LOCALAPPDATA 'winshot'
$ShortcutPath = Join-Path ([Environment]::GetFolderPath('Programs')) 'winshot.lnk'
$UninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\1155dosilicon.winshot'
$InstalledTecla = Join-Path $InstallDir 'winshot-tecla.exe'
$RunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$RunName = '1155dosilicon.winshot-tecla'
$KeyboardKey = 'HKCU:\Control Panel\Keyboard'
$ExplorerKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced'
# Valores originais dos atalhos do Windows, para o -RemoverTecla devolver
$TeclaBackupKey = 'HKCU:\Software\1155dosilicon\winshot-tecla'
# Subchave de HKCU com as variáveis de ambiente do usuário
$EnvironmentSubKey = 'Environment'

# O PATH é lido e gravado direto no registro: [Environment]::GetEnvironmentVariable expande as
# variáveis (%USERPROFILE%...) e SetEnvironmentVariable gravaria o resultado como caminho fixo.
function Get-UserPathRaw {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($EnvironmentSubKey)
    if ($null -eq $key) { return '' }
    try {
        return [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    } finally {
        $key.Dispose()
    }
}

function Set-UserPathRaw {
    param([Parameter(Mandatory = $true)][AllowEmptyString()][string]$Value)

    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($EnvironmentSubKey)
    try {
        # Mantém o tipo que já existe (REG_SZ ou REG_EXPAND_SZ)
        $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
        if ($key.GetValueNames() -contains 'Path') { $kind = $key.GetValueKind('Path') }
        $key.SetValue('Path', $Value, $kind)
    } finally {
        $key.Dispose()
    }
    # Apagar uma variável inexistente não muda nada, mas avisa os programas abertos (WM_SETTINGCHANGE)
    [Environment]::SetEnvironmentVariable('WINSHOT_AVISO_PATH', $null, 'User')
}

function Test-SamePath {
    param([string]$Entry, [string]$Directory)

    return [Environment]::ExpandEnvironmentVariables($Entry).Trim().TrimEnd('\') -eq $Directory.TrimEnd('\')
}

function Add-UserPathEntry {
    param([Parameter(Mandatory = $true)][string]$Directory)

    $entries = @((Get-UserPathRaw) -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    if (@($entries | Where-Object { Test-SamePath $_ $Directory }).Count -gt 0) {
        return $false
    }

    Set-UserPathRaw ((@($entries) + $Directory) -join ';')
    if (@($env:Path -split ';' | Where-Object { Test-SamePath $_ $Directory }).Count -eq 0) {
        $env:Path = "$env:Path;$Directory"
    }
    return $true
}

function Remove-UserPathEntry {
    param([Parameter(Mandatory = $true)][string]$Directory)

    $entries = @((Get-UserPathRaw) -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    $filtered = @($entries | Where-Object { -not (Test-SamePath $_ $Directory) })
    if ($filtered.Count -eq $entries.Count) {
        return $false
    }

    Set-UserPathRaw ($filtered -join ';')
    return $true
}

function Stop-RunningWinShot {
    $running = @(Get-Process -Name 'winshot' -ErrorAction SilentlyContinue)
    if ($running.Count -gt 0) {
        $running | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 250
    }
}

function Get-RegistryValue {
    param([string]$Path, [string]$Name)

    $item = Get-ItemProperty -LiteralPath $Path -ErrorAction SilentlyContinue
    if ($null -ne $item -and $item.PSObject.Properties[$Name]) { return $item.$Name }
    return $null
}

function Restore-RegistryValue {
    param([string]$Path, [string]$Name, $Value, [string]$Type)

    if ([string]::IsNullOrEmpty([string]$Value)) {
        Remove-ItemProperty -LiteralPath $Path -Name $Name -ErrorAction SilentlyContinue
    } else {
        Set-ItemProperty -LiteralPath $Path -Name $Name -Value $Value -Type $Type
    }
}

function Stop-WinShotTecla {
    $running = @(Get-Process -Name 'winshot-tecla' -ErrorAction SilentlyContinue)
    if ($running.Count -gt 0) {
        $running | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 250
    }
}

function Enable-WinShotTecla {
    $hotkeys = [string](Get-RegistryValue $ExplorerKey 'DisabledHotkeys')
    # Guarda os valores originais só na primeira vez, para reinstalar não perder o backup
    if (-not (Test-Path -LiteralPath $TeclaBackupKey)) {
        New-Item -Path $TeclaBackupKey -Force | Out-Null
        Set-ItemProperty -LiteralPath $TeclaBackupKey -Name 'PrintScreen' -Value ([string](Get-RegistryValue $KeyboardKey 'PrintScreenKeyForSnippingEnabled'))
        Set-ItemProperty -LiteralPath $TeclaBackupKey -Name 'DisabledHotkeys' -Value $hotkeys
    }
    Set-ItemProperty -LiteralPath $KeyboardKey -Name 'PrintScreenKeyForSnippingEnabled' -Type DWord -Value 0
    $reiniciar = $hotkeys -notmatch 'S'
    if ($reiniciar) {
        Set-ItemProperty -LiteralPath $ExplorerKey -Name 'DisabledHotkeys' -Type String -Value ($hotkeys + 'S')
    }
    Set-ItemProperty -LiteralPath $RunKey -Name $RunName -Value "`"$InstalledTecla`""
    # Pelo Explorer, para não nascer como administrador
    Start-Process -FilePath 'explorer.exe' -ArgumentList "`"$InstalledTecla`""
    Write-Host 'Print Screen e Win+Shift+S abrem o winshot (e iniciam com o Windows).' -ForegroundColor Green
    if ($reiniciar) {
        Write-Host '  Saia da conta ou reinicie o PC para o Windows soltar o Win+Shift+S. O Win+S também é desligado.'
    }
    Write-Host '  Para desfazer: .\instalar.ps1 -RemoverTecla'
}

function Disable-WinShotTecla {
    Stop-WinShotTecla
    Remove-ItemProperty -LiteralPath $RunKey -Name $RunName -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $TeclaBackupKey) {
        Restore-RegistryValue $KeyboardKey 'PrintScreenKeyForSnippingEnabled' (Get-RegistryValue $TeclaBackupKey 'PrintScreen') 'DWord'
        Restore-RegistryValue $ExplorerKey 'DisabledHotkeys' (Get-RegistryValue $TeclaBackupKey 'DisabledHotkeys') 'String'
        Remove-Item -LiteralPath $TeclaBackupKey -Recurse -Force
        Write-Host 'Atalhos de captura devolvidos ao Windows (saia da conta ou reinicie o PC para valer).'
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

if ($RemoverTecla -and -not $Desinstalar) {
    Disable-WinShotTecla
    Write-Host 'Print Screen e Win+Shift+S não abrem mais o winshot.' -ForegroundColor Green
    exit 0
}

if ($Desinstalar) {
    Write-Host 'Desinstalando winshot...' -ForegroundColor Cyan
    Disable-WinShotTecla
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
$teclaAtiva = $Tecla -or ($null -ne (Get-RegistryValue $RunKey $RunName))
$SourceTecla = Join-Path (Split-Path -Parent $SourceExe) 'winshot-tecla.exe'
if (Test-Path -LiteralPath $SourceTecla) {
    Stop-WinShotTecla
    Copy-Item -LiteralPath $SourceTecla -Destination $InstalledTecla -Force
} elseif ($Tecla) {
    throw "winshot-tecla.exe não encontrado em '$SourceTecla'. Baixe o pacote completo em Releases."
}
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
if ([string]::IsNullOrWhiteSpace($versao)) { $versao = '0.2.1' }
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
if ($teclaAtiva -and (Test-Path -LiteralPath $InstalledTecla)) {
    Enable-WinShotTecla
} else {
    Write-Host '  Teclas  : .\instalar.ps1 -Tecla faz Print Screen e Win+Shift+S abrirem o winshot'
}
