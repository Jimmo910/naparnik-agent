/// Before the model's command: no progress records ("Preparing modules for first use.", the bars
/// of `Invoke-WebRequest`): with stderr redirected, Windows PowerShell may write them there as
/// CLIXML (`#< CLIXML <Objs …>`), which would reach the screen and the model. Then PowerShell's
/// own output in UTF-8 (native programs keep their code page; see `output::decode`); that part
/// fails quietly where there is no console. A pipeline resolves its commands before
/// running them. Save the code and most recent error at lookup, leaving both intact.
#[cfg(any(windows, test))]
const POWERSHELL_PRELUDE: &str = "$ProgressPreference = 'SilentlyContinue'\n\
     try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
     $OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}\n\
     $global:__naparnikCmdlet = $false\n\
     try {\n\
         if ($ExecutionContext.SessionState.LanguageMode -eq 'FullLanguage') {\n\
             $ExecutionContext.InvokeCommand.PostCommandLookupAction = {\n\
                 param($sender, $lookup)\n\
                 $global:__naparnikCode = $global:LASTEXITCODE\n\
                 $global:__naparnikError = $global:Error[0]\n\
                 $global:__naparnikCmdlet = $lookup.Command.CommandType -in 'Cmdlet','Alias'\n\
             }\n\
         }\n\
     } catch {}\n";

/// After the model's command: `-Command` turns a failing last statement into exit code 1, also
/// when a program or script set a more specific code. Discard a stale code only
/// for a cmdlet with a new error and an unchanged code. Without the lookup hook,
/// or when a program fed a successful cmdlet, keep the program's code.
#[cfg(any(windows, test))]
const POWERSHELL_EPILOGUE: &str = "\nif (-not $?) {\n\
     if (-not $LASTEXITCODE) { exit 1 }\n\
     if ($global:__naparnikCmdlet -and $LASTEXITCODE -eq $global:__naparnikCode -and \
         $global:Error[0] -ne $global:__naparnikError) { exit 1 }\n\
     exit $LASTEXITCODE\n}\n";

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

    #[cfg(windows)]
    #[test]
    fn unavailable_lookup_still_passes_the_program_exit_code() {
        let mut args = powershell_args("cmd.exe /c exit 7");
        args[5] = args[5].replace(
            "$ExecutionContext.InvokeCommand.PostCommandLookupAction = {",
            "throw 'lookup unavailable'; $unused = {",
        );
        assert!(args[5].contains("throw 'lookup unavailable'"));
        let output = std::process::Command::new("powershell")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(7), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
    }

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
