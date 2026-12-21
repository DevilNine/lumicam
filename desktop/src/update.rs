//! Atualizador: consulta a última versão publicada no GitHub, baixa o `Lumicam.exe` novo,
//! confere o SHA-256 com o `SHA256SUMS.txt` da mesma versão e troca o .exe.
//!
//! Rede: usa o `curl.exe` que já vem no Windows 10/11 (System32), sem biblioteca de rede no
//! app. A consulta vai só para api.github.com e o download para github.com; nada sobre o PC
//! ou o usuário é enviado (o GitHub vê o IP, como em qualquer acesso ao site).
//!
//! Troca do .exe: o Windows deixa renomear um .exe em uso. O atual vira `Lumicam.exe.old`, o
//! novo entra no lugar, o app abre a versão nova e fecha; a nova apaga o `.old`. Em
//! `Program Files` isso precisa de administrador: uma cópia elevada (`--apply-update`) faz a troca.
use crate::core::Shared;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const API: &str = "https://api.github.com/repos/DevilNine/lumicam/releases/latest";
pub const RELEASES: &str = "https://github.com/DevilNine/lumicam/releases/latest";
/// de quanto em quanto tempo consulta sozinho
const EVERY: Duration = Duration::from_secs(6 * 3600);

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub page: String,
    exe_url: String,
    sums_url: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading,
    /// baixado e conferido; o app está reabrindo
    Restarting,
    /// chave de i18n do erro (o detalhe vai para o registro)
    Error(String),
}

#[derive(Default)]
struct Inner {
    state: State,
    last_check: Option<Instant>,
    /// versão que o usuário mandou para "Depois" (a janela não volta para ela nesta sessão)
    later: String,
}

static INNER: Mutex<Inner> = Mutex::new(Inner { state: State::Idle, last_check: None, later: String::new() });

pub fn state() -> State {
    INNER.lock().unwrap().state.clone()
}

/// Há uma versão nova que o usuário ainda não mandou para depois?
pub fn prompt() -> Option<Release> {
    let g = INNER.lock().unwrap();
    match &g.state {
        State::Available(r) if r.version != g.later => Some(r.clone()),
        _ => None,
    }
}

pub fn later() {
    let mut g = INNER.lock().unwrap();
    if let State::Available(r) = &g.state {
        g.later = r.version.clone();
    }
}

fn set(sh: &Shared, s: State) {
    INNER.lock().unwrap().state = s;
    // a janela de aviso tem que aparecer mesmo com a janela escondida na bandeja? Não: ela
    // aparece quando o usuário abrir. Só redesenha se estiver visível.
    sh.repaint();
}

/// Versão deste programa. `LUMICAM_FAKE_VERSION` finge outra (para testar o atualizador).
pub fn current() -> String {
    std::env::var("LUMICAM_FAKE_VERSION").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

fn parse_ver(v: &str) -> Option<(u32, u32, u32)> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let v = v.split(['-', '+']).next()?;
    let mut it = v.split('.').map(|p| p.parse::<u32>());
    let a = it.next()?.ok()?;
    let b = it.next().unwrap_or(Ok(0)).ok()?;
    let c = it.next().unwrap_or(Ok(0)).ok()?;
    Some((a, b, c))
}

/// `remote` é mais nova que `local`?
pub fn newer(remote: &str, local: &str) -> bool {
    match (parse_ver(remote), parse_ver(local)) {
        (Some(r), Some(l)) => r > l,
        _ => false,
    }
}

fn curl() -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    PathBuf::from(root).join("System32").join("curl.exe")
}

fn curl_cmd() -> Command {
    let mut c = Command::new(curl());
    c.args(["-fsSL", "--proto", "=https", "--retry", "2", "-A", concat!("Lumicam/", env!("CARGO_PKG_VERSION"))]);
    c.creation_flags(crate::vcam::CREATE_NO_WINDOW);
    c
}

/// A API do GitHub sem login aceita só 60 consultas por hora por IP; com internet
/// compartilhada (CGNAT) esse limite acaba e a consulta volta 403. O link
/// `releases/latest` não tem esse limite: ele redireciona para a página da versão.
fn fetch_latest() -> Result<Release, String> {
    match latest_by_link() {
        Ok(r) => Ok(r),
        Err(e) => {
            crate::log(&format!("atualização: link do GitHub falhou ({e}); tentando a API"));
            latest_by_api()
        }
    }
}

fn latest_by_link() -> Result<Release, String> {
    let out = curl_cmd()
        .args(["-I", "--max-time", "20", "-o", "NUL", "-w", "%{url_effective}", RELEASES])
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    release_from_url(String::from_utf8_lossy(&out.stdout).trim())
}

fn release_from_url(url: &str) -> Result<Release, String> {
    let tag = url
        .strip_prefix("https://github.com/DevilNine/lumicam/releases/tag/")
        .filter(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'))
        .ok_or_else(|| format!("endereço inesperado: {url}"))?;
    let dl = format!("https://github.com/DevilNine/lumicam/releases/download/{tag}/");
    Ok(Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        page: url.to_string(),
        exe_url: format!("{dl}Lumicam.exe"),
        sums_url: format!("{dl}SHA256SUMS.txt"),
    })
}

fn latest_by_api() -> Result<Release, String> {
    let out = curl_cmd()
        .args(["--max-time", "20", "-H", "Accept: application/vnd.github+json", API])
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        return Err(format!("GitHub: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    parse_release(&out.stdout)
}

fn parse_release(json: &[u8]) -> Result<Release, String> {
    let v: serde_json::Value = serde_json::from_slice(json).map_err(|e| format!("resposta do GitHub: {e}"))?;
    let tag = v["tag_name"].as_str().ok_or("resposta do GitHub sem versão")?;
    let asset = |name: &str| -> Option<String> {
        v["assets"].as_array()?.iter().find(|a| a["name"].as_str() == Some(name))?["browser_download_url"].as_str().map(String::from)
    };
    let ok_url = |u: &String| u.starts_with("https://github.com/DevilNine/lumicam/releases/download/");
    let exe_url = asset("Lumicam.exe").filter(ok_url).ok_or("a versão publicada não tem o Lumicam.exe")?;
    let sums_url = asset("SHA256SUMS.txt").filter(ok_url).ok_or("a versão publicada não tem o SHA256SUMS.txt")?;
    Ok(Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        page: v["html_url"].as_str().unwrap_or(RELEASES).to_string(),
        exe_url,
        sums_url,
    })
}

/// Consulta o GitHub agora (em outra thread).
pub fn check(sh: &Arc<Shared>) {
    // perfil de teste: atualizar trocaria o .exe que está sendo testado
    if crate::config::profile().is_some() {
        return;
    }
    {
        let mut g = INNER.lock().unwrap();
        if matches!(g.state, State::Checking | State::Downloading | State::Restarting) {
            return;
        }
        g.state = State::Checking;
        g.last_check = Some(Instant::now());
    }
    sh.repaint();
    let sh = sh.clone();
    std::thread::spawn(move || {
        let s = match fetch_latest() {
            Ok(r) if newer(&r.version, &current()) => {
                crate::log(&format!("atualização: {} disponível (esta é {})", r.version, current()));
                State::Available(r)
            }
            Ok(_) => State::UpToDate,
            Err(e) => {
                crate::log(&format!("atualização: não consegui consultar ({e})"));
                State::Error("upd.err_net".into())
            }
        };
        set(&sh, s);
    });
}

/// Consulta ao abrir (depois de alguns segundos) e a cada 6 h, se a opção estiver ligada.
pub fn spawn_auto(sh: Arc<Shared>) {
    std::thread::Builder::new()
        .name("atualizacao".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(8));
            loop {
                if sh.quitting.load(Ordering::SeqCst) {
                    return;
                }
                let due = INNER.lock().unwrap().last_check.map(|t| t.elapsed() >= EVERY).unwrap_or(true);
                if due && sh.cfg().update_check {
                    check(&sh);
                }
                std::thread::sleep(Duration::from_secs(60));
            }
        })
        .expect("thread de atualização");
}

fn sha256_file(p: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(p).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// Linha "<sha256>  Lumicam.exe" do SHA256SUMS.txt.
fn expected_hash(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let (h, n) = (it.next()?, it.next()?);
        (n.trim_start_matches('*') == name && h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())).then(|| h.to_ascii_lowercase())
    })
}

fn download(url: &str, to: &Path) -> Result<(), String> {
    let st = curl_cmd().args(["--max-time", "600", "-o"]).arg(to).arg(url).status().map_err(|e| format!("curl: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("download falhou ({st})"))
    }
}

fn download_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    base.join("Lumicam").join("update")
}

/// Apaga o que sobrou da última atualização (o .exe baixado, uns 15 a 30 MB).
pub fn clean_downloads() {
    let _ = std::fs::remove_dir_all(download_dir());
}

/// Baixa e confere o .exe novo. Devolve o caminho do arquivo conferido e o SHA-256 dele.
fn fetch_verified(r: &Release) -> Result<(PathBuf, String), String> {
    let dir = download_dir();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let (exe, sums) = (dir.join("Lumicam.exe"), dir.join("SHA256SUMS.txt"));
    download(&r.sums_url, &sums)?;
    download(&r.exe_url, &exe)?;
    let want = expected_hash(&std::fs::read_to_string(&sums).map_err(|e| e.to_string())?, "Lumicam.exe").ok_or("SHA256SUMS.txt sem a linha do Lumicam.exe")?;
    let got = sha256_file(&exe)?;
    if got != want {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(format!("o arquivo baixado não confere (SHA-256 {got}, esperado {want})"));
    }
    let head = std::fs::read(&exe).map_err(|e| e.to_string())?;
    if head.len() < 1 << 20 || &head[..2] != b"MZ" {
        return Err("o arquivo baixado não parece um programa do Windows".into());
    }
    crate::log(&format!("atualização: {} baixada, SHA-256 confere ({got})", r.version));
    Ok((exe, got))
}

fn beside(target: &Path, ext: &str) -> PathBuf {
    let mut s = target.as_os_str().to_owned();
    s.push(ext);
    PathBuf::from(s)
}
fn old_path(target: &Path) -> PathBuf {
    beside(target, ".old")
}

/// Troca `target` (pode estar rodando) por `new`. Se algo falhar no meio, desfaz.
///
/// O arquivo baixado fica numa pasta em que qualquer programa do usuário escreve, e entre a
/// conferência e o OK do administrador ele podia ser trocado. Por isso ele é copiado para a pasta
/// do programa (protegida) e conferido de novo ali, antes de valer.
pub fn replace_exe(new: &Path, target: &Path, sha: &str) -> Result<(), String> {
    let (old, ready) = (old_path(target), beside(target, ".new"));
    let res = (|| {
        std::fs::copy(new, &ready).map_err(|e| format!("gravar {}: {e}", ready.display()))?;
        if !sha256_file(&ready)?.eq_ignore_ascii_case(sha) {
            return Err("o arquivo baixado não confere".to_string());
        }
        let _ = std::fs::remove_file(&old);
        std::fs::rename(target, &old).map_err(|e| format!("renomear {}: {e}", target.display()))?;
        std::fs::rename(&ready, target).map_err(|e| {
            let _ = std::fs::rename(&old, target);
            format!("gravar {}: {e}", target.display())
        })
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&ready);
    }
    res
}

fn dir_writable(dir: &Path) -> bool {
    let p = dir.join(format!(".lumicam-teste-{}", std::process::id()));
    let ok = std::fs::write(&p, b"x").is_ok();
    let _ = std::fs::remove_file(&p);
    ok
}

/// Roda na cópia elevada (`--apply-update <novo.exe> <sha256>`): troca o próprio .exe, reinstala a
/// câmera do Windows se a versão nova trouxer outra DLL e agenda a limpeza do `.old`.
pub fn apply_elevated(new: &Path, sha: &str) -> Result<(), String> {
    let target = std::env::current_exe().map_err(|e| e.to_string())?;
    replace_exe(new, &target, sha)?;
    // câmera instalada antes: a versão nova registra a DLL dela (o nome muda com o conteúdo)
    if crate::vcam::any_installed() {
        let _ = Command::new(&target).arg("--install-camera").creation_flags(crate::vcam::CREATE_NO_WINDOW).status();
    }
    // o .old ainda está aberto (é este processo e o app antigo); apaga daqui a pouco, como admin
    let old = old_path(&target);
    let _ = Command::new("cmd.exe")
        .raw_arg(format!("/c ping -n 15 127.0.0.1 >nul & del /f /q \"{}\"", old.display()))
        .creation_flags(crate::vcam::CREATE_NO_WINDOW)
        .spawn();
    Ok(())
}

/// Baixa, confere, troca o .exe e reabre o app na versão nova.
pub fn install(sh: &Arc<Shared>) {
    let r = match state() {
        State::Available(r) => r,
        _ => return,
    };
    set(sh, State::Downloading);
    let sh = sh.clone();
    std::thread::spawn(move || {
        let res = (|| -> Result<(), String> {
            let (new, sha) = fetch_verified(&r)?;
            let target = std::env::current_exe().map_err(|e| e.to_string())?;
            let dir = target.parent().ok_or("pasta do programa")?;
            if dir_writable(dir) {
                replace_exe(&new, &target, &sha)?;
            } else {
                crate::vcam::run_elevated(&format!("--apply-update \"{}\" {sha}", new.display())).map_err(|e| if e == crate::i18n::t("vc.no_admin") { "upd.err_admin".to_string() } else { e })?;
            }
            crate::log(&format!("atualização: trocado para {}, reabrindo", r.version));
            let mut c = Command::new(&target);
            c.args(["--after-update", &std::process::id().to_string()]);
            // a versão de teste não passa adiante
            c.env_remove("LUMICAM_FAKE_VERSION");
            // estava na bandeja: a versão nova também abre escondida
            if !sh.ui_visible.load(Ordering::Relaxed) {
                c.arg("--tray");
            }
            c.spawn().map_err(|e| format!("reabrir: {e}"))?;
            Ok(())
        })();
        match res {
            Ok(()) => {
                set(&sh, State::Restarting);
                crate::quit(&sh);
            }
            Err(e) => {
                crate::log(&format!("atualização: falhou ({e})"));
                // na tela, uma frase clara; o detalhe técnico fica no registro
                let key = if e.starts_with("upd.") {
                    e
                } else if e.contains("não confere") {
                    "upd.err_hash".into()
                } else if e.contains("download") || e.contains("curl") {
                    "upd.err_net".into()
                } else {
                    "upd.err_other".into()
                };
                set(&sh, State::Error(key));
            }
        }
    });
}

/// Na versão nova, logo depois de trocar: espera a antiga fechar e apaga o `.old`.
pub fn after_update(old_pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, old_pid);
        if !h.is_null() {
            WaitForSingleObject(h, 15_000);
            CloseHandle(h);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let old = old_path(&exe);
        for _ in 0..10 {
            if !old.exists() || std::fs::remove_file(&old).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Alguém trocou o arquivo depois da conferência: não entra, e o programa atual fica intacto.
    #[test]
    fn swapped_download_is_not_installed() {
        let d = std::env::temp_dir().join(format!("lumicam-troca-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (new, exe) = (d.join("baixado.exe"), d.join("Lumicam.exe"));
        std::fs::write(&exe, b"atual").unwrap();
        std::fs::write(&new, b"conferido").unwrap();
        let sha = sha256_file(&new).unwrap();
        std::fs::write(&new, b"trocado").unwrap();
        assert!(replace_exe(&new, &exe, &sha).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"atual");
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2, "sobrou arquivo");
        // o conferido entra, e o antigo fica ao lado até a versão nova abrir
        std::fs::write(&new, b"conferido").unwrap();
        replace_exe(&new, &exe, &sha).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"conferido");
        assert_eq!(std::fs::read(old_path(&exe)).unwrap(), b"atual");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn versions() {
        assert!(newer("2.1.3", "2.1.2"));
        assert!(newer("v2.2.0", "2.1.9"));
        assert!(newer("3", "2.9.9"));
        assert!(!newer("2.1.2", "2.1.2"));
        assert!(!newer("2.1.1", "2.1.2"));
        assert!(!newer("lixo", "2.1.2"));
        assert!(newer("2.1.10", "2.1.9"));
    }

    #[test]
    fn sums() {
        let s = "492149fe33430316edd7c24083fadbcc4b1477754e5418be8045a00016b8dcb7  Lumicam.exe\ndaf393b6217e5ddd3398b8db238f1f0b468f967a1a0cc6c0b3df6be6efe2ad72  Lumicam.apk\n";
        assert_eq!(expected_hash(s, "Lumicam.exe").as_deref(), Some("492149fe33430316edd7c24083fadbcc4b1477754e5418be8045a00016b8dcb7"));
        assert_eq!(expected_hash(s, "Lumicam.apk").as_deref(), Some("daf393b6217e5ddd3398b8db238f1f0b468f967a1a0cc6c0b3df6be6efe2ad72"));
        assert_eq!(expected_hash(s, "outro.exe"), None);
    }

    /// Consulta de verdade (rede): `cargo test -p lumicam live_latest -- --ignored`
    #[test]
    #[ignore]
    fn live_latest() {
        let r = latest_by_link().unwrap();
        println!("link: {} {} {}", r.version, r.exe_url, r.sums_url);
        assert!(newer(&r.version, "2.0.0"));
        let sums = std::env::temp_dir().join(format!("lumicam-sums-{}", std::process::id()));
        download(&r.sums_url, &sums).unwrap();
        let txt = std::fs::read_to_string(&sums).unwrap();
        let _ = std::fs::remove_file(&sums);
        assert!(expected_hash(&txt, "Lumicam.exe").is_some());
    }

    #[test]
    fn release_json() {
        let r = release_from_url("https://github.com/DevilNine/lumicam/releases/tag/v2.2.1").unwrap();
        assert_eq!(r.version, "2.2.1");
        assert_eq!(r.exe_url, "https://github.com/DevilNine/lumicam/releases/download/v2.2.1/Lumicam.exe");
        assert_eq!(r.sums_url, "https://github.com/DevilNine/lumicam/releases/download/v2.2.1/SHA256SUMS.txt");
        assert!(release_from_url("https://github.com/DevilNine/lumicam/releases").is_err());
        assert!(release_from_url("https://github.com/DevilNine/lumicam/releases/tag/v1/../x").is_err());
        assert!(release_from_url("https://evil.example/DevilNine/lumicam/releases/tag/v9.9.9").is_err());
        let j = br#"{"tag_name":"v2.1.2","html_url":"https://github.com/DevilNine/lumicam/releases/tag/v2.1.2",
            "assets":[{"name":"Lumicam.exe","browser_download_url":"https://github.com/DevilNine/lumicam/releases/download/v2.1.2/Lumicam.exe"},
                      {"name":"SHA256SUMS.txt","browser_download_url":"https://github.com/DevilNine/lumicam/releases/download/v2.1.2/SHA256SUMS.txt"}]}"#;
        let r = parse_release(j).unwrap();
        assert_eq!(r.version, "2.1.2");
        // link de outro lugar não é aceito
        let bad = br#"{"tag_name":"v9.0.0","assets":[{"name":"Lumicam.exe","browser_download_url":"https://exemplo.com/Lumicam.exe"},
            {"name":"SHA256SUMS.txt","browser_download_url":"https://exemplo.com/S.txt"}]}"#;
        assert!(parse_release(bad).is_err());
    }
}
