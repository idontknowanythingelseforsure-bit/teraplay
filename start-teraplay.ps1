# Starts TeraPlay + its public tunnel if they aren't already running,
# then records the public URL to public-url.txt and the clipboard.
$ErrorActionPreference = "SilentlyContinue"
$root = "I:\Projects\teraplay"
$env:TERAPLAY_DEBUG = "1"
$exe  = Join-Path $root "target\release\teraplay.exe"
$cf   = Join-Path $root "tools\cloudflared.exe"

if (-not (Get-Process teraplay -ErrorAction SilentlyContinue)) {
    $env:TERAPLAY_ADDR = "0.0.0.0:8787"
    $env:RUST_LOG = "teraplay=info"
    Start-Process -FilePath $exe -WorkingDirectory $root `
        -RedirectStandardOutput (Join-Path $root "server.out.log") `
        -RedirectStandardError  (Join-Path $root "server.err.log") `
        -WindowStyle Hidden
    Start-Sleep -Seconds 1
}

# Telegram bot (if a token file exists)
$botExe = Join-Path $root "target\release\terabot.exe"
$tokenFile = Join-Path $root "telegram-token.txt"
if ((Test-Path $tokenFile) -and (Test-Path $botExe) -and -not (Get-Process terabot -ErrorAction SilentlyContinue)) {
    Start-Process -FilePath $botExe -WorkingDirectory $root `
        -RedirectStandardOutput (Join-Path $root "bot.out.log") `
        -RedirectStandardError  (Join-Path $root "bot.err.log") `
        -WindowStyle Hidden
}

if (-not (Get-Process cloudflared -ErrorAction SilentlyContinue)) {
    $out = Join-Path $root "tunnel.out.log"
    $err = Join-Path $root "tunnel.err.log"
    Remove-Item $out, $err -ErrorAction SilentlyContinue
    Start-Process -FilePath $cf -ArgumentList 'tunnel','--url','http://127.0.0.1:8787','--no-autoupdate' `
        -RedirectStandardOutput $out -RedirectStandardError $err -WindowStyle Hidden
    Start-Sleep -Seconds 7
}

$log = Join-Path $root "tunnel.err.log"
for ($i = 0; $i -lt 20; $i++) {
    $text = (Get-Content $log -ErrorAction SilentlyContinue) -join "`n"
    $m = [regex]::Match($text, 'https://[a-z0-9-]+\.trycloudflare\.com')
    if ($m.Success) {
        Set-Content -Path (Join-Path $root "public-url.txt") -Value $m.Value
        Set-Clipboard -Value $m.Value
        break
    }
    Start-Sleep -Seconds 2
}
