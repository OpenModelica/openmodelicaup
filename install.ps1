# Install or update openmodelicaup in DIR\bin, next to its launchers (DIR is
# %LOCALAPPDATA%\Programs\OpenModelica, or what the settings say):
#
#   irm https://github.com/OpenModelica/openmodelicaup/releases/latest/download/install.ps1 | iex
#
# OPENMODELICAUP_DOWNLOAD replaces the URL of the release.

# In a script block, so that iex leaves no variables or preferences behind.
& {
  $ErrorActionPreference = 'Stop'
  $ProgressPreference = 'SilentlyContinue'
  $url = if ($env:OPENMODELICAUP_DOWNLOAD) { $env:OPENMODELICAUP_DOWNLOAD } else {
    'https://github.com/OpenModelica/openmodelicaup/releases/latest/download'
  }
  $name = 'openmodelicaup-x86_64-windows.exe'
  $dir = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
  New-Item -ItemType Directory -Path $dir | Out-Null
  try {
    $exe = Join-Path $dir 'openmodelicaup.exe'
    $sums = Join-Path $dir 'SHA256SUMS'
    Invoke-WebRequest -UseBasicParsing -Uri "$url/$name" -OutFile $exe
    Invoke-WebRequest -UseBasicParsing -Uri "$url/SHA256SUMS" -OutFile $sums
    $expected = Get-Content $sums | ForEach-Object {
      $fields = -split $_
      if ($fields[1] -eq $name -or $fields[1] -eq "*$name") { $fields[0] }
    }
    if (-not $expected -or (Get-FileHash -Algorithm SHA256 $exe).Hash -ne $expected) {
      throw "$name does not match SHA256SUMS"
    }
    & $exe self install
    if ($LASTEXITCODE -ne 0) {
      throw 'openmodelicaup self install failed'
    }
  } finally {
    Remove-Item -Recurse -Force $dir
  }
}
