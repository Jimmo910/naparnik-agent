# Install naparnik for the current user (Windows). No administrator rights; only the user's PATH
# (HKCU\Environment) is changed, and with -NoPath not even that. Run from the unpacked archive in PowerShell:
#   powershell -ExecutionPolicy Bypass -File .\install.ps1              copy .\naparnik.exe (next to this
#       script) to %LOCALAPPDATA%\Programs\naparnik and add that directory to the user PATH
#   powershell -ExecutionPolicy Bypass -File .\install.ps1 -Uninstall   keep shared directories in PATH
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
# naparnik.exe.old, or, while that name is taken, to naparnik.exe.old.2, .old.3 and so on. Successful
# runs remove free copies identified by the installer mark or --version. Before a rename, a .restore
# file records the backup name and hash for recovery even without the archive or NTFS streams.
# A file that does not report a naparnik version goes to naparnik.exe.saved instead.
# Only a stalled --version probe is stopped. A replacement or removal that fails names
# the processes running from the install directory.
# The last line after an install is what the installed program prints for --version.
# The new PATH is announced to running programs (WM_SETTINGCHANGE "Environment"), so new terminals see
# it at once, and it is also set in the current session.
# Never asks anything and opens no window (it runs headless over ssh too).
# Everything it prints is Russian (scripts/install.sh too); errors are one red line on stderr
# (Fail), exit code 1. This file is UTF-8 with a BOM: Windows PowerShell 5.1 reads a script without
# one in the ANSI code page, and the Cyrillic text would turn into mojibake.
# Run by crates/naparnik-cli/tests/install_ps1.rs with -NoPath or a separate registry key.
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
    if (Test-Path -LiteralPath $Dir) {
        foreach ($item in Get-ChildItem -LiteralPath $Dir -Force) {
            if (-not (Test-OldCopy $item)) {
                Write-Host "В каталоге $Dir остались другие файлы, например $($item.Name). Запись в PATH сохранена."
                return
            }
        }
    }
    $userPath = Get-UserPath $Key
    if (@($userPath -split ';' | Where-Object { $_ -ne '' -and (Test-PathEntry $_ $Dir) }).Count -gt 0) {
        Set-UserPath (Get-PathWithout $userPath $Dir) $Key
        Write-Host "Каталог $Dir убран из PATH пользователя."
    }
    if (Test-UserKey $Key) { $env:Path = (Get-PathWithout $env:Path $Dir) -join ';' }
}

function Show-PathWarning {
    $first = Get-Command naparnik -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($first -and $first.Path -ine $dest) {
        Write-Host "По PATH в процессе установщика команда naparnik запускает $($first.Path). Установленная программа находится в $dest."
    }
}

# --- Files only from here on, apart from the guarded PATH calls.

# An absolute directory (a relative -InstallDir is taken from the current location).
$dir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($InstallDir).TrimEnd('\')
$dest = Join-Path $dir 'naparnik.exe'

# The mark travels with the file on NTFS. Recovery must also work without streams.
function Set-InstallerMark([string]$Path, [string]$Hash) {
    try {
        Set-Content -LiteralPath $Path -Stream 'naparnik.installer' -Value $Hash -Encoding ASCII -NoNewline -ErrorAction SilentlyContinue
    } catch {
        # The file system may not support alternate streams.
    }
}

function Test-InstallerMark([string]$Path) {
    try {
        $mark = Get-Content -LiteralPath $Path -Stream 'naparnik.installer' -Raw
        return $mark -and $mark -ceq (Get-FileHash -LiteralPath $Path).Hash
    } catch {
        return $false
    }
}

$oldPattern = '^naparnik\.exe\.old(?:\.(?:[2-9]|[1-9][0-9]+))?$'
$stagePattern = '^naparnik\.[0-9]+\.[0-9a-f]{32}\.new\.exe'
$recordPattern = $stagePattern + '\.restore$'
$foreignCopies = @{}

function Test-RegularFile($Item) {
    return $Item -and -not $Item.PSIsContainer -and -not ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint)
}

# Only the private PID/GUID names can be ours even after an incomplete write.
function Test-OldCopy($Item) {
    if (-not $Item -or $Item.PSIsContainer) { return $false }
    if ($Item.Name -match ($stagePattern + '(?:\.restore)?$')) { return (Test-RegularFile $Item) }
    if ($Item.Name -notmatch $oldPattern -or $foreignCopies.ContainsKey($Item.FullName)) { return $false }
    if ((Test-RegularFile $Item) -and
        ((Test-InstallerMark $Item.FullName) -or (Get-ProgramVersion $Item.FullName))) { return $true }
    # A failed probe must not be run again during cleanup or the PATH check.
    $foreignCopies[$Item.FullName] = $true
    Write-Host "Установщик оставил неопознанный файл $($Item.FullName). Из-за него при удалении программы сохраняются каталог и запись в PATH. Если файл вам не нужен, его можно удалить вручную."
    if ($Uninstall -and -not $NoPath) { Write-Host "После этого повторите удаление с -Uninstall." }
    return $false
}

function Remove-OldCopy([string]$Path) {
    try { Remove-Item -LiteralPath $Path -Force } catch {
        if (Test-OldCopy (Get-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue)) {
            Write-Host "Файл $Path ещё занят. При следующем запуске установщик снова попробует его удалить."
        } else {
            Write-Host "Не удалось удалить $Path. Когда программа завершится, удалите файл вручную."
        }
    }
}

function Remove-OldCopies([string]$Skip) {
    if (-not (Test-Path -LiteralPath $dir)) { return }
    foreach ($item in Get-ChildItem -LiteralPath $dir -File -Force) {
        if ($item.FullName -ieq $Skip) { continue }
        if (-not (Test-OldCopy $item)) { continue }
        if ($item.Name -match $oldPattern) {
            Write-Host "Удаляю прежнюю копию $($item.FullName). Установщик сам создаёт и удаляет такие файлы. Сохраняйте личные копии под другими именами."
        }
        Remove-OldCopy $item.FullName
    }
}

function Get-FreeName([string]$Base) {
    $name = $Base
    for ($i = 2; Test-Path -LiteralPath $name; $i++) { $name = "$Base.$i" }
    return $name
}

# Write and close the record before touching the installed name. Neither an archive's timestamp
# nor the first free .old suffix tells us which file was just set aside.
function Save-RestoreRecord([string]$Record, [string]$Backup, [string]$Hash) {
    if ($Hash -notmatch '^[0-9a-f]{64}$') { throw "Не удалось вычислить контрольную сумму $dest." }
    # The destination is still in place. Retire any previous record now, even on
    # volumes where two successive updates could get the same timestamp.
    foreach ($item in Get-ChildItem -LiteralPath $dir -File -Force) {
        if ($item.Name -match $recordPattern -and (Test-RegularFile $item)) {
            Remove-Item -LiteralPath $item.FullName -Force
        }
    }
    $leaf = [IO.Path]::GetFileName($Backup)
    $bytes = [Text.Encoding]::ASCII.GetBytes("$leaf $Hash")
    $stream = [IO.File]::Open($Record, 'CreateNew', 'Write', 'None')
    try {
        $stream.Write($bytes, 0, $bytes.Length)
        $stream.Flush($true)
    } finally {
        $stream.Dispose()
    }
}

# Open here so a sharing violation retains its Windows error code in PowerShell 5.1.
function Get-RecoveryHash([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        return (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash
    } finally {
        $stream.Dispose()
    }
}

function Get-RecoveryCopy {
    $files = Get-ChildItem -LiteralPath $dir -File -Force |
        Where-Object { Test-RegularFile $_ } | Sort-Object LastWriteTimeUtc -Descending
    foreach ($record in $files) {
        if ($record.Name -notmatch $recordPattern -or $record.Length -gt 128) { continue }
        $entry = [IO.File]::ReadAllText($record.FullName)
        if ($entry -notmatch '^(naparnik\.exe\.(?:old|saved)(?:\.(?:[2-9]|[1-9][0-9]+))?) ([0-9a-f]{64})$') { continue }
        $path = Join-Path $dir $Matches[1]
        $digest = $Matches[2]
        if ((Test-RegularFile (Get-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue)) -and
            (Get-RecoveryHash $path) -ceq $digest) { return $path }
    }
    # Released installers left no record or mark. Check their backups before looking for the archive.
    foreach ($item in $files) {
        if ($item.Name -match $oldPattern -and (Test-OldCopy $item)) {
            return $item.FullName
        }
    }
}

function Restore-Program {
    if ((Test-Path -LiteralPath $dest) -or -not (Test-Path -LiteralPath $dir)) { return }
    try {
        $backup = Invoke-WithSharingRetry { Get-RecoveryCopy }
    } catch {
        Fail "не удалось проверить прежние копии в $dir. $($_.Exception.Message) Повторите установку позже."
    }
    if (-not $backup) { return }
    try {
        Invoke-WithSharingRetry { Move-Item -LiteralPath $backup -Destination $dest }
    } catch {
        Fail "не удалось вернуть $backup на место $dest. $(Get-FileError $_.Exception) Повторите установку позже."
    }
    Write-Host "Восстановлен файл $dest из $backup."
}

# Start the exact file without ShellExecute, including .old and .old.N irrespective of file
# associations. Bound stdout and drain stderr concurrently. Only our own probe can time out.
function Invoke-VersionProbe([Diagnostics.ProcessStartInfo]$Info) {
    $Info.UseShellExecute = $false
    $Info.CreateNoWindow = $true
    $Info.RedirectStandardInput = $true
    $Info.RedirectStandardOutput = $true
    $Info.RedirectStandardError = $true
    $probe = [Diagnostics.Process]::Start($Info)
    try {
        $probe.StandardInput.Close()
        $timer = [Diagnostics.Stopwatch]::StartNew()
        $buffer = [char[]]::new(4096)
        $read = $probe.StandardOutput.ReadBlockAsync($buffer, 0, $buffer.Length)
        $null = $probe.StandardError.BaseStream.CopyToAsync([IO.Stream]::Null)
        if (-not $probe.WaitForExit(5000)) {
            $probe.Kill()
            return
        }
        # A child may have inherited the output pipe.
        $remaining = [int][Math]::Max(0L, 5000L - $timer.ElapsedMilliseconds)
        if ($probe.ExitCode -ne 0 -or -not $read.Wait($remaining) -or $read.Result -eq $buffer.Length) { return }
        return [string]::new($buffer, 0, $read.Result)
    } finally {
        $probe.Dispose()
    }
}

# The version a program names (`naparnik <version> (...)`); nothing when it does not run or is another one.
function Get-ProgramVersion([string]$Path) {
    try {
        $output = Invoke-VersionProbe ([Diagnostics.ProcessStartInfo]::new($Path, '--version'))
        if ($output -cmatch '\Anaparnik (\S+)[^\r\n]*(?:\r?\n)?\z') {
            return [pscustomobject]@{ Number = $Matches[1]; Line = $output.TrimEnd([char[]]"`r`n") }
        }
    } catch {
        return
    }
}

function Show-DowngradeWarning([string]$Before, [string]$After) {
    if ($Before -notmatch '^0\.3\.[0-9]+$' -or $After -notmatch '^0\.3\.[0-9]+$') { return }
    if ([decimal]$After.Substring(4) -lt [decimal]$Before.Substring(4)) {
        Write-Host "Вы установили более старую версию. Она может не распознать новые настройки в config.toml."
    }
}

function New-InstallMutex {
    $bytes = [Text.Encoding]::UTF8.GetBytes($dir.ToUpperInvariant())
    $sha = [Security.Cryptography.SHA256]::Create()
    try { $id = [BitConverter]::ToString($sha.ComputeHash($bytes)) } finally { $sha.Dispose() }
    return [Threading.Mutex]::new($false, "Global\naparnik-install-$id")
}

# Serialize the rename and rollback steps for one install directory, including deferred cleanup.
function Enter-InstallLock {
    $lock = $null
    try {
        $lock = New-InstallMutex
        if ($lock.WaitOne(0)) { return $lock }
    } catch {
        $cause = $_.Exception.GetBaseException()
        if ($cause -is [Threading.AbandonedMutexException]) { return $lock }
        if ($cause -isnot [UnauthorizedAccessException]) { throw }
    }
    if ($lock) { $lock.Dispose() }
    Fail "В каталоге $dir уже идёт установка или удаление. Повторите попытку позже."
}

function Move-InstallDirectory([string]$From, [string]$To) {
    [IO.Directory]::Move($From, $To)
}

# CreateDirectoryW fails if another process created the target after our initial check.
function New-DirectInstallDirectory {
    try {
        if (-not ('Naparnik.InstallDirectory' -as [type])) {
            Add-Type -Namespace Naparnik -Name InstallDirectory -MemberDefinition @'
[DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
public static extern bool CreateDirectoryW(string path, IntPtr securityAttributes);
'@
        }
        if ([Naparnik.InstallDirectory]::CreateDirectoryW($dir, [IntPtr]::Zero)) { return $true }
    } catch {
        # PowerShell may forbid Add-Type. Keep the normal .NET fallback below.
    }
    # This also creates missing parents, but cannot tell who created the target.
    [IO.Directory]::CreateDirectory($dir) | Out-Null
    return $false
}

function New-InstallDirectory {
    if ([IO.Directory]::Exists($dir)) { return $false }
    $pending = Join-Path ([IO.Path]::GetDirectoryName($dir)) "naparnik.$([guid]::NewGuid().ToString('N')).tmp"
    try {
        [IO.Directory]::CreateDirectory($pending) | Out-Null
        Invoke-WithSharingRetry { Move-InstallDirectory $pending $dir }
        return $true
    } catch {
        Remove-EmptyDirectory $pending
        return (New-DirectInstallDirectory)
    }
}

function Remove-EmptyDirectory([string]$Path) {
    try { [IO.Directory]::Delete($Path, $false) } catch {
        # Keep a directory that is now in use, along with the original installation error.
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

function Test-InstalledProgram {
    if ((Test-InstallerMark $dest) -or (Get-ProgramVersion $dest)) { return $true }
    try {
        if (-not (Test-Path -LiteralPath $Binary -PathType Leaf)) { return $false }
        $hash = (Get-FileHash -LiteralPath $dest).Hash
        return $hash -and $hash -ceq (Get-FileHash -LiteralPath $Binary).Hash
    } catch {
        return $false
    }
}

function Remove-Program {
    if (-not (Test-Path -LiteralPath $dest)) {
        Write-Host "naparnik не установлен: файла $dest нет."
        return
    }
    if (-not (Test-InstalledProgram)) {
        Fail "не удалось подтвердить, что $dest — это naparnik. Файл остался на месте. Если это ваша копия naparnik, удалите файл вручную и повторите удаление с -Uninstall."
    }
    try {
        Invoke-WithSharingRetry { Remove-Item -LiteralPath $dest -Force }
    } catch {
        Fail "не удалось удалить $dest. $(Get-FileError $_.Exception) $(Get-BusyHint) Если naparnik запущен, закройте его и повторите удаление (-Uninstall)."
    }
    Write-Host "Удалено: $dest"
}

function New-StagedCopy([string]$Path) {
    try {
        Copy-Item -LiteralPath $Binary -Destination $Path
        $stream = [IO.File]::Open($Path, 'Open', 'Write', 'Read')
        try { $stream.Flush($true) } finally { $stream.Dispose() }
        # Remove the Zone.Identifier of a downloaded archive from our copy only.
        Unblock-File -LiteralPath $Path -ErrorAction SilentlyContinue
        $version = Get-ProgramVersion $Path
        if (-not $version) { throw "Программа не сообщила версию naparnik при запуске с --version. Проверьте, что вы скачали архив для Windows." }
        Set-InstallerMark $Path (Get-FileHash -LiteralPath $Path).Hash
        return $version
    } catch {
        Remove-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
        Fail "не удалось подготовить $Binary к установке. $($_.Exception.Message)"
    }
}

$lock = Enter-InstallLock
$created = $false
$installed = $false
try {
    if (Test-Path -LiteralPath $dest -PathType Container) { Fail "На месте $dest находится каталог." }
    if ($Uninstall) {
        Remove-Program
        Remove-OldCopies
        if (-not $NoPath) { Remove-FromUserPath $dir }
        if ((-not $NoPath) -and (Test-Path -LiteralPath $dir) -and -not (Get-ChildItem -LiteralPath $dir -Force)) {
            Remove-Item -LiteralPath $dir -Force
        }
        Write-Host 'Сохранённый ключ API, настройки и журналы сессий остались на месте (ключ удаляет команда naparnik logout, её выполняют до удаления программы).'
        exit 0
    }

    Restore-Program
    if (-not (Test-Path -LiteralPath $Binary -PathType Leaf)) {
        Fail "не найден $Binary (запустите install.ps1 из распакованного архива или укажите -Binary ФАЙЛ)."
    }

    $created = New-InstallDirectory
    $was = $null
    $old = $null
    $exists = Test-Path -LiteralPath $dest
    if ($exists) { $installedHash = (Get-FileHash -LiteralPath $dest).Hash }
    if ($exists -and ($installedHash -eq (Get-FileHash -LiteralPath $Binary).Hash)) {
        Unblock-File -LiteralPath $dest -ErrorAction SilentlyContinue
        $version = Get-ProgramVersion $dest
        if (-not $version) { Fail "файл $dest не сообщил версию naparnik при запуске с --version. Проверьте, что вы скачали архив для Windows." }
        Write-Host "Уже установлено: $dest"
    } else {
        if ($exists) {
            $was = (Get-ProgramVersion $dest).Number
            if ($was) { $old = Get-FreeName "$dest.old" }
            else { $old = Get-FreeName "$dest.saved" }
        }
        $new = Join-Path $dir "naparnik.$PID.$([guid]::NewGuid().ToString('N')).new.exe"
        $version = New-StagedCopy $new
        $record = "$new.restore"
        $done = $false
        $reason = $null
        try {
            if ($exists) {
                if ($was) { Set-InstallerMark $dest $installedHash }
                Save-RestoreRecord $record $old $installedHash
            }
            # Windows allows renaming a running copy. Both moves share one retry budget.
            $timer = [Diagnostics.Stopwatch]::StartNew()
            if ($exists) {
                Invoke-WithSharingRetry { Move-Item -LiteralPath $dest -Destination $old } $timer
            }
            Invoke-WithSharingRetry { Move-Item -LiteralPath $new -Destination $dest } $timer
            $done = $true
        } catch {
            $reason = Get-FileError $_.Exception
        } finally {
            # The pipeline can stop between either rename and the next assignment.
            if (-not $done -and $exists -and -not (Test-Path -LiteralPath $dest) -and (Test-Path -LiteralPath $old)) {
                try {
                    Invoke-WithSharingRetry { Move-Item -LiteralPath $old -Destination $dest }
                } catch {
                    $reason += " Прежний файл остался в $old. Новая копия находится в $new."
                }
            }
            if (-not $exists -or (Test-Path -LiteralPath $dest)) {
                Remove-Item -LiteralPath $record -Force -ErrorAction SilentlyContinue
                if (-not $done) { Remove-Item -LiteralPath $new -Force -ErrorAction SilentlyContinue }
            }
        }
        if (-not $done) {
            Fail "не удалось заменить $dest. $reason $(Get-BusyHint) Запустите install.ps1 ещё раз чуть позже."
        }
        Write-Host "Установлено: $dest"
        if ($old -and -not $was) { Write-Host "Не удалось определить версию naparnik. Прежний файл сохранён в $old." }
    }
    # Only now is there a working replacement for any interrupted update's recovery copy.
    $installed = $true
    if ($was) { Remove-OldCopy $old }
    Remove-OldCopies $old
    if (-not $NoPath) { Add-ToUserPath $dir }
    if (-not $NoPath) { Show-PathWarning }
} finally {
    if ($created -and -not $installed) { Remove-EmptyDirectory $dir }
    $lock.ReleaseMutex()
    $lock.Dispose()
}

if ($was) {
    $now = $version.Number
    if ($was -eq $now) { Write-Host "Версия $now уже была установлена, файл заменён." }
    else { Write-Host "Обновлено: $was -> $now" }
    Show-DowngradeWarning $was $now
}
if ($NoPath) {
    Write-Host "PATH и реестр не менялись (-NoPath). Чтобы запускать программу по имени, добавьте каталог в PATH сами, например для этого окна:"
    Write-Host "    `$env:Path += ';$dir'"
} else {
    # Started with `powershell -File`, this script ran in a child process: the window it was
    # started from keeps its old PATH.
    Write-Host 'Откройте новое окно терминала (PowerShell или cmd): в нём команда naparnik будет найдена.'
    Write-Host "В этом окне её можно запустить по полному пути: & '$dest'"
}
Write-Host 'По умолчанию песочница команд в Windows выключена. Без неё команды модели выполняются с вашими правами (в режиме ask только после вашего разрешения).'
Write-Host 'Чтобы узнать, включена ли песочница, выполните naparnik doctor и проверьте строку "Песочница команд".'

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
Write-Host $version.Line
