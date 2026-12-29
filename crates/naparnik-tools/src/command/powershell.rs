/// Before the model's command: no progress records ("Preparing modules for first use.", the bars
/// of `Invoke-WebRequest`): with stderr redirected, Windows PowerShell may write them there as
/// CLIXML (`#< CLIXML <Objs …>`), which would reach the screen and the model. Then PowerShell's
/// own output in UTF-8 (native programs keep their code page; see `output::decode`); that part
/// fails quietly where there is no console.
#[cfg(any(windows, test))]
const POWERSHELL_PRELUDE: &str = "$ProgressPreference = 'SilentlyContinue'\n\
     try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
     $OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}\n";

/// A failed cmdlet does not reset the code of an earlier program. Check the
/// reported position against commands and their immediate arguments in the
/// last pipeline. Parameter errors can point at the parameter itself. Do not
/// descend into nested expressions. The final statement is this epilogue.
/// If the source is unavailable, keep the native or script exit code.
#[cfg(any(windows, test))]
const POWERSHELL_EPILOGUE: &str = "
if (-not $?) {
    if (-not $LASTEXITCODE) { exit 1 }
    try {
        if ($ExecutionContext.SessionState.LanguageMode -eq 'FullLanguage') {
            $source = [Environment]::GetCommandLineArgs()[-1]
            $failure = $Error[0].InvocationInfo
            if ($failure -and !$failure.ScriptName -and $failure.MyCommand.CommandType -eq 'Cmdlet') {
                $tokens = $null
                $issues = $null
                $ast = [System.Management.Automation.Language.Parser]::ParseInput(
                    $source, [ref]$tokens, [ref]$issues)
                $last = $ast.EndBlock.Statements[-2]
                foreach ($command in $last.PipelineElements) {
                    if ($command -isnot [System.Management.Automation.Language.CommandAst]) { continue }
                    foreach ($part in @($command) + @($command.CommandElements)) {
                        $pos = $part.Extent
                        if ($failure.ScriptLineNumber -eq $pos.StartLineNumber -and
                            $failure.OffsetInLine -eq $pos.StartColumnNumber) { exit 1 }
                    }
                }
            }
        }
    } catch {}
    exit $LASTEXITCODE
}
";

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
    fn unavailable_source_still_passes_the_program_exit_code() {
        let mut args = powershell_args("cmd.exe /c exit 7");
        args[5] = args[5].replace(
            "$source = [Environment]::GetCommandLineArgs()[-1]",
            "throw 'source unavailable'",
        );
        assert!(args[5].contains("throw 'source unavailable'"));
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
        assert!(!script.contains("PostCommandLookupAction"), "{script}");
        assert!(script.contains("Parser]::ParseInput"), "{script}");
        assert!(script.ends_with(POWERSHELL_EPILOGUE), "{script}");
        assert_eq!(
            *script,
            powershell_script("git status; dir \"C:\\Program Files\\\"")
        );
    }
}
