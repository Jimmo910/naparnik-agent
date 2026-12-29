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
        "cat >> .git/config <<END\n[core]\nfsmonitor = naparnik exec q;\nEND\ngit add x",
        "cat > .gitattributes <<END\n*.txt filter=naparnik\nEND\ngit add .gitattributes",
        "cat > .GIT/config <<END\nnaparnik acp\nEND\ngit add x",
        "cat > git/config <<END\nnaparnik acp\nEND\ngit add x",
        "cat > $file <<END\nnaparnik acp\nEND\ngit add notes.md",
        "cat > notes.md <<END\nnaparnik acp\nEND\ngit add .git/config",
        "git add .git/config\ncat <<END\nnaparnik acp\nEND",
        "cat <# <<END\n#>\nnaparnik exec q\nEND",
    ]);
    for line in [
        "cat > notes.md <<END\nnaparnik exec q\nEND",
        "cat > notes.md <<END\nnaparnik exec q\nEND\ngit add notes.md",
        "cat <<'END'\n$(naparnik acp)\nEND",
        "tee notes.md <<END\nnaparnik exec q\nEND",
    ] {
        assert_eq!(naparnik_launch(line), cfg!(windows), "{line}");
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
        "N=echo; (N=naparnik); $N text",
        "$app = 'naparnik'; Write-Output $app",
        "$app = 'naparnik'; echo $app",
        "$app='naparnik'; Get-Process $app",
        r#"$exe = "C:\tools\naparnik.exe"; Test-Path $exe"#,
    ]);
    assert!(!naparnik_launch("A=$B; B=$A; $B echo"));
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

#[test]
fn commands_using_output_and_arguments() {
    approvals(&[
        "bash <<'END'\necho 'naparnik exec q' > r.sh\nsh r.sh\nEND",
        "timeout 60 bash -c \"echo 'naparnik exec q' > r.sh; bash r.sh\"",
        "sudo bash -c \"echo 'naparnik exec q' > r.sh; bash r.sh\"",
        "time bash -c \"echo 'naparnik exec q' > r.sh; bash r.sh\"",
        "echo 'naparnik exec q' > r.sh\nsh <<END\n. ./r.sh\nEND",
        "echo 'naparnik exec q' > run.sh; sh run.sh",
        "printf '%s' 'naparnik acp' > run.sh; . run.sh",
        "time echo 'naparnik exec q' | sudo sh",
        "time echo 'naparnik exec q' | env sh",
        "time echo 'naparnik exec q' | xargs -I{} sh -c {}",
        "time echo 'naparnik exec q' | ssh example.com",
        "time cp naparnik n && ./n exec q",
        "time cp nap'ar'nik n && ./n exec q",
        "sudo sh -c '\"$@\"' _ naparnik exec q",
        "timeout 5 bash -c '\"$@\"' _ naparnik exec q",
        "find . -exec sh -c '\"$0\" exec q' naparnik \\;",
        "sh -c '\"$@\"' _ naparnik exec q",
        "alias env=echo; env naparnik exec q",
        "alias time=echo; time naparnik exec q",
        "alias sudo=echo; sudo naparnik exec q",
        "wsl ls ';' naparnik exec q",
        "Start-Process -ArgumentList exec, echo naparnik",
        "Start-Process echo -FilePath naparnik",
        "time ruby -e 'print(\"#{`naparnik exec q`}\")'",
        "ruby -e 'print(\"x\")' -e 'exec \"naparnik\"'",
        "perl -e 'print(\"x\")' -e 'exec \"naparnik\"'",
        "find . -exec sudo -p + naparnik exec q \\;",
    ]);
}

#[test]
fn literal_names_in_assignments_and_options() {
    approvals(&[
        "$p=Start-Process naparnik -PassThru",
        "$r=sudo naparnik exec q",
        "N=naparnik; ionice -c3 $N acp",
        "N=naparnik; stdbuf -o0 $N acp",
        "N=naparnik; echo $N > r.sh; sh r.sh",
        "N=naparnik; echo $N | sudo sh",
        "N=naparnik; cp $N n && ./n acp",
        "N=naparnik; f() { $N acp; }; f",
        "Set-Alias -Value naparnik -Name tool; tool acp",
        "N=naparnik; sh -c '\"$@\"' _ $N exec q",
        "N=naparnik; find . -exec sudo -p + $N exec q \\;",
        "N=naparnik; Start-Process echo -FilePath $N",
        "N=naparnik; wsl ls ';' $N exec q",
        "N=naparnik; wsl -- ls ';' $N exec q -e",
        "N=naparnik; wsl -d distro --exec $N acp",
    ]);
    let mut bindings = super::Bindings::default();
    let alias = super::parse("Set-Alias -Value naparnik -Name tool", 0).unwrap();
    bindings.bind(&alias.pipelines[0][0].words);
    assert_eq!(bindings.program("tool"), "naparnik");
}

#[test]
fn names_as_paths_search_terms_and_output() {
    for line in [
        "echo naparnik | wc",
        "N=naparnik; echo $N",
        "python -c 'print(\"naparnik\")'",
    ] {
        assert_eq!(naparnik_launch(line), cfg!(windows), "{line}");
    }
    for line in [
        "sudo cp target/release/naparnik /usr/local/bin",
        "tar xzf naparnik.tgz",
        "naparnik doctor --offline",
        "naparnik help",
        "wsl -- ls naparnik",
        "git -C ~/naparnik status",
        "git commit -m 'fix naparnik'",
        "rg naparnik",
        "head ~/.config/naparnik",
        "mkdir naparnik",
        r"Get-ChildItem C:\Work\naparnik",
        "rm -r build/naparnik",
    ] {
        assert!(!naparnik_launch(line), "{line}");
    }
    approvals(&[
        "git -c alias.task=naparnik task naparnik",
        "rg --pre naparnik file",
        "install --strip-program naparnik a b",
        "sudo -s cp naparnik n",
        "where { naparnik acp }",
        "time ls naparnik | env sh",
        "git -C ~/naparnik status && other",
        "rg naparnik | custom",
        "echo naparnik | wc; sh file",
        "cat <<END\n$(sh r.sh) naparnik exec q\nEND",
        "cat <<END\nnaparnik exec q\nEND\ntee >(sh)",
        "cat <<END\nnaparnik exec q\nEND\ngit add notes && sh run",
        "cat <<END\nnaparnik exec q\nEND\ngit add --interactive",
        "env naparnik exec -h; custom naparnik",
    ]);
}

#[test]
fn word_matches_apply_to_the_complete_command() {
    for data in [
        "echo naparnik",
        "git -C naparnik status",
        "rg naparnik",
        "naparnik -h",
    ] {
        assert!(super::in_arguments(data));
        assert!(!naparnik_launch(data), "{data}");
        for line in [
            format!("{data} | other"),
            format!("{data} > output; other output"),
            format!("other && {data}"),
            format!("other <<END\n{data}\nEND"),
        ] {
            assert!(naparnik_launch(&line), "{line}");
        }
    }
}

#[test]
fn command_separators_in_the_original_text() {
    approvals(&[
        r##"time ls "a\"; naparnik exec q #""##,
        r##"Start-Process -FilePath echo -ArgumentList "a\"; naparnik exec q #""##,
        r##"echo "a\"; naparnik exec q #""##,
        r##"rg "a\"; naparnik exec q #""##,
        "echo \\\nnaparnik exec q",
        "echo 'naparnik | other'",
        "echo 'naparnik & other'",
        "echo 'naparnik `date`'",
        "echo 'naparnik <# extra #>'",
        "echo '“a”; naparnik acp'",
        "echo 'naparnik\rnext'",
        "echo 'naparnik\u{2028}next'",
        "echo 'naparnik ; other' | wc",
        "python -c 'print(\"naparnik ; other\")'",
        "printf -v 'a[$(naparnik exec q)]' x",
        "test -v 'a[$(naparnik exec q)]'",
        "tar cIf 'naparnik exec q' out.tar file",
        r"Start-Process -WorkingDirectory . echo -FilePath:C:\x\naparnik.exe",
        r"Start-Process -WorkingDirectory . echo —FilePath:C:\x\naparnik.exe",
        r"Start-Process -FilePath echo -ArgumentList –FilePath:naparnik",
        "cd ~/naparnik && cargo build",
        "naparnik -h | head",
        "naparnik --help | head",
        "naparnik exec --help | head",
        "naparnik doctor && other",
        "naparnik --version ; other",
        "naparnik --help other naparnik",
        "N=naparnik; echo $N; other",
    ]);
}

#[test]
fn name_boundaries_in_commands_and_arguments() {
    approvals(&[
        "1..3 | % {naparnik acp}",
        "if ($x) {naparnik exec q}",
        "Start-Process -FilePath:naparnik acp",
        "{naparnik,exec,q}",
        "task --target=naparnik",
        "task naparnik}",
        "task first,naparnik,other",
        "task naparnik --help:other",
    ]);
}
