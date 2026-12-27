//! Read an image only for /attach --clipboard. No clipboard text, shell interpolation,
//! file URLs or temporary files. Bound both the wait and the bytes read from the helper.

use naparnik_core::permissions::attachments::Refusal;
use tokio::io::AsyncReadExt as _;

use super::{
    EnvSource, HERE, Path, PathBuf, SCRUBBED_ENV, Stdio, System, TIMEOUT, UNIX_DIRS, Way, is_set,
};
use crate::attachments::text;

const MAC: &str = r#"ObjC.import('AppKit')
const board = $.NSPasteboard.generalPasteboard
let png = board.dataForType($.NSPasteboardTypePNG)
if (!png || png.isNil()) {
    const tiff = board.dataForType($.NSPasteboardTypeTIFF)
    const image = $.NSBitmapImageRep.imageRepWithData(tiff)
    png = image.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $({}))
}
$.NSFileHandle.fileHandleWithStandardOutput.writeData(png)"#;

const WINDOWS: &str = r#"Add-Type -AssemblyName System.Windows.Forms
$img = [Windows.Forms.Clipboard]::GetImage()
if ($null -eq $img) { exit 1 }
$buffer = New-Object IO.MemoryStream
$img.Save($buffer, [Drawing.Imaging.ImageFormat]::Png)
$buffer.WriteTo([Console]::OpenStandardOutput())"#;

fn readers(system: System, env: &dyn EnvSource) -> Vec<Way> {
    match system {
        System::Mac => vec![Way {
            program: "/usr/bin/osascript".into(),
            args: &["-l", "JavaScript", "-e", MAC],
        }],
        System::Windows => env
            .var("SystemRoot")
            .map(|root| Way {
                program: PathBuf::from(root)
                    .join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
                args: &["-NoProfile", "-NonInteractive", "-STA", "-Command", WINDOWS],
            })
            .into_iter()
            .collect(),
        System::Other => {
            let programs: [(&str, &str, &[&str]); 2] = [
                (
                    "WAYLAND_DISPLAY",
                    "wl-paste",
                    &["--no-newline", "--type", "image/png"],
                ),
                (
                    "DISPLAY",
                    "xclip",
                    &["-selection", "clipboard", "-out", "-target", "image/png"],
                ),
            ];
            programs
                .into_iter()
                .filter(|(display, _, _)| is_set(env, display))
                .flat_map(|(_, name, args)| {
                    UNIX_DIRS.map(|dir| Way {
                        program: Path::new(dir).join(name),
                        args,
                    })
                })
                .collect()
        }
    }
}

async fn read(way: &Way, limit: u64) -> Option<Vec<u8>> {
    let mut command = tokio::process::Command::new(&way.program);
    command
        .args(way.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for name in SCRUBBED_ENV {
        command.env_remove(name);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn().ok()?;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    if bytes.len() as u64 > limit {
        return Some(bytes);
    }
    (child.wait().await.ok()?.success() && bytes.starts_with(b"\x89PNG\r\n\x1a\n")).then_some(bytes)
}

pub(crate) async fn picture(env: &(dyn EnvSource + Sync), name: &str) -> Result<Vec<u8>, String> {
    if ["SSH_CONNECTION", "SSH_TTY", "SSH_CLIENT"]
        .iter()
        .any(|key| is_set(env, key))
    {
        return Err(text::REMOTE.to_owned());
    }
    let limit = naparnik_api::attachment_size_limit(name);
    let try_all = async {
        for way in readers(HERE, env) {
            if way.program.is_absolute()
                && way.program.is_file()
                && let Some(bytes) = read(&way, limit).await
            {
                return Some(bytes);
            }
        }
        None
    };
    tokio::time::timeout(TIMEOUT, try_all)
        .await
        .ok()
        .flatten()
        .ok_or_else(|| Refusal::clipboard(name).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn remote_clipboard_is_never_consulted() {
        for key in ["SSH_TTY", "SSH_CLIENT", "SSH_CONNECTION"] {
            let env = std::collections::HashMap::from([(key.to_owned(), "remote".to_owned())]);
            assert_eq!(picture(&env, "a.png").await.unwrap_err(), text::REMOTE);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn accepts_png_from_the_helper_and_stops_at_one_byte_over_the_limit() {
        let way = Way {
            program: "/bin/sh".into(),
            args: &["-c", r"printf '\211PNG\r\n\032\nmore'"],
        };
        assert_eq!(read(&way, 30).await.unwrap(), b"\x89PNG\r\n\x1a\nmore");
        assert_eq!(read(&way, 8).await.unwrap().len(), 9);
    }
}
