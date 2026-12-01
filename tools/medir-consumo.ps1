# Mede o consumo do celular por N segundos (precisa do ADB e do celular FORA do carregador).
# - corrente/tensão/temperatura da bateria a cada 5 s
# - CPU do sistema inteiro e dos processos da câmera: tempo acumulado no início e no fim
# Uso: medir-consumo.ps1 -Serial IP:PORTA -Segundos 300 -Nome "app-rust"
param([string]$Serial, [int]$Segundos = 300, [string]$Nome = 'teste', [string]$Saida = "$env:TEMP\consumo")
$adb = "$env:USERPROFILE\scrcpy\adb.exe"
New-Item -ItemType Directory -Force $Saida | Out-Null
$ps = '/sys/class/power_supply/battery'
$filtro = 'camera|lumicam|app_process|media|codec|surfaceflinger|system_server|adbd|wpa_supplicant'

function Ler-Cpu([bool]$StatPrimeiro) {
  # "TOTAL <jiffies ocupados> <jiffies totais>" + "pid nome utime+stime" de cada processo do filtro
  $loop = "for p in /proc/[0-9]*; do n=`$(cat `$p/cmdline 2>/dev/null | tr '\0' ' ' | cut -c1-60); case `"`$n`" in *camera*|*lumicam*|*app_process*|*media*|*codec*|*surfaceflinger*|*system_server*|*adbd*|*wpa_supplicant*) echo `"P `$(cut -d' ' -f1 `$p/stat) `$(awk '{print `$14+`$15}' `$p/stat) `$n`";; esac; done"; $cmd = if ($StatPrimeiro) { "head -1 /proc/stat; $loop" } else { "$loop; head -1 /proc/stat" }
  $r = & $adb -s $Serial shell $cmd
  $statLinha = ($r | Where-Object { $_ -like 'cpu *' } | Select-Object -First 1)
  $c = ($statLinha -split '\s+')[1..10] | ForEach-Object { [double]$_ }
  $idle = $c[3] + $c[4]
  $tot = ($c | Measure-Object -Sum).Sum
  $procs = @{}
  foreach ($l in $r) {
    if ($l -match '^P (\d+) (\d+) (.+)$') { $procs[$Matches[1]] = @{ t = [double]$Matches[2]; n = $Matches[3].Trim() } }
  }
  @{ ocupado = $tot - $idle; total = $tot; procs = $procs }
}

$ini = & $adb -s $Serial shell "cat $ps/capacity $ps/temp $ps/status"
$c0 = Ler-Cpu $false
$amostras = @()
$t0 = Get-Date
while (((Get-Date) - $t0).TotalSeconds -lt $Segundos) {
  $r = & $adb -s $Serial shell "cat $ps/current_now $ps/voltage_now $ps/temp"
  $ua = [math]::Abs([double]$r[0]); $uv = [double]$r[1]
  $amostras += [pscustomobject]@{ mA = $ua / 1000; mW = $ua * $uv / 1e12 * 1000; temp = [double]$r[2] / 10 }
  Start-Sleep 5
}
$c1 = Ler-Cpu $true
$dur = ((Get-Date) - $t0).TotalSeconds
$fim = & $adb -s $Serial shell "cat $ps/capacity $ps/temp $ps/status"

# 100 jiffies por segundo e por núcleo; 8 núcleos
$cpuSistema = ($c1.ocupado - $c0.ocupado) / ($c1.total - $c0.total) * 800
$porProc = @()
foreach ($id in $c1.procs.Keys) {
  $a = if ($c0.procs.ContainsKey($id)) { $c0.procs[$id].t } else { 0 }
  $pct = ($c1.procs[$id].t - $a) / $dur
  if ($pct -ge 0.5) { $porProc += [pscustomobject]@{ p = $c1.procs[$id].n; pct = [math]::Round($pct, 1) } }
}
$res = [ordered]@{
  nome = $Nome; segundos = [int]$dur; amostras = $amostras.Count
  corrente_media_mA = [math]::Round(($amostras | Measure-Object mA -Average).Average)
  potencia_media_mW = [math]::Round(($amostras | Measure-Object mW -Average).Average)
  cpu_sistema_pct_de_800 = [math]::Round($cpuSistema, 1)
  temp_inicio = [double]$ini[1] / 10; temp_fim = [double]$fim[1] / 10; temp_max = ($amostras | Measure-Object temp -Maximum).Maximum
  bateria_inicio = $ini[0]; bateria_fim = $fim[0]; status = $fim[2]
  cpu_processos = ($porProc | Sort-Object pct -Descending | ForEach-Object { '{0}={1}%' -f $_.p, $_.pct }) -join '; '
}
$res | ConvertTo-Json | Set-Content "$Saida\$Nome.json" -Encoding UTF8
[pscustomobject]$res | Format-List
