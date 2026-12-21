//! Câmera nativa do Windows 11 ("Lumicam Camera").
//!
//! O Windows 11 aceita câmeras virtuais de verdade (`MFCreateVirtualCamera`), sem driver e sem
//! DirectShow: elas aparecem para todos os apps (Discord, Teams, OBS, navegador, app Câmera).
//! A fonte de vídeo é uma DLL COM (`camera/`, adaptada do VCamSample, MIT) que roda dentro do
//! serviço FrameServer e lê os quadros desta memória compartilhada; um processo pequeno
//! (`LumicamHost.exe`) cria a câmera e a remove quando o Lumicam fecha.
//!
//! Layout da memória: u32 magia @0 | u32 largura @4 | u32 altura @8 | u64 seq @16 | NV12 @64.
//! Só NV12: quando um app pede RGB32, a própria DLL converte (no serviço de câmera, só nesse caso).
//!
//! Instalação: os dois binários vêm embutidos neste .exe. Na primeira vez o Lumicam se reabre como
//! administrador (`--install-camera`), copia para `%ProgramFiles%\Lumicam` e registra a DLL.
use crate::i18n::{t, tf};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, FILE_MAP_WRITE, PAGE_READWRITE};
use windows_sys::Win32::System::Threading::{OpenEventW, SetEvent};

pub const W: usize = 1920;
pub const H: usize = 1080;
const HDR: usize = 64;
const NV12: usize = W * H * 3 / 2;
const SIZE: usize = HDR + NV12;
const MAGIC: u32 = 0x3147_4D43;
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// CLSID da fonte de vídeo (tem que bater com `camera/VCamSampleSource/dllmain.cpp`)
/// (nova na 2.1.0: o Lente 2.0 usava {640fe5bd-...}, e o serviço de câmera do Windows reaproveitava
/// a DLL antiga ainda carregada, que servia um quadro velho a ~4 FPS)
pub const CLSID: &str = "{4f6cbaac-63c1-439f-b236-51972b5e4104}";
/// CLSID do Lente 2.0, apagada do registro na instalação
const OLD_CLSID: &str = "{640fe5bd-50bb-4472-bf71-cb2e8d19bfb9}";
pub const CAMERA_NAME: &str = "Lumicam Camera";

const HOST_BIN: &[u8] = include_bytes!(concat!(env!("LUMICAM_CAMERA_DIR"), "/VCamSample.exe"));
const DLL_BIN: &[u8] = include_bytes!(concat!(env!("LUMICAM_CAMERA_DIR"), "/VCamSampleSource.dll"));

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn install_dir() -> PathBuf {
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    PathBuf::from(pf).join("Lumicam")
}

/// Nome do arquivo com um pedaço do hash: uma versão nova nunca precisa sobrescrever a DLL que o
/// FrameServer ainda tem aberta.
fn versioned(base: &str, ext: &str, bin: &[u8]) -> String {
    let mut h: u32 = 0x811C_9DC5;
    for b in bin {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    format!("{base}-{h:08x}.{ext}")
}

fn host_path() -> PathBuf {
    install_dir().join(versioned("LumicamHost", "exe", HOST_BIN))
}

fn dll_path() -> PathBuf {
    install_dir().join(versioned("LumicamSource", "dll", DLL_BIN))
}

/// A DLL registrada no Windows é exatamente a que vem neste .exe?
pub fn installed() -> bool {
    let want = dll_path();
    if !want.exists() || !host_path().exists() {
        return false;
    }
    let out = Command::new("reg")
        .args(["query", &format!(r"HKLM\SOFTWARE\Classes\CLSID\{CLSID}\InprocServer32"), "/ve"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).to_lowercase().contains(&want.display().to_string().to_lowercase()),
        Err(_) => false,
    }
}

/// Alguma versão da câmera está registrada (mesmo que de outra versão do app)?
pub fn any_installed() -> bool {
    Command::new("reg")
        .args(["query", &format!(r"HKLM\SOFTWARE\Classes\CLSID\{CLSID}\InprocServer32"), "/ve"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Pede para o Windows abrir este .exe como administrador e instalar a câmera. Espera terminar.
pub fn request_install() -> Result<(), String> {
    if crate::config::profile().is_some() {
        return Err(crate::i18n::t("app.profile_cam").into());
    }
    run_elevated("--install-camera")?;
    if installed() {
        Ok(())
    } else {
        Err(t("vc.not_done").into())
    }
}

#[allow(dead_code)]
pub fn request_uninstall() -> Result<(), String> {
    run_elevated("--uninstall-camera")
}

pub fn run_elevated(arg: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let (verb, file, params) = (w("runas"), w(&exe.display().to_string()), w(arg));
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = 0;
    unsafe {
        if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            return Err(t("vc.no_admin").into());
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        if code != 0 {
            return Err(tf("vc.exit", &[&code]));
        }
    }
    Ok(())
}

/// Roda na cópia elevada: copia os binários e registra a DLL. Também apaga versões antigas
/// que não estejam em uso.
pub fn install_elevated() -> Result<(), String> {
    let dir = install_dir();
    std::fs::create_dir_all(&dir).map_err(|e| tf("vc.write", &[&dir.display(), &e]))?;
    let (host, dll) = (host_path(), dll_path());
    if !host.exists() {
        std::fs::write(&host, HOST_BIN).map_err(|e| tf("vc.write", &[&host.display(), &e]))?;
    }
    if !dll.exists() {
        std::fs::write(&dll, DLL_BIN).map_err(|e| tf("vc.write", &[&dll.display(), &e]))?;
    }
    regsvr32(&dll, false)?;
    // atalho no menu Iniciar de todos os usuários (pesquisável); falhar aqui não impede a câmera
    if let Err(e) = crate::shortcut::create(true) {
        crate::log(&format!("atalho do menu Iniciar: {e}"));
    }
    // a CLSID do Lente 2.0 não pode continuar apontando para cá
    let _ = Command::new("reg")
        .args(["delete", &format!(r"HKLM\SOFTWARE\Classes\CLSID\{OLD_CLSID}"), "/f"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    // limpeza: versões antigas que não estão abertas
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if (name.starts_with("LumicamHost-") || name.starts_with("LumicamSource-")) && p != host && p != dll {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    Ok(())
}

pub fn uninstall_elevated() -> Result<(), String> {
    let dir = install_dir();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|x| x == "dll").unwrap_or(false) {
                let _ = regsvr32(&p, true);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    crate::shortcut::remove();
    Ok(())
}

fn regsvr32(dll: &std::path::Path, unregister: bool) -> Result<(), String> {
    let mut c = Command::new("regsvr32");
    c.arg("/s");
    if unregister {
        c.arg("/u");
    }
    let st = c.arg(dll).creation_flags(CREATE_NO_WINDOW).status().map_err(|e| e.to_string())?;
    if st.success() {
        Ok(())
    } else {
        Err(tf("vc.register", &[&st]))
    }
}

pub struct Shm {
    base: *mut u8,
    _h: HANDLE,
    seq: u64,
}
unsafe impl Send for Shm {}

impl Shm {
    pub fn create() -> Result<Shm, String> {
        unsafe {
            // Só quem precisa abre os quadros: o sistema, o serviço de câmera do Windows (Frame Server
            // roda como LocalService), administradores e o dono (este usuário). Antes era DACL nula,
            // e qualquer processo de qualquer usuário do PC conseguia ler ou trocar a imagem.
            use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
            let sddl = w("D:P(A;;GA;;;SY)(A;;GA;;;LS)(A;;GA;;;BA)(A;;GA;;;OW)");
            let mut psd: windows_sys::Win32::Security::PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut psd, std::ptr::null_mut()) == 0 {
                return Err(tf("vc.memory", &[&std::io::Error::last_os_error()]));
            }
            let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: psd, bInheritHandle: 0 };
            // Local\ (sessão do usuário): Global\ exige SeCreateGlobalPrivilege, que só admin tem
            // ("Acesso negado (os error 5)" com UAC ligado). A DLL do serviço acha em Session\<n>\.
            #[cfg(not(test))]
            let name = w(&crate::config::scoped("Local\\LumicamFrames"));
            // cada teste com a sua: nunca a do Lumicam instalado
            #[cfg(test)]
            let name = {
                static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                w(&format!("Local\\LumicamFrames-teste-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)))
            };
            let h = CreateFileMappingW(INVALID_HANDLE_VALUE, &sa, PAGE_READWRITE, 0, SIZE as u32, name.as_ptr());
            windows_sys::Win32::Foundation::LocalFree(psd);
            if h.is_null() {
                return Err(tf("vc.memory", &[&std::io::Error::last_os_error()]));
            }
            let view = MapViewOfFile(h, FILE_MAP_WRITE, 0, 0, SIZE);
            if view.Value.is_null() {
                let e = std::io::Error::last_os_error();
                CloseHandle(h);
                return Err(tf("vc.memory", &[&e]));
            }
            let base = view.Value as *mut u8;
            let hdr = base as *mut u32;
            hdr.add(1).write_volatile(W as u32);
            hdr.add(2).write_volatile(H as u32);
            // quadro inicial preto
            let s = std::slice::from_raw_parts_mut(base.add(HDR), NV12);
            s[..W * H].fill(16);
            s[W * H..].fill(128);
            hdr.write_volatile(MAGIC);
            Ok(Shm { base, _h: h, seq: 0 })
        }
    }

    /// O que está na memória da câmera agora.
    #[cfg(test)]
    pub fn nv12(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.base.add(HDR), NV12) }
    }

    /// Entrega um quadro pronto. A DLL lê esta memória sem trava, a qualquer momento: aqui só pode
    /// entrar imagem que já passou pelos efeitos, nunca um rascunho.
    pub fn publish(&mut self, frame: &[u8]) {
        assert_eq!(frame.len(), NV12);
        // SAFETY: a memória mapeada tem HDR + NV12 bytes
        unsafe { std::ptr::copy_nonoverlapping(frame.as_ptr(), self.base.add(HDR), NV12) };
        self.seq += 1;
        unsafe { (self.base.add(16) as *mut u64).write_volatile(self.seq) };
    }
}

/// O processo que cria/remove a câmera no Windows.
pub struct Host {
    child: Option<Child>,
}

impl Host {
    pub fn new() -> Host {
        Host { child: None }
    }

    pub fn ensure(&mut self) -> Result<(), String> {
        if let Some(c) = self.child.as_mut() {
            if c.try_wait().ok().flatten().is_none() {
                return Ok(());
            }
        }
        let host = host_path();
        if !host.exists() {
            return Err("not_installed".into());
        }
        let c = Command::new(&host)
            // sem aspas: o host lê "<pid> <nome>" direto da linha de comando
            .raw_arg(format!("{} {CAMERA_NAME}", std::process::id()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("LumicamHost: {e}"))?;
        self.child = Some(c);
        std::thread::sleep(Duration::from_millis(800));
        if let Some(st) = self.child.as_mut().and_then(|c| c.try_wait().ok().flatten()) {
            self.child = None;
            return Err(tf("vc.no_start", &[&st]));
        }
        Ok(())
    }

    pub fn stop(&mut self) {
        unsafe {
            let name = w("Local\\LumicamStop");
            let ev = OpenEventW(0x0002, 0, name.as_ptr());
            if !ev.is_null() {
                SetEvent(ev);
                CloseHandle(ev);
            }
        }
        if let Some(mut c) = self.child.take() {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(3) {
                if c.try_wait().ok().flatten().is_some() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = c.kill();
        }
    }
}
