# Abre a câmera "Lumicam" como um app qualquer e lista cada vez que a imagem ficou parada
# (sem mudar) por mais de -LimiteMs. Uso: detectar-congelamento.ps1 [-Segundos 120] [-LimiteMs 150]
param([int]$Segundos = 120, [int]$LimiteMs = 150)
$ff = "$env:LOCALAPPDATA\Microsoft\WinGet\Links\ffmpeg.exe"
if (-not (Test-Path $ff)) { $ff = 'ffmpeg' }
$tmp = Join-Path $env:TEMP 'lumicam_congelamento.txt'
Start-Process $ff -ArgumentList '-hide_banner -list_devices true -f dshow -i dummy' -NoNewWindow -Wait -RedirectStandardError $tmp
$l = Get-Content $tmp -Encoding UTF8
$i = ($l | Select-String 'Lumicam' | Select-Object -First 1).LineNumber
if (-not $i) { Write-Host 'camera nao encontrada'; exit 1 }
$alt = ([regex]'"(@device[^"]+)"').Match($l[$i]).Groups[1].Value
# só passam os quadros que mudaram de verdade (mpdecimate); o buraco entre eles é o congelamento
$args1 = @('-hide_banner', '-nostats', '-f', 'dshow', '-rtbufsize', '200M', '-t', "$Segundos", '-i', "`"video=$alt`"",
  '-vf', '"scale=160:90,mpdecimate=hi=64:lo=32:frac=0.33,showinfo"', '-f', 'null', '-')
Start-Process $ff -ArgumentList $args1 -NoNewWindow -Wait -RedirectStandardError $tmp
$t = [regex]::Matches((Get-Content $tmp -Raw), 'pts_time:([0-9.]+)') | ForEach-Object { [double]$_.Groups[1].Value }
if ($t.Count -lt 2) { Write-Host 'nenhum quadro lido'; exit 1 }
$gaps = for ($k = 1; $k -lt $t.Count; $k++) { $g = ($t[$k] - $t[$k - 1]) * 1000; if ($g -gt $LimiteMs) { [pscustomobject]@{ Em_s = [math]::Round($t[$k - 1], 1); Parado_ms = [int]$g } } }
$dur = $t[-1] - $t[0]
"{0} quadros diferentes em {1:N0} s ({2:N1} por segundo); congelamentos acima de {3} ms: {4}" -f $t.Count, $dur, ($t.Count / $dur), $LimiteMs, @($gaps).Count
$gaps | Format-Table -AutoSize
