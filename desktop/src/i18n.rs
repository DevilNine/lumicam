//! Textos da interface em português e inglês. `t("chave")` devolve o texto no idioma atual;
//! `tf("chave", &[...])` troca `{}` pelos valores, na ordem.
//!
//! O idioma vem da configuração ("auto" segue o Windows). Trocar de idioma vale na hora para a
//! janela; mensagens de estado já mostradas mudam na próxima atualização.
use std::sync::atomic::{AtomicU8, Ordering};

#[cfg(not(test))]
static LANG: AtomicU8 = AtomicU8::new(0);
// os testes rodam juntos: o idioma de um não pode mudar o texto que o outro procura
#[cfg(test)]
thread_local!(static LANG: AtomicU8 = const { AtomicU8::new(0) });

fn slot<R>(f: impl FnOnce(&AtomicU8) -> R) -> R {
    #[cfg(not(test))]
    return f(&LANG);
    #[cfg(test)]
    LANG.with(f)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Pt,
    En,
}

pub fn set(code: &str) {
    let l = match code {
        "pt" => Lang::Pt,
        "en" => Lang::En,
        _ => system(),
    };
    slot(|s| s.store(if l == Lang::Pt { 0 } else { 1 }, Ordering::Relaxed));
}

pub fn lang() -> Lang {
    if slot(|s| s.load(Ordering::Relaxed)) == 0 {
        Lang::Pt
    } else {
        Lang::En
    }
}

/// Português se o Windows estiver em português; inglês em qualquer outro idioma.
pub fn system() -> Lang {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    let id = unsafe { GetUserDefaultUILanguage() };
    if id & 0x3FF == 0x16 {
        Lang::Pt
    } else {
        Lang::En
    }
}

pub fn t(key: &str) -> &'static str {
    let en = lang() == Lang::En;
    for (k, pt, e) in STRINGS {
        if *k == key {
            return if en { e } else { pt };
        }
    }
    // chave sem tradução: aparece a própria chave (fácil de achar no teste)
    Box::leak(key.to_string().into_boxed_str())
}

pub fn tf(key: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut s = t(key).to_string();
    for a in args {
        if let Some(i) = s.find("{}") {
            s.replace_range(i..i + 2, &a.to_string());
        }
    }
    s
}

/// Número com a vírgula ou o ponto do idioma.
pub fn num(v: f32, casas: usize) -> String {
    let s = format!("{v:.casas$}");
    if lang() == Lang::Pt {
        s.replace('.', ",")
    } else {
        s
    }
}

const STRINGS: &[(&str, &str, &str)] = &[
    // ---- estados -------------------------------------------------------------------------
    ("phase.streaming", "Ao vivo", "Live"),
    ("phase.connected", "Conectado", "Connected"),
    ("phase.paused", "Pausado", "Paused"),
    ("phase.not_paired", "Sem celular", "No phone"),
    ("phase.retrying", "Reconectando", "Reconnecting"),
    ("phase.searching", "Procurando", "Searching"),
    ("phase.connecting", "Conectando", "Connecting"),
    ("phase.choosing", "Qual celular usar?", "Which phone should I use?"),
    ("phase.starting", "Iniciando", "Starting"),
    ("phase.stopped", "Parado", "Stopped"),
    ("msg.paused", "Câmera e som pausados. O celular fica com a câmera desligada.", "Camera and sound paused. The phone keeps its camera off."),
    ("msg.not_paired", "Nenhum celular pareado ainda. Abra o Lumicam no celular e clique em Parear.", "No phone paired yet. Open Lumicam on your phone and click Pair."),
    ("msg.searching", "Procurando o {} na rede…", "Looking for {} on the network…"),
    ("msg.not_found", "Celular não encontrado. O app Lumicam está aberto no celular, no mesmo Wi-Fi?", "Phone not found. Is the Lumicam app open on the phone, on the same Wi-Fi?"),
    ("msg.searching_many", "Procurando os celulares pareados na rede…", "Looking for your paired phones on the network…"),
    ("msg.not_found_many", "Nenhum celular pareado encontrado. O app Lumicam está aberto em algum deles, no mesmo Wi-Fi?", "No paired phone found. Is the Lumicam app open on one of them, on the same Wi-Fi?"),
    ("msg.choose", "Mais de um celular pareado está com o Lumicam aberto.", "More than one paired phone has Lumicam open."),
    ("msg.connecting_ip", "Conectando em {}…", "Connecting to {}…"),
    ("msg.forgotten", "O celular não reconhece mais este PC. Pareie de novo.", "The phone no longer trusts this PC. Pair again."),
    ("msg.open_failed", "Não consegui abrir a conexão.", "Couldn't open the connection."),
    ("msg.adb_missing", "Plano B indisponível: não achei o adb e o scrcpy-server.", "Fallback unavailable: adb and scrcpy-server not found."),
    ("msg.adb_searching", "Procurando o celular pelo ADB (depuração por Wi-Fi)…", "Looking for the phone over ADB (wireless debugging)…"),
    ("msg.adb_opening", "Abrindo a câmera pelo scrcpy…", "Opening the camera through scrcpy…"),
    ("msg.cam_starting", "Conectado. Ligando a câmera do celular…", "Connected. Turning the phone camera on…"),
    ("msg.audio_only", "Conectado. Câmera desligada; o som do PC toca no celular.", "Connected. Camera off; PC sound plays on the phone."),
    ("msg.switching", "Trocando a câmera…", "Switching camera…"),
    ("msg.link_lost", "A conexão com o celular caiu.", "The connection to the phone dropped."),
    ("msg.no_answer", "O celular parou de responder (Wi-Fi caiu ou o app foi fechado).", "The phone stopped answering (Wi-Fi dropped or the app was closed)."),
    ("msg.no_video", "O celular conectou mas não mandou imagem.", "The phone connected but sent no video."),
    ("msg.talk_failed", "Falha ao falar com o celular.", "Couldn't talk to the phone."),
    ("msg.retry_in", "Nova tentativa em {} s.", "Retrying in {} s."),
    ("err.camera_lost", "A câmera do celular parou (outro app usou a câmera?).", "The phone camera stopped (did another app take it?)."),
    ("err.camera_open", "O celular não conseguiu abrir a câmera.", "The phone couldn't open the camera."),
    ("err.audio_open", "O celular não conseguiu abrir a saída de som.", "The phone couldn't open its audio output."),
    // ---- pareamento -----------------------------------------------------------------------
    ("pair.timeout", "O tempo para digitar o código acabou.", "Time to type the code ran out."),
    ("pair.key_store", "Não consegui guardar a chave (DPAPI).", "Couldn't store the key (DPAPI)."),
    ("pair.wrong_code", "Código errado. Confira o código na tela do celular.", "Wrong code. Check the code on the phone screen."),
    ("pair.locked", "Muitos códigos errados. O celular fechou o pareamento por 1 minuto.", "Too many wrong codes. The phone closed pairing for 1 minute."),
    ("pair.busy", "O celular já está pareando com outro PC. Tente de novo em instantes.", "The phone is already pairing with another PC. Try again in a moment."),
    ("pair.title", "Parear um celular", "Pair a phone"),
    ("pair.how", "Abra o Lumicam no celular, no mesmo Wi-Fi. Ele aparece aqui embaixo.", "Open Lumicam on the phone, on the same Wi-Fi. It shows up below."),
    ("pair.type_code", "Digite o código que apareceu no {}", "Type the code shown on {}"),
    ("pair.confirm", "Confirmar", "Confirm"),
    ("pair.code_hint", "O código tem 6 números", "The code has 6 digits"),
    ("pair.asking", "Pedindo para parear com o {}…", "Asking {} to pair…"),
    ("pair.checking", "Conferindo o código…", "Checking the code…"),
    ("pair.done", "Pareado com o {}.", "Paired with {}."),
    ("pair.done_hint", "Daqui em diante o PC acha o celular sozinho, mesmo se o IP mudar.", "From now on the PC finds the phone by itself, even if its IP changes."),
    ("pair.retry_hint", "Tente de novo: o celular mostra um código novo a cada tentativa.", "Try again: the phone shows a new code on every attempt."),
    ("pair.searching", "Procurando celulares na rede…", "Looking for phones on the network…"),
    ("pair.none", "Nenhum celular encontrado.", "No phone found."),
    ("pair.ready", "pronto para parear", "ready to pair"),
    ("pair.open_app", "abra o app na tela do celular", "open the app on the phone screen"),
    ("pair.button", "Parear", "Pair"),
    ("pair.again", "Procurar de novo", "Search again"),
    ("pair.phone", "Parear celular", "Pair phone"),
    // ---- ações ----------------------------------------------------------------------------
    ("act.cancel", "Cancelar", "Cancel"),
    ("act.close", "Fechar", "Close"),
    ("act.reconnect", "Reconectar agora", "Reconnect now"),
    ("act.turn_on", "Ligar câmera", "Turn camera on"),
    ("act.pause", "Pausar", "Pause"),
    ("act.pause_tip", "Desliga a câmera e o som do celular até você ligar de novo", "Turns the phone camera and sound off until you turn them back on"),
    ("act.resume", "Retomar", "Resume"),
    ("act.hide", "Esconder", "Hide"),
    ("act.hide_tip", "Vai para a bandeja; a câmera continua funcionando", "Goes to the tray; the camera keeps working"),
    ("act.quit", "Sair", "Quit"),
    ("act.quit_tip", "Desliga a câmera e fecha o Lumicam", "Turns the camera off and closes Lumicam"),
    ("act.swap", "Trocar câmera", "Switch camera"),
    ("act.open", "Abrir janela", "Open window"),
    ("act.quit_tray", "Sair (desliga a câmera)", "Quit (turns the camera off)"),
    // ---- abas ----------------------------------------------------------------------------
    ("tab.camera", "Câmera", "Camera"),
    ("tab.effects", "Efeitos", "Effects"),
    ("tab.sound", "Som", "Sound"),
    ("tab.phone", "Celular", "Phone"),
    ("tab.app", "App", "App"),
    // ---- câmera --------------------------------------------------------------------------
    ("cam.lens", "Lente", "Lens"),
    ("cam.back", "Traseira", "Back"),
    ("cam.front", "Frontal", "Front"),
    ("cam.external", "Externa", "External"),
    ("cam.resolution", "Resolução", "Resolution"),
    ("cam.fps", "Quadros/s", "Frame rate"),
    ("cam.fps60_note", "Algumas câmeras anunciam 60 mas entregam 30.", "Some cameras advertise 60 but deliver 30."),
    ("cam.quality", "Qualidade", "Quality"),
    ("cam.quality_tip", "Menos Mb/s gasta menos bateria e Wi-Fi. De 6 a 10 já fica nítido em 1080p. Se a rede apertar, o Lumicam baixa sozinho e volta depois.", "Fewer Mb/s use less battery and Wi-Fi. 6 to 10 is already sharp at 1080p. If the network gets tight, Lumicam lowers it and recovers later."),
    ("cam.controls", "Ajustes da lente", "Lens controls"),
    ("cam.zoom", "Zoom", "Zoom"),
    ("cam.exposure", "Exposição", "Exposure"),
    ("cam.torch", "Lanterna", "Flashlight"),
    ("cam.face", "Exposição pelo rosto", "Face-priority exposure"),
    ("cam.face_tip", "A câmera do celular acerta luz, foco e cor no seu rosto, mesmo com janela clara atrás. Não gasta nada no PC.", "The phone camera sets light, focus and color on your face, even with a bright window behind you. Costs nothing on the PC."),
    ("cam.framing", "Enquadramento automático", "Auto framing"),
    ("cam.framing_tip", "O próprio celular aproxima e segue você no quadro (Android 14 ou mais novo, se a câmera tiver).", "The phone itself zooms and follows you in the frame (Android 14 or newer, if the camera supports it)."),
    ("cam.bokeh", "Desfoque do celular", "Phone background blur"),
    ("cam.bokeh_tip", "Desfoque de fundo feito pela câmera do celular. O PC não gasta nada; deixe o fundo do Lumicam em Real.", "Background blur done by the phone camera. Costs nothing on the PC; keep Lumicam's background on Real."),
    ("cam.stabilize", "Estabilização", "Stabilization"),
    ("cam.stabilize_tip", "Para o celular na mão. No tripé, deixe desligada: ela corta um pouco a imagem e atrasa.", "For a hand-held phone. On a tripod, leave it off: it crops the picture a little and adds delay."),
    ("cam.image", "Imagem", "Image"),
    ("cam.rotate", "Girar", "Rotate"),
    ("cam.mirror", "Espelhar", "Mirror"),
    ("cam.pc_side", "Feito no PC: não gasta bateria do celular.", "Done on the PC: costs the phone no battery."),
    ("cam.section", "Câmera", "Camera"),
    ("cam.stream", "Transmissão", "Stream"),
    // ---- efeitos --------------------------------------------------------------------------
    ("fx.look", "Visual", "Look"),
    ("fx.preset.Off", "Natural", "Natural"),
    ("fx.preset.Enhance", "Realce", "Enhance"),
    ("fx.preset.Warm", "Quente", "Warm"),
    ("fx.preset.Cool", "Frio", "Cool"),
    ("fx.preset.Vivid", "Vívido", "Vivid"),
    ("fx.preset.Mono", "P&B", "Mono"),
    ("fx.preset.Cinema", "Cinema", "Cinema"),
    ("fx.preset.LowLight", "Pouca luz", "Low light"),
    ("fx.preset.Custom", "Seu", "Custom"),
    ("fx.brightness", "Brilho", "Brightness"),
    ("fx.contrast", "Contraste", "Contrast"),
    ("fx.saturation", "Saturação", "Saturation"),
    ("fx.temperature", "Temperatura", "Temperature"),
    ("fx.tint", "Tom", "Tint"),
    ("fx.gamma", "Sombras", "Shadows"),
    ("fx.sharpness", "Nitidez", "Sharpness"),
    ("fx.custom_hint", "Mexer em qualquer controle cria o seu visual.", "Moving any slider makes it your own look."),
    ("fx.reset", "Zerar", "Reset"),
    ("fx.auto_light", "Luz automática", "Auto light"),
    ("fx.auto_light_tip", "Clareia o rosto quando a imagem está escura e escurece quando estoura, aos poucos. Quase não gasta nada.", "Brightens a dark picture and tames a blown-out one, gradually. Costs almost nothing."),
    ("fx.lut", "LUT (.cube)", "LUT (.cube)"),
    ("fx.lut_tip", "O mesmo visual que você usa no Premiere, DaVinci ou Photoshop. Exporte a LUT como .cube 3D.", "The same look you use in Premiere, DaVinci or Photoshop. Export the LUT as a 3D .cube."),
    ("fx.pick_lut", "Escolher LUT…", "Choose LUT…"),
    ("fx.lut_strength", "Força da LUT", "LUT strength"),
    ("fx.lut_remove", "Tirar", "Remove"),
    ("fx.background", "Fundo", "Background"),
    ("fx.bg.None", "Real", "Real"),
    ("fx.bg.Blur", "Desfocar", "Blur"),
    ("fx.bg.Image", "Imagem", "Image"),
    ("fx.bg.Color", "Cor", "Color"),
    ("fx.cutout", "Recorte", "Cutout"),
    ("fx.cut.Ai", "IA", "AI"),
    ("fx.cut.Chroma", "Tela verde", "Green screen"),
    ("fx.cut_ai_tip", "A IA acha você em qualquer fundo (MediaPipe, roda no PC).", "AI finds you on any background (MediaPipe, runs on the PC)."),
    ("fx.cut_chroma_tip", "Tira uma cor do fundo: use com tela verde ou azul.", "Removes one color: use with a green or blue screen."),
    ("fx.quality", "Qualidade", "Quality"),
    ("fx.q.Fast", "Rápido", "Fast"),
    ("fx.q.High", "Alta", "High"),
    ("fx.quality_tip", "Alta encaixa a borda no cabelo e nos ombros (filtro guiado); Rápido gasta menos CPU.", "High snaps the edge to hair and shoulders (guided filter); Fast uses less CPU."),
    ("fx.blur", "Desfoque", "Blur"),
    ("fx.edge", "Borda", "Edge"),
    ("fx.edge_tip", "Mais alto = recorte mais justo em volta de você.", "Higher = tighter cutout around you."),
    ("fx.key_color", "Cor da tela", "Screen color"),
    ("fx.tolerance", "Tolerância", "Tolerance"),
    ("fx.softness", "Suavidade", "Softness"),
    ("fx.pick_image", "Escolher imagem…", "Choose image…"),
    ("fx.no_image", "Nenhuma imagem escolhida", "No image chosen"),
    ("fx.color", "Cor", "Color"),
    ("fx.cost", "Efeitos: {} ms por quadro", "Effects: {} ms per frame"),
    ("fx.ai_cost", "IA: {} ms", "AI: {} ms"),
    ("fx.ai_error", "A IA do recorte não carregou: {}", "The cutout AI didn't load: {}"),
    // ---- som ------------------------------------------------------------------------------
    ("snd.title", "Celular como caixa de som", "Phone as a speaker"),
    ("snd.desc", "O som do PC toca no celular, cifrado pelo Wi-Fi. Sem driver: o Lumicam grava o que está tocando na saída escolhida.", "PC sound plays on the phone, encrypted over Wi-Fi. No driver: Lumicam captures what's playing on the chosen output."),
    ("snd.enable", "Tocar no celular", "Play on phone"),
    ("snd.mode", "Modo", "Mode"),
    ("snd.mode.Low", "Baixa latência", "Low latency"),
    ("snd.mode.Eco", "Economia", "Battery saver"),
    ("snd.low_tip", "~80 ms de atraso. Bom para vídeo e jogos.", "~80 ms delay. Good for video and games."),
    ("snd.eco_tip", "~300 ms de atraso e bem menos bateria: o Wi-Fi do celular pode cochilar entre os pacotes. Bom para música e podcast.", "~300 ms delay and much less battery: the phone's Wi-Fi may doze between packets. Good for music and podcasts."),
    ("snd.output", "Capturar de", "Capture from"),
    ("snd.default", "Saída padrão do Windows", "Windows default output"),
    ("snd.level", "Nível", "Level"),
    ("snd.buffer", "No celular", "On phone"),
    ("snd.silence", "Silêncio não trafega: sem som tocando, nada é enviado.", "Silence isn't sent: with nothing playing, nothing goes over the network."),
    ("snd.tip_only_phone", "Para o som sair só no celular, escolha uma saída virtual como padrão do Windows (ex.: VB-CABLE) e capture dela.", "To hear sound only on the phone, make a virtual output the Windows default (e.g. VB-CABLE) and capture from it."),
    ("snd.adb", "O som no celular precisa da conexão Wi-Fi direta (não funciona no modo ADB).", "Sound on the phone needs the direct Wi-Fi connection (not available in ADB mode)."),
    ("snd.drops", "{} pacotes descartados para não atrasar", "{} packets dropped to avoid lag"),
    // ---- celular --------------------------------------------------------------------------
    ("ph.connection", "Conexão", "Connection"),
    ("ph.wifi", "Wi-Fi direto", "Direct Wi-Fi"),
    ("ph.adb", "ADB", "ADB"),
    ("ph.conn_tip", "Wi-Fi direto: o app do celular manda o vídeo cifrado pela rede.\nADB: plano B pela depuração por Wi-Fi e o scrcpy.", "Direct Wi-Fi: the phone app sends encrypted video over the network.\nADB: fallback through wireless debugging and scrcpy."),
    ("ph.adb_hint", "Plano B: usa a depuração por Wi-Fi e o scrcpy. Gasta mais bateria e não tem som.", "Fallback: uses wireless debugging and scrcpy. Uses more battery and has no sound."),
    ("ph.last_ip", "Último IP {}", "Last IP {}"),
    ("ph.in_use", "Em uso · {}", "In use · {}"),
    ("ph.open_now", "Aberto agora", "Open now"),
    ("ph.use", "Usar este", "Use this one"),
    ("ph.last_used", "usado por último", "last used"),
    ("ph.also_open", "{} também está com o Lumicam aberto.", "{} also has Lumicam open."),
    ("ph.switch", "Trocar de celular", "Switch phone"),
    ("ph.keep_current", "Manter o atual", "Keep current"),
    ("ph.forget", "Esquecer", "Forget"),
    ("ph.forget_q", "Esquecer o {}?", "Forget {}?"),
    ("ph.forget_desc", "O PC para de aceitar este celular. Para usar de novo, vai precisar de um código novo.", "This PC stops trusting the phone. You'll need a new code to use it again."),
    ("ph.keep", "Manter", "Keep"),
    ("ph.pair_other", "Parear outro", "Pair another"),
    ("ph.none", "Nenhum celular pareado ainda.", "No phone paired yet."),
    ("ph.health", "Saúde", "Health"),
    ("ph.battery", "Bateria", "Battery"),
    ("ph.temp", "Temperatura", "Temperature"),
    ("ph.current", "Consumo", "Draw"),
    ("ph.cpu", "CPU do app", "App CPU"),
    ("ph.charging", "carregando", "charging"),
    ("ph.low", "baixa", "low"),
    ("ph.hot", "quente demais", "too hot"),
    ("ph.warm", "esquentando", "warming up"),
    ("ph.security", "Segurança", "Security"),
    ("ph.security_desc", "Pareado por código de 6 dígitos (SPAKE2). Vídeo e som cifrados com ChaCha20-Poly1305, chaves novas a cada conexão. Nada passa pela internet.", "Paired with a 6-digit code (SPAKE2). Video and sound encrypted with ChaCha20-Poly1305, fresh keys every connection. Nothing goes through the internet."),
    // ---- apps pesados no celular ------------------------------------------------------------
    ("hv.title", "Apps pesados no celular", "Heavy apps on the phone"),
    ("hv.watch", "Avisar sozinho", "Warn me"),
    ("hv.watch_tip", "Com o vídeo ou o som ligados, o Lumicam olha a memória e a temperatura do celular a cada minuto. Se ele estiver apertado, mostra os apps pesados e pergunta se pode fechar. Nunca fecha nada sem você confirmar.", "While video or sound is on, Lumicam checks the phone's memory and temperature every minute. If it's struggling, it lists the heavy apps and asks before closing them. It never closes anything without your OK."),
    ("hv.scan", "Procurar agora", "Check now"),
    ("hv.review", "Revisar e fechar", "Review and close"),
    ("hv.needs_adb", "Precisa da depuração por Wi-Fi (ADB) ligada no celular: o Android não deixa um app fechar outros sozinho.", "Needs wireless debugging (ADB) on the phone: Android doesn't let an app close other apps by itself."),
    ("hv.no_adb", "Falta o scrcpy/adb neste PC (pasta scrcpy na sua pasta de usuário).", "scrcpy/adb is missing on this PC (scrcpy folder in your user folder)."),
    ("hv.no_device", "Celular não encontrado pelo ADB. Ligue a depuração por Wi-Fi nas opções do desenvolvedor.", "Phone not found over ADB. Turn on wireless debugging in developer options."),
    ("hv.none", "Nenhum app pesado em segundo plano", "No heavy background apps"),
    ("hv.mem", "Memória livre: {} de {} GB", "Free memory: {} of {} GB"),
    ("hv.ask", "Estes apps estão gastando memória ou processador em segundo plano. Marque os que podem ser fechados:", "These apps are using memory or CPU in the background. Tick the ones that can be closed:"),
    ("hv.in_use", "em uso (som ou notificação)", "in use (sound or notification)"),
    ("hv.cached", "parado na memória", "idle in memory"),
    ("hv.bg", "rodando em segundo plano", "running in the background"),
    ("hv.warn", "Fechar para o app por completo: ele para de mandar notificações até você abrir de novo. Nada é apagado.", "Closing stops the app completely: it won't send notifications until you open it again. Nothing is deleted."),
    ("hv.close", "Fechar selecionados", "Close selected"),
    ("hv.not_now", "Agora não", "Not now"),
    ("hv.ok", "OK", "OK"),
    ("hv.closing", "Fechando...", "Closing..."),
    ("hv.scanning", "Procurando...", "Checking..."),
    ("hv.closed", "Fechados: {}. Memória livre: {} → {} GB.", "Closed: {}. Free memory: {} → {} GB."),
    ("hv.close_failed", "Nenhum app foi fechado (o celular recusou ou o app voltou sozinho).", "No app was closed (the phone refused or the app restarted by itself)."),
    // ---- telemetria -----------------------------------------------------------------------
    ("tel.fps", "Quadros/s", "FPS"),
    ("tel.delay", "Atraso extra", "Extra delay"),
    ("tel.delay_tip", "Quanto a rede está atrasando agora, comparado ao melhor momento dos últimos 10 s. Se subir, o Lumicam pula para a imagem mais nova em vez de acumular.", "How much the network is delaying right now, compared to the best moment of the last 10 s. If it grows, Lumicam jumps to the newest image instead of piling up."),
    ("tel.rate", "Taxa", "Bitrate"),
    ("tel.battery", "Bateria", "Battery"),
    ("tel.temp", "Temperatura", "Temperature"),
    ("tel.low", "baixo", "low"),
    ("tel.adapting", "rede apertada", "network tight"),
    ("tel.skipped", "{} quadros pulados para ficar em tempo real", "{} frames skipped to stay real-time"),
    // ---- app --------------------------------------------------------------------------------
    ("app.language", "Idioma", "Language"),
    ("app.lang.auto", "Auto", "Auto"),
    ("app.wincam", "Câmera do Windows", "Windows camera"),
    ("app.wincam_ok", "\"{}\" disponível nos apps", "\"{}\" available to apps"),
    ("app.wincam_missing", "A câmera do Windows ainda não foi instalada.", "The Windows camera isn't installed yet."),
    ("app.wincam_install", "Instalar câmera", "Install camera"),
    ("app.wincam_install_tip", "Pede permissão de administrador uma vez para registrar a câmera no Windows 11.", "Asks for administrator permission once to register the camera with Windows 11."),
    ("app.wincam_installing", "Instalando…", "Installing…"),
    ("app.wincam_needs11", "Precisa do Windows 11.", "Requires Windows 11."),
    ("app.log", "Pasta do registro", "Open log folder"),
    ("app.about", "Sobre", "About"),
    ("app.about_desc", "Lumicam é livre e de código aberto (MIT).", "Lumicam is free and open source (MIT)."),
    ("app.repo", "Código no GitHub", "Source on GitHub"),
    ("app.commands", "Atalhos de linha de comando: Lumicam.exe --cmd mostrar|parear|reconectar|pausar|ligar|trocar|sair", "Command line: Lumicam.exe --cmd show|pair|reconnect|pause|resume|swap|quit"),
    ("upd.title", "Nova atualização disponível", "Update available"),
    ("upd.body", "O Lumicam {} está pronto para instalar. Você está na versão {}.", "Lumicam {} is ready to install. You have version {}."),
    ("upd.how", "O app baixa do GitHub, confere o SHA-256 e reabre sozinho. Pode pedir permissão de administrador.", "The app downloads it from GitHub, checks the SHA-256 and reopens by itself. It may ask for administrator permission."),
    ("upd.now", "Atualizar", "Update"),
    ("upd.later", "Depois", "Later"),
    ("upd.notes", "Ver novidades", "What's new"),
    ("upd.downloading", "Baixando e conferindo…", "Downloading and checking…"),
    ("upd.restarting", "Reabrindo na versão nova…", "Reopening in the new version…"),
    ("upd.failed", "A atualização não terminou. O Lumicam continua na versão atual.", "The update didn't finish. Lumicam stays on the current version."),
    ("upd.err_admin", "O Windows não deu permissão de administrador para trocar o programa.", "Windows didn't grant administrator permission to replace the program."),
    ("upd.err_net", "Sem conexão com o GitHub. Confira a internet e tente de novo.", "Can't reach GitHub. Check your internet and try again."),
    ("upd.err_hash", "O arquivo baixado não bate com o publicado, então não foi instalado.", "The downloaded file doesn't match the published one, so it wasn't installed."),
    ("upd.err_other", "Não consegui trocar o programa. O registro tem os detalhes.", "Couldn't replace the program. The log has the details."),
    ("upd.close", "Fechar", "Close"),
    ("upd.manual", "Baixar pelo site", "Download from the website"),
    ("upd.section", "Atualizações", "Updates"),
    ("upd.version", "Versão {}", "Version {}"),
    ("upd.latest", "Versão {}, a mais nova", "Version {}, the latest"),
    ("upd.available", "Versão {} disponível", "Version {} available"),
    ("upd.checking", "Procurando…", "Checking…"),
    ("upd.check_failed", "Não consegui consultar o GitHub", "Couldn't reach GitHub"),
    ("upd.check", "Procurar atualizações", "Check for updates"),
    ("upd.auto", "Procurar sozinho", "Check automatically"),
    ("upd.auto_tip", "Consulta o GitHub ao abrir e a cada 6 horas. Nada sobre você é enviado.", "Asks GitHub when opening and every 6 hours. Nothing about you is sent."),
    ("tel.section", "Relatório de desempenho", "Performance report"),
    ("tel.toggle", "Anotar desempenho e erros", "Record performance and errors"),
    ("tel.desc", "Fica só neste PC: FPS, engasgos, uso de CPU e erros, sem imagem, IP, nomes ou identificadores. Só sai daqui se você clicar em Enviar pelo GitHub.", "Stays on this PC: FPS, stutters, CPU use and errors, with no image, IP, names or identifiers. It only leaves if you click Send via GitHub."),
    ("tel.view", "Ver relatório", "View report"),
    ("tel.send", "Enviar pelo GitHub", "Send via GitHub"),
    ("tel.send_tip", "Abre uma issue já preenchida no navegador; você revisa o texto antes de enviar.", "Opens a pre-filled issue in the browser; you review the text before sending."),
    ("net.other_device", "Outro aparelho respondeu nesse endereço.", "Another device answered at that address."),
    ("net.no_proof", "O aparelho não provou a chave (não é o celular pareado).", "The device didn't prove the key (it isn't the paired phone)."),
    ("net.unexpected", "Resposta inesperada do celular.", "Unexpected answer from the phone."),
    ("net.connect", "Não conectei no celular: {}", "Couldn't connect to the phone: {}"),
    ("net.pair_math", "Falha no cálculo do pareamento.", "Pairing calculation failed."),
    ("net.other_key", "O celular respondeu com uma chave diferente.", "The phone answered with a different key."),
    ("vc.not_done", "A instalação da câmera não terminou. A permissão foi negada?", "The camera installation didn't finish. Was permission denied?"),
    ("vc.no_admin", "O Windows não deixou abrir como administrador.", "Windows didn't allow running as administrator."),
    ("vc.exit", "O instalador da câmera saiu com o código {}.", "The camera installer exited with code {}."),
    ("vc.write", "Não consegui gravar {}: {}", "Couldn't write {}: {}"),
    ("vc.register", "O Windows não registrou a câmera ({}).", "Windows didn't register the camera ({})."),
    ("vc.memory", "Memória da câmera: {}", "Camera memory: {}"),
    ("vc.no_start", "A câmera do Windows não abriu (código {}).", "The Windows camera didn't start (code {})."),
    ("app.profile_cam", "Cópia de teste: a câmera do Windows fica com o Lumicam instalado.", "Test copy: the Windows camera stays with the installed Lumicam."),
    ("app.camera_err", "Não consegui preparar a câmera virtual:\n{}", "Couldn't prepare the virtual camera:\n{}"),
    ("tray.tip", "Lumicam: {}", "Lumicam: {}"),
    ("tray.streaming", "Ao vivo · {} FPS", "Live · {} FPS"),
    ("tray.no_signal", "Sem sinal, reconectando…", "No signal, reconnecting…"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_unique() {
        let mut seen = std::collections::HashSet::new();
        for (k, _, _) in STRINGS {
            assert!(seen.insert(*k), "chave repetida: {k}");
        }
    }

    #[test]
    fn format_args() {
        set("en");
        assert_eq!(tf("msg.searching", &[&"Pixel"]), "Looking for Pixel on the network…");
        set("pt");
        assert_eq!(num(1.5, 1), "1,5");
    }
}
