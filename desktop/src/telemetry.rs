//! Relatório de desempenho opcional (desligado até o usuário ligar).
//!
//! Ligado, o app anota a cada 10 s, só neste PC, números de desempenho enquanto transmite
//! (FPS, quadros pulados, congelamentos, tempo de decodificação, CPU do processo) e as últimas
//! linhas de erro do registro, já sem IP, nome do PC, do usuário ou do celular e sem
//! identificadores. Nada sai do PC sozinho: o botão "Enviar" abre uma issue no GitHub já
//! preenchida, e o usuário vê o texto inteiro antes de mandar.
use crate::core::{Phase, Shared};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// pausa entre quadros que conta como congelamento
const FREEZE_MS: u64 = 150;
const ISSUES: &str = "https://github.com/DevilNine/lumicam/issues/new";

// ---- coleta rápida (chamada da thread de vídeo; só atômicos) ---------------------------

static T0: Mutex<Option<Instant>> = Mutex::new(None);
static LAST_FRAME_MS: AtomicU64 = AtomicU64::new(0);
static FREEZES: AtomicU32 = AtomicU32::new(0);
static WORST_FREEZE_MS: AtomicU32 = AtomicU32::new(0);
/// decodificação: média dos últimos 10 s, em µs por pacote
static DEC_US: AtomicU32 = AtomicU32::new(0);
static ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn now_ms() -> u64 {
    let mut g = T0.lock().unwrap();
    g.get_or_insert_with(Instant::now).elapsed().as_millis() as u64
}

/// Um quadro foi publicado na câmera do Windows.
pub fn frame() {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let now = now_ms();
    let last = LAST_FRAME_MS.swap(now, Ordering::Relaxed);
    let gap = now.saturating_sub(last);
    // acima de 5 s é pausa ou reconexão, não engasgo
    if last != 0 && (FREEZE_MS..5000).contains(&gap) {
        FREEZES.fetch_add(1, Ordering::Relaxed);
        WORST_FREEZE_MS.fetch_max(gap as u32, Ordering::Relaxed);
    }
}

/// nome do decodificador em uso (gpu, mf-cpu, openh264)
static DECODER: Mutex<&'static str> = Mutex::new("");
pub fn decoder(name: &'static str) {
    *DECODER.lock().unwrap() = name;
}

pub fn decode_us(avg: u32) {
    DEC_US.store(avg, Ordering::Relaxed);
}

static ERRORS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
/// textos a apagar das linhas de erro (nome do PC, do usuário, do celular...)
static PRIVATE: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Linha do registro: guarda as de erro (já limpas) para o relatório.
pub fn log_line(line: &str) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    if !is_error(line) {
        return;
    }
    let clean = scrub(line, &PRIVATE.lock().unwrap());
    let mut e = ERRORS.lock().unwrap();
    e.push_back(clean);
    while e.len() > 20 {
        e.pop_front();
    }
}

/// Linha de erro? As estatísticas de 10 s dizem "0 erros" e não contam.
fn is_error(line: &str) -> bool {
    let l = line.to_lowercase();
    let l = l.replace(" 0 erros", "").replace(" 0 errors", "");
    ["erro", "falh", "error", "fail", "não consegui", "panic"].iter().any(|k| l.contains(k))
}

const HIDDEN: &str = "<oculto>";

/// Onde `what` aparece em `s` a partir de `from`, sem diferenciar maiúsculas.
fn find_any_case(s: &str, what: &str, from: usize) -> Option<(usize, usize)> {
    let what: Vec<char> = what.chars().flat_map(char::to_lowercase).collect();
    s[from..].char_indices().find_map(|(i, _)| {
        let (start, mut n) = (from + i, 0);
        for (j, c) in s[start..].char_indices() {
            for l in c.to_lowercase() {
                if what.get(n) != Some(&l) {
                    return None;
                }
                n += 1;
            }
            if n == what.len() {
                return Some((start, start + j + c.len_utf8()));
            }
        }
        None
    })
}

/// Tira do texto: IPs, sequências longas de hex (chaves, ids), caminhos da pasta do usuário e
/// os nomes passados em `private`.
pub fn scrub(s: &str, private: &[String]) -> String {
    let mut out = s.to_string();
    for p in private.iter().filter(|p| p.len() >= 2) {
        // sem diferenciar maiúsculas
        let mut from = 0;
        // marca provisória de um caractere só: nenhum nome da lista pode ser pedaço dela
        while let Some((a, b)) = find_any_case(&out, p, from) {
            out.replace_range(a..b, "\u{1}");
            from = a + 1;
        }
    }
    // tokens: IPv4 (com ou sem porta) e hex longo
    let mut res = String::with_capacity(out.len());
    let mut tok = String::new();
    let flush = |tok: &mut String, res: &mut String| {
        let core = tok.split(':').next().unwrap_or("");
        let parts: Vec<&str> = core.split('.').collect();
        let is_ip = parts.len() == 4 && parts.iter().all(|p| !p.is_empty() && p.len() <= 3 && p.chars().all(|c| c.is_ascii_digit()));
        let is_hex = tok.len() >= 12 && tok.chars().all(|c| c.is_ascii_hexdigit()) && tok.chars().any(|c| c.is_ascii_digit());
        if is_ip {
            res.push_str("<ip>");
        } else if is_hex {
            res.push_str("<id>");
        } else {
            res.push_str(tok);
        }
        tok.clear();
    };
    for c in out.chars() {
        if c.is_ascii_alphanumeric() || c == '.' || c == ':' {
            tok.push(c);
        } else if c == '\u{1}' {
            flush(&mut tok, &mut res);
            res.push_str(HIDDEN);
        } else {
            flush(&mut tok, &mut res);
            res.push(c);
        }
    }
    flush(&mut tok, &mut res);
    res
}

// ---- resumo da sessão ------------------------------------------------------------------

#[derive(Default, Clone)]
struct Summary {
    samples: u32,
    fps_out_sum: f32,
    fps_out_min: f32,
    fps_in_sum: f32,
    cpu_sum: f32,
    cpu_max: f32,
    dec_sum_us: u64,
    fx_sum_us: u64,
    pc_drops: u64,
    freezes: u32,
    worst_freeze_ms: u32,
}

static SUMMARY: Mutex<Option<Summary>> = Mutex::new(None);

fn cpu_time_100ns() -> u64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut a, mut b, mut k, mut u) = (z, z, z, z);
    unsafe {
        GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u);
    }
    let f = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
    f(k) + f(u)
}

pub fn windows_version() -> String {
    #[repr(C)]
    struct Osv {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        csd: [u16; 128],
    }
    #[link(name = "ntdll")]
    extern "system" {
        fn RtlGetVersion(v: *mut Osv) -> i32;
    }
    let mut v = Osv { size: std::mem::size_of::<Osv>() as u32, major: 0, minor: 0, build: 0, platform: 0, csd: [0; 128] };
    unsafe {
        RtlGetVersion(&mut v);
    }
    let name = if v.build >= 22000 { "Windows 11" } else { "Windows 10" };
    format!("{name} ({}.{}.{})", v.major, v.minor, v.build)
}

fn report_path() -> PathBuf {
    crate::config::dir().join("relatorio-desempenho.md")
}

fn private_words(cfg: &crate::config::AppConfig) -> Vec<String> {
    let mut v = vec![cfg.pc_name.clone(), cfg.pc_id.clone()];
    for k in ["COMPUTERNAME", "USERNAME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"] {
        if let Ok(x) = std::env::var(k) {
            v.push(x);
        }
    }
    for d in &cfg.devices {
        v.push(d.name.clone());
        v.push(d.id.clone());
    }
    // os caminhos mais longos primeiro (USERPROFILE antes do USERNAME dentro dele)
    v.sort_by_key(|s| std::cmp::Reverse(s.len()));
    v
}

/// A configuração mudou: um celular pareado agora também tem nome a esconder. Os antigos ficam
/// na lista, porque ainda podem aparecer numa linha de erro.
pub fn config_changed(cfg: &crate::config::AppConfig) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let mut g = PRIVATE.lock().unwrap();
    for w in private_words(cfg) {
        if !g.contains(&w) {
            g.push(w);
        }
    }
    g.sort_by_key(|s| std::cmp::Reverse(s.len()));
}

/// Liga/desliga a coleta. Desligar apaga o que foi coletado e o relatório.
pub fn set_enabled(sh: &Shared, on: bool) {
    ON.store(on, Ordering::Relaxed);
    *PRIVATE.lock().unwrap() = private_words(&sh.cfg());
    if !on {
        *SUMMARY.lock().unwrap() = None;
        ERRORS.lock().unwrap().clear();
        let _ = std::fs::remove_file(report_path());
    }
}

pub fn spawn(sh: Arc<Shared>) {
    set_enabled(&sh, sh.cfg().telemetry);
    std::thread::Builder::new()
        .name("relatorio".into())
        .spawn(move || {
            let mut last_cpu = cpu_time_100ns();
            let mut last_frames = sh.frames.load(Ordering::Relaxed);
            let mut last_drops = sh.pc_drops.load(Ordering::Relaxed);
            let mut t = Instant::now();
            let mut n: u32 = 0;
            loop {
                std::thread::sleep(Duration::from_secs(10));
                if sh.quitting.load(Ordering::SeqCst) {
                    return;
                }
                let dt = t.elapsed().as_secs_f32().max(0.1);
                t = Instant::now();
                let cpu = cpu_time_100ns();
                let frames = sh.frames.load(Ordering::Relaxed);
                let drops = sh.pc_drops.load(Ordering::Relaxed);
                let (dcpu, dfr, ddr) = (cpu.saturating_sub(last_cpu), frames.saturating_sub(last_frames), drops.saturating_sub(last_drops));
                (last_cpu, last_frames, last_drops) = (cpu, frames, drops);
                let freezes = FREEZES.swap(0, Ordering::Relaxed);
                let worst = WORST_FREEZE_MS.swap(0, Ordering::Relaxed);
                if !ON.load(Ordering::Relaxed) {
                    continue;
                }
                let st = sh.status();
                if st.phase != Phase::Streaming {
                    continue;
                }
                let fps_out = dfr as f32 / dt;
                let cpu_pct = dcpu as f32 / 1e7 / dt * 100.0;
                {
                    let mut g = SUMMARY.lock().unwrap();
                    let s = g.get_or_insert_with(|| Summary { fps_out_min: f32::MAX, ..Default::default() });
                    s.samples += 1;
                    s.fps_out_sum += fps_out;
                    s.fps_out_min = s.fps_out_min.min(fps_out);
                    s.fps_in_sum += st.fps_in;
                    s.cpu_sum += cpu_pct;
                    s.cpu_max = s.cpu_max.max(cpu_pct);
                    s.dec_sum_us += DEC_US.load(Ordering::Relaxed) as u64;
                    s.fx_sum_us += sh.fx_stats.us.load(Ordering::Relaxed) as u64;
                    s.pc_drops += ddr;
                    s.freezes += freezes;
                    s.worst_freeze_ms = s.worst_freeze_ms.max(worst);
                }
                n += 1;
                // grava o arquivo a cada minuto transmitindo
                if n % 6 == 0 {
                    let _ = std::fs::write(report_path(), report(&sh));
                }
            }
        })
        .expect("thread do relatório");
}

/// O relatório em Markdown (o mesmo texto do arquivo e da issue).
pub fn report(sh: &Shared) -> String {
    let cfg = sh.cfg();
    let s = SUMMARY.lock().unwrap().clone();
    let mut r = String::new();
    let _ = writeln!(r, "## Relatório de desempenho do Lumicam\n");
    let _ = writeln!(r, "- Versão: {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(r, "- Sistema: {}", windows_version());
    let _ = writeln!(r, "- Núcleos lógicos: {}", std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0));
    let _ = writeln!(r, "- Pedido ao celular: {}x{} a {} FPS, {} Mb/s, {}", cfg.width, cfg.height, cfg.fps, cfg.bitrate / 1_000_000, if cfg.mode == crate::config::Mode::Adb { "USB" } else { "Wi-Fi" });
    match s {
        Some(s) if s.samples > 0 => {
            let n = s.samples as f32;
            let _ = writeln!(r, "- Tempo transmitindo medido: {} min", s.samples / 6);
            let _ = writeln!(r, "- FPS na câmera do Windows: média {:.1}, pior trecho de 10 s {:.1}", s.fps_out_sum / n, s.fps_out_min);
            let _ = writeln!(r, "- FPS recebido do celular: média {:.1}", s.fps_in_sum / n);
            let _ = writeln!(r, "- Quadros pulados no PC: {}", s.pc_drops);
            let _ = writeln!(r, "- Congelamentos (pausa acima de {FREEZE_MS} ms): {}, o pior de {} ms", s.freezes, s.worst_freeze_ms);
            let _ = writeln!(r, "- Decodificar: {:.1} ms por pacote (média), decodificador {}", s.dec_sum_us as f32 / n / 1000.0, *DECODER.lock().unwrap());
            let _ = writeln!(r, "- Efeitos: {:.1} ms por quadro (média)", s.fx_sum_us as f32 / n / 1000.0);
            let _ = writeln!(r, "- CPU do Lumicam (100% = um núcleo): média {:.0}%, pico {:.0}%", s.cpu_sum / n, s.cpu_max);
        }
        _ => {
            let _ = writeln!(r, "- Ainda sem medições: o relatório só conta o tempo transmitindo.");
        }
    }
    let errs = ERRORS.lock().unwrap();
    if !errs.is_empty() {
        let _ = writeln!(r, "\n### Últimos erros do registro\n\n```");
        for e in errs.iter() {
            let _ = writeln!(r, "{}", e.trim_end());
        }
        let _ = writeln!(r, "```");
    }
    let _ = writeln!(r, "\n_Sem imagem, IP, nome do PC, do usuário ou do celular, chave ou identificador._");
    r
}

/// Grava o relatório agora e abre no Bloco de Notas.
pub fn open_report(sh: &Shared) {
    let p = report_path();
    let _ = std::fs::write(&p, report(sh));
    let _ = std::process::Command::new("notepad.exe").arg(&p).spawn();
}

fn url_encode(s: &str) -> String {
    let mut o = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            let _ = write!(o, "%{b:02X}");
        }
    }
    o
}

/// Abre no navegador uma issue nova já preenchida com o relatório (o usuário revisa e envia).
pub fn send_issue(sh: &Shared) {
    let mut body = report(sh);
    // o GitHub corta URLs muito longas
    while url_encode(&body).len() > 6000 {
        let cut = body.char_indices().rev().nth(200).map(|(i, _)| i).unwrap_or(0);
        body.truncate(cut);
        body.push_str("\n…");
    }
    let title = format!("Relatório de desempenho {}", env!("CARGO_PKG_VERSION"));
    let url = format!("{ISSUES}?title={}&body={}", url_encode(&title), url_encode(&body));
    crate::open_url(&url);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_private() {
        let p = vec!["DESKTOP-ABC".to_string(), "Fernando".to_string(), "Moto G".to_string()];
        let s = scrub("conectando a 192.168.0.12:5000 (moto g) em desktop-abc, chave 9f8e7d6c5b4a3f2e, user Fernando", &p);
        assert!(!s.contains("192.168"), "{s}");
        assert!(!s.to_lowercase().contains("moto g"), "{s}");
        assert!(!s.to_lowercase().contains("desktop-abc"), "{s}");
        assert!(!s.contains("9f8e7d6c5b4a3f2e"), "{s}");
        assert!(!s.contains("Fernando"), "{s}");
        // números comuns continuam
        let s = scrub("vídeo (10 s): 300 pacotes, 1920x1080, versão 2.1.3", &p);
        assert!(s.contains("300 pacotes") && s.contains("1920x1080") && s.contains("2.1.3"), "{s}");
    }

    /// Nome que é um pedaço de "<oculto>": trocava para sempre.
    #[test]
    fn scrub_ends_when_the_name_is_part_of_the_mark() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(scrub("falha em TO, cul e OCULTO", &["oculto".into(), "cul".into(), "to".into()])));
        let s = rx.recv_timeout(Duration::from_secs(2)).expect("não terminou");
        assert_eq!(s, "falha em <oculto>, <oculto> e <oculto>");
        // acento e maiúscula que muda de tamanho não atrapalham a posição
        assert_eq!(scrub("erro no İ do JOSÉ aqui", &["josé".into()]), "erro no İ do <oculto> aqui");
    }

    /// Celular pareado depois de ligar o relatório: o nome dele também some.
    #[test]
    fn phone_paired_later_is_hidden_too() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let sh = Shared::new(crate::config::AppConfig::default(), tx);
        set_enabled(&sh, true);
        sh.update_cfg(|c| c.add_device(crate::config::PairedDevice { id: "id9".into(), name: "Celular da Ana".into(), key_protected: String::new(), last_ip: String::new() }));
        log_line("10:00:00 erro falando com Celular da Ana\n");
        let r = report(&sh);
        set_enabled(&sh, false);
        assert!(r.contains("erro falando com") && !r.contains("Ana"), "{r}");
    }

    #[test]
    fn error_lines() {
        assert!(!is_error("17:15:07 vídeo (10 s): 283 pacotes, 273 quadros, 10 vazios, 0 erros; decodificar 14.3 ms/pacote"));
        assert!(is_error("17:15:07 vídeo (10 s): 283 pacotes, 273 quadros, 10 vazios, 3 erros; decodificar 14.3 ms/pacote"));
        assert!(is_error("17:15:07 erro do decodificador: x"));
        assert!(!is_error("17:17:04 conectado em 192.168.0.2 (moto g54 5G)"));
        let p = vec!["moto g54 5G".to_string()];
        let s = scrub("17:17:04 falha em 192.168.0.2 (moto g54 5G)", &p);
        assert_eq!(s, "17:17:04 falha em <ip> (<oculto>)");
    }

    #[test]
    fn encode() {
        assert_eq!(url_encode("a b&c=ç"), "a%20b%26c%3D%C3%A7");
    }
}
