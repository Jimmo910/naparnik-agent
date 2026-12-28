/// Before the model's command: no progress records ("Preparing modules for first use.", the bars
/// of `Invoke-WebRequest`): with stderr redirected, Windows PowerShell may write them there as
/// CLIXML (`#< CLIXML <Objs …>`), which would reach the screen and the model. Then PowerShell's
/// own output in UTF-8 (native programs keep their code page; see `output::decode`); that part
/// fails quietly where there is no console. Remember the command type without
/// changing the value of `$LASTEXITCODE` visible to the script.
#[cfg(any(windows, test))]
const POWERSHELL_PRELUDE: &str = "$ProgressPreference = 'SilentlyContinue'\n\
     try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
     $OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}\n\
     $ExecutionContext.InvokeCommand.PostCommandLookupAction = {\n\
         param($sender, $lookup)\n\
         $global:__naparnikNative = $lookup.Command.CommandType -eq 'Application'\n\
     }\n";

/// After the model's command: `-Command` turns a failing last statement into exit code 1, also
/// when it is a program that exited with its own code (`git` with 128); that code is passed
/// through only for a native command. A failing cmdlet gives 1. A successful end
/// gives 0 and an explicit `exit N` wins.
#[cfg(any(windows, test))]
const POWERSHELL_EPILOGUE: &str = "\nif (-not $?) {\n\
     if ($global:__naparnikNative -and $LASTEXITCODE) { exit $LASTEXITCODE }\n\
     exit 1\n}\n";

/// The arguments of `powershell` for a model command: no profile, no prompts, plain text on the
/// redirected streams, and the script (prelude, command, epilogue) as `-Command`.
///
/// Not `-EncodedCommand`: Windows PowerShell 5.1 started with an encoded command, not interactive
/// and with stderr redirected assumes a PowerShell parent and writes its error stream as CLIXML,
/// `-OutputFormat Text` notwithstanding (a real Windows 11 run showed `#< CLIXML` errors with
/// it). The script is one argument; the standard library quotes it by the rules powershell.exe
/// parses its command line with, so it arrives unchanged (UTF-16, no code page).
#[cfg(any(windows, test))]
pub(crate) fn powershell_args(command: &str) -> [String; 6] {
    [
        "-NoProfile",
        "-NonInteractive",
        "-OutputFormat",
        "Text",
        "-Command",
        &powershell_script(command),
    ]
    .map(str::to_owned)
}

/// The script `powershell` runs for `command`.
#[cfg(any(windows, test))]
fn powershell_script(command: &str) -> String {
    format!("{POWERSHELL_PRELUDE}{command}{POWERSHELL_EPILOGUE}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real Windows runs: `dir` printed `#< CLIXML` and the progress record "Preparing modules
    /// for first use."; with `-EncodedCommand` (and `-OutputFormat Text`) `Get-Item nope` still
    /// came as CLIXML. The command goes as plain `-Command` text after a prelude that switches
    /// progress records off, and an epilogue passes a failing program's exit code through.
    #[test]
    fn powershell_runs_the_command_as_text_without_progress_records() {
        let args = powershell_args("git status; dir \"C:\\Program Files\\\"");
        assert_eq!(
            args[..5],
            [
                "-NoProfile",
                "-NonInteractive",
                "-OutputFormat",
                "Text",
                "-Command"
            ]
        );
        assert!(
            !args
                .iter()
                .any(|a| a.eq_ignore_ascii_case("-EncodedCommand"))
        );
        let script = &args[5];
        assert!(
            script.starts_with("$ProgressPreference = 'SilentlyContinue'\n"),
            "{script}"
        );
        assert!(script.contains("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8"));
        assert!(
            script.contains("}\ngit status; dir \"C:\\Program Files\\\"\nif (-not $?)"),
            "{script}"
        );
        assert!(script.contains("PostCommandLookupAction"), "{script}");
        assert!(script.ends_with(POWERSHELL_EPILOGUE), "{script}");
        assert_eq!(
            *script,
            powershell_script("git status; dir \"C:\\Program Files\\\"")
        );
    }
}
