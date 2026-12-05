# Embedded in the Windows player. Inputs are passed as process environment values.
# The four package files are the entire write set. The last atomic replacement
# (the EXE with the target version) is the commit point for crash recovery.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$root = [IO.Path]::GetFullPath($env:STILL_UPDATE_ROOT)
$items = @('lib/deno.exe', 'lib/yt-dlp.exe', 'lib/libmpv-2.dll', 'still-radio.exe')
$journal = [IO.Path]::Combine($root, '.still-update.pending')
$program = [IO.Path]::Combine($root, 'still-radio.exe')

function Assert-Plain($path, [bool]$directory) {
    $item = Get-Item -LiteralPath $path -Force
    if ($item.PSIsContainer -ne $directory -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Unerwarteter Dateityp im Updatepfad.'
    }
}

function Get-Stage($name) {
    if ($name -cnotmatch '^\.still-update-[a-zA-Z0-9]{6,32}$') { throw 'Ungültiger Updateordner.' }
    $path = [IO.Path]::Combine($root, $name)
    Assert-Plain $path $true
    return $path
}

function From-Environment {
    $path = [IO.Path]::GetFullPath($env:STILL_UPDATE_STAGE)
    if ([IO.Path]::GetDirectoryName($path) -ne $root) { throw 'Update außerhalb des Programmordners.' }
    return Get-Stage ([IO.Path]::GetFileName($path))
}

function Remove-Stage($stage) {
    # Delete only names created by this updater; an unrelated file is never removed.
    foreach ($sub in @('new','old')) {
        $base = Join-Path $stage $sub
        if (![IO.Directory]::Exists($base)) { continue }
        Assert-Plain $base $true
        $lib = Join-Path $base 'lib'
        if ([IO.Directory]::Exists($lib)) { Assert-Plain $lib $true }
        foreach ($name in $items) { [IO.File]::Delete((Join-Path $base $name)) }
        if ([IO.Directory]::Exists($lib)) { [IO.Directory]::Delete($lib) }
        [IO.Directory]::Delete($base)
    }
    foreach ($file in @('release.zip','verified','request','lock')) {
        [IO.File]::Delete((Join-Path $stage $file))
    }
    [IO.Directory]::Delete($stage)
}

function Get-Digest($stream) {
    $hash = [Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($hash.ComputeHash($stream)).Replace('-','') }
    finally { $hash.Dispose() }
}

function Get-FileDigest($path) {
    $stream = [IO.File]::OpenRead($path)
    try { return Get-Digest $stream } finally { $stream.Dispose() }
}

function Get-Verified($stage) {
    $path = Join-Path $stage 'verified'
    Assert-Plain $path $false
    $lines = [IO.File]::ReadAllLines($path)
    if ($lines.Count -ne 5 -or $lines[0] -cnotmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$') {
        throw 'Ungültige Paketversion.'
    }
    $hashes = @{}
    for ($i=0; $i -lt $items.Count; $i++) {
        if ($lines[$i+1] -cnotmatch '^[A-F0-9]{64}$') { throw 'Ungültige Dateiprüfsumme.' }
        $hashes[$items[$i]] = $lines[$i+1]
    }
    return @{version=$lines[0]; hashes=$hashes}
}

function Verify-Package($stage) {
    $version = $env:STILL_UPDATE_VERSION
    if ($version -cnotmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$' -or
        $env:STILL_UPDATE_DIGEST -notmatch '^[a-f0-9]{64}$') { throw 'Paketdaten fehlen.' }
    Add-Type -AssemblyName System.IO.Compression
    $zip = Join-Path $stage 'release.zip'
    Assert-Plain $zip $false
    $stream = [IO.File]::OpenRead($zip)
    try {
        if ((Get-Digest $stream) -ne $env:STILL_UPDATE_DIGEST) { throw 'Die SHA-256-Prüfsumme stimmt nicht mit GitHub überein.' }
        $stream.Position = 0
        $archive = [IO.Compression.ZipArchive]::new($stream, [IO.Compression.ZipArchiveMode]::Read, $true)
        try {
            $prefix = 'LoFi-Radioplayer_' + $version + '/'
            if ($archive.Entries.Count -ne $items.Count) { throw 'Unerwarteter ZIP-Inhalt.' }
            $dest = Join-Path $stage 'new'
            [void][IO.Directory]::CreateDirectory((Join-Path $dest 'lib'))
            $hashes = @{}
            $total = [long]0
            $buffer = New-Object byte[] 131072
            foreach ($entry in $archive.Entries) {
                if (!$entry.FullName.StartsWith($prefix, [StringComparison]::Ordinal)) { throw 'Falscher ZIP-Wurzelordner.' }
                $name = $entry.FullName.Substring($prefix.Length)
                $total += $entry.Length
                if ($name -cnotin $items -or $hashes.ContainsKey($name) -or $entry.Length -le 0 -or
                    $total -gt 768MB -or (($entry.ExternalAttributes -shr 16) -band 0xf000) -eq 0xa000) {
                    throw 'Ungültiger ZIP-Eintrag.'
                }
                $path = Join-Path $dest $name
                $inputStream = $entry.Open()
                try {
                    $out = [IO.File]::Open($path, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
                    try {
                        while (($count = $inputStream.Read($buffer, 0, $buffer.Length)) -gt 0) {
                            if ($out.Position + $count -gt $entry.Length) { throw 'ZIP-Eintrag zu groß.' }
                            $out.Write($buffer,0,$count)
                        }
                        if ($out.Position -ne $entry.Length) { throw 'ZIP-Eintrag unvollständig.' }
                        $out.Flush($true)
                    } finally { $out.Dispose() }
                } finally { $inputStream.Dispose() }
                $hashes[$name] = Get-FileDigest $path
            }
            if ([Diagnostics.FileVersionInfo]::GetVersionInfo((Join-Path $dest 'still-radio.exe')).ProductVersion -cne $version) {
                throw 'Die EXE gehört nicht zur veröffentlichten Version.'
            }
            $lines = @($version) + @($items | ForEach-Object { $hashes[$_] })
            [IO.File]::WriteAllLines((Join-Path $stage 'verified'), [string[]]$lines)
        } finally { $archive.Dispose() }
    } finally { $stream.Dispose() }
    [IO.File]::Delete($zip)
}

function Restore-Files($stage) {
    $backup = Join-Path $stage 'old'
    Assert-Plain (Join-Path $root 'lib') $true
    Assert-Plain $backup $true
    Assert-Plain (Join-Path $backup 'lib') $true
    foreach ($name in $items) {
        $saved = Join-Path $backup $name
        if (![IO.File]::Exists($saved)) { continue }
        Assert-Plain $saved $false
        $target = Join-Path $root $name
        if ([IO.File]::Exists($target)) {
            Assert-Plain $target $false
            [IO.File]::Replace($saved, $target, [System.Management.Automation.Language.NullString]::Value)
        } else { [IO.File]::Move($saved, $target) }
    }
}

function Repair-Pending {
    if (![IO.File]::Exists($journal)) { return }
    Assert-Plain $journal $false
    $name = [IO.File]::ReadAllText($journal)
    $stage = Get-Stage $name
    # A second launch may arrive while the installer is swapping files.
    $until = [DateTime]::UtcNow.AddSeconds(25)
    do {
        if (![IO.File]::Exists($journal)) { return }
        try { $lock = [IO.File]::Open((Join-Path $stage 'lock'), 'Open', 'ReadWrite', 'None'); break }
        catch [IO.IOException] {
            if ([DateTime]::UtcNow -gt $until) { throw 'Das Update läuft noch.' }
            Start-Sleep -Milliseconds 150
        }
    } while ($true)
    try {
        if (![IO.File]::Exists($journal) -or [IO.File]::ReadAllText($journal) -cne $name) { return }
        $info = Get-Verified $stage
        if ([Diagnostics.FileVersionInfo]::GetVersionInfo($program).ProductVersion -cne $info.version) {
            Restore-Files $stage
        }
        [IO.File]::Delete($journal)
    } finally { $lock.Dispose() }
    Remove-Stage $stage
}

function Install-Package($stage) {
    $info = Get-Verified $stage
    $new = Join-Path $stage 'new'
    $old = Join-Path $stage 'old'
    Assert-Plain $new $true
    Assert-Plain (Join-Path $new 'lib') $true
    Assert-Plain (Join-Path $root 'lib') $true
    foreach ($name in $items) {
        $source = Join-Path $new $name
        Assert-Plain $source $false
        Assert-Plain (Join-Path $root $name) $false
        if ((Get-FileDigest $source) -ne $info.hashes[$name]) {
            throw 'Die vorbereiteten Programmdateien haben sich geändert.'
        }
    }
    [void][IO.Directory]::CreateDirectory((Join-Path $old 'lib'))
    $lock = [IO.File]::Open((Join-Path $stage 'lock'), 'CreateNew', 'ReadWrite', 'None')
    try {
        $request = Join-Path $stage 'request'
        [IO.File]::WriteAllText($request, [IO.Path]::GetFileName($stage))
        [IO.File]::Move($request, $journal)
        try {
            # Another instance can have finished a newer install while the files were checked.
            if ([version]$info.version -le [version][Diagnostics.FileVersionInfo]::GetVersionInfo($program).ProductVersion) {
                throw 'Die installierte Version ist bereits aktuell.'
            }
            foreach ($name in $items) {
                [IO.File]::Replace((Join-Path $new $name), (Join-Path $root $name), (Join-Path $old $name))
            }
        } catch {
            Restore-Files $stage
            [IO.File]::Delete($journal)
            throw
        }
        [IO.File]::Delete($journal)
    } finally { $lock.Dispose() }
}

# The package integration tests dot-source these same operations against isolated copies.
if ($MyInvocation.InvocationName -eq '.') { return }
$restart = $false
try {
    Assert-Plain $root $true
    switch ($env:STILL_UPDATE_MODE) {
        'verify' { Verify-Package (From-Environment) }
        'recover' { Repair-Pending }
        'install' {
            $stage = From-Environment
            try { $parent = [Diagnostics.Process]::GetProcessById([int]$env:STILL_UPDATE_PID) }
            catch [ArgumentException] { $parent = $null }
            if ($parent) {
                try { if (!$parent.WaitForExit(60000)) { throw 'Der Player konnte nicht beendet werden.' } }
                finally { $parent.Dispose() }
            }
            $restart = $true
            Install-Package $stage
            Remove-Stage $stage
        }
        default { throw 'Unbekannter Updatemodus.' }
    }
} catch {
    $message = $_.Exception.Message
    if ($env:STILL_UPDATE_MODE -eq 'install') {
        if ($stage -and ![IO.File]::Exists($journal)) { try { Remove-Stage $stage } catch {} }
        Add-Type -AssemblyName System.Windows.Forms
        [void][Windows.Forms.MessageBox]::Show($message, 'still. – Update')
    }
    [Console]::Error.WriteLine($message)
    exit 1
} finally {
    if ($restart -and ![IO.File]::Exists($journal)) {
        $start = New-Object Diagnostics.ProcessStartInfo
        $start.FileName = $program
        $start.WorkingDirectory = $root
        $start.UseShellExecute = $false
        [void][Diagnostics.Process]::Start($start)
    }
}
