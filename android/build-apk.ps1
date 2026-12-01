# Monta o APK do Lumicam sem Gradle: Rust (NDK) + shim Java + aapt2 + d8 + apksigner.
# Uso: powershell -ExecutionPolicy Bypass -File build-apk.ps1 [-Install]
param([switch]$Install, [string]$Serial = '')
$ErrorActionPreference = 'Stop'
$aqui = Split-Path -Parent $MyInvocation.MyCommand.Path
$raiz = Split-Path -Parent $aqui
$sdk = "$env:USERPROFILE\Android\Sdk"
$bt = "$sdk\build-tools\36.1.0"
$jar = "$sdk\platforms\android-36\android.jar"
$ndkbin = "$sdk\ndk\28c\toolchains\llvm\prebuilt\windows-x86_64\bin"
$jdk = if ($env:JAVA_HOME -and (Test-Path "$env:JAVA_HOME\bin\javac.exe")) { $env:JAVA_HOME } else { (Get-ChildItem 'C:\Program Files\Eclipse Adoptium' -Directory | Where-Object { Test-Path "$($_.FullName)\bin\javac.exe" } | Select-Object -First 1).FullName }
$out = "$aqui\build"
$minSdk = 30

function Run($exe, [string[]]$a) {
  & $exe @a
  if ($LASTEXITCODE -ne 0) { throw "falhou: $exe $($a -join ' ')" }
}

Remove-Item -Recurse -Force $out -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force "$out\gen", "$out\classes", "$out\dex", "$out\lib\arm64-v8a" | Out-Null

Write-Host '1/6 Rust (aarch64-linux-android)...'
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = "$ndkbin\aarch64-linux-android$minSdk-clang.cmd"
$env:CC_aarch64_linux_android = "$ndkbin\aarch64-linux-android$minSdk-clang.cmd"
$env:AR_aarch64_linux_android = "$ndkbin\llvm-ar.exe"
Push-Location $raiz
$ErrorActionPreference = 'Continue'
cargo build --release --target aarch64-linux-android -p lumicam-android
$ErrorActionPreference = 'Stop'
if ($LASTEXITCODE -ne 0) { Pop-Location; throw 'cargo falhou' }
Pop-Location
Copy-Item "$raiz\target\aarch64-linux-android\release\liblumicam.so" "$out\lib\arm64-v8a\"

Write-Host '2/6 recursos (aapt2)...'
Run "$bt\aapt2.exe" @('compile', '--dir', "$aqui\res", '-o', "$out\res.zip")
Run "$bt\aapt2.exe" @('link', '-I', $jar, '--manifest', "$aqui\AndroidManifest.xml", '--min-sdk-version', "$minSdk", '--target-sdk-version', '35', '--java', "$out\gen", '-o', "$out\base.apk", "$out\res.zip")

Write-Host '3/6 Java...'
$fontes = @(Get-ChildItem -Recurse "$aqui\java", "$out\gen" -Filter *.java | ForEach-Object FullName)
Run "$jdk\bin\javac.exe" (@('-nowarn', '-Xlint:-options', '-source', '8', '-target', '8', '-encoding', 'UTF-8', '-bootclasspath', "$jar;$bt\core-lambda-stubs.jar", '-classpath', $jar, '-d', "$out\classes") + $fontes)

Write-Host '4/6 dex (d8)...'
$classes = @(Get-ChildItem -Recurse "$out\classes" -Filter *.class | ForEach-Object FullName)
Run "$bt\d8.bat" (@('--release', '--min-api', "$minSdk", '--lib', $jar, '--output', "$out\dex") + $classes)

Write-Host '5/6 montando...'
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$z = [IO.Compression.ZipFile]::Open("$out\base.apk", 'Update')
[void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($z, "$out\dex\classes.dex", 'classes.dex')
# assets à mão: o aapt2 -A no Windows grava 'assets/fonts\x.ttf' (barra invertida) e o Android não acha
Get-ChildItem -Recurse -File "$aqui\assets" | ForEach-Object {
  $rel = 'assets/' + $_.FullName.Substring("$aqui\assets\".Length).Replace('\', '/')
  [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($z, $_.FullName, $rel)
}
[void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($z, "$out\lib\arm64-v8a\liblumicam.so", 'lib/arm64-v8a/liblumicam.so')
$z.Dispose()
Run "$bt\zipalign.exe" @('-f', '4', "$out\base.apk", "$out\aligned.apk")

Write-Host '6/6 assinando...'
# Chave de assinatura fora do repositório. Ordem: variáveis LUMICAM_KEYSTORE / LUMICAM_KEYSTORE_PASS
# (CI) ou %USERPROFILE%\.android\lumicam-signing.properties (keystore=... e password=...).
# Sem nenhuma das duas, cria uma chave de teste local (só para instalar no próprio aparelho).
$ks = $env:LUMICAM_KEYSTORE; $pass = $env:LUMICAM_KEYSTORE_PASS
$props = "$env:USERPROFILE\.android\lumicam-signing.properties"
if (-not $ks -and (Test-Path $props)) {
  $p = @{}; Get-Content $props | Where-Object { $_ -match '^\s*([^#=]+)=(.*)$' } | ForEach-Object { $p[$Matches[1].Trim()] = $Matches[2].Trim() }
  $ks = $p['keystore']; $pass = $p['password']
}
if (-not $ks) {
  $ks = "$out\debug.jks"; $pass = 'debug-only'
  Run "$jdk\bin\keytool.exe" @('-genkeypair', '-keystore', $ks, '-alias', 'lumicam', '-keyalg', 'RSA', '-keysize', '2048', '-validity', '10000', '-storepass', $pass, '-keypass', $pass, '-dname', 'CN=Lumicam debug')
  Write-Host 'aviso: assinado com chave de teste (não serve para publicar)'
}
$env:JAVA_HOME = $jdk
$env:LUMICAM_KS_PASS = $pass
Run "$bt\apksigner.bat" @('sign', '--ks', $ks, '--ks-pass', 'env:LUMICAM_KS_PASS', '--out', "$out\Lumicam.apk", "$out\aligned.apk")
Remove-Item Env:LUMICAM_KS_PASS
Write-Host "APK pronto: $out\Lumicam.apk ($([math]::Round((Get-Item "$out\Lumicam.apk").Length/1KB)) KB)"

if ($Install) {
  $adb = "$env:USERPROFILE\scrcpy\adb.exe"
  $s = if ($Serial) { @('-s', $Serial) } else { @() }
  & $adb @s install -r "$out\Lumicam.apk"
}
