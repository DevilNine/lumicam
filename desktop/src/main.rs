//! Lumicam (PC): recebe o vídeo do app Android pelo Wi-Fi (ou pelo ADB, plano B), aplica os
//! efeitos e entrega na câmera nativa do Windows "Lumicam Camera". Também manda o som do PC
//! para o celular tocar (celular como caixa de som).
#![windows_subsystem = "windows"]

mod adb;
mod audio;
mod config;
mod core;
mod devices;
mod fx;
mod heavy;
mod hwdec;
mod i18n;
mod look;
mod net;
mod nn;
mod shortcut;
mod tray;
mod ui;
mod vcam;
mod telemetry;
mod update;
mod video;

use std::io::Write;
use std::sync::atomic::Ordering;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Instância única e canal de comandos sem porta TCP: o Windows reserva faixas de portas
/// (Hyper-V/WSL, mudam a cada reinício) e um bind recusado fazia o app achar que já estava aberto.
const MUTEX_NAME: &str = r"Local\LumicamInstance";
const PIPE_NAME: &str = r"\\.\pipe\Lumicam";
static LOG: OnceLock<Mutex<Option<LogFile>>> = OnceLock::new();

/// Registro com limite: um erro que se repete por dias não pode encher o disco. Ao passar do
/// limite, o arquivo vira `lumicam-antigo.log` (só um) e outro começa.
struct LogFile {
    file: std::fs::File,
    path: std::path::PathBuf,
    len: u64,
}
const LOG_MAX: u64 = 2 << 20;

impl LogFile {
    fn new(path: std::path::PathBuf, append: bool) -> std::io::Result<LogFile> {
        let file = if append { std::fs::OpenOptions::new().append(true).create(true).open(&path)? } else { std::fs::File::create(&path)? };
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(LogFile { file, path, len })
    }

    fn write(&mut self, line: &str) {
        if self.len + line.len() as u64 > LOG_MAX {
            let _ = std::fs::rename(&self.path, self.path.with_file_name("lumicam-antigo.log"));
            // se não der para começar outro, para de escrever em vez de crescer sem fim
            match LogFile::new(self.path.clone(), false) {
                Ok(l) => *self = l,
                Err(_) => return,
            }
        }
        if self.file.write_all(line.as_bytes()).is_ok() {
            self.len += line.len() as u64;
        }
    }
}

pub fn log(msg: &str) {
    let line = format!("{} {msg}\n", now_hms());
    if let Some(m) = LOG.get() {
        if let Some(f) = m.lock().unwrap().as_mut() {
            f.write(&line);
        }
    }
    telemetry::log_line(&line);
}

/// Abre um link no navegador padrão.
pub fn open_url(url: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), w("open").as_ptr(), w(url).as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
    }
}

/// Sobe a prioridade da thread atual (decodificar e converter o vídeo): com o PC ocupado por
/// outros programas, ela não fica esperando a vez e a câmera não engasga.
pub fn boost_thread() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

/// Abre o log; se o arquivo estiver preso (outro processo, antivírus), usa um nome com o PID
/// em vez de rodar o app inteiro sem log.
fn open_log(dir: &std::path::Path, append: bool) -> Option<LogFile> {
    // depois de uma atualização, continua o registro da versão anterior (o que aconteceu na
    // troca fica junto)
    LogFile::new(dir.join("lumicam.log"), append)
        .or_else(|_| LogFile::new(dir.join(format!("lumicam-{}.log", std::process::id())), false))
        .ok()
}

fn now_hms() -> String {
    #[link(name = "kernel32")]
    extern "system" {
        /// SYSTEMTIME: ano, mês, dia da semana, dia, hora, minuto, segundo, milissegundo
        fn GetLocalTime(t: *mut [u16; 8]);
    }
    let mut t = [0u16; 8];
    // SAFETY: SYSTEMTIME são 8 WORDs seguidas
    unsafe { GetLocalTime(&mut t) };
    format!("{:02}:{:02}:{:02}", t[4], t[5], t[6])
}

/// Desligar: sempre fecha, mesmo se algo travar (cão de guarda de 4 s).
pub fn quit(sh: &Arc<core::Shared>) {
    if sh.quitting.swap(true, Ordering::SeqCst) {
        return;
    }
    log("saindo");
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(4));
        std::process::exit(0);
    });
    let sh = sh.clone();
    std::thread::spawn(move || {
        sh.send(core::Cmd::Quit);
        if let Ok(mut h) = sh.host.lock() {
            // o aviso de parar vale para o PC todo: um perfil de teste desligaria a câmera do instalado
            if config::profile().is_none() {
                h.stop();
            }
        }
        std::process::exit(0);
    });
}

fn message_box(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
    let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    unsafe { MessageBoxW(std::ptr::null_mut(), w(text).as_ptr(), w("Lumicam").as_ptr(), MB_ICONERROR) };
}

/// Comandos para a instância aberta (atalhos/scripts): mostrar, parear, codigo:NNNNNN,
/// reconectar, pausar, ligar, trocar, sair.
fn handle_local(sh: &Arc<core::Shared>, cmd: &str) {
    log(&format!("comando local: {}", if cmd.starts_with("codigo:") || cmd.starts_with("code:") { "codigo:******" } else { cmd }));
    match cmd {
        "parear" | "pair" => {
            let found = net::discover(&[], &[], net::Reach::Full, Duration::from_millis(2500));
            match found.into_iter().find(|f| f.ann.pairing) {
                Some(f) => sh.send(core::Cmd::PairWith(f)),
                None => log("parear: nenhum celular com o app aberto na tela"),
            }
        }
        "reconectar" | "reconnect" => sh.send(core::Cmd::Reconnect),
        "pausar" | "pause" => sh.send(core::Cmd::Enable(false)),
        "ligar" | "resume" => sh.send(core::Cmd::Enable(true)),
        "trocar" | "swap" => ui::swap_camera(sh),
        "sair" | "quit" => quit(sh),
        "verificar" | "check-update" => update::check(sh),
        // instala a versão já encontrada (scripts e testes; na janela é o botão Atualizar)
        "atualizar" | "update" => update::install(sh),
        "esconder" | "hide" => sh.set_visible(false),
        "som" | "sound" => {
            let on = !sh.cfg().audio_enabled;
            sh.update_cfg(|c| c.audio_enabled = on);
            sh.send(core::Cmd::AudioChanged);
        }
        c if c.starts_with("codigo:") || c.starts_with("code:") => {
            let code = c.split_once(':').map(|x| x.1).unwrap_or_default();
            sh.send(core::Cmd::PairCode(code.trim().to_string()))
        }
        // vários celulares: escolher pelo nome (ou ID) e "Manter o atual" do aviso
        c if c.starts_with("escolher:") || c.starts_with("choose:") => {
            let want = c.split_once(':').map(|x| x.1.trim()).unwrap_or_default();
            let st = sh.status();
            match st.choices.iter().chain(&st.others).find(|f| f.ann.id == want || f.ann.name.eq_ignore_ascii_case(want)) {
                Some(f) => sh.send(core::Cmd::Choose(f.ann.id.clone())),
                None => log("escolher: nenhum celular pareado aberto com esse nome"),
            }
        }
        "manter" | "keep" => sh.send(core::Cmd::KeepCurrent),
        _ => ui::show_window(sh),
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// true = esta é a primeira cópia aberta nesta sessão do Windows.
fn take_instance() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let name = wide(&config::scoped(MUTEX_NAME));
    // o handle fica aberto até o processo sair (é ele que marca "já aberto")
    let h = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if h.is_null() {
        return true; // sem mutex não dá para saber; melhor abrir do que sumir calado
    }
    unsafe { GetLastError() != ERROR_ALREADY_EXISTS }
}

/// Manda um comando para a instância aberta pelo pipe. Tenta por ~3 s
/// (a outra cópia pode estar acabando de abrir e ainda sem pipe).
fn send_local(cmd: &str) -> bool {
    for _ in 0..30 {
        match std::fs::OpenOptions::new().write(true).open(config::scoped(PIPE_NAME)) {
            Ok(mut f) => return f.write_all(cmd.as_bytes()).is_ok(),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    false
}

/// Servidor do pipe: cada cliente escreve um comando curto e fecha.
fn serve_local(sh: Arc<core::Shared>) {
    use std::io::Read;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_INBOUND;
    use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT};
    std::thread::spawn(move || {
        let name = wide(&config::scoped(PIPE_NAME));
        loop {
            // segurança padrão: só o próprio usuário (e admin/sistema) consegue escrever
            let h = unsafe {
                CreateNamedPipeW(
                    name.as_ptr(),
                    PIPE_ACCESS_INBOUND,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    PIPE_UNLIMITED_INSTANCES,
                    0,
                    256,
                    0,
                    std::ptr::null(),
                )
            };
            if h == INVALID_HANDLE_VALUE || h.is_null() {
                log(&format!("pipe de comandos: erro {}", unsafe { GetLastError() }));
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
            let ok = unsafe { ConnectNamedPipe(h, std::ptr::null_mut()) } != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
            let f = unsafe { std::fs::File::from_raw_handle(h as _) };
            if !ok {
                continue;
            }
            let sh = sh.clone();
            std::thread::spawn(move || {
                let mut b = Vec::new();
                let _ = f.take(64).read_to_end(&mut b);
                let cmd = String::from_utf8_lossy(&b).trim().to_string();
                if !cmd.is_empty() {
                    handle_local(&sh, &cmd);
                }
            });
        }
    });
}

/// Mensagem de erro que veio do celular: "err.chave: detalhe" vira o texto traduzido.
pub fn i18n_err(e: &str) -> String {
    match e.split_once(':') {
        Some((k, d)) if k.starts_with("err.") => format!("{} ({})", i18n::t(k), d.trim()),
        _ if e.starts_with("err.") => i18n::t(e).to_string(),
        _ => e.to_string(),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // mensagens de antes de ler a configuração (cópias elevadas): no idioma do Windows
    i18n::set("auto");
    // cópia aberta como administrador só para instalar/remover a câmera do Windows
    if args.iter().any(|a| a == "--install-camera") {
        std::process::exit(match vcam::install_elevated() {
            Ok(()) => 0,
            Err(e) => {
                message_box(&e);
                1
            }
        });
    }
    // cópia elevada do atualizador: troca o .exe em Program Files
    if let Some(i) = args.iter().position(|a| a == "--apply-update") {
        let arg = |k: usize| args.get(i + k).map(String::as_str).unwrap_or_default();
        std::process::exit(match update::apply_elevated(std::path::Path::new(arg(1)), arg(2)) {
            Ok(()) => 0,
            Err(e) => {
                message_box(&e);
                1
            }
        });
    }
    if args.iter().any(|a| a == "--uninstall-camera") {
        let _ = vcam::uninstall_elevated();
        return;
    }
    let remote = args.iter().position(|a| a == "--cmd").and_then(|i| args.get(i + 1)).cloned();
    // --cmd: só repassa para a instância aberta
    if let Some(cmd) = remote {
        send_local(&cmd);
        return;
    }
    // versão nova acabou de entrar no lugar: espera a antiga fechar antes de abrir
    if let Some(pid) = args.iter().position(|a| a == "--after-update").and_then(|i| args.get(i + 1)).and_then(|p| p.parse().ok()) {
        update::after_update(pid);
    }
    // instância única: abrir de novo só mostra a janela que já está aberta
    if !take_instance() {
        send_local("mostrar");
        return;
    }
    let dir = config::dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = LOG.set(Mutex::new(open_log(&dir, args.iter().any(|a| a == "--after-update"))));
    log(concat!("Lumicam ", env!("CARGO_PKG_VERSION"), " iniciado"));
    // instalado em Program Files sem atalho (versões até 2.2.0): cria no menu do usuário
    if config::profile().is_none() && std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p == vcam::install_dir())).unwrap_or(false) && !shortcut::exists() {
        std::thread::spawn(|| match shortcut::create(false) {
            Ok(()) => log("atalho criado no menu Iniciar"),
            Err(e) => log(&format!("atalho do menu Iniciar: {e}")),
        });
    }
    // poucas threads de apoio: com uma por núcleo (12 aqui), todas acordavam 60x por segundo e
    // giravam à toa entre os quadros; 4 dão conta de 1080p60 com folga
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 4);
    let _ = rayon::ThreadPoolBuilder::new().num_threads(threads).build_global();

    if let Some(p) = config::profile() {
        log(&format!("perfil de teste \"{p}\": sem câmera do Windows, sem atalho e sem atualização"));
    }
    let cfg = config::AppConfig::load();
    i18n::set(&cfg.lang);
    let (tx, rx) = channel();
    let sh = Arc::new(core::Shared::new(cfg, tx));

    let shm = match vcam::Shm::create() {
        Ok(s) => s,
        Err(e) => {
            message_box(&i18n::tf("app.camera_err", &[&e]));
            return;
        }
    };
    // --tray: começa escondido na bandeja (iniciar com o Windows, testes)
    sh.ui_visible.store(!args.iter().any(|a| a == "--tray"), Ordering::Relaxed);
    let vtx = video::spawn(sh.clone(), shm);
    core::spawn(sh.clone(), rx, vtx);

    // câmera nativa: sobe já (os apps enxergam a câmera mesmo antes do celular conectar)
    // e é refeita sozinha se o VCamSample.exe cair
    if config::profile().is_some() {
        sh.set(|s| s.vcam_err = i18n::t("app.profile_cam").into());
    } else {
        let sh = sh.clone();
        std::thread::spawn(move || loop {
            if sh.quitting.load(Ordering::SeqCst) {
                return;
            }
            let r = sh.host.lock().unwrap().ensure();
            let err = r.err().unwrap_or_default();
            if !err.is_empty() && err != "not_installed" {
                log(&err);
            }
            sh.set(|s| s.vcam_err = err);
            std::thread::sleep(Duration::from_secs(5));
        });
    }

    serve_local(sh.clone());
    heavy::spawn_watch(sh.clone());
    tray::spawn(sh.clone());
    if config::profile().is_none() {
        update::clean_downloads();
        update::spawn_auto(sh.clone());
    }
    telemetry::spawn(sh.clone());

    if let Err(e) = ui::run(&sh) {
        log(&format!("janela: {e}"));
    }
    quit(&sh);
    std::thread::sleep(Duration::from_secs(5));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_does_not_grow_forever() {
        let d = std::env::temp_dir().join(format!("lumicam-log-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let mut l = open_log(&d, false).unwrap();
        let line = format!("{}\n", "x".repeat(1023));
        for _ in 0..5000 {
            l.write(&line);
        }
        l.write("fim\n");
        let len = |n: &str| std::fs::metadata(d.join(n)).unwrap().len();
        assert!(len("lumicam.log") <= LOG_MAX && len("lumicam-antigo.log") <= LOG_MAX);
        assert!(std::fs::read_to_string(d.join("lumicam.log")).unwrap().ends_with("fim\n"));
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2);
        drop(l);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A hora do registro é a do relógio do Windows, em qualquer fuso.
    #[test]
    fn log_uses_the_windows_clock() {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetTimeZoneInformation(t: *mut [i32; 43]) -> u32;
        }
        let secs = |s: &str| s.split(':').fold(0i64, |a, p| a * 60 + p.parse::<i64>().unwrap());
        let mut z = [0i32; 43];
        // SAFETY: TIME_ZONE_INFORMATION tem 172 bytes; UTC = hora local + desvio, em minutos
        let kind = unsafe { GetTimeZoneInformation(&mut z) };
        let bias = z[0] + if kind == 2 { z[42] } else { z[21] };
        let utc = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        let diff = (utc - bias as i64 * 60 - secs(&now_hms())).rem_euclid(86400);
        assert!(diff <= 1 || diff >= 86398, "diferença de {diff} s");
    }
}
