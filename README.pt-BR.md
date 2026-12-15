<div align="center">

<img src="desktop/assets/icon.png" alt="" width="96" height="96">

# Lumicam

**Transforme seu celular Android em webcam do Windows 11 e caixa de som do PC. Pelo Wi-Fi, cifrado, sem conta.**

Fundo desfocado por IA, chroma key e filtros de cor rodam no PC; o celular só faz o que o hardware dele faz melhor.

[![Última versão](https://img.shields.io/github/v/release/DevilNine/lumicam?label=baixar&color=C6F432&labelColor=18181b)](https://github.com/DevilNine/lumicam/releases/latest)
[![CI](https://github.com/DevilNine/lumicam/actions/workflows/ci.yml/badge.svg)](https://github.com/DevilNine/lumicam/actions/workflows/ci.yml)
[![Licença: MIT](https://img.shields.io/badge/licen%C3%A7a-MIT-C6F432?labelColor=18181b)](LICENSE)
[![Feito em Rust](https://img.shields.io/badge/feito%20em-Rust-C6F432?labelColor=18181b&logo=rust&logoColor=white)](https://www.rust-lang.org)

Português · [English](README.md)

</div>

<p align="center">
  <img src="docs/screenshots/desktop.png" alt="Lumicam no Windows: controles da câmera à direita, prévia pausada" width="880">
</p>

## Por que o Lumicam

Webcam boa é cara, e a câmera do seu bolso é melhor que a maioria delas.
O Lumicam faz o celular aparecer no Windows como uma câmera de verdade, chamada **Lumicam Camera**, que qualquer programa escolhe:
Zoom, Teams, Meet, Discord, OBS, o app Câmera, o navegador.

Ele faz uma coisa só e tenta fazer muito bem:

- **Imagem melhor que a da webcam.** 1080p a até 60 FPS da câmera principal, com fundo desfocado ou trocado por IA,
  chroma key e 7 estilos de cor, tudo processado no PC.
- **Sem atraso acumulado.** O Lumicam mede o atraso o tempo todo e se recupera de engasgos do Wi-Fi em segundos
  ([números abaixo](#medido-não-prometido)).
- **Poupa a bateria do celular.** A câmera alimenta direto o codificador H.264 de hardware, sem passar pela CPU.
  O som do PC chega em PCM puro, então o celular não decodifica nada.
- **Privado de fábrica.** Pareado com um código de 6 dígitos, cifrado de ponta a ponta, nada sai da sua rede local.
- **Um arquivo só.** Um `Lumicam.exe` portátil (~28 MB) com a câmera virtual e o modelo de IA dentro. Sem instalador, sem runtime, sem conta.

## Baixar

| | Download | Precisa de |
|---|---|---|
| **Windows** | [Lumicam.exe](https://github.com/DevilNine/lumicam/releases/latest/download/Lumicam.exe) | Windows 11, 64 bits |
| **Android** | [Lumicam.apk](https://github.com/DevilNine/lumicam/releases/latest/download/Lumicam.apk) | Android 11 ou mais novo, ARM 64 bits |

Cada versão traz o SHA-256 dos dois arquivos.

> [!NOTE]
> O `.exe` ainda não tem assinatura digital, então o SmartScreen pode avisar na primeira vez: clique em **Mais informações** e depois **Executar assim mesmo**.
> No Android, permita que o navegador ou o gerenciador de arquivos instale apps quando ele pedir.

## Como usar

1. Instale o APK no celular e abra o **Lumicam**. Permita a câmera uma vez.
2. Abra o `Lumicam.exe` no PC. Na primeira vez ele pede permissão de administrador uma vez, para registrar a câmera
   **Lumicam Camera** no Windows.
3. Clique em **Parear** ao lado do seu celular e digite o código de 6 dígitos que aparece nele.
4. Escolha a **Lumicam Camera** em qualquer programa. Pronto.

Daí em diante o PC acha o celular sozinho, mesmo se o IP mudar, e só conversa com celulares que você pareou.
Dá para parear vários: o Lumicam conecta no que estiver aberto e só pergunta qual usar quando há dois abertos ao mesmo tempo.
O celular pode ficar de tela apagada (toque em **Apagar a tela**): a câmera continua e a bateria dura muito mais.

**Celular como caixa de som:** ligue **Som** na janela do PC. Escolha **Baixa latência** (~80 ms, para vídeos e chamadas)
ou **Economia** (~300 ms, para música).

Fechar a janela só esconde o Lumicam na bandeja; **Sair** desliga a câmera.
Linha de comando para atalhos e scripts: `Lumicam.exe --cmd mostrar|esconder|parear|reconectar|pausar|ligar|trocar|som|sair`.

> [!TIP]
> **Vem do Lente 2.0?** O Lumicam é o mesmo projeto com nome novo. Instale o APK novo e abra o `.exe` novo:
> as configurações vêm sozinhas, e a câmera é registrada de novo com o nome novo. Depois desinstale o app Lente
> antigo do celular, apague `C:\Program Files\Lente` e pareie mais uma vez.

<p align="center">
  <img src="docs/screenshots/phone.png" alt="Lumicam no celular: no ar, estado da câmera e do som, botão de apagar a tela" width="300">
</p>

## Recursos

**Câmera**
- Lente traseira, frontal e traseiras extras, 720p ou 1080p, 24/30/60 FPS, taxa de 2 a 20 Mb/s.
- Zoom, exposição, lanterna, giro e espelho, controlados pelo PC.
- Quando a câmera do celular oferece: exposição pelo rosto, enquadramento automático (Android 14+), o desfoque do
  próprio celular e estabilização. Rodam no chip da câmera do celular, então o PC não gasta nada com eles.

**Efeitos (no PC)**
- **Fundo por IA:** desfoque, imagem ou cor, recortado pelo MediaPipe Selfie Segmentation rodando na CPU (~23 ms por rodada numa thread própria).
  Ela só roda de novo quando a imagem mexe (até 20 vezes por segundo) e uma vez por segundo quando você fica parado.
  A máscara é mais suavizada onde a imagem está parada e acompanha rápido onde mexeu; na **Alta**, o light wrap deixa a
  luz do fundo vazar alguns pixels sobre a sua borda, e o recorte para de parecer colado.
  **Qualidade Alta** encaixa a borda no cabelo e nos ombros com um filtro guiado rápido (~5 ms por quadro em 960×540);
  **Rápido** pula essa etapa e gasta menos CPU. O desfoque ignora os seus próprios pixels, então não sobra halo claro em volta da cabeça.
- **Chroma key** para fundo verde.
- **7 estilos** e ajuste próprio de brilho, contraste, saturação, temperatura, tom, sombras e nitidez.
- **Luz automática:** clareia aos poucos uma imagem escura e não mexe numa boa (uma consulta de tabela por pixel).
- **LUT (.cube):** o mesmo visual que você usa no Premiere, DaVinci ou Photoshop (~5 ms por quadro em 1080p, só se ligada).
- **Decodificação mais rápida:** o H.264 passa pelo decodificador Media Foundation do próprio Windows, com o OpenH264 de
  reserva. Medido com o celular (1080p30, 10 Mb/s): 7,7 ms por quadro em vez de 12 ms, mesma CPU, menos RAM. O caminho
  pela placa de vídeo existe (`LUMICAM_DECODER=gpu`), mas fica desligado: economizou pouca CPU, dobrou o tempo por quadro
  e usou ~70 MB a mais de RAM.

**Som**
- O som do PC toca no celular (WASAPI loopback, PCM 48 kHz). Silêncio não trafega.
- Dois modos: baixa latência ou economia.

**Confiabilidade**
- Descoberta e reconexão automáticas, mesmo quando o IP do celular muda.
- Controle de atraso nas duas pontas (veja [Arquitetura](#arquitetura)).
- Interface em português e inglês.
- Atualiza sozinho: uma janela oferece cada versão nova, baixa, confere o SHA-256 e reabre.

## Medido, não prometido

Medido num Motorola Moto G54 (MediaTek Dimensity 7020) e num PC com Windows 11 no mesmo Wi-Fi, 1080p.

| O quê | Resultado |
|---|---|
| Quadros por segundo com fundo desfocado por IA | **60 FPS**: 600 quadros em 10 s, 0 pulados |
| Atraso extra com o celular enviando 32 MB/s em paralelo | **3–19 ms** |
| Recuperação depois de o app do PC travar por 3 s | 2.709 ms logo depois → **16 ms** 10 s depois; taxa caiu de 10 para 2,5 Mb/s e voltou |
| Decodificação H.264 no PC | ~3–9 ms por quadro em 1080p30, 0 erros |
| Câmera do Windows vista por outros programas | **~57 FPS**: 567 quadros em 10 s lidos pelo `ffmpeg` (DirectShow), celular em 1080p60 |
| Som, modo baixa latência | 48.000 amostras/s tocadas; fila cai de 239 para ~95 ms em 2 s |
| Som, modo economia | 48.000 amostras/s tocadas; fila fica em ~310–350 ms, como previsto |
| Congelamentos acima de 150 ms vistos por um app (150 s, 1080p30) | **2** (pior 0,19 s); antes da 2.1.3 eram 16 (pior 1,5 s) |
| CPU do app no PC transmitindo 1080p30 | **~34%** de um núcleo; antes da 2.1.3, ~141% |
| CPU do app no PC com a janela fechada (X) ou na bandeja | **menos de 1%** de um núcleo; antes da 2.1.3, ~133% |
| Bateria do celular, tela apagada | parado ~230 mA · só som ~305–340 mA · câmera 1080p60 ~865 mA |

Como foi medido: [`docs/measurements.md`](docs/measurements.md).

## Comparação com o NectarLink

O [NectarLink](https://github.com/thtbee/nectarlink) é um ótimo app completo de integração celular–PC
(notificações, mensagens, chamadas, arquivos, espelhamento de tela, webcam, caixa de som, microfone) para Windows e Linux.
Se você quer tudo isso num app só, use ele. O Lumicam é mais estreito de propósito: só câmera e som, e vai mais fundo nisso.

| | Lumicam | NectarLink |
|---|---|---|
| Celular como webcam do Windows 11 | Sim | Sim |
| Celular como caixa de som do PC | Sim | Sim |
| Fundo por IA (desfoque/troca), chroma key, estilos de cor | Sim, no PC | Não consta no README dele |
| Medição e recuperação contínua do atraso | Sim, [medido](#medido-não-prometido) | Não consta no README dele |
| Notificações, SMS, chamadas, arquivos, espelhamento, microfone | Não | Sim |
| PC com Linux | Não | Sim |
| Versão do Android | 11+ (ARM 64 bits) | 8.0+ |
| Download do PC | Um `.exe` portátil, ~28 MB | Instalador |
| Licença | MIT | GPL-3.0 (apps) / MPL-2.0 (núcleo) |
| Conta ou nuvem | Nenhuma | Nenhuma |

## Privacidade e segurança

- **Pareamento:** [SPAKE2](https://datatracker.ietf.org/doc/rfc9382/) com o código de 6 dígitos da tela do celular.
  Quem está na sua rede não consegue a chave sem ver a tela, e cada tentativa errada queima o código.
- **Toda conexão depois disso:** os dois lados provam que têm a chave com um desafio HMAC-SHA256 e nonces novos.
- **Tráfego:** vídeo, som e mensagens de controle vão todos cifrados com **ChaCha20-Poly1305**.
- **Força bruta:** o celular aceita uma tentativa de pareamento por vez, espera 2 s depois de cada código errado e
  trava o pareamento por 1 minuto depois de 5 erros. Ele também recusa mais de 8 conexões ao mesmo tempo.
- **No PC** a chave do pareamento fica cifrada com a DPAPI do Windows, e a memória compartilhada que leva os quadros
  da câmera só abre para você, para administradores e para o serviço de câmera do Windows (outros usuários do PC não).
- **Sem nuvem, sem conta.** Vídeo e som nunca saem da sua rede. O único acesso à internet é a busca de
  atualização: o app do PC pergunta ao GitHub pela última versão ao abrir e a cada 6 horas (dá para desligar
  na aba *App*), e só instala se o SHA-256 bater com o `SHA256SUMS.txt` da versão.
- **Relatório de desempenho, desligado por padrão.** Se você ligar, o Lumicam guarda só no seu PC FPS,
  congelamentos, tempo de decodificação, uso de CPU e linhas de erro, sem imagem, IP, nome do PC, do usuário
  ou do celular, chave ou identificador. Só sai do PC se você clicar em *Enviar pelo GitHub*, que abre uma
  issue já preenchida para você ler antes de mandar.

Para relatar uma falha de segurança, veja o [SECURITY.md](SECURITY.md).

## Arquitetura

```mermaid
flowchart LR
  subgraph Phone["Celular Android (Rust + shim Java mínimo)"]
    CAM["Camera2 (NDK)"] -- "superfície, sem cópia" --> ENC["Codificador H.264 de hardware"]
    ENC --> VQ["Fila de envio<br/>descarta até o próximo quadro-chave,<br/>ajusta a taxa"]
    SPK["Alto-falante (AAudio)"]
  end
  subgraph PC["PC com Windows 11 (Lumicam.exe, Rust)"]
    DEC["Decodificador H.264: Media Foundation,<br/>OpenH264 de reserva (thread própria)"] --> FX["Efeitos<br/>recorte por IA (ONNX), chroma key, estilos"]
    FX --> SHM["Memória compartilhada<br/>NV12 + BGRA"]
    SHM --> VCAM["Câmera Lumicam<br/>câmera virtual Media Foundation (C++)"]
    VCAM --> APPS["Zoom · Teams · Discord · OBS · navegador"]
    LOOP["WASAPI loopback<br/>PCM 48 kHz"]
  end
  VQ -- "Wi-Fi · TCP · ChaCha20-Poly1305" --> DEC
  LOOP -- "Wi-Fi · cifrado" --> SPK
```

- **Descoberta:** o PC manda uma sonda UDP (broadcast, último IP conhecido e varredura da sub-rede); o celular responde.
- **Controle de atraso no celular:** ele acompanha quantos bytes o TCP ainda não entregou. Quando a rede engasga,
  descarta quadros até o próximo quadro-chave e baixa a taxa em 30%; depois de 2 s de calma, sobe 15%.
- **Controle de atraso no PC:** fila curta, decodificação numa thread e efeitos noutra com vaga para um quadro só,
  e um número de "atraso extra" (chegada − carimbo de tempo, contra o mínimo de 10 s) mostrado ao vivo na janela.
- **Som:** o celular mede a menor fila de reprodução a cada 2 s e corta o atraso fixo que passar do alvo.

| Pasta | O que é |
|---|---|
| `proto/` | Protocolo comum: descoberta, quadros, pareamento SPAKE2, HMAC, cifra (com testes) |
| `desktop/` | App do Windows: janela egui, bandeja, decodificador, efeitos, captura de som, instalador da câmera |
| `android/` | App do celular: núcleo em Rust (`src/`), shim Java mínimo (`java/`), APK montado sem Gradle |
| `camera/` | Câmera virtual do Windows 11 (C++, adaptada do [VCamSample](https://github.com/smourier/VCamSample)) |
| `tools/` | Gerador do ícone, download do SDK, captura da janela, scripts de medir câmera e bateria |

## Compilar

Precisa do Windows 11, do [Rust](https://rustup.rs) e do Visual Studio 2022 (ou mais novo) com a carga de trabalho de C++ para desktop.

```powershell
# 1. Câmera virtual do Windows (C++). Os binários dela vão embutidos no Lumicam.exe.
nuget restore camera\VCamSample.sln
msbuild camera\VCamSample.sln /p:Configuration=Release /p:Platform=x64 /p:PlatformToolset=v143

# 2. App do PC
cargo test -p lumicam-proto -p lumicam
cargo build --release -p lumicam          # -> target\release\Lumicam.exe

# 3. App do celular (baixa o SDK/NDK do Android uma vez, de dl.google.com)
powershell -ExecutionPolicy Bypass -File tools\baixar-sdk.ps1
rustup target add aarch64-linux-android
powershell -ExecutionPolicy Bypass -File android\build-apk.ps1   # -> android\build\Lumicam.apk
```

O APK é montado sem Gradle (`aapt2` + `d8` + `apksigner`). Sem chave própria ele assina com uma chave de teste
descartável. Para usar a sua, crie `%USERPROFILE%\.android\lumicam-signing.properties` com as linhas `keystore=` e `password=`.

Instalar a câmera na mão (opcional, o app faz isso na primeira vez): `Lumicam.exe --install-camera` num terminal de
administrador. Registro: `%APPDATA%\Lumicam\lumicam.log`.

## Contribuir

Relatos de bug, de compatibilidade de celulares e pull requests são bem-vindos. Veja o [CONTRIBUTING.md](CONTRIBUTING.md).

## Licença

[MIT](LICENSE). As partes de terceiros (VCamSample, Geist, Phosphor, modelo do MediaPipe, OpenH264) mantêm as próprias
licenças, listadas em [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
