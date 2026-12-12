//! Configuração em %APPDATA%\Lumicam\config.json. A chave do pareamento fica cifrada
//! com a DPAPI do Windows (só esta conta de usuário deste PC consegue abrir).
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    #[default]
    Wifi,
    Adb,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PairedDevice {
    pub id: String,
    pub name: String,
    /// chave cifrada com DPAPI, em hex
    pub key_protected: String,
    pub last_ip: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct AppConfig {
    pub pc_id: String,
    pub pc_name: String,
    pub device: Option<PairedDevice>,
    pub mode: Mode,
    pub enabled: bool,
    pub camera: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
    pub rotation: u32,
    pub mirror: bool,
    pub zoom: f32,
    pub exposure: i32,
    pub torch: bool,
    /// exposição e foco pelo rosto (no celular)
    pub cam_face: bool,
    pub cam_framing: bool,
    pub cam_stabilize: bool,
    pub cam_bokeh: bool,
    pub adb_ip: String,
    /// som do PC tocando no celular
    pub audio_enabled: bool,
    pub audio_mode: crate::audio::AudioMode,
    /// id da saída de som do Windows; vazio = a saída padrão (segue quando ela muda)
    pub audio_device: String,
    /// filtros de imagem e fundo
    pub fx: crate::fx::FxConfig,
    /// "auto", "pt" ou "en"
    pub lang: String,
    /// procurar versão nova no GitHub ao abrir e a cada 6 h
    pub update_check: bool,
    /// relatório de desempenho local (desligado até o usuário ligar)
    pub telemetry: bool,
    /// com o celular apertado (pouca memória ou quente), procurar apps pesados pelo ADB e
    /// perguntar se pode fechar
    pub heavy_watch: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        AppConfig {
            pc_id: String::new(),
            pc_name: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into()),
            device: None,
            mode: Mode::Wifi,
            enabled: true,
            camera: "0".into(),
            width: 1920,
            height: 1080,
            fps: 30,
            bitrate: 8_000_000,
            rotation: 0,
            mirror: false,
            zoom: 1.0,
            exposure: 0,
            torch: false,
            cam_face: false,
            cam_framing: false,
            cam_stabilize: false,
            cam_bokeh: false,
            adb_ip: String::new(),
            audio_enabled: false,
            audio_mode: Default::default(),
            audio_device: String::new(),
            fx: Default::default(),
            lang: "auto".into(),
            update_check: true,
            telemetry: false,
            heavy_watch: true,
        }
    }
}

pub fn dir() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("Lumicam")
}

impl AppConfig {
    pub fn load() -> AppConfig {
        let p = dir().join("config.json");
        // o app se chamava Lente até a 2.0: traz a configuração antiga uma vez
        if !p.exists() {
            if let Some(old) = std::env::var_os("APPDATA").map(|b| PathBuf::from(b).join("Lente").join("config.json")) {
                if old.exists() {
                    let _ = std::fs::create_dir_all(dir());
                    let _ = std::fs::copy(&old, &p);
                }
            }
        }
        let mut c: AppConfig = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        if c.pc_id.is_empty() {
            c.pc_id = lumicam_proto::random_hex(8);
            c.save();
        }
        c
    }

    pub fn save(&self) {
        let d = dir();
        let _ = std::fs::create_dir_all(&d);
        let tmp = d.join("config.tmp");
        if let Ok(b) = serde_json::to_vec_pretty(self) {
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(&tmp, d.join("config.json"));
            }
        }
    }

    pub fn device_key(&self) -> Option<[u8; 32]> {
        let d = self.device.as_ref()?;
        let raw = unprotect(&hex::decode(&d.key_protected).ok()?)?;
        raw.try_into().ok()
    }
}

// ---- DPAPI -----------------------------------------------------------------------------
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB};

pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
    unsafe {
        let inp = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        if CryptProtectData(&inp, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut out) == 0 {
            return None;
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Some(v)
    }
}

pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    unsafe {
        let inp = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        if CryptUnprotectData(&inp, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut out) == 0 {
            return None;
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Some(v)
    }
}
