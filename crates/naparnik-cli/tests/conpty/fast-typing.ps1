# Loaded by conpty-smoke.ps1. Keep the measurements in Stopwatch ticks.
function New-Series($Phase, $Delay) {
    return @{
        Name = "$($settings.load) $Phase $($settings.word.Length) letters, step $($settings.stepMs) ms, Enter $Delay ms"
        Delay = $Delay
        Missed = 0
        Intervals = @()
        Gaps = @()
        Remaining = @()
    }
}

# No screen read between the first letter and Enter. Keep every inter-key interval.
function Send-TimedWord($Series) {
    $word = $settings.word
    $times = [long[]]::new($word.Length)
    for ($i = 0; $i -lt $word.Length; $i++) {
        if ($i -gt 0) { [Threading.Thread]::Sleep([int]$settings.stepMs) }
        $times[$i] = [Diagnostics.Stopwatch]::GetTimestamp()
        $pty.Send([string]$word[$i])
    }
    [Threading.Thread]::Sleep($Series.Delay)
    $enter = [Diagnostics.Stopwatch]::GetTimestamp()
    $pty.Send([string][char]13)
    $Series.Entered = $enter
    $Series.Gaps += ($enter - $times[-1])
    $ms = 1000.0 / [Diagnostics.Stopwatch]::Frequency
    $gaps = for ($i = 1; $i -lt $word.Length; $i++) {
        $gap = $times[$i] - $times[$i - 1]
        $Series.Intervals += $gap
        '{0:F1}' -f ($gap * $ms)
    }
    Write-Output ('turn {0}, {1}: keys {2} ms, before Enter {3:F1} ms' -f
        $turn, $Series.Name, ($gaps -join '/'), ($Series.Gaps[-1] * $ms))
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
    Assert-Scenario ($Series.Intervals.Count -eq $n * ($settings.word.Length - 1)) 'missing key intervals'
    $when = if ($settings.stepMs -eq 10) { 'after confirmation' } else { 'on first Enter' }
    $counts = "$Action $($n - $Series.Missed) of $n $when"
    $keys = Format-Times $Series.Intervals
    $gap = Format-Times $Series.Gaps
    $left = Format-Times $Series.Remaining
    Write-Output "fast typing $($Series.Name): $counts, keys $keys ms, before Enter $gap ms, Enter to done $left ms (min/median/max)"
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

function Test-Draft($Screen) {
    return $Screen.Rows[-2] -ceq $typed -and (Row-Of $Screen $settings.queue) -eq -1
}

# Each confirmation adds one hint to the transcript after the preceding answer.
function Test-NewHint($Screen, $Expected) {
    $start = -1
    if ($turn -gt 1) {
        $start = Row-Of $Screen "done-$($turn - 1)-"
        if ($start -lt 0) { return $false }
    }
    $hints = 0
    for ($row = $start + 1; $row -lt $Screen.Rows.Count; $row++) {
        if ($Screen.Rows[$row].Contains($settings.retry)) { $hints++ }
    }
    return $hints -eq $Expected
}

function Test-Held($Screen, $During) {
    if (-not (Test-Draft $Screen)) { return $false }
    if ($During) { return (Test-Streaming $Screen) }
    return $Screen.Title.Contains($settings.title)
}

function Confirm-Burst($Series, $During, $Expected) {
    [void](Await-Screen "turn $turn, $($Series.Name): hint $Expected with word in field" {
        param($s)
        (Test-Held $s $During) -and (Test-NewHint $s $Expected)
    })
    Start-Sleep -Milliseconds 650
    $held = Get-Snapshot ($deadline.Elapsed.TotalSeconds + 5)
    Assert-Scenario (Test-Held $held $During) "turn $turn, $($Series.Name): word did not wait for Enter"
    $pty.Send([string][char]13)
}

function Test-Sent($Screen, $During) {
    if (-not (Test-Streaming $Screen)) { return $false }
    if ($During) { return (Test-OneQueued $Screen) }
    return (Test-FreshField $Screen)
}

function Measure-Word($Series, $During, $Expected) {
    Send-TimedWord $Series
    if ($settings.stepMs -eq 10) {
        Confirm-Burst $Series $During $Expected
        [void](Await-Screen "turn $turn, $($Series.Name): sent after confirmation" {
            param($s)
            Test-Sent $s $During
        })
        return
    }
    $wait = [Diagnostics.Stopwatch]::StartNew()
    $result = Await-Screen "turn $turn, $($Series.Name): sent on first Enter" {
        param($s)
        (Test-Sent $s $During) -or (Test-LineBreak $s) -or
            ($wait.ElapsedMilliseconds -ge 600 -and (Test-Held $s $During))
    }
    if (Test-Sent $result $During) { return }

    # Record a failure now. Recover only to collect the remaining turns.
    $Series.Missed++
    $newline = Test-LineBreak $result
    Write-Output "MISSED first Enter on turn $turn, $($Series.Name), line break $newline"
    if ($During) {
        if ($newline) { $pty.Send([string][char]21) }
        $pty.Send([string][char]21)
    }
    else {
        if ($newline) {
            Start-Sleep -Milliseconds 400
            $pty.Send([string][char]13)
            [void](Await-Screen "turn $turn, confirmation hint" {
                param($s)
                (Row-Of $s $settings.retry) -ge 0
            })
        }
        Start-Sleep -Milliseconds 650
        $pty.Send([string][char]13)
        [void](Await-Screen "answer $turn after recovery" {
            param($s)
            Test-Sent $s $false
        })
    }
}

function Measure-DuringAnswer($Series, $Expected) {
    $before = $Series.Missed
    Measure-Word $Series $true $Expected
    if ($Series.Missed -eq $before) {
        $pty.Send([string][char]27 + '[A')  # Up takes the queued word back.
        [void](Await-Screen 'one word back in the field and nothing left in the queue' {
            param($s)
            (Test-Draft $s) -and $s.CursorX -eq $typed.Length -and $s.CursorY -eq ($s.Rows.Count - 2)
        })
        $pty.Send([string][char]21)
    }
    [void](Await-Screen 'empty field during the same answer' {
        param($s)
        (Test-Streaming $s) -and (Test-FreshField $s)
    })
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
    $typed = $prompt + $settings.word
    $idle = New-Series 'idle' 60
    $during = @(
        New-Series 'during answer' 60
        New-Series 'during answer' 150
    )
    $all = @($idle) + $during
    $margin = @()
    $count = $settings.typing
    foreach ($turn in 1..$count) {
        Measure-Word $idle $false 1
        # Rotate the order so each series sees the same stages of the answer.
        for ($i = 0; $i -lt $during.Count; $i++) {
            $index = ($turn - 1 + $i) % $during.Count
            Measure-DuringAnswer $during[$index] ($i + 2)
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
    foreach ($series in $all) {
        Assert-Scenario ($series.Missed -eq 0) "$($series.Name): $($series.Missed) missed first Enters"
    }
}
