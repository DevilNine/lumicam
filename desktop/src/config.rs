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
    /// o celular usado por último. Sempre um dos `devices`; continua no arquivo para a 2.2.1 (que
    /// só conhece este campo) seguir funcionando se o usuário voltar de versão
    pub device: Option<PairedDevice>,
    /// todos os celulares pareados
    pub devices: Vec<PairedDevice>,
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
            devices: Vec::new(),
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
    // os testes gravam configuração: nunca na do usuário
    if cfg!(test) {
        return std::env::temp_dir().join(format!("lumicam-testes-{}", std::process::id()));
    }
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join(scoped("Lumicam"))
}

impl AppConfig {
    pub fn load() -> AppConfig {
        let p = dir().join("config.json");
        // o app se chamava Lente até a 2.0: traz a configuração antiga uma vez
        if !p.exists() && !dir().join("config.bak").exists() && profile().is_none() {
            if let Some(old) = std::env::var_os("APPDATA").map(|b| PathBuf::from(b).join("Lente").join("config.json")) {
                if old.exists() {
                    let _ = std::fs::create_dir_all(dir());
                    let _ = std::fs::copy(&old, &p);
                }
            }
        }
        let mut c = AppConfig::read_from(&dir());
        if c.pc_id.is_empty() {
            c.pc_id = lumicam_proto::random_hex(8);
            c.save();
        }
        c
    }

    fn read_from(d: &std::path::Path) -> AppConfig {
        let (p, bak) = (d.join("config.json"), d.join("config.bak"));
        match std::fs::read(&p) {
            Ok(b) => match AppConfig::parse(&b) {
                Some(c) => {
                    // guarda a última que abriu: é daqui que os pareamentos voltam
                    if std::fs::read(&bak).ok().as_ref() != Some(&b) {
                        let _ = std::fs::write(&bak, &b);
                    }
                    return c;
                }
                None => {
                    crate::log("config.json não abre: guardado em config-corrompido.json, voltando para a cópia anterior");
                    let _ = std::fs::rename(&p, d.join("config-corrompido.json"));
                }
            },
            // primeira vez: não há o que recuperar
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return AppConfig::default(),
            Err(e) => crate::log(&format!("config.json: {e}")),
        }
        let Some(c) = std::fs::read(&bak).ok().and_then(|b| AppConfig::parse(&b)) else { return AppConfig::default() };
        // o arquivo ruim saiu do lugar: sem gravar já, a próxima abertura não acharia nada
        if !p.exists() {
            c.save_to(d);
        }
        c
    }

    pub fn save(&self) {
        self.save_to(&dir());
    }

    fn save_to(&self, d: &std::path::Path) {
        let _ = std::fs::create_dir_all(d);
        let tmp = d.join("config.tmp");
        if let Ok(b) = serde_json::to_vec_pretty(self) {
            // no disco antes de trocar: sem isso, uma queda de luz podia deixar o arquivo zerado
            let written = std::fs::File::create(&tmp).and_then(|mut f| {
                std::io::Write::write_all(&mut f, &b)?;
                f.sync_all()
            });
            if written.is_ok() && std::fs::rename(&tmp, d.join("config.json")).is_ok() {
                self.revoke_in_backup(d, &b);
            }
        }
    }

    /// Celular esquecido, ou com chave nova, não pode voltar pela cópia de segurança.
    fn revoke_in_backup(&self, d: &std::path::Path, now: &[u8]) {
        let bak = d.join("config.bak");
        let Some(old) = std::fs::read(&bak).ok().and_then(|b| AppConfig::parse(&b)) else { return };
        let valid = |o: &PairedDevice| self.devices.iter().any(|x| x.id == o.id && x.key_protected == o.key_protected);
        if !old.devices.iter().all(valid) {
            if std::fs::write(&bak, now).is_err() {
                let _ = std::fs::remove_file(&bak);
            }
            let _ = std::fs::remove_file(d.join("config-corrompido.json"));
        }
    }

    /// Traz o celular único das versões até a 2.2.1 para a lista e mantém `device` dentro dela.
    pub fn normalize(&mut self) {
        match self.device.take() {
            Some(d) => self.add_device(d),
            None => self.device = self.devices.first().cloned(),
        }
    }

    /// Guarda um pareamento novo (ou a chave nova de um celular já conhecido).
    pub fn add_device(&mut self, d: PairedDevice) {
        match self.devices.iter_mut().find(|x| x.id == d.id) {
            Some(x) => *x = d.clone(),
            None => self.devices.push(d.clone()),
        }
        self.device = Some(d);
    }

    /// Esquece só este celular.
    pub fn forget(&mut self, id: &str) {
        self.devices.retain(|d| d.id != id);
        if self.device.as_ref().is_some_and(|d| d.id == id) {
            self.device = self.devices.first().cloned();
        }
    }

    /// Este celular é o que está em uso agora, neste endereço.
    pub fn use_device(&mut self, id: &str, ip: &str) {
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == id) {
            d.last_ip = ip.into();
            self.device = Some(d.clone());
        }
    }

    pub fn parse(b: &[u8]) -> Option<AppConfig> {
        let mut c: AppConfig = serde_json::from_slice(b).ok()?;
        c.normalize();
        Some(c)
    }

    pub fn key_of(&self, id: &str) -> Option<[u8; 32]> {
        let d = self.devices.iter().find(|d| d.id == id)?;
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

/// Nome de perfil de teste aceito na variável LUMICAM_PERFIL.
fn clean_profile(s: &str) -> Option<String> {
    let s = s.trim();
    let ok = !s.is_empty() && s.len() <= 24 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    ok.then(|| s.to_string())
}

/// Cópia de teste: com `LUMICAM_PERFIL=teste`, o Lumicam usa outra pasta de configuração e outros
/// nomes de trava e de pipe, e não mexe na câmera do Windows, no atalho nem na atualização. Roda
/// ao lado do instalado sem tocar em nada dele.
pub fn profile() -> Option<&'static str> {
    static P: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    P.get_or_init(|| std::env::var("LUMICAM_PERFIL").ok().and_then(|s| clean_profile(&s))).as_deref()
}

/// Nome de um objeto do Windows (trava, pipe, memória) que não pode ser dividido com outro perfil.
pub fn scoped(name: &str) -> String {
    match profile() {
        Some(p) => format!("{name}-{p}"),
        None => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: &str, key: &str) -> PairedDevice {
        PairedDevice { id: id.into(), name: format!("cel {id}"), key_protected: key.into(), last_ip: "192.168.0.9".into() }
    }

    fn ids(c: &AppConfig) -> Vec<&str> {
        c.devices.iter().map(|d| d.id.as_str()).collect()
    }

    fn cur(c: &AppConfig) -> Option<&str> {
        c.device.as_ref().map(|d| d.id.as_str())
    }

    /// Config gravada pela 2.2.1: um celular só, com a chave cifrada de verdade (DPAPI).
    #[test]
    fn old_config_keeps_its_phone_and_key() {
        let key = [7u8; 32];
        let prot = hex::encode(protect(&key).expect("DPAPI"));
        let old = format!(r#"{{"pc_id":"pc1","fps":60,"mirror":true,"device":{{"id":"moto","name":"moto g54 5G","key_protected":"{prot}","last_ip":"192.168.0.2"}}}}"#);
        let c = AppConfig::parse(old.as_bytes()).unwrap();
        assert_eq!(ids(&c), ["moto"]);
        assert_eq!(cur(&c), Some("moto"));
        assert_eq!(c.key_of("moto"), Some(key), "a chave tem que abrir sem parear de novo");
        assert_eq!((c.pc_id.as_str(), c.fps, c.mirror), ("pc1", 60, true), "o resto da config não muda");
    }

    #[test]
    fn config_without_phone_stays_empty() {
        let c = AppConfig::parse(br#"{"pc_id":"pc1","device":null}"#).unwrap();
        assert!(c.devices.is_empty() && c.device.is_none());
    }

    /// O que a versão nova grava, a 2.2.1 lê: o campo `device` continua preenchido.
    #[test]
    fn saved_file_still_has_the_old_field() {
        let mut c = AppConfig::default();
        c.add_device(dev("a", "k1"));
        c.add_device(dev("b", "k2"));
        let v: serde_json::Value = serde_json::from_slice(&serde_json::to_vec(&c).unwrap()).unwrap();
        assert_eq!(v["device"]["id"], "b");
        assert_eq!(v["devices"].as_array().unwrap().len(), 2);
        let again = AppConfig::parse(&serde_json::to_vec(&c).unwrap()).unwrap();
        assert_eq!(ids(&again), ["a", "b"], "abrir de novo não duplica");
    }

    #[test]
    fn pairing_another_phone_keeps_the_first() {
        let mut c = AppConfig::default();
        c.add_device(dev("a", "k1"));
        c.add_device(dev("b", "k2"));
        assert_eq!(ids(&c), ["a", "b"]);
        assert_eq!(cur(&c), Some("b"));
    }

    #[test]
    fn pairing_the_same_phone_again_replaces_the_key() {
        let mut c = AppConfig::default();
        c.add_device(dev("a", "k1"));
        c.add_device(dev("b", "k2"));
        c.add_device(dev("a", "k3"));
        assert_eq!(ids(&c), ["a", "b"]);
        assert_eq!(c.devices[0].key_protected, "k3");
        assert_eq!(cur(&c), Some("a"));
    }

    #[test]
    fn forgetting_one_phone_keeps_the_others() {
        let mut c = AppConfig::default();
        for id in ["a", "b", "c"] {
            c.add_device(dev(id, "k"));
        }
        c.forget("a");
        assert_eq!((ids(&c), cur(&c)), (vec!["b", "c"], Some("c")), "o que está em uso não muda");
        c.forget("c");
        assert_eq!((ids(&c), cur(&c)), (vec!["b"], Some("b")), "esqueceu o em uso: passa para outro");
        c.forget("b");
        assert!(c.devices.is_empty() && c.device.is_none());
    }

    #[test]
    fn using_a_phone_updates_its_address() {
        let mut c = AppConfig::default();
        c.add_device(dev("a", "k1"));
        c.add_device(dev("b", "k2"));
        c.use_device("a", "192.168.0.50");
        assert_eq!(cur(&c), Some("a"));
        assert_eq!(c.device.as_ref().unwrap().last_ip, "192.168.0.50");
        assert_eq!(c.devices[0].last_ip, "192.168.0.50");
        assert_eq!(c.devices[1].last_ip, "192.168.0.9");
        c.use_device("desconhecido", "1.2.3.4");
        assert_eq!(cur(&c), Some("a"));
    }

    /// Falta de luz no meio da gravação deixa o arquivo zerado ou cortado: os pareamentos voltam
    /// da cópia anterior e o arquivo ruim fica guardado.
    #[test]
    fn broken_config_does_not_lose_the_phones() {
        for broken in [&b""[..], &[0u8; 300][..], &br#"{"pc_id":"pc1","devices":[{"id":"a","na"#[..]] {
            let d = std::env::temp_dir().join(format!("lumicam-cfg-{}-{}", std::process::id(), broken.len()));
            let _ = std::fs::remove_dir_all(&d);
            let mut c = AppConfig { pc_id: "pc1".into(), ..Default::default() };
            c.add_device(dev("a", "k1"));
            c.save_to(&d);
            assert_eq!(ids(&AppConfig::read_from(&d)), ["a"]);
            std::fs::write(d.join("config.json"), broken).unwrap();
            let again = AppConfig::read_from(&d);
            assert_eq!((again.pc_id.as_str(), ids(&again)), ("pc1", vec!["a"]), "perdeu o pareamento");
            again.save_to(&d);
            assert_eq!(std::fs::read(d.join("config-corrompido.json")).unwrap(), broken, "o arquivo ruim não foi guardado");
            assert_eq!(ids(&AppConfig::read_from(&d)), ["a"]);
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// Esquecido é esquecido: nem um arquivo estragado depois traz o celular ou a chave de volta.
    #[test]
    fn forgotten_phone_does_not_come_back_from_the_backup() {
        let d = std::env::temp_dir().join(format!("lumicam-esquecer-{}", std::process::id()));
        let mut c = AppConfig::default();
        c.add_device(dev("a", "k1"));
        c.add_device(dev("b", "k1"));
        c.save_to(&d);
        AppConfig::read_from(&d);
        std::fs::write(d.join("config-corrompido.json"), b"{").unwrap();
        c.forget("a");
        c.add_device(dev("b", "k2"));
        c.save_to(&d);
        assert!(!d.join("config-corrompido.json").exists());
        std::fs::write(d.join("config.json"), b"{").unwrap();
        let back = AppConfig::read_from(&d);
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(ids(&back), ["b"]);
        assert_eq!(back.devices[0].key_protected, dev("b", "k2").key_protected);
    }

    /// Recuperou pela cópia e fechou sem mexer em nada: na próxima vez os celulares continuam lá.
    #[test]
    fn recovered_config_survives_the_next_start() {
        let d = std::env::temp_dir().join(format!("lumicam-recupera-{}", std::process::id()));
        let mut c = AppConfig::default();
        c.add_device(dev("a", "k1"));
        c.save_to(&d);
        AppConfig::read_from(&d);
        std::fs::write(d.join("config.json"), b"{").unwrap();
        AppConfig::read_from(&d);
        let again = AppConfig::read_from(&d);
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(ids(&again), ["a"]);
    }

    #[test]
    fn profile_names() {
        assert_eq!(clean_profile("teste").as_deref(), Some("teste"));
        assert_eq!(clean_profile(" teste-2 ").as_deref(), Some("teste-2"));
        assert_eq!(clean_profile(""), None);
        assert_eq!(clean_profile(r"..\Lumicam"), None, "não pode sair da pasta de configuração");
    }
}
