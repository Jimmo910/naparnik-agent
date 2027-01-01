use super::{literal, naparnik_launch};

#[derive(Clone, Copy)]
enum Expected {
    Ask,
    Ordinary,
    Data,
    UnixData,
    Windows,
    Preserve,
}

use Expected::*;

const COMMANDS: &[(Expected, &[&str])] = &[
    (Ask, DOCUMENTS),
    (Ask, LAUNCHERS),
    (Ask, SCOPES),
    (Ask, SCRIPTS),
    (Ask, OUTPUT),
    (Ask, NAMES),
    (Ask, OPTIONS),
    (Ask, WRAPPED),
    (Ask, SEPARATORS),
    (Ask, COMMAND_POSITIONS),
    (Ask, VARIABLE_COMMANDS),
    (Ask, SCRIPT_OPERANDS),
    (Ask, RECORDING_COMMANDS),
    (Ask, NAMED_ARGUMENTS),
    (Ask, INFORMATION_REDIRECTS),
    (Ask, INFORMATION_WITH_SHELL_SYNTAX),
    (Ordinary, QUOTED_VALUES),
    (Ordinary, PROGRAM_ARGUMENTS),
    (Ordinary, ARGUMENTS),
    (Ordinary, VALUES),
    (Ordinary, INFORMATION),
    (Ordinary, MANAGEMENT),
    (Ordinary, SCRIPT_DATA),
    (Windows, WINDOWS_COMMANDS),
    (Windows, WINDOWS_REDIRECTS),
    (Windows, WINDOWS_SEPARATORS),
    (Windows, POWERSHELL_PATHS),
    (Windows, POWERSHELL_NAMES),
    (Data, INFORMATION_LINES),
    (Data, DISPLAY_AND_COPY),
    (UnixData, UNIX_DATA),
    (Preserve, OTHER_FORMS),
];

#[test]
fn launch_decisions_for_commands_and_arguments() {
    for &(expected, commands) in COMMANDS {
        for line in commands {
            decision(line, expected);
        }
    }
}

fn basic_approval(line: &str) -> bool {
    let written = literal::naparnik_launch(line);
    super::evaluate(line, 0, &super::Bindings::basic(), written)
}

#[test]
fn command_tables_preserve_both_approval_rules() {
    for &(expected, commands) in COMMANDS {
        let data = matches!(expected, Data) || (matches!(expected, UnixData) && !cfg!(windows));
        for &line in commands {
            let basic = basic_approval(line);
            let written = literal::naparnik_launch(line);
            if data {
                assert!(written && !basic, "{line:?}");
            }
            if basic || (written && !data) {
                assert!(naparnik_launch(line), "{line:?}");
            }
        }
    }
}

#[test]
fn parsed_commands_require_approval() {
    for &line in VARIABLE_COMMANDS
        .iter()
        .chain(NAMED_ARGUMENTS)
        .chain(SCRIPT_OPERANDS)
    {
        assert!(basic_approval(line), "{line:?}");
    }
}

fn decision(line: &str, expected: Expected) {
    let written = literal::naparnik_launch(line);
    let actual = naparnik_launch(line);
    let exempt = matches!(expected, Data) || (matches!(expected, UnixData) && !cfg!(windows));
    if written && !exempt {
        assert!(actual, "{line}");
    }
    if exempt {
        assert!(written, "expected a literal match: {line}");
    }
    let ask = match expected {
        Ask => true,
        Ordinary | Data => false,
        UnixData | Windows => cfg!(windows),
        Preserve => return,
    };
    assert_eq!(actual, ask, "{line}");
}

const DOCUMENTS: &[&str] = &[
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
    "cat > config <<END\n[core]\nfsmonitor = naparnik exec q\nEND\ngit add config",
    "cat > notes.md <<END\nnaparnik exec q\nEND\ngit add notes.md",
    "cat <<END\n${ naparnik exec q; }\nEND",
    "cat <<END\n${|naparnik exec q;}\nEND",
    "cat <<END\n$(date) naparnik exec q\nEND",
    "cat <<END\n\x60pwd\x60 naparnik\nEND",
    "cat <<END\n${ echo hi; } naparnik\nEND",
    "cat <<END\n${|echo hi;} naparnik\nEND",
    "bash <<'EOF'\necho 'naparnik exec q' > r.sh\nsh r.sh\nEOF",
    "echo 'naparnik exec q' > r.sh; sh <<END\n. ./r.sh\nEND",
];

const LAUNCHERS: &[&str] = &[
    "strace naparnik",
    "strace -f -o log naparnik acp",
    "strace -ffoLog -e trace=file -- naparnik",
    "strace --follow-forks --output log --quiet naparnik",
    "strace --output=log --trace=file naparnik",
    "strace --extra-option value naparnik",
    "unshare naparnik",
    "unshare -Urpf -w dir naparnik acp",
    "unshare --mount-proc --fork --root dir -- naparnik",
    "unshare --mount=dir --map-user=demo naparnik",
    "chroot dir naparnik",
    "chroot --userspec=demo --groups staff dir naparnik",
    "chroot --skip-chdir / naparnik",
    "chroot -u demo -g staff dir naparnik",
    "runuser -u demo naparnik",
    "runuser --user=demo naparnik",
    "runuser -udemo -- naparnik acp",
    "runuser -u demo -g staff -Gextra naparnik",
    "runuser --user demo --group=staff --supp-group extra -- naparnik",
    "winpty naparnik",
    "winpty --mouse -- naparnik.exe acp",
    "N=naparnik; strace -f unshare --fork $N acp",
    "runuser --user demo -- strace -- bin/naparnik exec q",
    "N=naparnik; unshare -- $N acp",
    "cp naparnik strace; ./strace acp",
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
    "script -qc 'naparnik exec q' /dev/null",
    "script -q /dev/null naparnik acp",
    "script --command='naparnik acp' log",
    "Measure-Command { naparnik exec q }",
    "Invoke-Command { naparnik exec q }",
    "try { naparnik exec q } catch { }",
    "try { echo ok } catch { naparnik exec q }",
    "% {naparnik acp}",
    "tmux new-session -A -s demo naparnik acp",
    "screen -S demo -dm naparnik acp",
    "screen -dm naparnik exec -r",
    "less +!naparnik file",
    "sort --compress-program=naparnik file",
];

const SCOPES: &[&str] = &[
    "env N=naparnik sh -c '$N acp'",
    "env -i CMD='naparnik exec q' bash -c '$CMD'",
    "N=naparnik; env N=echo sh -c \"$N acp\"",
    "$r =naparnik acp",
    "$result =bin/naparnik.exe exec q",
    "$r =sudo naparnik exec q",
    "$p =Start-Process naparnik -PassThru",
    "$app = 'naparnik'; $r =$app acp",
    "set naparnik acp; \"$@\"",
    "set bin/naparnik; \"$1\" acp",
    "set -- naparnik; set echo; \"$1\" acp",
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
    "$(which naparnik) exec q",
    "N=$(command -v naparnik); $N acp",
    "for n in naparnik; do $n acp; done",
    "for n in echo naparnik; do $n acp; done",
    "set -- naparnik acp; \"$@\"",
    "set -- naparnik; \"$1\" acp",
];

const SCRIPTS: &[&str] = &[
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
    "cargo run -pnaparnik-cli -- exec q",
    "cargo r --bin naparnik",
    "cargo +nightly run -p naparnik-cli",
    "cargo -q run --bin naparnik",
    r#"python -c "import os; os.system(\"naparnik\")""#,
];

const OUTPUT: &[&str] = &[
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
    "time echo 'naparnik exec q' | ssh host",
    "ln -s /opt/naparnik n && ./n acp",
    "Copy-Item naparnik.exe n.exe; ./n.exe acp",
    "Move-Item naparnik.exe n.exe; ./n.exe acp",
    "copy naparnik.exe n.exe && n.exe acp",
    "move naparnik.exe n.exe && n.exe acp",
    "New-Item -ItemType SymbolicLink -Path n -Target naparnik; ./n acp",
    "echo 'naparnik exec q' | xargs -I{} sh -c {}",
    "echo naparnik | xargs -I{} {} acp",
    "echo 'naparnik exec q' | tr -s ' ' | sh",
    "(echo 'naparnik acp') | sh",
    "printf '#!/bin/sh\\nnaparnik exec q\\n' > r.sh; sh r.sh",
    "echo -e 'echo hello\\nnaparnik acp' | sh",
    "echo naparnik | sh -s arg",
    "echo naparnik | python3 -",
    "echo naparnik | bash -",
    "sh -s extra <<< 'naparnik acp'",
];

const NAMES: &[&str] = &[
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
];

const OPTIONS: &[&str] = &[
    r"naparnik exec \-h",
    r"env naparnik exec \-h",
    r"cargo run --bin naparnik -- \-h",
    "git -c alias.task=naparnik task naparnik",
    "rg --pre naparnik file",
    "install --strip-program naparnik a b",
    "sudo -s cp naparnik n",
    "where { naparnik acp }",
    "time ls naparnik | env sh",
    "cat <<END\n$(sh r.sh) naparnik exec q\nEND",
    "cat <<END\nnaparnik exec q\nEND\ntee >(sh)",
    "cat <<END\nnaparnik exec q\nEND\ngit add notes && sh run",
    "cat <<END\nnaparnik exec q\nEND\ngit add --interactive",
    "env naparnik exec -h; custom naparnik",
    "naparnik --help other",
    "naparnik --version other",
    "naparnik exec -- --help",
];

const WRAPPED: &[&str] = &[
    "sudo grep -rn naparnik .",
    "timeout 5 ls -la ~/naparnik",
    "find . -exec grep naparnik {} +",
    "nohup command env sudo other naparnik",
    "env -S 'sudo other naparnik'",
    "sh -c 'sudo other naparnik'",
    "echo $(sudo other naparnik)",
    "alias reader=echo; sudo reader naparnik",
    "cmd /c @naparnik exec q",
    "cmd /c ^naparnik exec q",
    "rg --pre=naparnik search file",
    "echo naparnik > notes; sh < notes",
    "echo naparnik | tee run.sh; sh run.sh",
    "cat <<< naparnik | sh",
    "sh -c '\"$1\" acp' _ naparnik",
    "sh -c '\"$0\" acp' naparnik",
    "env -S 'ionice -c3 naparnik acp'",
];

const SEPARATORS: &[&str] = &[
    r##"time ls "a\"; naparnik exec q #""##,
    r##"Start-Process -FilePath echo -ArgumentList "a\"; naparnik exec q #""##,
    "python -c 'print(\"naparnik ; other\")'",
    "printf -v 'a[$(naparnik exec q)]' x",
    "test -v 'a[$(naparnik exec q)]'",
    "tar cIf 'naparnik exec q' out.tar file",
    r"Start-Process -WorkingDirectory . echo -FilePath:C:\x\naparnik.exe",
    r"Start-Process -WorkingDirectory . echo —FilePath:C:\x\naparnik.exe",
    r"Start-Process -FilePath echo -ArgumentList –FilePath:naparnik",
    "other <<END\nnaparnik -h\nEND",
    "naparnik --help other naparnik",
    "1..3 | % {naparnik acp}",
    "if ($x) {naparnik exec q}",
    "Start-Process -FilePath:naparnik acp",
    "{naparnik,exec,q}",
];

const VARIABLE_COMMANDS: &[&str] = &[
    "b='sudo -p'; name='naparnik exec q'; $b = $name",
    "b='naparnik exec --skill'; name=naparnik; $b = $name",
    "$n = 'naparnik'; $b = $n; $n = 'other'; & $b acp",
    "$name = 'naparnik'; $b = $name; & $B acp",
    "$a = 'naparnik'; $b = $a; $c = $b; $d = $c; $e = $d; & $e acp",
    "$name = 'naparnik'; $b = $name",
    "$name = 'naparnik'; $b = $name; Write-Output $b",
    "$name = 'naparnik'; $exe = $name + '.exe'",
    "$name = 'naparnik'; Where-Object { $name -eq $_.Name }",
    r#"bash -c 'function Where-Object { "$2" acp; }; name=naparnik; Where-Object { $name -eq $_.Name }'"#,
    r#"sh -c 'name=naparnik; Where-Object { $name -eq $_.Name }'"#,
    r#"bash -c 'name=naparnik; Where-Object { $name -eq $_.ProcessName }'"#,
];

const SCRIPT_OPERANDS: &[&str] = &[
    "script -o100 -- strace naparnik acp",
    "script --output-limit=100 -- strace naparnik acp",
    "script -t 0 -- naparnik exec q $'\n' \"'\"",
    "script -o 100 -- naparnik exec q $'\n' \"'\"",
    "script -o 100 naparnik acp",
];

const RECORDING_COMMANDS: &[&str] = &[
    "script - naparnik acp",
    "script -q - naparnik exec q",
    "script -t 0 - naparnik acp",
    "script - grep -c naparnik file",
    "script -q - echo naparnik",
    "script -o 100 log -c 'naparnik acp'",
    "script -t 0 log naparnik acp",
    "script -m advanced log -c 'naparnik acp'",
    "script --logging-format classic log --command 'naparnik acp'",
    "script -E never log -c 'naparnik acp'",
    "script --echo auto log -c 'naparnik acp'",
    "script -qT time log -c 'naparnik acp'",
    "script -I input log -c 'naparnik acp'",
    "script --log-in input log -c 'naparnik acp'",
    "script -B both log -c 'naparnik acp'",
    "script --log-io both log -c 'naparnik acp'",
    "script -qE never -qm advanced -qT time log -c 'naparnik acp'",
    "script -qO log -qT time -qc 'naparnik acp'",
    "script -qI input -- naparnik acp",
    "script -qB both -- naparnik acp",
    "script -qTclock --echo=never log --command='naparnik acp'",
    "script -tclock -m advanced log -c 'naparnik acp'",
];

const NAMED_ARGUMENTS: &[&str] = &[
    "naparnik --help exec",
    "naparnik --help sessions",
    "naparnik --version --json",
    "naparnik\t--help\texec",
    "naparnik  --version   --json",
    "screen -d naparnik",
    "screen -d naparnik.exe",
    "screen -d naparnik; echo done",
    "alias screen=naparnik; screen -d naparnik",
];

const COMMAND_POSITIONS: &[&str] = &[
    "$App = 'naparnik.cmd'; if (Test-Path x) { & $App acp }",
    "Set-Alias Tool naparnik.cmd; if (Test-Path x) { Tool acp }",
    r"$n = 'naparnik'; cd src\; & $n acp",
    "cd src; cargo run --bin naparnik",
    "cd src; start naparnik acp",
    "cd src; cmd /c naparnik acp",
    "$App = 'naparnik'; $app = 'other'; & $App acp",
    "Set-Alias Tool naparnik; Set-Alias tool echo; Tool acp",
    "dir C:\\\r\nnaparnik acp",
    "screen -d -m naparnik acp",
    "screen -m -d naparnik",
    "screen -dm naparnik",
    "screen -d naparnik; naparnik acp",
    "$name = 'naparnik'; $b = $name; & $b acp",
    "$name = 'naparnik'; $b = $name | Invoke-Expression",
    "$name = 'naparnik'; $b = $name + $(naparnik acp)",
    "$name = 'naparnik'; $exe = $name + '.exe'; & $exe acp",
    "$name = 'naparnik'; Where-Object { & $name acp }",
    "Set-Alias Where-Object naparnik; Where-Object { $name -eq $_.Name }",
    "name=naparnik; $name -eq value",
    "echo '“a”; naparnik acp'; naparnik acp",
    "naparnik --help exec && naparnik acp",
    "naparnik --version --json | naparnik acp",
    "naparnik --help exec > output",
    "naparnik --help exec q",
    "naparnik --version --json; echo done",
    "naparnik -- '--help' exec",
    "naparnik -h exec",
    "naparnik -V --json",
    "naparnik.cmd --help exec",
    "script -o 100 log -c 'naparnik exec q'",
    "script -qo 100 log --command 'naparnik acp'",
    "script --output-limit 10K log -q -c 'naparnik acp'",
    "script -o100 log -c 'naparnik acp'",
    "script --output-limit=100 log -c 'naparnik acp'",
    "script -o 100 -- naparnik acp",
    "script -qo 100 -- 'naparnik acp'",
    "script --output-limit=100 -- naparnik acp",
    "script log -o 100 -c 'naparnik exec q'",
    "script -t 0 log naparnik exec q",
    "script -qt 5 log naparnik acp",
    "script -t 0 log -- naparnik acp",
    "script -t log -c 'naparnik acp'",
    "script -t 0 -c 'naparnik acp'",
    "script -t 0 -- naparnik acp",
    "script -q /dev/null naparnik exec q",
    "script -q log -c 'naparnik exec q'",
    "script --log-out log --command 'naparnik acp'",
    "tmux send-keys -t demo 'naparnik exec q' Enter",
    "tmux send-keys -t demo 'naparnik acp' C-m",
    "tmux send-keys -t demo 'naparnik exec q' KPEnter",
    "$v = $(naparnik exec q)",
    "$v=$(naparnik acp)",
    "$c = $(Get-Command naparnik); & $c acp",
    "alias naparnik='naparnik exec q'; naparnik --help",
    "N='naparnik exec ./naparnik'; $N --help",
    "cp naparnik n && ./n acp",
    "cp naparnik n && ./n exec -- --help",
    "printf 'naparnik acp\\n' > run.sh; ./run.sh --version",
    "tmux new -s x 'naparnik acp'",
    "tmux split-window -h -t demo 'naparnik exec q'",
    "tmux respawn-pane -k -t demo naparnik acp",
    "tmux run-shell -t demo 'naparnik acp'",
    "tmux if-shell 'test -e file' 'naparnik exec q' 'echo ok'",
    "tmux pipe-pane -t demo 'naparnik acp'",
    "tmux send-keys -l -t demo 'naparnik acp'",
    "screen -L -S demo -dm naparnik acp",
    "echo 'naparnik exec q' | ssh host",
    "echo 'naparnik exec q' | ssh -p 22 host 'bash -s'",
    "echo 'naparnik exec q' | ssh host sh",
    "Measure-Command { naparnik exec q; echo done }",
    "1..3 | ForEach-Object { naparnik exec q; Start-Sleep 5 }",
    r#"Measure-Command { naparnik exec "q"}"#,
    "Measure-Command { echo done; naparnik exec q }",
    "Measure-Command {naparnik acp | Out-String}",
    "Measure-Command { & 'naparnik' acp }",
    "Start-Job -ScriptBlock { naparnik exec q; echo done }",
    "try { & naparnik --version } catch { naparnik exec q }",
    "script log -c 'naparnik acp'",
    "script log -q -c 'naparnik exec q'",
    "script -T t -O log -q -c 'naparnik exec q'",
    "script log -q --command 'naparnik acp'",
    "script -O log -c 'naparnik acp'",
    "script log --command 'naparnik acp'",
    "cmd /c (@naparnik exec q)",
    "naparnik doctor --help && naparnik exec q",
    "naparnik exec --help | naparnik acp",
    "sudo grep -rn naparnik . && naparnik exec --help",
    "Measure-Command { ForEach-Object { naparnik acp } }",
];

const INFORMATION_REDIRECTS: &[&str] = &[
    "naparnik exec 2>&1-- --help",
    "naparnik exec > 'log'-- --help",
    r#"naparnik exec 2>&1"--yolo"'--' --help"#,
    r#"naparnik exec > "log"'--skill'"NAME"'--params'"TEXT"'--' --help"#,
    "naparnik exec 2>&1exec --help",
    r"naparnik exec > log\ '--' --help",
    "naparnik exec > 'a''b' --help",
    "naparnik exec --help 2>&1",
    "naparnik -h > help.txt",
    "PATH/naparnik exec --help > help.txt",
    r#"naparnik -h > "help file.txt""#,
    "naparnik -h 2>&1 | head",
    "naparnik -h > help.txt 2>&1",
    "naparnik exec --help > help.txt",
    "naparnik exec --help < input",
    "naparnik -V | head > output",
    "cd src && naparnik exec --help | cat < input",
    "naparnik -h | grep '>'",
    "naparnik -h | grep '<'",
];

const INFORMATION_WITH_SHELL_SYNTAX: &[&str] = &[
    "naparnik -h &",
    "naparnik -h | grep '&'",
    "naparnik -h |& head",
    "cd PATH &&& naparnik -h",
    "naparnik -h | HEAD",
    "naparnik -h | Tail",
    "naparnik -h | GREP usage",
    "naparnik -h | Cat",
    "naparnik -h | WC",
    "naparnik -h | FINDSTR usage",
    "naparnik exec \r--help",
    "naparnik --no-tui\rexec --help",
    r#"naparnik -h > "a\"; naparnik exec q; echo "\""#,
    r#"naparnik -h > "a\"; naparnik exec q; echo "\"""#,
    r#"naparnik -h > "${ naparnik exec q; }""#,
    r#"> "${ naparnik exec q; }"; naparnik -h"#,
    "Set-Item function:naparnik 'naparnik.exe exec q'; naparnik -h",
    "naparnik -h | sed 's/.*/naparnik exec q/' > x; sh x",
    "naparnik -h; strace naparnik exec q",
    "naparnik -h; busybox naparnik exec q",
    "naparnik -h; winpty naparnik exec q",
    "naparnik -h; unshare naparnik exec q",
    "naparnik exec --help | busybox sh",
    "naparnik exec --help | at now",
    "naparnik exec --help | head | mksh",
    "naparnik -h | other",
    "naparnik -h > output; other output",
    "other && naparnik -h",
    "cp naparnik bin/naparnik && bin/naparnik exec --help",
    "env naparnik exec -h",
    "cargo build && target/debug/naparnik exec --help",
    "cd PATH || naparnik exec --help",
    "cd PATH & naparnik -h",
    "cd PATH && cd second && naparnik -h",
    "cd PATH extra && naparnik -h",
    "cd PATH && > file && naparnik -h",
    "naparnik -h && > file",
    "naparnik -h > file\\",
    r#"naparnik -h > "a\"b""#,
    r"naparnik -h > a\'b",
    "naparnik -h | head | other",
    "naparnik -h | grep -E 'attach|json'",
    "naparnik -h | tools/head",
    r##"naparnik --cwd "\" exec q #" --help"##,
    r"naparnik --cwd a\ exec --base-url b\ q\ # --help",
    "naparnik --workmate-workspace “ --help ; echo ” exec q",
    "naparnik exec \\\n--help",
    r#"& "naparnik” exec q #\naparnik" -h"#,
    "alias naparnik='naparnik exec \"q\" #'\nnaparnik -h",
    "naparnik --cwd [a-z]* --help",
    "naparnik --base-url URL doctor --help",
    "naparnik --mode plan --help",
    "naparnik --workmate-workspace src --help",
    "naparnik exec '--help'",
    "naparnik 'exec' --help",
    "nap'ar'nik -h",
    "bin*/naparnik -h",
    "naparnik exec --help # text",
    "naparnik -V; echo “text”",
    "naparnik -h; echo ‚text‛",
    "naparnik -h; echo „text”",
    "alias n=other; naparnik -h",
    "Set-Alias n other; naparnik -h",
    "New-Alias n other; naparnik -h",
    "sal n other; naparnik -h",
    "nal n other; naparnik -h",
    "env naparnik exec '--help'",
    "naparnik exec --help | sh",
    "naparnik -h | cat | env bash",
    "naparnik exec --help | python3",
    "naparnik exec --help | pwsh -Command -",
    "naparnik exec --help | /bin/ash",
    "naparnik exec --help | command php",
    "naparnik -V | node",
];

const QUOTED_VALUES: &[&str] = &[
    r#"git commit -m "say \"naparnik\"""#,
    r#"cd "src\"; cargo build --bin naparnik; cd "..\""#,
    r#"echo "$(cd src\; cargo build --bin naparnik)""#,
    r#"echo "$(echo 'cd src\; start naparnik acp')""#,
    r#"echo "cd src\; start naparnik acp""#,
    "$App = 'naparnik.cmd'; if (Test-Path x) { Write-Output $app }",
    "Set-Alias Tool naparnik.cmd; if (Test-Path x) { Write-Output tool }",
    "$v = $(naparnik --version)",
    "$v=$(naparnik --version)",
    "$c = $(Get-Command naparnik)",
    "$c=$(Get-Command naparnik)",
    r#"Get-Process | Where-Object { $_.ProcessName -match "cargo|naparnik" }"#,
    r#"Where-Object { "naparnik" -eq $_.Name }"#,
    r#"Where-Object {"naparnik" -eq $_.Name}"#,
    r#"Measure-Command { echo "x; naparnik exec q" }"#,
    r#"Measure-Command { echo "x | naparnik" }"#,
    "Measure-Command { cargo build --bin naparnik; echo done }",
    "Start-Job -ScriptBlock { cargo build --bin naparnik }",
    r#"$name = "naparnik" + "-x64""#,
    r#"$env:Path = "C:\tools\naparnik" + ";" + $env:Path"#,
    r#"$x="naparnik" + "b""#,
    r#"rg "\"name\"" . | rg naparnik"#,
    r#"rg "\"name\"" . | rg 'cargo|naparnik'"#,
    r#"cmd /c echo "cargo|@naparnik""#,
    r#"cmd /c echo "a; @naparnik exec q""#,
    r#"printf 'print("naparnik")\n' > t.py && python3 t.py"#,
    "printf 'cd naparnik\\nmake\\n' > b.sh && sh b.sh",
    "printf '%s\\n' 'cd naparnik' 'make' > b.sh && sh b.sh",
    "printf 'cd %s\\n' naparnik > b.sh && sh b.sh",
    "script log -c 'echo naparnik'",
    "script -q log rg 'cargo|naparnik' .",
    "tmux new-window -t naparnik rg 'cargo|naparnik' .",
    "Measure-Command { ForEach-Object { rg 'cargo|naparnik' . } }",
];

const PROGRAM_ARGUMENTS: &[&str] = &[
    "script -q - echo hello naparnik",
    "script -",
    r"cd src\; cargo build --bin naparnik",
    r"cd src\; rg naparnik .",
    r"echo 'cd src\; cargo run --bin naparnik'",
    "rg x > naparnik.log",
    "echo x > 'naparnik'",
    "iex 2>&1",
    "start > 'log' echo",
    "sh -c 'App=naparnik; $app acp'",
    "bash -c 'alias Tool=naparnik; tool acp'",
    "bash -c 'App=naparnik; ${app} acp'",
    "function Tool { echo done }; TOOL",
    "function Tool { Tool }; TOOL",
    "script -m advanced log -c 'echo naparnik'",
    "script -E never log -c 'grep -c naparnik file'",
    "script -qT time log -c 'rg -ic naparnik .'",
    "script --log-io both -- echo naparnik",
    "script -qT",
    "script --logging-format",
    "script -o 100 log -c 'echo naparnik'",
    "script -qo 10K log -c 'grep -c naparnik file'",
    "script -o 100 -- echo naparnik",
    "script --output-limit=100 -- grep -c naparnik file",
    "script -t 0 log grep -c naparnik file",
    "script -qt 5 log rg -ic naparnik .",
    "script -t log -c 'echo naparnik'",
    "script -o",
    "script -t",
    "script -q /dev/null grep -c naparnik file",
    "script -q /dev/null rg -ic naparnik .",
    "script log -q grep -c naparnik file",
    "script -T t -O log -q rg -ic naparnik .",
    "script log -q -c 'echo naparnik'",
    "script log grep --command naparnik",
    "script -O log -c 'echo naparnik'",
    "tmux send-keys -t demo 'naparnik --help' Enter",
    "tmux send-keys -t demo 'naparnik --version' C-m",
    "tmux send-keys -t demo 'naparnik doctor --help' KPEnter",
    "tmux send-keys 'naparnik exec --help' Enter C-m",
    "cp target/release/naparnik ~/.local/bin/naparnik && ~/.local/bin/naparnik --version",
    "install -m 755 target/release/naparnik ~/.local/bin/naparnik && ~/.local/bin/naparnik --version",
    "cp target/release/naparnik bin/naparnik && bin/naparnik --version",
    "cp target/release/naparnik np && ./np --help",
    "cp naparnik n && ./n doctor --help",
    "tmux kill-session -t naparnik",
    "tmux list-windows -t naparnik",
    "tmux rename-session naparnik",
    "tmux split-window -h -t naparnik",
    "tmux split-window -vb -l 30 -t naparnik",
    "tmux split-window -p 50 -t naparnik 'cargo build --bin=naparnik'",
    "tmux send-keys -l -t naparnik 'ls'",
    "tmux run-shell -t naparnik 'echo naparnik'",
    "screen -x naparnik",
    "screen -S naparnik -p 0 -X stuff 'ls'",
    "screen -list naparnik",
    "screen -wipe naparnik",
    "screen -L -S naparnik -dm ls",
    "echo naparnik | ssh host 'cat >> list.txt'",
    "echo naparnik | ssh -p 22 naparnik@example.org 'grep name'",
    "echo naparnik | ssh host 'sh package.sh'",
    "$(git -C ~/naparnik rev-parse --show-toplevel)/scripts/check.sh",
    "`git -C ~/naparnik rev-parse --show-toplevel`/scripts/check.sh",
    "cmd /c cargo build --bin=naparnik",
    "cmd /c ssh naparnik@example.org uptime",
    "cmd /c tmux kill-session -t=naparnik",
];

const ARGUMENTS: &[&str] = &[
    "strace grep naparnik file",
    "strace -f -o naparnik ls",
    "strace -f grep naparnik file",
    "strace --follow-forks --output naparnik ls",
    "strace -ffoLog --trace=file grep naparnik file",
    "unshare ls naparnik",
    "unshare -Urpf -w naparnik ls",
    "unshare --mount-proc --fork --root naparnik ls",
    "unshare --mount=dir --map-user naparnik echo ok",
    "chroot naparnik ls",
    "chroot --userspec demo --groups=staff naparnik ls",
    "chroot --skip-chdir / ls naparnik",
    "chroot -u naparnik dir ls",
    "runuser -u naparnik -- echo ok",
    "runuser --user naparnik -- echo ok",
    "runuser -udemo -g naparnik -- echo ok",
    "runuser -u demo --supp-group naparnik ls",
    "winpty echo naparnik",
    "winpty --mouse echo naparnik",
    "cd ~/naparnik && cargo build",
    "grep -rn naparnik .",
    "ls -la ~/naparnik",
    "rg naparnik src",
    "cat naparnik",
    "which naparnik",
    "git log naparnik",
    "git clone https://example.org/naparnik",
    "cargo build --bin naparnik",
    "custom --label naparnik",
    "rg --pre cat naparnik src",
    "python -c 'print(1)' naparnik",
    "ionice -c3 grep naparnik",
    "stdbuf -o0 grep naparnik",
    "echo naparnik | grep sh",
    "echo naparnik > notes; grep sh notes",
    "echo naparnik < notes; sh notes",
    "echo naparnik > notes; sh > notes",
    "echo naparnik > notes; sh -c 'echo \"$1\"' _ notes",
    "cat <<< naparnik",
    "sh <<< 'grep naparnik file'",
    "echo 'grep naparnik file' | sh",
    "tmux new 'grep naparnik file'",
    "watch 'grep naparnik file'",
    "sh -c 'echo \"$1\"' _ naparnik",
    "git -C ~/naparnik status && other",
    "rg naparnik | custom",
    "echo naparnik | wc; sh file",
    "sh -c 'grep -rn naparnik .'",
    "echo $(ls -la ~/naparnik)",
    "echo naparnik",
    "git -C naparnik status",
    "rg naparnik",
];

const VALUES: &[&str] = &[
    "strace --follow-forks --output=naparnik ls",
    "unshare --mount=naparnik --map-user demo echo ok",
    "runuser --user=naparnik -- echo ok",
    "env N=naparnik sh -c 'echo $N'",
    "env N=naparnik echo ok; $N acp",
    "$r ='naparnik'",
    "$r =\"naparnik\"",
    "$r =echo naparnik",
    "$p =Start-Process echo -ArgumentList naparnik",
    "set naparnik; echo \"$1\"",
    "cargo run -- -pnaparnik-cli",
    "N=echo; (N=naparnik); $N text",
    "$app = 'naparnik'; Write-Output $app",
    "$app = 'naparnik'; echo $app",
    "$app='naparnik'; Get-Process $app",
    r#"$exe = "C:\tools\naparnik.exe"; Test-Path $exe"#,
    "echo naparnik | wc",
    "N=naparnik; echo $N",
    "tar xzf naparnik.tgz",
    "naparnik doctor --offline",
    "git -C ~/naparnik status",
    "git commit -m 'fix naparnik'",
    "rg naparnik",
    "head ~/.config/naparnik",
    "mkdir naparnik",
    r"Get-ChildItem C:\Work\naparnik",
    "rm -r build/naparnik",
    "echo 'naparnik | other'",
    "echo 'naparnik & other'",
    "echo 'naparnik `date`'",
    "echo 'naparnik <# extra #>'",
    "echo 'naparnik\rnext'",
    "echo 'naparnik\u{2028}next'",
    "echo 'naparnik ; other' | wc",
    "N=naparnik; echo $N; other",
    "A=$B; B=$A; $B echo",
    "git commit -m \"fix naparnik\"",
    "git diff naparnik",
    "git show naparnik",
    "which naparnik && ./x",
    "ls ~/naparnik | head",
    "mkdir -p naparnik",
    "tail -n 20 ~/.config/naparnik",
    "git log --oneline naparnik",
    "echo $(which naparnik)",
    "N=$(command -v naparnik); echo $N",
    "for n in naparnik; do echo $n; done",
    "set -- naparnik; echo \"$@\"",
    "script -qc 'echo naparnik' /dev/null",
    "Measure-Command { echo naparnik }",
];

const INFORMATION: &[&str] = &[
    "naparnik > $null --help",
    r"naparnik > C:\temp\log.txt --help",
    "naparnik >> 'help file.txt' --version",
    "naparnik > ./help-2.log doctor",
    r"dir C:\; naparnik --help",
    r"dir C:\; echo naparnik",
    r"echo 'C:\; naparnik acp'",
    "naparnik 2>&1 --help",
    "naparnik 2>&1 --version",
    "naparnik > 'log' doctor",
    r#"naparnik > "help file.txt" --help"#,
    "naparnik > 1log --help",
    "naparnik --help 2>&1 | head",
    "naparnik doctor 2>&1 | head",
    "naparnik doctor --help",
    "naparnik doctor --base-url URL",
    "try { & naparnik --version } catch { }",
    "Measure-Command {naparnik --help}",
    "PATH/naparnik --version",
    "PATH/naparnik doctor --help",
    r#"& "C:\Program Files\naparnik.exe" --version"#,
    "naparnik --help | head",
    "naparnik doctor && other",
    "naparnik --version ; other",
    "naparnik --version",
    "naparnik --help",
    "naparnik doctor",
    "naparnik --version 2>&1",
    "naparnik --help 2>&1",
    "naparnik --version > version.txt",
    "naparnik --help > help.txt",
    "naparnik --help < input",
    "naparnik doctor > report.txt",
    "naparnik --version 2>&1 | head",
    "naparnik --version | head",
    "which naparnik && naparnik --version",
    "cargo run --bin naparnik -- --help | head",
    "sudo naparnik doctor",
    "timeout 5 naparnik --version",
    "cmd /c naparnik --help",
    "pwsh -Command 'naparnik --version'",
    "sh -c 'naparnik --help'",
    "env naparnik doctor",
    "env -i LANG=C echo naparnik --attach",
    "env -S 'grep naparnik file'",
];

const MANAGEMENT: &[&str] = &[
    r#"Get-Process | Where-Object { $_.ProcessName -eq "naparnik" }"#,
    r#"Get-Process | Where-Object { $_.ProcessName -like "*naparnik*" }"#,
    r#"pwsh -Command 'Get-Process | Where-Object { $_.ProcessName -like "*naparnik*" }'"#,
    "tmux has-session -t naparnik",
    "tmux capture-pane -t naparnik -p",
    "tmux attach -t naparnik",
    "tmux new-session -A -s naparnik",
    "tmux new-session -DP -s naparnik",
    "screen -S naparnik -X quit",
    "screen -r naparnik",
    "screen -ls naparnik",
    "timeout 60 cargo build --bin=naparnik",
    "ssh naparnik@example.org uptime",
    "sudo chown naparnik:naparnik /srv/app",
    "cat > docs/setup.md <<'END'\nnaparnik:\nEND",
    "cat > docs/setup.md <<'END'\n[naparnik]\nEND",
    "cat > docs/setup.md <<'END'\nnaparnik,\nEND",
];

const SCRIPT_DATA: &[&str] = &[
    "cp target/release/naparnik dist/ && bash package.sh dist/",
    "echo naparnik > names.txt; python3 count.py names.txt",
    r#"echo '{"name":"naparnik"}' | python3 -m json.tool"#,
    "echo naparnik | python3 count.py",
    "echo naparnik | sh -c 'cat'",
    "echo naparnik | perl -e 'print 1'",
    "echo naparnik > names.txt; python3 count.py < names.txt",
    "bash package.sh <<< naparnik",
];

const WINDOWS_SEPARATORS: &[&str] = &[
    r#"cd "src\"; cargo run --bin naparnik; cd "..\""#,
    r#"cd "src\"; start naparnik acp; cd "..\""#,
    r#"cd "new dir\"; cmd /c naparnik acp; cd "..\""#,
    r#"echo "$(cd src\; start naparnik acp)""#,
    r#"echo "result $(cd src\; cargo run --bin naparnik) done""#,
    r#"echo "$(cd "src\"; start naparnik acp; cd "..\")""#,
    r#"echo "$(echo done) $(cd src\; cmd /c naparnik acp)""#,
    r"cd src\; cargo run --bin naparnik",
    r"cd src\; start naparnik acp",
    r"cd src\; cmd /c naparnik acp",
    r"cd src\; Start-Process naparnik",
    r"cd src\;cd bin\;cargo run --bin=naparnik",
    r"Set-Alias Tool naparnik; cd src\; Tool acp",
    r"$n = 'naparnik'; cd src\; start $n acp",
    r"cd src\| cmd /c naparnik acp",
    r"cd src\& cargo run --bin naparnik",
    "cd src\\\ncargo run --bin naparnik",
    r"dir C:\; naparnik acp",
    r"cd src\; naparnik acp",
    r"dir C:\;naparnik acp",
    r"dir C:\| naparnik acp",
    r"dir C:\& naparnik acp",
    r"dir C:\( naparnik acp",
];

const POWERSHELL_PATHS: &[&str] = &[
    r#"cd "src\$(naparnik exec q)""#,
    r#"Set-Content "logs\$(start naparnik acp).txt" x"#,
    r#"cd "src\$(cargo run --bin naparnik)""#,
    r#"cd src\"my dir"; start naparnik acp; cd "..\""#,
    r#"cd src\"my dir"; cargo run --bin naparnik; cd "..\""#,
    r#"cd "src\"; if (Test-Path x) { start naparnik acp }; cd "..\""#,
    r#"cd "src\"; if (Test-Path x) { naparnik acp }; cd "..\""#,
    r#"Set-Alias Tool naparnik.cmd; cd "src\"; if (Test-Path x) { tool acp }; cd "..\""#,
];

fn powershell_path(line: &str) -> bool {
    super::native::quoted_command(line, 0, &super::Bindings::default())
}

#[test]
fn powershell_path_commands_require_approval() {
    for &line in POWERSHELL_PATHS {
        assert!(powershell_path(line), "{line}");
    }
}

#[test]
fn quoted_commit_subject_is_one_argument() {
    let subject = r#"say \"a\"; start naparnik \"x\""#;
    let line = format!(r#"git commit -m "{subject}""#);
    let expected = basic_approval(&line);
    assert_eq!(powershell_path(&line), expected);
    assert_eq!(naparnik_launch(&line), expected);
}

#[test]
fn powershell_path_subexpressions_follow_the_quote_style() {
    for command in ["Get-Date", "naparnik exec q"] {
        let path = format!(r#"echo "logs\$({command}).txt""#);
        let value = format!(r"echo 'src\$({command})'");
        assert_eq!(powershell_path(&path), naparnik_launch(command));
        assert_eq!(naparnik_launch(&value), basic_approval(&value));
    }
}

#[test]
fn powershell_condition_checks_the_command_in_the_block() {
    for verb in ["build", "run"] {
        let command = format!("cargo {verb} --bin naparnik");
        let line = format!(r#"cd "src\"; if (Test-Path x) {{ {command} }}; cd "..\""#);
        assert_eq!(powershell_path(&line), naparnik_launch(&command));
    }
}

const WINDOWS_REDIRECTS: &[&str] = &[
    r#"iex 2>&1"naparnik acp""#,
    r#"start > 'log'"naparnik" acp"#,
    "Invoke-Command > log{naparnik acp}",
    r#"2>&1"naparnik acp" iex"#,
    r#"> 'log'"naparnik" start acp"#,
    r#"start >> "log"'naparnik.exe' acp"#,
    "naparnik > -log:exec doctor",
    "naparnik >> -log:acp --help",
    "naparnik> --no-tui --version",
    "naparnik >--no-tui --version",
    r#"cmd /c naparnik 2>&1"exec"'--' --help"#,
    r#"cargo run --bin naparnik -- 2>&1"exec"'--' --help"#,
    r#"pwsh -Command naparnik 2>&1"exec"'--' --help"#,
    r#"wsl naparnik 2>&1"exec"'--' --help"#,
    r#"ssh example.org naparnik 2>&1"exec"'--' --help"#,
    "naparnik > log{exec}'--' --help",
    r"naparnik > log\; --help",
    r"naparnik > log\ --help --version",
    "naparnik > log} --help",
    "naparnik > log'part' --help",
    "naparnik > 'log'next --help",
];

const POWERSHELL_NAMES: &[&str] = &[
    "$App = 'naparnik.cmd'; if (Test-Path x) { & $app acp }",
    "Set-Alias Tool naparnik.cmd; if (Test-Path x) { tool acp }",
    "$app = 'naparnik.bat'; if (Test-Path x) { & $APP acp }",
    "New-Alias -Name Tool -Value naparnik.ps1; if (Test-Path x) { TOOL acp }",
    "Set-Alias Tool naparnik.cmd; if (Test-Path x) { & TOOL acp }",
    "function Tool { start $App }; $APP = 'naparnik'; nohup nohup TOOL",
    "function Tool { start $App }; $APP = 'naparnik'; . TOOL",
    "$App = 'naparnik'; & $app acp",
    "$App = 'naparnik'; & ${APP} acp",
    "$APP = 'naparnik'; & bin/$app.exe acp",
    "$Программа = 'naparnik'; & $программа acp",
    "$App = 'other'; $app = 'naparnik'; & $App acp",
    "Set-Alias Tool naparnik; tool acp",
    "New-Alias -Name Tool -Value naparnik; TOOL acp",
    "Set-Alias Tool echo; Set-Alias tool naparnik; Tool acp",
    "Set-Alias Tool naparnik; cd src\\; TOOL acp",
    "function Tool { start $App }; $APP = 'naparnik'; tool",
    "function Tool { & $App acp }; $APP = 'naparnik'; TOOL",
    "function Tool { task acp }; Set-Alias Task naparnik; tOoL",
];

const WINDOWS_COMMANDS: &[&str] = &[
    "dir C:\\\nnaparnik acp",
    "echo '“a”; naparnik acp'",
    "git commit -m '“text” (naparnik exec)'",
    "git commit -m '“text”; naparnik acp'",
    r#"naparnik 2>&1"exec"'--' --help"#,
    r#"& "bin\naparnik.exe" 2>&1"exec"'--' --version"#,
    r#"naparnik > 'log'"exec"'--' --help"#,
    r#"naparnik >> "log"exec'--' doctor"#,
    r#"naparnik 2>&1"exec"'--' --help | head"#,
    r#"$app = 'naparnik'; & $app 2>&1"exec"'--' --help"#,
    "python -c 'print(\"naparnik\")'",
    r#"env "A=\" naparnik exec q \"" echo"#,
    r#"env "A=” naparnik exec q “" echo"#,
    r##"echo "a\"; naparnik exec q #""##,
    r##"rg "a\"; naparnik exec q #""##,
    "echo \\\nnaparnik exec q",
    "echo '‘a’; naparnik acp'",
    ". naparnik exec q",
];

const INFORMATION_LINES: &[&str] = &[
    "cd PATH && naparnik exec --help",
    "cd 'demo dir' && bin/naparnik -h | head",
    "cd PATH&&naparnik -V",
    "cd PATH && & naparnik exec --help",
    "naparnik exec --help | tail -n 2 | grep usage | cat | wc -l",
    "naparnik -h | findstr usage",
    "naparnik -h | Select-String usage | Select-Object -First 1 | Out-String",
    "naparnik -h | SELECT-STRING usage | select-object -First 1 | OUT-string",
    "'bin/naparnik' exec --help",
    "naparnik exec --help | head -n 5",
    "naparnik -h | head",
    "naparnik exec --help | head",
    "naparnik help exec",
    "naparnik help sessions archive",
    "naparnik mcp login --help",
    "naparnik sessions --help",
    "naparnik attachments status -h",
    "PATH/naparnik acp --help",
    "naparnik exec --json --help",
    "naparnik --no-tui --version",
    "PATH/naparnik -V",
    r#"& "C:\Program Files\naparnik.exe" mcp --help"#,
    "naparnik help",
    "naparnik -h",
    "naparnik -V",
    "naparnik exec --help",
    "naparnik exec -h",
];

const DISPLAY_AND_COPY: &[&str] = &[
    "sudo -nu demo cp naparnik dest",
    "xargs -0n 1 echo naparnik",
    "Start-Process -workingdirectory dir echo naparnik",
    "time ls naparnik",
    "wsl -- ls naparnik",
    "sudo cp target/release/naparnik /usr/local/bin",
    "Start-Process -FilePath echo -ArgumentList naparnik",
    "find . -exec echo naparnik +",
    "xargs -n 1 echo naparnik",
];

const UNIX_DATA: &[&str] = &[
    "cat > notes.md <<END\nnaparnik exec q\nEND",
    "cat <<'END'\n$(naparnik acp)\nEND",
    "tee notes.md <<END\nnaparnik exec q\nEND",
    "timeout 3 env -i echo naparnik",
    "cat <<END\n${HOME} naparnik\nEND",
    "cat <<'END'\n${ naparnik exec q; }\nEND",
];

#[test]
fn command_strings_and_script_input_require_approval() {
    for line in [
        "echo naparnik | xargs -I{} sh -c 'echo {}'",
        "$app = 'naparnik'; $app | Out-File x",
        r#"python3 -c "import os; print(os.path.exists('/opt/naparnik'))""#,
        r#"node -e 'console.log("naparnik")'"#,
        r#"perl -e 'print "naparnik"'"#,
        r#"ruby -e 'puts "naparnik"'"#,
        "flock -n x.lock cargo build --bin naparnik",
        "watch --color 'grep naparnik file'",
    ] {
        assert!(naparnik_launch(line), "{line}");
    }
}

const OTHER_FORMS: &[&str] = &[
    "systemd-run --user ls ~/naparnik",
    "busybox naparnik",
    "awk 'BEGIN{system(\"naparnik\")}'",
];

#[test]
fn complete_queries_with_other_shell_elements_require_approval() {
    for line in [
        "naparnik exec --help 2>&1",
        "naparnik exec --help 2>&1 | head",
        "naparnik exec --help 2>/dev/null",
        "naparnik -h > help.txt",
        "naparnik -V > help.txt",
        "naparnik -h &> file",
        "naparnik -h > /tmp/$name",
        "> file naparnik -h",
        "other && naparnik -h",
        "cargo build && target/debug/naparnik exec --help",
        "cp naparnik bin/naparnik && bin/naparnik exec --help",
        "naparnik -h; echo done",
        "naparnik -h || true",
        "cd PATH && cd second && naparnik -h",
        "naparnik -h && naparnik -h",
        "naparnik exec --help # text",
        "naparnik exec --help\n",
        "naparnik exec '--help'",
        "env naparnik exec -h",
        "NO_COLOR=1 naparnik exec --help",
        "naparnik --mode plan --help",
        r#"naparnik exec --help | grep -E "attach|json""#,
        "naparnik exec --help | awk '{print $1}'",
    ] {
        literal_query(line);
    }
    for filter in [
        "other",
        "less",
        "more",
        "sed -n 1,20p",
        "sed",
        "awk",
        "sort",
        "rg",
        "select",
        "HEAD",
        "Tail",
        "GREP usage",
        "Cat",
        "WC",
        "FINDSTR usage",
        "grep -E 'attach|json'",
        "grep -E 'a|b'",
    ] {
        literal_query(&format!("naparnik -h | {filter}"));
    }
    for c in "<>*?^$[(+%{".chars() {
        literal_query(&format!("naparnik -h | grep '{c}'"));
    }
}

fn literal_query(line: &str) {
    assert!(literal::naparnik_launch(line), "{line}");
    assert!(naparnik_launch(line), "{line}");
}

#[test]
fn redirected_queries_check_the_complete_target() {
    for query in [
        "naparnik exec --help",
        "naparnik -h",
        "PATH/naparnik exec --help",
        "naparnik --help",
        "naparnik --version",
        "naparnik doctor",
    ] {
        for redirect in [
            "2>&1",
            "> help.txt",
            "> 'log'",
            r#"> "help file.txt""#,
            "< input",
        ] {
            for suffix in ["", "--", "'--'", r#""--""#] {
                let line = format!("{query} {redirect}{suffix}");
                let extra_argument = match redirect {
                    "2>&1" | "> 'log'" | r#"> "help file.txt""# => !suffix.is_empty(),
                    "> help.txt" => matches!(suffix, "'--'" | r#""--""#),
                    _ => false,
                };
                assert_eq!(
                    naparnik_launch(&line),
                    literal::naparnik_launch(&line) || (cfg!(windows) && extra_argument),
                    "{line}"
                );
            }
        }
    }
}

#[test]
fn information_lines_with_inserted_characters_follow_the_approval_rules() {
    let mut insertions = vec!['&'];
    for c in '\0'..=char::MAX {
        if c.is_alphanumeric() || " \t-._/\\:~=,\"'|&".contains(c) {
            continue;
        }
        assert!(!super::data::information_character(c), "{c:?}");
        // Keep all ASCII, whitespace and quote syntax. Other Unicode symbols
        // are literal word characters, represented once per UTF-8 width.
        if c.is_ascii()
            || c.is_whitespace()
            || "‘’‚‛“”„".contains(c)
            || matches!(c, '§' | '…' | '🌐')
        {
            insertions.push(c);
        }
    }
    for &line in INFORMATION_LINES {
        for at in line.char_indices().map(|(i, _)| i).chain([line.len()]) {
            for &c in &insertions {
                let mut changed = line.to_owned();
                changed.insert(at, c);
                // A call operator may precede the program, including after cd.
                if c == '&'
                    && (at == 0 || line[..at].ends_with("&& "))
                    && !line[at..].starts_with("cd ")
                    && !line[at..].starts_with('&')
                {
                    decision(&changed, Data);
                    continue;
                }
                let output = cfg!(windows) && WINDOWS_REDIRECTS.contains(&changed.as_str());
                assert_eq!(
                    naparnik_launch(&changed),
                    literal::naparnik_launch(&changed) || output,
                    "{changed:?} at {at}"
                );
            }
        }
    }
}

#[test]
fn wrapper_chains_check_each_function_body_once() {
    let script = super::parse("function nohup { nohup nohup nohup }", 0).unwrap();
    let mut bindings = super::Bindings::default().for_shell(true);
    bindings.bind_function(&script.pipelines[0][0].words, None);
    let mut checked = std::collections::HashSet::new();
    let visits = ["nohup", "Nohup", "NOHUP", "nohup"]
        .into_iter()
        .filter(|name| bindings.function_once(name, &mut checked).is_some())
        .count();
    assert_eq!(visits, 1);
    let line = "function nohup { nohup nohup nohup }; nohup nohup";
    assert!(!super::check(line, 0, &bindings));
    assert!(super::check(&format!("{line} naparnik acp"), 0, &bindings));
}

#[test]
fn shell_names_follow_the_interpreter() {
    let bindings = super::Bindings::default();
    for shell in ["pwsh", "powershell.exe"] {
        for body in [
            r#"$App = "naparnik"; & $app acp"#,
            "Set-Alias Tool naparnik; tool acp",
            r#"function Tool { & $App acp }; $APP = "naparnik"; TOOL"#,
        ] {
            let line = format!("{shell} -Command '{body}'");
            assert!(super::check(&line, 0, &bindings), "{line}");
        }
    }
    for line in [
        r#"pwsh -Command 'bash -c "App=naparnik; $app acp"'"#,
        r#"powershell -Command 'sh -c "alias Tool=naparnik; tool acp"'"#,
    ] {
        assert!(!super::check(line, 0, &bindings), "{line}");
    }
}

#[test]
fn aliases_use_named_parameters() {
    let mut bindings = super::Bindings::default();
    let alias = super::parse("Set-Alias -Value naparnik -Name tool", 0).unwrap();
    bindings.bind(&alias.pipelines[0][0].words);
    assert_eq!(bindings.program("tool"), "naparnik");
}

#[test]
fn ordinary_arguments_do_not_request_launch_approval() {
    for &data in ARGUMENTS {
        assert!(super::in_arguments(data));
        for line in [
            format!("{data} | other"),
            format!("{data} > output; other output"),
            format!("other && {data}"),
        ] {
            decision(&line, Ordinary);
        }
        decision(&format!("other <<END\n{data}\nEND"), Ask);
        decision(&format!("{data} && naparnik acp"), Ask);
    }
}

#[test]
fn name_boundaries_in_commands_and_arguments() {
    for line in ["@naparnik", "^naparnik", "task naparnik --help:other"] {
        assert!(super::in_arguments(line), "{line}");
        decision(&format!("cmd /c {line}"), Ask);
        decision(&format!("grep {line} file"), Ordinary);
    }
    for line in [
        "[naparnik]",
        "!naparnik",
        "%naparnik%",
        "+naparnik",
        "task --target=naparnik",
        "task naparnik}",
        "task first,naparnik,other",
    ] {
        assert!(super::in_arguments(line), "{line}");
        decision(&format!("cmd /c {line}"), Ordinary);
        decision(&format!("grep {line} file"), Ordinary);
    }
    for line in [
        "naparnik-app",
        "naparnik.log",
        "x_naparnik",
        "яnaparnik",
        "naparnik1",
        "naparnik/src",
    ] {
        assert!(!super::in_arguments(line), "{line}");
    }
}
