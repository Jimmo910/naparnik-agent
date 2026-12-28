# Loaded by conpty-smoke.ps1. Keep the measurements in Stopwatch ticks.
function New-Series($Phase, $Word, $Delay) {
    return @{
        Name = "$Phase $($Word.Length) letters"
        Word = $Word
        Delay = $Delay
        Breaks = 0
        Gaps = @()
        Remaining = @()
    }
}

# Aim below the 25 ms fast-character threshold for the longer word.
# Time the writes themselves, with no screen read before Enter.
function Send-TimedWord($Series) {
    $word = $Series.Word
    $pause = if ($word.Length -ge 6) { 10 } else { 30 }
    $start = [Diagnostics.Stopwatch]::GetTimestamp()
    for ($i = 0; $i -lt ($word.Length - 1); $i++) {
        $pty.Send([string]$word[$i])
        [Threading.Thread]::Sleep($pause)
    }
    $lastLetter = [string]$word[-1]
    $from = [Diagnostics.Stopwatch]::GetTimestamp()
    $pty.Send($lastLetter)
    [Threading.Thread]::Sleep($Series.Delay)
    $enter = [Diagnostics.Stopwatch]::GetTimestamp()
    $pty.Send([string][char]13)
    $Series.Gaps += ($enter - $from)
    $Series.Entered = $enter
    $ms = 1000.0 / [Diagnostics.Stopwatch]::Frequency
    Write-Output ('{0}, keys {1} ms, mean gap {2:F1} ms, before Enter {3:F1} ms' -f
        $Series.Name, $pause, (($from - $start) * $ms / ($word.Length - 1)), (($enter - $from) * $ms))
}

function Format-Times($Ticks) {
    $sorted = @($Ticks | Sort-Object)
    $middle = ($sorted.Count - 1) / 2
    $median = ($sorted[[Math]::Floor($middle)] + $sorted[[Math]::Ceiling($middle)]) / 2
    $ms = 1000.0 / [Diagnostics.Stopwatch]::Frequency
    return '{0:F1}/{1:F1}/{2:F1}' -f ($sorted[0] * $ms), ($median * $ms), ($sorted[-1] * $ms)
}

function Write-Series($Series, $Action) {
    $n = $Series.Gaps.Count
    Assert-Scenario ($n -eq $settings.typing -and $Series.Remaining.Count -eq $n) 'incomplete series'
    $summary = "fast typing $($settings.load) $($Series.Name), $($Series.Delay) ms"
    $counts = "$Action $($n - $Series.Breaks), line break $($Series.Breaks) of $n"
    $gap = Format-Times $Series.Gaps
    $left = Format-Times $Series.Remaining
    Write-Output "${summary}: $counts, gap $gap ms, Enter to done $left ms (min/median/max)"
}

# The status occupies the last row. While the model works the empty field
# has no visible cursor, so compare the whole row with the original hint.
function Test-FreshField($Screen) {
    return $Screen.Rows[-2] -ceq $empty -and (Row-Of $Screen $settings.queue) -eq -1
}

function Test-LineBreak($Screen) {
    return $Screen.Rows[-3] -ceq $typed -and $Screen.Rows[-2] -ceq '' -and
        $Screen.CursorX -eq 2 -and $Screen.CursorY -eq ($Screen.Rows.Count - 2) -and
        (Row-Of $Screen $settings.queue) -eq -1
}

function Test-OneQueued($Screen) {
    return $Screen.Rows[-5].StartsWith($settings.queue + '1 ') -and
        $Screen.Rows[-4] -ceq ('  ' + $typed) -and $Screen.Rows[-2] -ceq $empty
}

function Test-Streaming($Screen) {
    return $Screen.Title.Contains($settings.working) -and (Row-Of $Screen "live-${turn}-") -ge 0 -and
        (Row-Of $Screen "done-${turn}-") -eq -1
}

function Measure-DuringAnswer($Series) {
    $typed = $prompt + $Series.Word
    Send-TimedWord $Series
    $result = Await-Screen "turn $turn, $($Series.Name) $($Series.Delay) ms: one queued word or one line break" {
        param($s)
        (Test-Streaming $s) -and ((Test-OneQueued $s) -or (Test-LineBreak $s))
    }
    if (Test-LineBreak $result) {
        $Series.Breaks++
        $pty.Send([string][char]21)  # Ctrl+U deletes the newline.
    }
    else { $pty.Send([string][char]27 + '[A') }  # Up takes the message back.
    [void](Await-Screen 'one word back in the field and nothing left in the queue' {
        param($s)
        $s.Rows[-2] -ceq $typed -and $s.CursorX -eq $typed.Length -and $s.CursorY -eq ($s.Rows.Count - 2) -and
            (Row-Of $s $settings.queue) -eq -1
    })
    $pty.Send([string][char]21)
    [void](Await-Screen 'empty field during the same answer' {
        param($s)
        (Test-Streaming $s) -and (Test-FreshField $s)
    })
}

function Measure-Idle($Series) {
    $typed = $prompt + $Series.Word
    Send-TimedWord $Series
    $result = Await-Screen "idle turn ${turn}: answer or line break" {
        param($s)
        (Test-LineBreak $s) -or ((Test-Streaming $s) -and (Test-FreshField $s))
    }
    if (Test-LineBreak $result) {
        $Series.Breaks++
        Write-Output "Idle line break on turn $turn"
        # A break kept with the text does not itself start the confirmation delay.
        Start-Sleep -Milliseconds 400
        $pty.Send([string][char]13)
        [void](Await-Screen "confirmation hint on turn $turn" {
            param($s)
            (Test-LineBreak $s) -and (Row-Of $s $settings.retry) -ge 0
        })
        Start-Sleep -Milliseconds 650
        $pty.Send([string][char]13)
        [void](Await-Screen "answer $turn after confirmation" {
            param($s)
            (Test-Streaming $s) -and (Test-FreshField $s)
        })
    }
}

function Invoke-FastTyping {
    [void](Await-Screen 'initial trust choice' { param($s) (Row-Of $s 'Enter') -ge 0 })
    Type-Keys ([string][char]13)
    $prompt = [string][char]0x203A + ' '
    $initial = Await-Screen 'empty input before the first turn' {
        param($s)
        $s.Title.Contains($settings.title) -and (Row-Of $s 'Naparnik v') -ge 0 -and
            $s.CursorX -eq 2 -and $s.Rows[-2].StartsWith($prompt)
    }
    $empty = $initial.Rows[-2]
    $idle = New-Series 'idle' $settings.idleWord 60
    $during = @(
        New-Series 'during answer' $settings.shortWord 60
        New-Series 'during answer' $settings.shortWord 150
        New-Series 'during answer' $settings.longWord 60
        New-Series 'during answer' $settings.longWord 150
    )
    $all = @($idle) + $during
    $margin = @()
    $count = $settings.typing
    foreach ($turn in 1..$count) {
        Measure-Idle $idle
        # Rotate the order so each series sees the same stages of the answer.
        for ($i = 0; $i -lt $during.Count; $i++) {
            $index = ($turn - 1 + $i) % $during.Count
            Measure-DuringAnswer $during[$index]
        }
        $cleared = [Diagnostics.Stopwatch]::GetTimestamp()
        # The first observed final marker, before waiting for the idle title.
        [void](Await-Screen "end of answer $turn" { param($s) (Row-Of $s "done-${turn}-") -ge 0 })
        $done = [Diagnostics.Stopwatch]::GetTimestamp()
        $margin += ($done - $cleared)
        foreach ($series in $all) {
            $series.Remaining += ($done - $series.Entered)
        }
        [void](Await-Screen "idle after answer $turn" {
            param($s)
            $s.Title.Contains($settings.title) -and (Row-Of $s "done-${turn}-") -ge 0 -and
                (Test-FreshField $s)
        })
    }
    Write-Series $idle 'sent'
    foreach ($series in $during) { Write-Series $series 'queued' }
    Write-Output "fast typing $($settings.load) last clear to done $(Format-Times $margin) ms (min/median/max)"
    $pty.Send([string][char]4)
    [void](Await-Exit)
    foreach ($series in $during) {
        if ($series.Delay -eq 150) {
            Assert-Scenario ($series.Breaks -le 2) "$($series.Name): more than two line breaks at 150 ms"
        }
    }
    Assert-Scenario ($idle.Breaks -lt $count) 'every idle Enter became a line break'
}
