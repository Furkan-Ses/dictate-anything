# Installs the dictate command from a GitHub release. No administrator rights, safe to run again.
#
#   irm https://raw.githubusercontent.com/Furkan-Ses/dictate-anything/main/install.ps1 | iex
#   & ([scriptblock]::Create((irm <same address>))) --engine local --language en
#
# Arguments are passed to `dictate setup`. Without any, a first install in a terminal asks two questions.
# $env:DICTATE_VERSION      install this version (for example 0.1.0) instead of the latest
# $env:DICTATE_INSTALL_DIR  install here instead of %LOCALAPPDATA%\Programs\dictate-anything
# $env:DICTATE_BASE_URL     download from another releases address

function Install-Dictate {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $setup = @($args | Where-Object { $_ -ne '--' })
    $base = if ($env:DICTATE_BASE_URL) { $env:DICTATE_BASE_URL } else { 'https://github.com/Furkan-Ses/dictate-anything/releases' }
    $dir = if ($env:DICTATE_INSTALL_DIR) { $env:DICTATE_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\dictate-anything' }
    # Plain http only for a test server on this computer.
    if ($base -match '@' -or $base -notmatch '^(https://|http://(127\.0\.0\.1|localhost)[:/])') { throw 'DICTATE_BASE_URL must start with https://' }
    if ($env:DICTATE_VERSION -and $env:DICTATE_VERSION -notmatch '^[0-9A-Za-z.+-]+$') { throw 'DICTATE_VERSION is not a version number, for example 0.1.0' }
    # A relative folder would end up as a relative entry in PATH.
    $dir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($dir)
    $url = if ($env:DICTATE_VERSION) { "$base/download/v$($env:DICTATE_VERSION -replace '^v', '')" } else { "$base/latest/download" }
    $target = 'x86_64-pc-windows-msvc'

    $tmp = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
    New-Item -ItemType Directory -Path $tmp | Out-Null
    try {
        $sums = Join-Path $tmp 'SHA256SUMS'
        try { Invoke-WebRequest "$url/SHA256SUMS" -OutFile $sums -UseBasicParsing }
        catch { throw "cannot download $url/SHA256SUMS (check your connection and that this release exists): $_" }
        $line = Get-Content $sums | Where-Object { $_ -match "^[0-9a-fA-F]{64}\s+\*?[^/\\\s]+-$target\.zip$" } | Select-Object -First 1
        if (-not $line) { throw "this release has no build for $target" }
        $want, $name = $line -split '\s+', 2
        $name = $name.TrimStart('*')

        Write-Host "Downloading $name"
        $zip = Join-Path $tmp $name
        try { Invoke-WebRequest "$url/$name" -OutFile $zip -UseBasicParsing }
        catch { throw "cannot download $url/${name}: $_" }
        $got = (Get-FileHash $zip -Algorithm SHA256).Hash
        if ($got -ne $want) { throw "checksum mismatch for $name (expected $want, got $got); nothing was installed" }

        $files = Join-Path $tmp 'files'
        Expand-Archive $zip -DestinationPath $files
        if (-not (Test-Path (Join-Path $files 'dictate.exe'))) { throw 'the archive has no dictate.exe' }
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
        $first = -not (Test-Path (Join-Path $dir 'dictate.exe'))
        foreach ($file in Get-ChildItem $files -File | Where-Object { $_.Extension -in '.exe', '.dll' }) {
            $to = Join-Path $dir $file.Name
            if (Test-Path $to) {
                # A running program cannot be overwritten on Windows, but it can be renamed.
                Remove-Item "$to.old" -Force -ErrorAction SilentlyContinue
                Move-Item $to "$to.old" -Force
            }
            Copy-Item $file.FullName $to
        }
    } finally {
        Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }

    $exe = Join-Path $dir 'dictate.exe'
    & $exe --version
    if ($LASTEXITCODE -ne 0) { throw "$exe does not start on this system; see docs/troubleshooting.md" }
    Write-Host "Installed to $exe"

    # Through the registry, so that entries such as %USERPROFILE%\bin stay as they are written.
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
    try {
        $path = $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
        if (($path -split ';' | ForEach-Object { [Environment]::ExpandEnvironmentVariables($_) }) -notcontains $dir) {
            $new = if ($path) { "$($path.TrimEnd(';'));$dir" } else { $dir }
            $key.SetValue('Path', $new, 'ExpandString')
            # Removing a variable that does not exist tells Windows that the environment changed.
            [Environment]::SetEnvironmentVariable('DictatePathChanged', $null, 'User')
            Write-Host "Added $dir to your user PATH. Open a new terminal to use 'dictate' by name."
        }
    } finally {
        $key.Close()
    }
    if (($env:Path -split ';') -notcontains $dir) { $env:Path = "$env:Path;$dir" }

    if ($setup.Count -gt 0) {
        & $exe setup @setup
        if ($LASTEXITCODE -ne 0) { throw 'dictate setup did not finish; the lines above say why' }
    } elseif ($first -and -not [Console]::IsInputRedirected -and -not [Console]::IsOutputRedirected) {
        & $exe setup
        if ($LASTEXITCODE -ne 0) { throw 'dictate setup did not finish; the lines above say why' }
    } else {
        Write-Host 'New here? Run: dictate setup'
        Write-Host 'Updated? Restart it with: dictate service install'
    }
}

Install-Dictate @args
