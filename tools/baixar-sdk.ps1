# Baixa só o necessário do Android SDK/NDK (grátis, dl.google.com) para compilar o app do celular.
$ErrorActionPreference = 'Continue'
$sdk = "$env:USERPROFILE\Android\Sdk"
$dl = "$env:USERPROFILE\Android\_downloads"
New-Item -ItemType Directory -Force $sdk, $dl | Out-Null
$base = 'https://dl.google.com/android/repository'
$itens = @(
  @{ zip = 'platform-36_r02.zip';               dest = "$sdk\platforms";   nome = 'android-36' },
  @{ zip = 'build-tools_r36.1_windows.zip';     dest = "$sdk\build-tools"; nome = '36.1.0' },
  @{ zip = 'android-ndk-r28c-windows.zip';      dest = "$sdk\ndk";         nome = '28c' }
)
foreach ($i in $itens) {
  $arq = Join-Path $dl $i.zip
  if (-not (Test-Path $arq)) {
    Write-Host "Baixando $($i.zip)..."
    curl.exe -L --fail -s -o $arq "$base/$($i.zip)"
    if ($LASTEXITCODE -ne 0) { Write-Host "FALHOU $($i.zip)"; continue }
  }
  $alvo = Join-Path $i.dest $i.nome
  if (Test-Path $alvo) { Write-Host "Já existe $alvo"; continue }
  New-Item -ItemType Directory -Force $i.dest | Out-Null
  $tmp = Join-Path $i.dest ('_x_' + $i.nome)
  Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
  tar.exe -xf $arq -C (New-Item -ItemType Directory -Force $tmp).FullName
  $dentro = Get-ChildItem $tmp | Select-Object -First 1
  Move-Item $dentro.FullName $alvo
  Remove-Item -Recurse -Force $tmp
  Write-Host "OK $alvo"
}
Get-ChildItem $sdk -Directory -Recurse -Depth 1 | Select-Object FullName
