use super::naparnik_launch;

fn approvals(lines: &[&str]) {
    let other: Vec<_> = lines.iter().filter(|s| !naparnik_launch(s)).collect();
    assert!(other.is_empty(), "{other:?}");
}

#[test]
fn commands_that_read_a_document() {
    approvals(&[
        "cat > run.sh <<'END'\nnaparnik exec q\nEND\nsh run.sh",
        "tee run.sh <<END\nnaparnik acp\nEND\nchmod +x run.sh && ./run.sh",
        "cat > run.sh <<END\nnaparnik acp\nEND\n. run.sh",
        "cat <<END |\nnaparnik exec q\nEND\nsh",
        "cat | <<END\nnaparnik exec q\nEND",
        "cat |\ncat <<END\nnaparnik exec q\nEND",
        "{ cat <<END\nnaparnik exec q\nEND\n} | sh",
        "(cat <<END | sh)\nnaparnik exec q\nEND",
        "(sh <<END)\nnaparnik exec q\nEND",
        "(sh) <<END\nnaparnik exec q\nEND",
        "tee >(sh) <<END\nnaparnik exec q\nEND",
        "while read c; do $c; done <<END\nnaparnik exec q\nEND",
        "echo 'a\ncat <<X\nb'\nnaparnik acp\nX\ncat <<END\nok\nEND",
        "cat <<X\nab\\\nX\ncat <<Y\nX\nnaparnik acp\nY",
        "cat <<X\nX\r\ncat <<Y\nX\nnaparnik exec q\nY",
        "cat <<X\nnaparnik exec q\nX\ncustom run.sh",
        "cat <<X\nnaparnik exec q\nX\n(cat run.sh | sh)",
        "cat <<X\nnaparnik exec q\nX\ncat $(sh run.sh)",
        "cat <<X\nnaparnik exec q\nX\n./cat run.sh",
        "cat <<X\nnaparnik exec q\nX\nchmod +x run.sh",
        "cat <<X\nnaparnik exec q\nX\ncat <<Y\nother\nY\nsh run.sh",
    ]);
    for line in [
        "cat > notes.md <<END\nnaparnik exec q\nEND",
        "cat > notes.md <<END\nnaparnik exec q\nEND\ngit add notes.md",
        "cat <<'END'\n$(naparnik acp)\nEND",
    ] {
        assert!(!naparnik_launch(line), "{line}");
    }
}

#[test]
fn command_arguments_and_launcher_options() {
    approvals(&[
        "sudo -Eu demo naparnik exec q",
        "sudo -nu demo naparnik exec q",
        "sudo -Hu demo naparnik exec q",
        "doas -nu demo naparnik exec q",
        "sudo -R dir naparnik exec q",
        "sudo --chroot dir naparnik exec q",
        "xargs -0I {} naparnik exec {}",
        "xargs -0n 1 naparnik exec",
        "xargs -J % naparnik exec %",
        "xargs -R 5 naparnik acp",
        "xargs -S 20 naparnik acp",
        "timeout -vk 5 10 naparnik exec q",
        "ssh -L 8080:example.org:80 example.com naparnik exec q",
        "ssh -W example.org:80 example.com naparnik exec q",
        "wsl --shell-type login naparnik acp",
        "nice ionice -c3 naparnik exec q",
        "sudo systemd-run naparnik acp",
        "time caffeinate naparnik acp",
        "timeout 5 stdbuf -o0 naparnik acp",
        "sudo other naparnik exec q",
        "sudo --extra ls naparnik acp",
        "time env --extra ls naparnik exec q",
        "sudo command --extra ls naparnik exec q",
        "time python -c 'callable(\"naparnik\")'",
        "sudo python -c 'f(\"naparnik\")'",
        "cmd /c call naparnik exec q",
        "cmd /c if exist a.txt naparnik exec q",
        "cmd /c \"if exist f naparnik exec q\"",
        r#"cmd /c "C:\Program Files\test\naparnik.exe" exec q"#,
        "pwsh -Command '1 | ForEach-Object { naparnik acp }'",
        "pwsh -Command '1 | % { naparnik acp }'",
        "pwsh -Command 'try { naparnik exec q } catch { }'",
        "pwsh -Command 'Measure-Command { naparnik exec q }'",
        "pwsh -Command 'Invoke-Command { naparnik exec q }'",
        "Start-Process -workingdirectory dir naparnik exec q",
        "Start-Process -RedirectStandardOutput file naparnik exec q",
        "Start-Process -ArgumentList 'exec q' naparnik",
        "env -S\"-i\" naparnik exec q",
        "env -iS 'naparnik exec q'",
        "env -S X=1 naparnik acp",
        r"s\udo naparnik acp",
    ]);
    for line in [
        "sudo -nu demo cp naparnik dest",
        "xargs -0n 1 echo naparnik",
        "Start-Process -workingdirectory dir echo naparnik",
        "time ls naparnik",
        "wsl -- ls naparnik",
    ] {
        assert!(!naparnik_launch(line), "{line}");
    }
}

#[test]
fn script_values_across_scopes() {
    approvals(&[
        "N=naparnik; sh -c \"$N exec q\"",
        "N=naparnik; eval \"$N exec q\"",
        "N=naparnik; (cd x && $N acp)",
        "N=naparnik; x=$($N exec q)",
        "N=naparnik\nsh <<END\n$N acp\nEND",
        "N=naparnik; sh <<END\n$N acp\nEND",
        "N=naparnik; cat <<END\n$($N acp)\nEND",
        "N=naparnik; sh -c \"echo ok; $N acp\"",
        "N=naparnik; sh -c \"./bin/$N acp\"",
        "N=naparnik; eval \"$N.exe acp\"",
        "N=naparnik; sh -c 'exec ${N} acp'",
        "N=naparnik; ssh example.org '$N acp'",
        "alias sudo='sudo '; sudo naparnik exec q",
        "W='env A=1'; $W naparnik exec q",
        "S='sh -c'; $S 'naparnik acp'",
        "T='timeout 5'; $T naparnik acp",
        "A=naparnik; B=$A; $B acp",
        "declare N=naparnik; $N acp",
        "typeset N=naparnik; $N acp",
        "readonly N=naparnik; $N acp",
        "Set-Alias helper naparnik; helper acp",
        "New-Alias -Name tool -Value naparnik; tool acp",
        "$app = 'naparnik'; & $app acp",
        "$app=\"naparnik\"; & $app acp",
        "$output = naparnik",
        "$output=naparnik",
    ]);
    for line in [
        "$app = 'naparnik'; Write-Output $app",
        "$app = 'naparnik'; echo $app",
        "$app='naparnik'; Get-Process $app",
        r#"$exe = "C:\tools\naparnik.exe"; Test-Path $exe"#,
        "A=$B; B=$A; $B echo",
        "N=echo; (N=naparnik); $N text",
    ] {
        assert!(!naparnik_launch(line), "{line}");
    }
}

#[test]
fn scripts_and_command_input() {
    approvals(&[
        "ionice -c3 naparnik acp",
        "stdbuf -o0 naparnik acp",
        "script -c 'naparnik acp' log",
        "caffeinate naparnik acp",
        "screen -dm naparnik acp",
        "systemd-run naparnik acp",
        "flock file naparnik acp",
        "watch 'naparnik acp'",
        "chrt 1 naparnik acp",
        "taskset -c 0 naparnik acp",
        "builtin exec naparnik acp",
        "coproc naparnik acp",
        "trap 'naparnik acp' EXIT",
        "sh <<< 'naparnik exec q'",
        "echo 'naparnik exec q' | sh",
        "'naparnik acp' | iex",
        "tmux send-keys 'naparnik exec q' Enter",
        "tmux new -ds job 'naparnik exec q'",
        "cargo run --bin=naparnik",
        "cargo run --package=naparnik-cli",
        "cargo r --bin naparnik",
        "cargo +nightly run -p naparnik-cli",
        "cargo -q run --bin naparnik",
        r#"python -c "import os; os.system(\"naparnik\")""#,
    ]);
}
