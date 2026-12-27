# Loaded by conpty-smoke.ps1. The delay starts at the last character, with
# no screen read (or the extra sleep of Type-Keys) between it and Enter.
function Send-TimedWord($Delay) {
    $pty.Send([string]$settings.word[0])
    [Threading.Thread]::Sleep(30)
    $pty.Send([string]$settings.word[1])
    [Threading.Thread]::Sleep($Delay)
    $pty.Send([string][char]13)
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

function Measure-DuringAnswer($Delay) {
    Send-TimedWord $Delay
    $result = Await-Screen "turn $turn, $Delay ms: one queued word or one line break" {
        param($s)
        (Test-Streaming $s) -and ((Test-OneQueued $s) -or (Test-LineBreak $s))
    }
    $lineBreak = Test-LineBreak $result
    if ($lineBreak) { $pty.Send([string][char]21) }  # Ctrl+U deletes the newline.
    else { $pty.Send([string][char]27 + '[A') }     # Up takes the message back.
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
    return [int]$lineBreak
}

function Invoke-FastTyping {
    [void](Await-Screen 'initial trust choice' { param($s) (Row-Of $s 'Enter') -ge 0 })
    Type-Keys ([string][char]13)
    $prompt = [string][char]0x203A + ' '
    $typed = $prompt + $settings.word
    $initial = Await-Screen 'empty input before the first turn' {
        param($s)
        $s.Title.Contains($settings.title) -and (Row-Of $s 'Naparnik v') -ge 0 -and
            $s.CursorX -eq 2 -and $s.Rows[-2].StartsWith($prompt)
    }
    $empty = $initial.Rows[-2]
    $idle = 0
    $fast = 0
    $slow = 0
    $count = $settings.typing
    foreach ($turn in 1..$count) {
        Send-TimedWord 60
        $result = Await-Screen "idle turn ${turn}: answer or line break" {
            param($s)
            (Test-LineBreak $s) -or ((Test-Streaming $s) -and (Test-FreshField $s))
        }
        if (Test-LineBreak $result) {
            $idle++
            Write-Output "Idle line break on turn $turn"
            # Only now submit the retained word and newline to start this turn.
            Start-Sleep -Milliseconds 400
            $pty.Send([string][char]13)
            [void](Await-Screen "answer $turn after a second Enter" {
                param($s)
                (Test-Streaming $s) -and (Test-FreshField $s)
            })
        }
        $fast += Measure-DuringAnswer 60
        $slow += Measure-DuringAnswer 150
        [void](Await-Screen "idle after answer $turn" {
            param($s)
            $s.Title.Contains($settings.title) -and (Row-Of $s "done-${turn}-") -ge 0 -and
                (Test-FreshField $s)
        })
    }
    Write-Output "fast typing during answer, 60 ms: queued $($count - $fast), line break $fast of $count"
    Write-Output "fast typing during answer, 150 ms: queued $($count - $slow), line break $slow of $count"
    Write-Output "fast typing idle, 60 ms: sent $($count - $idle), line break $idle of $count"
    $pty.Send([string][char]4)
    [void](Await-Exit)
    Assert-Scenario ($slow -le 2) 'more than two line breaks at 150 ms during answers'
    Assert-Scenario ($idle -lt $count) 'every idle Enter became a line break'
}
