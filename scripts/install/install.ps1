# Install the latest Launchpad release on Windows.
# Usage: irm https://raw.githubusercontent.com/adityaupadhyay0/launchpad/main/scripts/install/install.ps1 | iex
$ErrorActionPreference = 'Stop'
$repo = 'adityaupadhyay0/launchpad'
$dest = if ($env:LAUNCHPAD_INSTALL_DIR) { $env:LAUNCHPAD_INSTALL_DIR } else { Join-Path $env:USERPROFILE '.launchpad\bin' }
$tag = if ($env:LAUNCHPAD_VERSION) { $env:LAUNCHPAD_VERSION } else { (Invoke-RestMethod "https://api.github.com/repos/$repo/releases/latest").tag_name }
$name = "launchpad-$tag-x86_64-pc-windows-msvc"
$tmp = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
  $base = "https://github.com/$repo/releases/download/$tag"
  Invoke-WebRequest "$base/$name.zip" -OutFile "$tmp\$name.zip"
  Invoke-WebRequest "$base/$name.zip.sha256" -OutFile "$tmp\$name.zip.sha256"
  $want = ((Get-Content "$tmp\$name.zip.sha256") -split '\s+')[0].ToLower()
  $got = (Get-FileHash "$tmp\$name.zip" -Algorithm SHA256).Hash.ToLower()
  if ($want -ne $got) { throw "checksum mismatch for $name.zip" }
  Expand-Archive "$tmp\$name.zip" -DestinationPath $tmp
  New-Item -ItemType Directory -Force -Path $dest | Out-Null
  Copy-Item -Force "$tmp\$name\launchpad.exe" (Join-Path $dest 'launchpad.exe')
  $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
  if (($userPath -split ';') -notcontains $dest) {
    [Environment]::SetEnvironmentVariable('Path', "$userPath;$dest", 'User')
    Write-Host "added $dest to your PATH (open a new terminal)"
  }
  Write-Host "installed launchpad $tag to $dest"
  Write-Host 'next: cd <your repository>; launchpad init'
} finally { Remove-Item -Recurse -Force $tmp }
