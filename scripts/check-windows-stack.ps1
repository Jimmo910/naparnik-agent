# Check naparnik.exe after the CI build and after unpacking the Windows release archive.
param([Parameter(Mandatory)][string]$Path)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# PowerShell 7 includes .NET's PE reader. It owns the stream until Dispose().
$reader = [System.Reflection.PortableExecutable.PEReader]::new([System.IO.File]::OpenRead($Path))
try {
    $reserve = $reader.PEHeaders.PEHeader.SizeOfStackReserve
    Write-Output "naparnik.exe SizeOfStackReserve = $reserve bytes"
    if ($reserve -lt 8MB) {
        throw 'naparnik.exe must reserve at least 8 MiB for the main thread stack'
    }
} finally {
    $reader.Dispose()
}
