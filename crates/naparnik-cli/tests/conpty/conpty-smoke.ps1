param(
    [Parameter(Mandatory = $true)][string]$Config,
    [switch]$Observe
)
$ErrorActionPreference = 'Stop'
# Before the first cmdlet: without a cache in the home PowerShell reads every installed module to find it,
# and that takes 20 s on a GitHub runner.
$env:PSModulePath = "$PSHOME\Modules"
$settings = Get-Content -Raw -Encoding UTF8 -LiteralPath $Config | ConvertFrom-Json
$work = Split-Path -Parent $Config
$dll = Join-Path $work 'NativeSmoke.dll'
$marker = 'shell-before-naparnik'
$draft = 'draft-keep'
$head = 'smoke-begin'
$tail = 'smoke-tail'
$complete = 'smoke-complete'
$utf8 = [System.Text.UTF8Encoding]::new($false)

# A file that has just appeared may be held by another process for a moment (seen on a GitHub runner).
function Read-LocalJson($Path) {
    for ($attempt = 1; ; $attempt++) {
        try { return (Get-Content -LiteralPath $Path -Raw -Encoding UTF8 | ConvertFrom-Json) }
        catch {
            if ($attempt -ge 50) { throw }
            Start-Sleep -Milliseconds 20
        }
    }
}

function Save-LocalJson($Name, $Value) {
    $dest = Join-Path $work $Name
    [IO.File]::WriteAllText("$dest.tmp", (ConvertTo-Json -InputObject $Value -Compress -Depth 3), $utf8)
    [IO.File]::Move("$dest.tmp", $dest)
}

function Capture-Screen {
    for ($i = 0; $i -lt 5; $i++) {
        $screen = [NaparnikSmoke.Screen]::Capture()
        if ($null -ne $screen) { return $screen }
        Start-Sleep -Milliseconds 20
    }
    throw 'Console buffer was resizing during five consecutive snapshots'
}

$script:counter = 1

# The driver asks for a snapshot with an empty file "<number>.req".
function Answer-Requests {
    if (Test-Path -LiteralPath (Join-Path $work "$script:counter.req")) {
        Save-LocalJson "$script:counter.json" (Capture-Screen)
        $script:counter++
    }
}

# The editor started without the program, in the same console, as a shell starts it; the driver first types
# what the name says, so that it waits in the input.
function Invoke-EditorsAlone {
    foreach ($name in $settings.alone) {
        [NaparnikSmoke.Screen]::EmptyInput()
        Save-LocalJson "$name.empty.json" $true
        while (-not (Test-Path -LiteralPath (Join-Path $work "$name.typed"))) { Start-Sleep -Milliseconds 20 }
        Start-Sleep -Milliseconds 300
        $waiting = [NaparnikSmoke.Screen]::WaitingInput()
        $file = Join-Path $work "$name.md"
        [IO.File]::WriteAllText($file, $draft, $utf8)
        $run = [NaparnikSmoke.ConsoleApp]::Launch($settings.editor, "$($settings.arguments) `"$file`"", $settings.project)
        try {
            Save-LocalJson "$name.started.json" $true
            $waited = [Diagnostics.Stopwatch]::StartNew()
            while (-not $run.HasExited -and $waited.Elapsed.TotalSeconds -lt 7) {
                Answer-Requests
                Start-Sleep -Milliseconds 20
            }
            $ended = $run.HasExited
            $cpu = if ($ended) { 0 } else { (Get-Process -Id $run.Id).CPU }
        }
        finally { $run.Dispose() }
        Save-LocalJson "$name.done.json" @{ ended = $ended; cpu = $cpu; waiting = $waiting }
    }
    [NaparnikSmoke.Screen]::EmptyInput()
}

function Invoke-Observer {
    # This process and the application share a private console, not the runner's console.
    # ReadConsoleOutputW samples the active buffer, not accumulated output.
    [NaparnikSmoke.Screen]::WriteLine($marker)
    $before = Capture-Screen
    Assert-Scenario ((Row-Of $before $marker) -ge 0) 'private shell marker not visible before app launch'
    Save-LocalJson 'before.json' $before
    if ($settings.editor) { Invoke-EditorsAlone }
    $launched = [Diagnostics.Stopwatch]::GetTimestamp()
    $app = [NaparnikSmoke.ConsoleApp]::Launch($settings.binary, '', $settings.project)
    Save-LocalJson 'launched.json' $launched
    Save-LocalJson 'app.json' $app.Id
    try {
        $wheeled = $false
        while (-not $app.HasExited) {
            Answer-Requests
            if (-not $wheeled -and (Test-Path -LiteralPath (Join-Path $work 'wheel'))) {
                [NaparnikSmoke.Screen]::WheelUp()
                $wheeled = $true
            }
            if ((Test-Path -LiteralPath (Join-Path $work 'watch'))) {
                [IO.File]::Delete((Join-Path $work 'watch'))
                Save-LocalJson 'watching.json' $true
                if ($settings.notice) {
                    Save-LocalJson 'notice.json' ([NaparnikSmoke.Screen]::AwaitText($settings.notice, 10000))
                }
                Save-LocalJson 'frame.json' ([NaparnikSmoke.Screen]::AwaitText('Naparnik v', 10000))
            }
            Start-Sleep -Milliseconds 20
        }
        Save-LocalJson 'after.json' @{ exitCode = $app.ExitCode; screen = (Capture-Screen) }
    }
    finally {
        $app.Dispose()
    }
}

function Await-File($Name, $Until) {
    $path = Join-Path $work $Name
    while ($true) {
        if (Test-Path -LiteralPath (Join-Path $work 'observer-error.json')) {
            throw "Observer: $(Read-LocalJson (Join-Path $work 'observer-error.json'))"
        }
        if (Test-Path -LiteralPath $path) { return (Read-LocalJson $path) }
        if (-not $pty.ActorAlive) {
            # The observer can exit immediately after atomically publishing after.json.
            if (Test-Path -LiteralPath $path) { return (Read-LocalJson $path) }
            $after = Join-Path $work 'after.json'
            if (Test-Path -LiteralPath $after) {
                $state = Read-LocalJson $after
                $script:last = $state.screen
                throw "App exited before publishing $Name (exit $($state.exitCode))"
            }
            throw "Observer exited before publishing $Name"
        }
        if ($deadline.Elapsed.TotalSeconds -ge $Until) {
            throw [TimeoutException]::new("Waiting for console snapshot $Name")
        }
        Start-Sleep -Milliseconds 20
    }
}

function Assert-Scenario($Condition, $About) {
    if (-not $Condition) { throw "Scenario assertion: $About" }
}

function Get-Snapshot($Until) {
    $script:request += 1
    $id = $script:request
    [IO.File]::WriteAllText((Join-Path $work "$id.req"), '', $utf8)
    $script:last = Await-File "$id.json" $Until
    return $script:last
}

function Await-Screen($About, [scriptblock]$Predicate) {
    $until = $deadline.Elapsed.TotalSeconds + 10
    while ($deadline.Elapsed.TotalSeconds -lt $until) {
        $screen = Get-Snapshot $until
        if (& $Predicate $screen) { return $screen }
        Start-Sleep -Milliseconds 40
    }
    throw [TimeoutException]::new("Waiting for screen condition: $About")
}

function Row-Of($Screen, $Text) {
    for ($i = 0; $i -lt $Screen.Rows.Count; $i++) {
        if ($Screen.Rows[$i].Contains($Text)) { return $i }
    }
    return -1
}

function Confirm-Paragraph($Screen, $Width, $DuringStream) {
    Assert-Scenario ($Screen.Width -eq $Width) "expected width $Width"
    $text = ($Screen.Rows -join ' ')
    # Whitespace between words may move across rows. Validate all words and order once.
    $paragraph = ($settings.paragraph.Split(' ') | ForEach-Object { [Regex]::Escape($_) }) -join '\s+'
    Assert-Scenario ([Regex]::Matches($text, $paragraph).Count -eq 1) "paragraph missing or duplicated at $Width"
    foreach ($word in @($head, $tail)) {
        Assert-Scenario ([Regex]::Matches($text, [Regex]::Escape($word)).Count -eq 1) "$word missing or duplicated"
    }
    if ($DuringStream) {
        Assert-Scenario ((Row-Of $Screen $complete) -eq -1) "stream finished before resizing to $Width"
    }
}

function Has-EditorLayout($Screen) {
    $row = Row-Of $Screen $draft
    if ($row -lt 1 -or $Screen.CursorY -ne $row) { return $false }
    $column = $Screen.Rows[$row].IndexOf($draft, [StringComparison]::Ordinal)
    $separator = ([string][char]0x2500) * $Screen.Width
    return $Screen.CursorX -eq ($column + $draft.Length - 2) -and $Screen.Rows[$row - 1] -eq $separator
}

function Confirm-Draft($Screen) {
    $row = Row-Of $Screen $draft
    Assert-Scenario ($row -ge 0) 'draft missing'
    $col = $Screen.Rows[$row].IndexOf($draft, [StringComparison]::Ordinal)
    Assert-Scenario (($Screen.CursorY -eq $row) -and ($Screen.CursorX -eq ($col + $draft.Length - 2))) 'editor caret moved'
}

function Type-Keys([string]$Keys) {
    foreach ($key in $Keys.ToCharArray()) {
        $pty.Send([string]$key)
        Start-Sleep -Milliseconds 30
    }
}

# One key record as a terminal passes it on (win32-input-mode).
function Send-Key($VirtualKey, $ScanCode, $Character, $Down, $State) {
    $pty.Send([string][char]27 + "[$VirtualKey;$ScanCode;$Character;$Down;$State;1_")
    Start-Sleep -Milliseconds 30
}

# Even spaced writes can arrive in one pass. Wait past the 50 ms Enter window
# after the whole line and caret appear, allowing time for another redraw.
function Submit-Line([string]$Line) {
    Type-Keys $Line
    $expected = [string][char]0x203A + ' ' + $Line
    $quiet = [Diagnostics.Stopwatch]::new()
    [void](Await-Screen "input before Enter: $Line" {
        param($s)
        if ($s.Rows[$s.CursorY] -cne $expected -or $s.CursorX -ne $expected.Length) {
            $quiet.Reset()
            return $false
        }
        $quiet.Start()
        return $quiet.ElapsedMilliseconds -ge 100
    })
    $pty.Send([string][char]13)
}

function Await-Exit {
    $from = $deadline.ElapsedMilliseconds
    try {
        $after = Await-File 'after.json' ($deadline.Elapsed.TotalSeconds + 30)
    }
    catch [TimeoutException] {
        Write-Host "ConPTY exit timed out after $($deadline.ElapsedMilliseconds - $from) ms"
        # Refresh the last screen after the exit key, without replacing the original timeout.
        try { [void](Get-Snapshot ($deadline.Elapsed.TotalSeconds + 1)) }
        catch { Write-Host "Could not refresh the screen: $($_.Exception.Message)" }
        throw
    }
    Write-Host "ConPTY exit snapshot after $($deadline.ElapsedMilliseconds - $from) ms"
    Assert-Scenario ($after.exitCode -eq 0) "application exit code $($after.exitCode)"
    return $after
}

# Characters the layout has no key for come as Alt codes: each is typed once, and the release of an
# ordinary key types nothing. The field is empty before and after.
function Confirm-AltCodes {
    $numero = [string][char]0x2116
    $dash = [string][char]0x2014
    $yo = [string][char]0x0401
    $accent = [string][char]0x00E9
    $text = "alt $numero" + "5 $dash $yo$accent"
    Type-Keys $text
    $pty.Send($text)  # The same as a paste: a quick run of keys.
    Start-Sleep -Milliseconds 100
    Send-Key 89 21 121 0 0      # y, released only: pressed in another window.
    Send-Key 191 53 47 0 0      # The same for the slash.
    Send-Key 51 4 0x2116 1 16   # Shift+3 of the Russian layout, Shift goes up first.
    Send-Key 51 4 51 0 0
    Send-Key 231 0 0x2116 1 0   # A program types it: a press and a release.
    Send-Key 231 0 0x2116 0 0
    Type-Keys 'Z'
    $whole = $text + $text + $numero + $numero + 'Z'
    $typed = Await-Screen 'characters of Alt codes' { param($s) (Row-Of $s $whole) -ge 0 }
    $column = $typed.CursorX
    $pty.Send([char]::ConvertFromUtf32(0x1F384))
    [void](Await-Screen 'an emoji of two halves' { param($s) $s.CursorX -eq ($column + 2) })
    Type-Keys ([string][char]1 + [string][char]11)
    [void](Await-Screen 'cleared Alt codes' { param($s) (Row-Of $s $whole) -eq -1 })
    Write-Output 'ConPTY: characters without a key were typed once, releases typed nothing'
}

function Confirm-PastedLines {
    # Windows PowerShell reads a script without a BOM in the system code page.
    $word = -join [char[]](0x0422, 0x0435, 0x043A, 0x0441, 0x0442)
    $short = -join [char[]](0x0414, 0x0430, 0x0021)
    $prompt = [string][char]0x203A + ' '
    Type-Keys $draft
    [void](Await-Screen 'draft before paste' { param($s) $s.Rows[$s.CursorY] -ceq ($prompt + $draft) })
    Start-Sleep -Milliseconds 300
    # On a US keyboard the very first character after Enter needs Shift.
    $pty.Send("`r(A) $word`r")
    Start-Sleep -Milliseconds 300
    $s = Get-Snapshot ($deadline.Elapsed.TotalSeconds + 10)
    $y = $s.CursorY
    Assert-Scenario ($y -ge 2 -and $s.Rows[$y - 2] -ceq ($prompt + $draft) -and
        $s.Rows[$y - 1] -ceq "  (A) $word" -and $s.Rows[$y] -ceq '' -and $s.CursorX -eq 2) 'paste lost the draft or a newline'
    Type-Keys ([string][char]3)  # Ctrl+C clears all the lines of the draft.
    [void](Await-Screen 'empty after draft' { param($s) (Row-Of $s $draft) -eq -1 -and $s.CursorX -eq 2 })

    $pty.Send("$short`r")
    Start-Sleep -Milliseconds 300
    $s = Get-Snapshot ($deadline.Elapsed.TotalSeconds + 10)
    $y = $s.CursorY
    Assert-Scenario ($y -ge 1 -and $s.Rows[$y - 1] -ceq ($prompt + $short) -and
        $s.Rows[$y] -ceq '' -and $s.CursorX -eq 2) 'shifted punctuation or trailing newline missing'
    Type-Keys ([string][char]3)
    [void](Await-Screen 'empty after short paste' { param($s) (Row-Of $s $short) -eq -1 -and $s.CursorX -eq 2 })
}

function Confirm-PastedPath {
    $file = Join-Path $settings.project 'my scan.pdf'
    [IO.File]::WriteAllText($file, 'sample', $utf8)
    $quoted = '"' + $file + '"'
    $esc = [string][char]27
    $marked = $esc + '[200~' + $quoted + $esc + '[201~'
    Confirm-PathOffer $marked $quoted
    Confirm-PathOffer $quoted $quoted
}

function Confirm-PathOffer($inputPath, $quoted) {
    $pty.Send($inputPath)
    [void](Await-Screen 'pasted file name' {
        param($s)
        ($s.Rows -join '').Contains('my scan.pdf')
    })
    Start-Sleep -Milliseconds 100
    $pty.Send([string][char]13)
    [void](Await-Screen 'attachment question' { param($s) (Row-Of $s $settings.offer) -ge 0 })
    $pty.Send("y`r")
    [void](Await-Screen 'paste refused in the open attachment question' {
        param($s)
        (Row-Of $s $settings.offer) -ge 0 -and (Row-Of $s $settings.refused) -ge 0
    })
    Send-Key 27 1 27 1 0
    Send-Key 27 1 27 0 0
    [void](Await-Screen 'original path after Escape' {
        param($s)
        $rows = $s.Rows -join ''
        (Row-Of $s $settings.offer) -eq -1 -and $rows.Contains($quoted) -and !$rows.Contains($quoted + 'y')
    })
    Type-Keys ([string][char]21)
    [void](Await-Screen 'cleared path' { param($s) $s.CursorX -eq 2 -and (Row-Of $s 'my scan.pdf') -eq -1 })
}

function Invoke-Smoke {
    $before = Await-File 'before.json' 20
    Assert-Scenario ((Row-Of $before $marker) -ge 0) 'missing shell marker before starting application'

    [void](Await-Screen 'initial trust choice' {
        param($s)
        (Row-Of $s 'Enter') -ge 0 -and (Row-Of $s 'Naparnik v') -eq -1
    })
    Type-Keys ([string][char]13)
    [void](Await-Screen 'alternate screen with raw input' {
        param($s)
        # ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT
        ($s.InputMode -band 6) -eq 0 -and (Row-Of $s $marker) -eq -1 -and (Row-Of $s 'Naparnik v') -ge 0
    })
    Submit-Line 'check-reflow'
    $wide = Await-Screen 'response on wide terminal' { param($s) (Row-Of $s $tail) -ge 0 }
    Confirm-Paragraph $wide 120 $true
    Assert-Scenario ((Row-Of $wide $head) -eq (Row-Of $wide $tail)) 'paragraph wrapped before shrinking'

    Type-Keys $draft
    Type-Keys ([string][char]2 + [string][char]2)  # Ctrl+B twice, leaving the caret inside the draft.
    $initial = Await-Screen 'draft and interior caret' {
        param($s)
        Has-EditorLayout $s
    }
    Confirm-Draft $initial
    $pty.Resize(62, 32)
    $narrow = Await-Screen 'paragraph reflows into separate rows' {
        param($s)
        $begin = Row-Of $s $head
        $end = Row-Of $s $tail
        $s.Width -eq 62 -and $begin -ge 0 -and $end -gt $begin -and (Has-EditorLayout $s)
    }
    Confirm-Paragraph $narrow 62 $true
    Confirm-Draft $narrow
    $pty.Resize(100, 32)
    $expanded = Await-Screen 'paragraph rejoins after enlarging' {
        param($s)
        $begin = Row-Of $s $head
        $s.Width -eq 100 -and $begin -ge 0 -and $begin -eq (Row-Of $s $tail) -and (Has-EditorLayout $s)
    }
    Confirm-Paragraph $expanded 100 $true
    Confirm-Draft $expanded
    Write-Output 'ConPTY: 120 -> 62 -> 100 columns during one response, with draft and caret preserved'

    [IO.File]::WriteAllText((Join-Path $work 'release-stream'), '', $utf8)
    # The caret too: a snapshot may fall into the middle of a frame.
    $ready = Await-Screen 'completed stream' { param($s) (Row-Of $s $complete) -ge 0 -and (Has-EditorLayout $s) }
    Confirm-Paragraph $ready 100 $false
    Confirm-Draft $ready

    # On a low screen the end of the response leaves with one notch and Ctrl+End brings it back.
    $pty.Resize(100, 8)
    $low = Await-Screen 'low screen' { param($s) $s.Rows.Count -eq 8 -and (Row-Of $s $complete) -ge 0 }
    Assert-Scenario (($low.InputMode -band 0x10) -ne 0) 'ENABLE_MOUSE_INPUT is off'
    [IO.File]::WriteAllText((Join-Path $work 'wheel'), '', $utf8)
    [void](Await-Screen 'dialogue scrolled by the wheel' {
        param($s)
        (Row-Of $s $complete) -eq -1 -and (Row-Of $s 'Ctrl+End') -ge 0 -and (Row-Of $s $draft) -ge 0
    })
    $pty.Send([string][char]27 + '[1;5F')
    [void](Await-Screen 'end of the dialogue' {
        param($s)
        (Row-Of $s $complete) -ge 0 -and (Row-Of $s 'Ctrl+End') -eq -1
    })
    $pty.Resize(100, 32)
    [void](Await-Screen 'full height again' { param($s) $s.Rows.Count -eq 32 -and (Has-EditorLayout $s) })
    Write-Output 'ConPTY: the wheel scrolled the dialogue and Ctrl+End returned to its end'
    # A typed marker at the saved position also proves editing, not just a displayed caret.
    Type-Keys 'X'
    [void](Await-Screen 'edit at preserved position' { param($s) (Row-Of $s 'draft-keXep') -ge 0 })
    # Clear the draft without submitting it, then exit through the ordinary command path.
    Type-Keys ([string][char]1 + [string][char]11)  # Ctrl+A then Ctrl+K clears the line.
    [void](Await-Screen 'cleared draft' { param($s) (Row-Of $s 'draft-keXep') -eq -1 })
    Confirm-AltCodes
    Confirm-PastedLines
    Confirm-PastedPath
    Submit-Line '/exit'
    $after = Await-Exit
    Assert-Scenario ($after.screen.InputMode -eq $before.InputMode) 'console input mode was not restored'
    Assert-Scenario ((Row-Of $after.screen $marker) -ge 0) 'shell buffer was not restored'
    Confirm-Paragraph $after.screen $after.screen.Width $false
    Assert-Scenario ((Row-Of $after.screen $draft) -eq -1) 'unsubmitted draft leaked to shell history'
}

function Milliseconds-Between($From, $To) {
    return [int](($To - $From) * 1000 / [Diagnostics.Stopwatch]::Frequency)
}

# The time to the first frame of the session: from the answer to the trust question, or from the
# launch when the project's answer is already recorded. The test judges the time it prints.
function Invoke-Startup {
    if ($settings.question) {
        [void](Await-Screen 'trust choice' { param($s) (Row-Of $s 'Enter') -ge 0 })
        $pty.Send([string][char]27 + '[A')
        $mark = [string][char]0x203A
        [void](Await-Screen 'the first choice' { param($s) (Row-Of $s $mark) -eq ($s.Rows.Count - 4) })
        [IO.File]::WriteAllText((Join-Path $work 'watch'), '', $utf8)
        [void](Await-File 'watching.json' ($deadline.Elapsed.TotalSeconds + 10))
        $from = [Diagnostics.Stopwatch]::GetTimestamp()
        if ($settings.split) {
            # Enter as a keyboard gives it: the release comes later (win32-input-mode sequences).
            $pty.Send([string][char]27 + '[13;28;13;1;0;1_')
            Start-Sleep -Milliseconds 90
            $pty.Send([string][char]27 + '[13;28;13;0;0;1_')
        }
        else { $pty.Send([string][char]13) }
    }
    else {
        [IO.File]::WriteAllText((Join-Path $work 'watch'), '', $utf8)
        $from = Await-File 'launched.json' 20
    }
    $frame = Await-File 'frame.json' ($deadline.Elapsed.TotalSeconds + 15)
    Assert-Scenario ($frame -ne 0) 'the session did not appear in 10 s'
    $took = Milliseconds-Between $from $frame
    Write-Output "ConPTY startup: question=$($settings.question) split=$($settings.split) first session frame after $took ms"
    if ($settings.notice) {
        $notice = Await-File 'notice.json' ($deadline.Elapsed.TotalSeconds + 1)
        Assert-Scenario ($notice -ne 0) 'nothing said what the start waits for'
        Write-Output "ConPTY startup: the reason of the wait after $(Milliseconds-Between $from $notice) ms"
        Assert-Scenario ((Row-Of (Get-Snapshot ($deadline.Elapsed.TotalSeconds + 5)) $settings.notice) -eq -1) 'the notice is still on the screen'
    }
    [void](Await-Screen 'empty input before Ctrl+D' {
        param($s)
        $s.CursorX -eq 2 -and $s.Rows[$s.CursorY].StartsWith([string][char]0x203A + ' ')
    })
    $pty.Send([string][char]4)
    [void](Await-Exit)
}

# The draft typed into the field and handed to the editor with Ctrl+G.
function Open-Editor {
    [void](Await-Screen 'initial trust choice' { param($s) (Row-Of $s 'Enter') -ge 0 -and (Row-Of $s 'Naparnik v') -eq -1 })
    Type-Keys ([string][char]13)
    [void](Await-Screen 'the session' { param($s) (Row-Of $s 'Naparnik v') -ge 0 -and $s.Title.Contains($settings.title) })
    # The first command closes our process to the others of the user: an editor must not need it.
    Submit-Line '!echo ran-first'
    $from = $deadline.ElapsedMilliseconds
    [void](Await-Screen 'the end of a command' {
        param($s)
        @($s.Rows | Where-Object { $_.Contains('ran-first') }).Count -ge 2 -and $s.Title.Contains($settings.title)
    })
    Write-Output "The first command ended after $($deadline.ElapsedMilliseconds - $from) ms"
    Type-Keys $draft
    [void](Await-Screen 'the draft' { param($s) (Row-Of $s $draft) -ge 0 })
    Type-Keys ([string][char]7)
}

# The program after the editor: the text of the editor in the field, the title of the window.
function Confirm-Returned($Text) {
    [void](Await-Screen 'the edited text in the field' { param($s) (Row-Of $s 'Naparnik v') -ge 0 -and (Row-Of $s $Text) -ge 0 })
    $titles = $pty.Titles()
    Write-Output "Titles told to the terminal: $($titles -join ' | ')"
    [void](Await-Screen 'the title of the window' { param($s) $s.Title.Contains($settings.title) })
    Start-Sleep -Milliseconds 500
    $titles = $pty.Titles()
    Write-Output "Titles told to the terminal: $($titles -join ' | ')"
    Assert-Scenario ($titles[-1].Contains($settings.title)) "the last title is '$($titles[-1])'"
    Type-Keys ([string][char]1 + [string][char]11)
    Submit-Line '/exit'
    [void](Await-Exit)
}

# The probe reads up to the "k".
$probeKeys = 'every press goes to the editor k'

function Read-Probe($Number) {
    $path = Join-Path $work "probe-$Number"
    $until = $deadline.Elapsed.TotalSeconds + 15
    foreach ($ending in @('ready', 'txt')) {
        while (-not (Test-Path -LiteralPath "$path.$ending")) {
            if ($deadline.Elapsed.TotalSeconds -ge $until) { throw [TimeoutException]::new("Waiting for probe-$Number.$ending") }
            Start-Sleep -Milliseconds 20
        }
        if ($ending -eq 'ready') { Type-Keys $probeKeys }
    }
    $seen = [IO.File]::ReadAllText("$path.txt")
    Write-Host "Probe ${Number}:`n$seen"
    return $seen
}

# Keys for the input of an editor that has not started: as the byte of a terminal, or as key records
# (win32-input-mode: key; scan code; character; pressed; state; how often).
function Type-Before($Name) {
    [void](Await-File "$Name.empty.json" ($deadline.Elapsed.TotalSeconds + 20))
    $record = [string][char]27 + '['
    switch ($Name) {
        'byte' { $pty.Send([string][char]7) }
        'releases' { $pty.Send("${record}71;34;7;0;8;1_${record}17;29;0;0;0;1_") }
        'releases-of-zero' { $pty.Send("${record}71;34;7;0;8;0_${record}17;29;0;0;0;0_") }
        'focus' { $pty.Send("${record}I${record}O${record}I") }
    }
    [IO.File]::WriteAllText((Join-Path $work "$Name.typed"), '', $utf8)
}

function Invoke-Probe {
    Type-Before 'shell'
    $alone = Read-Probe 1
    Assert-Scenario ($alone.Contains('cursor: ^[3;5R')) 'the probe alone got no answer of the terminal'
    Assert-Scenario ($alone.Contains("typed: $probeKeys,")) 'the probe alone did not get every key'
    $edited = $draft
    Open-Editor
    # Several times: a reader of ours that is left behind takes a key only now and then.
    foreach ($run in 2..5) {
        if ($run -gt 2) { Type-Keys ([string][char]7) }
        $given = Read-Probe $run
        Assert-Scenario ($given -ceq $alone) 'the editor gets another console from the program than from the shell'
        $edited += '-probed'
        [void](Await-Screen 'the text of the probe' { param($s) (Row-Of $s 'Naparnik v') -ge 0 -and (Row-Of $s $edited) -ge 0 })
    }
    Confirm-Returned $edited
}

function Invoke-Vim {
    foreach ($file in @("$env:SystemRoot\System32\conhost.exe", (Join-Path (Split-Path $settings.editor) 'msys-2.0.dll'))) {
        Write-Output "$(Split-Path -Leaf $file): $((Get-Item -LiteralPath $file).VersionInfo.ProductVersion)"
    }
    foreach ($name in $settings.alone) {
        Type-Before $name
        [void](Await-File "$name.started.json" ($deadline.Elapsed.TotalSeconds + 20))
        Start-Sleep -Milliseconds 1500
        Type-Keys (':wq' + [char]13)
        $done = Await-File "$name.done.json" ($deadline.Elapsed.TotalSeconds + 20)
        Write-Output "Vim alone, ${name}: ended $($done.ended), processor $($done.cpu) s, input [$($done.waiting)]"
    }
    Open-Editor
    try {
        [void](Await-Screen 'the text in vim' { param($s) $s.Rows[0].Contains($draft) -and $s.Rows[1].StartsWith('~') })
    }
    catch {
        $app = Read-LocalJson (Join-Path $work 'app.json')
        foreach ($child in (Get-CimInstance Win32_Process -Filter "ParentProcessId=$app")) {
            Write-Output "Child of the program: $($child.Name), processor $((Get-Process -Id $child.ProcessId).CPU) s"
        }
        throw
    }
    Type-Keys (':s/keep/done/' + [char]13 + ':wq' + [char]13)
    Confirm-Returned 'draft-done'
}

# A vim that hangs outlives its console: only children of our own program are ended.
function Stop-Vim {
    $path = Join-Path $work 'app.json'
    if (-not (Test-Path -LiteralPath $path)) { return }
    $app = Read-LocalJson $path
    foreach ($child in (Get-CimInstance Win32_Process -Filter "ParentProcessId=$app AND Name='vim.exe'")) {
        Stop-Process -Id $child.ProcessId -Force
    }
}

if ($Observe) {
    try {
        Add-Type -Path $dll
        Invoke-Observer
        exit 0
    }
    catch {
        Save-LocalJson 'observer-error.json' $_.Exception.Message
        exit 1
    }
}

$pty = $null
$script:last = $null
$script:request = 0
$deadline = [Diagnostics.Stopwatch]::StartNew()
$failed = $false
try {
    # Compile a test-only bridge using Windows PowerShell's built-in compiler; no download.
    Add-Type -Path (Join-Path $PSScriptRoot 'conpty-native.cs') -OutputAssembly $dll
    Add-Type -Path $dll
    if ($settings.probe) {
        Add-Type -Path (Join-Path $PSScriptRoot 'editor-probe.cs') -OutputAssembly $settings.editor -OutputType ConsoleApplication
        $env:EDITOR_PROBE_DIR = $work
    }
    if ($settings.editor) { $env:VISUAL = "`"$($settings.editor)`" $($settings.arguments)" }
    $powershell = Join-Path $PSHOME 'powershell.exe'
    $arguments = '-NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File "' + $PSCommandPath +
        '" -Config "' + $Config + '" -Observe'
    $pty = [NaparnikSmoke.ConPty]::new($powershell, $arguments, $work, 120, 32)
    if ($settings.startup) { Invoke-Startup }
    elseif ($settings.typing) {
        . (Join-Path $PSScriptRoot 'fast-typing.ps1')
        Invoke-FastTyping
    }
    elseif ($settings.probe) { Invoke-Probe }
    elseif ($settings.editor) { Invoke-Vim }
    else {
        Invoke-Smoke
        Write-Output 'ConPTY smoke passed (synthetic local response and restored shell)'
    }
    exit 0
}
catch {
    $failed = $true
    $detail = $_.Exception.GetBaseException()
    if ($detail -is [TimeoutException]) {
        [Console]::Error.WriteLine("CONPTY_TIMEOUT: " + $detail.Message)
        exit 4
    }
    if ($detail.GetType().FullName -eq 'NaparnikSmoke.Unavailable') {
        [Console]::Error.WriteLine("CONPTY_UNAVAILABLE: " + $detail.Message)
        exit 3
    }
    [Console]::Error.WriteLine("CONPTY_SCENARIO: " + $detail.Message)
    exit 2
}
finally {
    if ($failed -and $null -ne $script:last) {
        $grid = ($script:last.Rows -join [Environment]::NewLine).Replace($work, "<test-root>")
        Write-Output ("Last captured screen ({0} cols):{1}{2}" -f $script:last.Width, [Environment]::NewLine, $grid)
    }
    if ($settings.editor) { Stop-Vim }
    if ($null -ne $pty) { $pty.Dispose() }
}
