# Install naparnik for the current user (Windows). No administrator rights; only the user's PATH
# (HKCU\Environment) is changed, and with -NoPath not even that. Run from the unpacked archive in PowerShell:
#   powershell -ExecutionPolicy Bypass -File .\install.ps1              copy .\naparnik.exe (next to this
#       script) to %LOCALAPPDATA%\Programs\naparnik and add that directory to the user PATH
#   powershell -ExecutionPolicy Bypass -File .\install.ps1 -Uninstall   remove the copy and the PATH entry
#   -InstallDir DIR   install into DIR instead of %LOCALAPPDATA%\Programs\naparnik
#   -NoPath           copy the file only: no registry value is read or written, nothing is announced
#                     (WM_SETTINGCHANGE), the session PATH stays; prints the full path of naparnik.exe and
#                     the line to add the directory to PATH yourself. With -Uninstall: removes only the
#                     files (naparnik.exe and the set-aside copies), touches no registry value and keeps
#                     the directory.
#   -Binary FILE      install FILE instead of .\naparnik.exe
#   -EnvironmentKey KEY   for tests only (crates/naparnik-cli/tests/install_ps1.rs): the Path value of
#                     this registry key is read and written instead of the user PATH; nothing is
#                     announced, the session PATH stays
# Running it again is safe: an identical copy and an existing PATH entry are left as they are.
# A running copy can be renamed. A sharing violation during replacement or removal (for example,
# while a scanner reads the file) is retried for up to five seconds. The old copy goes first to
# naparnik.exe.old, or, while that one still runs, to naparnik.exe.old.2, .old.3 and so on. Every run
# removes those that are free. No process is ever stopped: a replacement or removal that fails names
# the processes running from the install directory.
# The last line after an install is what the installed program prints for --version.
# The new PATH is announced to running programs (WM_SETTINGCHANGE "Environment"), so new terminals see
# it at once, and it is also set in the current session.
# Never asks anything and opens no window (it runs headless over ssh too).
# Everything it prints is Russian (scripts/install.sh too); errors are one red line on stderr
# (Fail), exit code 1. This file is UTF-8 with a BOM: Windows PowerShell 5.1 reads a script without
# one in the ANSI code page, and the Cyrillic text would turn into mojibake.
# Run by crates/naparnik-cli/tests/install_ps1.rs on Windows, always with -NoPath: keep it simple.
param(
    [switch]$Uninstall,
    [switch]$NoPath,
    [string]$Binary = (Join-Path $PSScriptRoot 'naparnik.exe'),
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\naparnik'),
    [string]$EnvironmentKey = 'HKCU:\Environment'
)
$ErrorActionPreference = 'Stop'

# An error for the user: one line on stderr without the PowerShell error record around it, exit 1.
function Fail([string]$Message) {
    $Host.UI.WriteErrorLine("Ошибка: $Message")
    exit 1
}

# Whether a PATH entry names $Dir: compared expanded (%LOCALAPPDATA%\Programs\naparnik is the same
# directory), without a trailing backslash, case-insensitively.
function Test-PathEntry([string]$Entry, [string]$Dir) {
    $expanded = [Environment]::ExpandEnvironmentVariables($Entry).TrimEnd('\')
    return $expanded -ieq $Dir.TrimEnd('\')
}

# The entries of a PATH string ($Value split at ';', empty ones dropped) that do not name $Dir.
function Get-PathWithout([string]$Value, [string]$Dir) {
    return @($Value -split ';' | Where-Object { $_ -ne '' -and -not (Test-PathEntry $_ $Dir) })
}

# --- The user PATH: everything that reads or writes the registry, announces the change or sets the
# session PATH is in the functions below, called only without -NoPath.

# Tell running programs (Explorer, which starts new terminals) that the user environment changed;
# without it they keep the old PATH until the next sign-in. The built-in
# [Environment]::SetEnvironmentVariable(..., 'User') also broadcasts, but it writes the value as
# REG_SZ, so %VARIABLES% in the user PATH would stop being expanded.
function Send-EnvironmentChange {
    try {
        if (-not ('Naparnik.Win32' -as [type])) {
            Add-Type -Namespace Naparnik -Name Win32 -MemberDefinition @'
[DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam,
    uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);
'@
        }
        $HWND_BROADCAST = [IntPtr]0xffff
        $WM_SETTINGCHANGE = 0x1A
        $SMTO_ABORTIFHUNG = 0x2
        $result = [UIntPtr]::Zero
        [Naparnik.Win32]::SendMessageTimeout($HWND_BROADCAST, $WM_SETTINGCHANGE, [UIntPtr]::Zero,
            'Environment', $SMTO_ABORTIFHUNG, 5000, [ref]$result) | Out-Null
    } catch {
        Write-Host "Не удалось оповестить программы о новом PATH ($($_.Exception.Message)): если новые окна терминала его не видят, выйдите из системы и войдите снова."
    }
}

# The user's own environment key. With another one (-EnvironmentKey, for tests) nothing is announced
# and the session PATH stays.
function Test-UserKey([string]$Key) {
    return $Key -ieq 'HKCU:\Environment'
}

# The user PATH as stored (REG_EXPAND_SZ, %VARIABLES% not expanded), so writing it back keeps them.
function Get-UserPath([string]$Key) {
    return (Get-Item -LiteralPath $Key).GetValue('Path', '', 'DoNotExpandEnvironmentNames')
}

function Set-UserPath([string[]]$list, [string]$Key) {
    Set-ItemProperty -LiteralPath $Key -Name 'Path' -Value ($list -join ';') -Type ExpandString
    if (Test-UserKey $Key) { Send-EnvironmentChange }
}

# Adds $Dir to the user PATH (unless there) and to this session's PATH.
function Add-ToUserPath([string]$Dir, [string]$Key = $EnvironmentKey) {
    $userPath = Get-UserPath $Key
    $entries = @($userPath -split ';' | Where-Object { $_ -ne '' })
    if (@($entries | Where-Object { Test-PathEntry $_ $Dir }).Count -gt 0) {
        Write-Host "Каталог $Dir уже есть в PATH пользователя."
    } else {
        Set-UserPath ($entries + $Dir) $Key
        Write-Host "Каталог $Dir добавлен в PATH пользователя (HKCU)."
    }
    # This session too, so 'naparnik' works here without a new terminal.
    if (-not (Test-UserKey $Key)) { return }
    if (@($env:Path -split ';' | Where-Object { $_ -ne '' -and (Test-PathEntry $_ $Dir) }).Count -eq 0) {
        $env:Path = (@($env:Path -split ';' | Where-Object { $_ -ne '' }) + $Dir) -join ';'
    }
}

# Removes $Dir from the user PATH (if there) and from this session's PATH.
function Remove-FromUserPath([string]$Dir, [string]$Key = $EnvironmentKey) {
    $userPath = Get-UserPath $Key
    if (@($userPath -split ';' | Where-Object { $_ -ne '' -and (Test-PathEntry $_ $Dir) }).Count -gt 0) {
        Set-UserPath (Get-PathWithout $userPath $Dir) $Key
        Write-Host "Каталог $Dir убран из PATH пользователя."
    }
    if (Test-UserKey $Key) { $env:Path = (Get-PathWithout $env:Path $Dir) -join ';' }
}

# --- Files only from here on, apart from the two guarded calls above.

# An absolute directory (a relative -InstallDir is taken from the current location).
$dir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($InstallDir).TrimEnd('\')
$dest = Join-Path $dir 'naparnik.exe'

# Removes a set-aside copy; one that still runs stays for a later run.
function Remove-OldCopy([string]$Path) {
    try { Remove-Item -LiteralPath $Path -Force } catch { Write-Host "Файл $Path ещё занят; он будет удалён при следующем запуске установщика." }
}

# The copies set aside by earlier replacements: exactly naparnik.exe.old, .old.2, .old.3 and so on.
function Remove-OldCopies {
    if (-not (Test-Path -LiteralPath $dir)) { return }
    Get-ChildItem -LiteralPath $dir -File -Force |
        Where-Object { $_.Name -match '^naparnik\.exe\.old(\.([2-9]|[1-9][0-9]+))?$' } |
        ForEach-Object { Remove-OldCopy $_.FullName }
}

# The first of those names that is free.
function Get-FreeOldName {
    $name = "$dest.old"
    for ($i = 2; Test-Path -LiteralPath $name; $i++) { $name = "$dest.old.$i" }
    return $name
}

# The version a program names (`naparnik <version> (...)`); nothing when it does not run or is another one.
function Get-ProgramVersion([string]$Path) {
    try {
        if ("$(& $Path --version 2>$null)" -match '^naparnik (\S+)') { return $Matches[1] }
    } catch {
        return
    }
}

# Whether the program of $Process lies in $Dir itself. Never throws: some processes of the system
# have a path that cannot be read or taken apart, and such a process is not one of ours.
function Test-RunsFrom($Process, [string]$Dir) {
    try {
        $path = $Process.Path
        return $path -and [IO.Path]::GetDirectoryName($path) -ieq $Dir
    } catch {
        return $false
    }
}

# Check the underlying Windows error even if PowerShell wrapped it.
function Test-SharingViolation([Exception]$Exception) {
    return $Exception.GetBaseException().HResult -eq 0x80070020  # ERROR_SHARING_VIOLATION (32)
}

function Invoke-WithSharingRetry([scriptblock]$Operation, $Timer = [Diagnostics.Stopwatch]::StartNew()) {
    while ($true) {
        try {
            & $Operation
            return
        } catch {
            if (-not (Test-SharingViolation $_.Exception)) { throw }
            $remaining = 5000 - $Timer.ElapsedMilliseconds
            if ($remaining -le 0) { throw }
            Start-Sleep -Milliseconds ([Math]::Min(100L, $remaining))
            if ($Timer.ElapsedMilliseconds -ge 5000) { throw }
        }
    }
}

function Get-FileError([Exception]$Exception) {
    if (Test-SharingViolation $Exception) {
        return 'Другая программа открыла файл и не даёт его переименовать или удалить. Так бывает, например, при проверке антивирусом.'
    }
    return $Exception.Message
}

# The processes running from $dir are useful context, but do not identify the lock holder.
function Get-BusyHint {
    $running = @(Get-Process |
        Where-Object { Test-RunsFrom $_ $dir } |
        ForEach-Object { 'процесс {0} (запущен {1:dd.MM.yyyy HH:mm:ss})' -f $_.Id, $_.StartTime })
    if ($running.Count -eq 0) {
        return 'Процессов из этого каталога не видно.'
    }
    return "Из этого каталога работают: $($running -join ', ')."
}

# What to say when a key is already there; nothing otherwise. Only whether the file exists is asked
# (it is never opened), and no value of a variable is printed. The places are those of the program
# (crates/naparnik-core/src/config), except `api_key_file` of config.toml: that file is not read.
function Get-SavedKeyNote {
    if (-not [string]::IsNullOrWhiteSpace($env:NAPARNIK_API_KEY)) {
        return 'Ключ задан в переменной NAPARNIK_API_KEY.'
    }
    $configDir = $env:NAPARNIK_CONFIG_DIR
    if ([string]::IsNullOrWhiteSpace($configDir)) { $configDir = "$env:APPDATA\naparnik" }
    $keyFile = "$configDir\api_key"
    if (-not [string]::IsNullOrWhiteSpace($env:NAPARNIK_API_KEY_FILE)) { $keyFile = $env:NAPARNIK_API_KEY_FILE }
    # A malformed path in a variable must not fail an installation that is already done.
    if (Test-Path -LiteralPath $keyFile -PathType Leaf -ErrorAction SilentlyContinue) {
        return 'Ключ уже сохранён.'
    }
}

if ($Uninstall) {
    Remove-OldCopies
    if (Test-Path -LiteralPath $dest) {
        try {
            Invoke-WithSharingRetry { Remove-Item -LiteralPath $dest -Force }
        } catch {
            Fail "не удалось удалить $dest. $(Get-FileError $_.Exception) $(Get-BusyHint) Если naparnik запущен, закройте его и повторите удаление (-Uninstall)."
        }
        Write-Host "Удалено: $dest"
    } else {
        Write-Host "naparnik не установлен: файла $dest нет."
    }
    if (-not $NoPath) { Remove-FromUserPath $dir }
    if ((-not $NoPath) -and (Test-Path -LiteralPath $dir) -and -not (Get-ChildItem -LiteralPath $dir -Force)) {
        Remove-Item -LiteralPath $dir -Force
    }
    Write-Host 'Сохранённый ключ API, настройки и журналы сессий остались на месте (ключ удаляет команда naparnik logout, её выполняют до удаления программы).'
    exit 0
}

if (-not (Test-Path -LiteralPath $Binary)) {
    Fail "не найден $Binary (запустите install.ps1 из распакованного архива или укажите -Binary ФАЙЛ)."
}

New-Item -ItemType Directory -Force -Path $dir | Out-Null
Remove-OldCopies
$was = $null
if ((Test-Path -LiteralPath $dest) -and
    ((Get-FileHash -LiteralPath $dest).Hash -eq (Get-FileHash -LiteralPath $Binary).Hash)) {
    Write-Host "Уже установлено: $dest"
} else {
    # The new file first under another name, then the old one aside: Windows lets a running
    # program's file be renamed, not overwritten or removed.
    $new = "$dest.new"
    if (Test-Path -LiteralPath $dest) { $was = Get-ProgramVersion $dest }
    Copy-Item -LiteralPath $Binary -Destination $new -Force
    $old = Get-FreeOldName
    try {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        if (Test-Path -LiteralPath $dest) {
            Invoke-WithSharingRetry { Move-Item -LiteralPath $dest -Destination $old } $timer
        }
        Invoke-WithSharingRetry { Move-Item -LiteralPath $new -Destination $dest -Force } $timer
    } catch {
        $reason = Get-FileError $_.Exception
        # Put things back as they were: the old copy in place, no .new left.
        if (-not (Test-Path -LiteralPath $dest) -and (Test-Path -LiteralPath $old)) {
            try {
                Invoke-WithSharingRetry { Move-Item -LiteralPath $old -Destination $dest -Force }
            } catch {
                $reason += " Прежняя версия осталась в $old."
            }
        }
        Remove-Item -LiteralPath $new -Force -ErrorAction SilentlyContinue
        Fail "не удалось заменить $dest. $reason $(Get-BusyHint) Запустите install.ps1 ещё раз чуть позже."
    }
    Write-Host "Установлено: $dest"
    if (Test-Path -LiteralPath $old) { Remove-OldCopy $old }
}
# Files from a downloaded archive carry the Zone.Identifier stream; remove it from our copy only.
Unblock-File -LiteralPath $dest
if ($was) {
    $now = Get-ProgramVersion $dest
    if ($was -eq $now) { Write-Host "Версия $now уже была установлена, файл заменён." }
    else { Write-Host "Обновлено: $was -> $now" }
}

if (-not $NoPath) { Add-ToUserPath $dir }
if ($NoPath) {
    Write-Host "PATH и реестр не менялись (-NoPath). Чтобы запускать программу по имени, добавьте каталог в PATH сами, например для этого окна:"
    Write-Host "    `$env:Path += ';$dir'"
} else {
    # Started with `powershell -File`, this script ran in a child process: the window it was
    # started from keeps its old PATH.
    Write-Host 'Откройте новое окно терминала (PowerShell или cmd): в нём команда naparnik будет найдена.'
    Write-Host "В этом окне её можно запустить по полному пути: & '$dest'"
}
Write-Host 'В Windows песочница команд выключена: команды, которые запускает модель, выполняются с вашими правами без изоляции (в режиме ask каждая команда - только после вашего разрешения).'

$keyNote = Get-SavedKeyNote
Write-Host ''
if ($keyNote) {
    Write-Host $keyNote
    Write-Host 'Дальше: naparnik в каталоге проекта.'
} else {
    # Every user has an own API key: none is shipped. The same lines as
    # KEY_HELP in crates/naparnik-core/src/text.rs (checked by crates/naparnik-cli/tests/install_sh.rs).
    Write-Host 'Сохраните ключ командой naparnik login или задайте переменную NAPARNIK_API_KEY.'
    Write-Host 'Ключ у каждого пользователя свой: получите его на portal.1c.ru, раздел "Ключи доступа".'
    Write-Host 'Тариф: code.1c.ai/tokens.'
    Write-Host ''
    Write-Host 'Дальше: naparnik login (ввести ключ), naparnik doctor (проверка), затем naparnik в каталоге проекта.'
}
# The installed version, last.
Write-Host (& $dest --version)
