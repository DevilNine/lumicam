# Abre a câmera "Lumicam" do Windows como um app qualquer (ffmpeg/DirectShow), mede o FPS
# entregue e salva um quadro. Uso: testar-camera.ps1 [-Segundos 8] [-Quadro saida.png]
param([int]$Segundos = 8, [string]$Quadro = "$env:TEMP\vcam_quadro.png")
$log = "$env:TEMP\vcam_teste.txt"
Start-Process ffmpeg -ArgumentList @('-hide_banner', '-list_devices', 'true', '-f', 'dshow', '-i', 'dummy') -NoNewWindow -Wait -RedirectStandardError $log
$l = Get-Content $log -Encoding UTF8
$i = ($l | Select-String 'Lumicam' | Select-Object -First 1).LineNumber
if (-not $i) { Write-Host 'camera nao encontrada'; exit 1 }
$alt = ([regex]'"(@device[^"]+)"').Match($l[$i]).Groups[1].Value
$args1 = @('-hide_banner', '-y', '-f', 'dshow', '-rtbufsize', '200M', '-t', "$Segundos", '-i', "`"video=$alt`"",
  '-filter_complex', '"[0:v]split=2[a][b];[a]fps=1,scale=640:-1[p]"', '-map', '"[b]"', '-f', 'null', '-', '-map', '"[p]"', '-update', '1', "`"$Quadro`"")
# a saida nula (todos os quadros) vem primeiro: o ffmpeg novo so mostra o contador da 1a saida
Start-Process ffmpeg -ArgumentList $args1 -NoNewWindow -Wait -RedirectStandardError $log
$t = Get-Content $log -Raw -Encoding UTF8
$info = ($t -split "`r|`n") | Where-Object { $_ -match 'Stream #0:0|frame=' } | Select-Object -Last 2
$info
$m = [regex]::Matches($t, 'frame=\s*(\d+)')
if ($m.Count) { $n = [int]$m[$m.Count - 1].Groups[1].Value; Write-Host ("FPS medio no app: {0:N1}" -f ($n / $Segundos)) }
