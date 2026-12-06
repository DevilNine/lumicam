//! Protocolo entre o app do celular e o app do PC ("Lumicam").
//!
//! * Descoberta: o PC manda `PROBE` por UDP (broadcast, último IP conhecido e varredura da
//!   sub-rede) para a porta `UDP_PORT`; o celular responde `REPLY_PREFIX` + JSON (`Announce`).
//! * Conexão: TCP na porta `TCP_PORT` do celular. Cada mensagem é um quadro `u32 BE + dados`.
//! * Primeira vez (pareamento): SPAKE2 usando o código de 6 dígitos que aparece na tela do
//!   celular como senha. Ninguém na rede descobre a chave sem ver a tela, e cada tentativa
//!   errada gasta um palpite só. As duas pontas confirmam a chave com HMAC e guardam
//!   `chave = SHA256("lumicam-key" || K)` junto com o ID fixo do outro lado.
//! * Depois: desafio HMAC-SHA256 nos dois sentidos com nonces novos; daí saem duas chaves de
//!   sessão, e todo o tráfego (controle e vídeo) vai cifrado com ChaCha20-Poly1305.

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hmac::{Hmac, Mac};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};

/// 2: áudio PC -> celular, controle de congestionamento
pub const VERSION: u32 = 2;
pub const TCP_PORT: u16 = 49400;
pub const UDP_PORT: u16 = 49401;
pub const PROBE: &[u8] = b"LUMICAM?3";
pub const REPLY_PREFIX: &[u8] = b"LUMICAM!";
/// Maior quadro aceito (um quadro-chave 4K em bitrate alto cabe com folga).
pub const MAX_FRAME: usize = 8 << 20;

type HmacSha256 = Hmac<Sha256>;

// ---------------------------------------------------------------------------------------
// Descoberta

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Announce {
    pub v: u32,
    pub id: String,
    pub name: String,
    pub port: u16,
    /// true quando o app está aberto na tela do celular (aceita parear agora)
    pub pairing: bool,
}

pub fn encode_announce(a: &Announce) -> Vec<u8> {
    let mut v = REPLY_PREFIX.to_vec();
    v.extend_from_slice(serde_json::to_string(a).unwrap_or_default().as_bytes());
    v
}

pub fn decode_announce(b: &[u8]) -> Option<Announce> {
    let rest = b.strip_prefix(REPLY_PREFIX)?;
    serde_json::from_slice(rest).ok()
}

// ---------------------------------------------------------------------------------------
// Quadros

pub fn write_frame(w: &mut impl Write, data: &[u8]) -> io::Result<()> {
    let n = data.len() as u32;
    // um write só: evita dois pacotes TCP por mensagem
    let mut buf = Vec::with_capacity(4 + data.len());
    buf.extend_from_slice(&n.to_be_bytes());
    buf.extend_from_slice(data);
    w.write_all(&buf)
}

pub fn read_frame(r: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let n = u32::from_be_bytes(len) as usize;
    if n > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "quadro grande demais"));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

pub fn write_json<T: Serialize>(w: &mut impl Write, v: &T) -> io::Result<()> {
    write_frame(w, &serde_json::to_vec(v).map_err(io::Error::other)?)
}

pub fn read_json<T: for<'a> Deserialize<'a>>(r: &mut impl Read) -> io::Result<T> {
    let b = read_frame(r)?;
    serde_json::from_slice(&b).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

// ---------------------------------------------------------------------------------------
// Aperto de mão (em texto, antes da cifra)

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "t")]
pub enum Hs {
    /// PC -> celular
    Hello { v: u32, pc_id: String, pc_name: String, pair: bool, nonce: String },
    /// celular -> PC: pareamento aberto; `spake` é a mensagem SPAKE2 do celular
    PairStart { device_id: String, name: String, spake: String },
    /// PC -> celular: mensagem SPAKE2 do PC (feita com o código digitado)
    PairSpake { spake: String },
    /// PC -> celular: prova de que o PC chegou na mesma chave
    PairConfirm { mac: String },
    /// celular -> PC: prova do celular; pareamento concluído
    PairOk { mac: String },
    /// celular -> PC (modo normal)
    Challenge { device_id: String, name: String, nonce: String, mac: String },
    /// PC -> celular (modo normal)
    Response { mac: String },
    Error { code: String, msg: String },
}

pub fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

pub fn random_code() -> String {
    format!("{:06}", rand::thread_rng().next_u32() % 1_000_000)
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = <HmacSha256 as Mac>::new_from_slice(key).expect("hmac aceita qualquer chave");
    for p in parts {
        m.update(&(p.len() as u32).to_be_bytes());
        m.update(p);
    }
    m.finalize().into_bytes().into()
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// SPAKE2 dos dois lados. O PC é o lado A, o celular o lado B.
pub mod pair {
    use super::*;
    use spake2::{Ed25519Group, Identity, Password, Spake2};

    pub struct Side {
        state: Spake2<Ed25519Group>,
        pub msg: Vec<u8>,
    }

    impl Side {
        pub fn pc(code: &str, pc_id: &str, device_id: &str) -> Self {
            let (state, msg) = Spake2::<Ed25519Group>::start_a(
                &Password::new(code.trim().as_bytes()),
                &Identity::new(pc_id.as_bytes()),
                &Identity::new(device_id.as_bytes()),
            );
            Side { state, msg }
        }
        pub fn phone(code: &str, pc_id: &str, device_id: &str) -> Self {
            let (state, msg) = Spake2::<Ed25519Group>::start_b(
                &Password::new(code.trim().as_bytes()),
                &Identity::new(pc_id.as_bytes()),
                &Identity::new(device_id.as_bytes()),
            );
            Side { state, msg }
        }
        /// Chave compartilhada (só bate se os dois usaram o mesmo código).
        pub fn finish(self, other: &[u8]) -> Option<[u8; 32]> {
            let k = self.state.finish(other).ok()?;
            let mut h = Sha256::new();
            h.update(b"lumicam-key");
            h.update(&k);
            Some(h.finalize().into())
        }
    }

    pub fn confirm_pc(key: &[u8; 32]) -> String {
        hex::encode(hmac(key, &[b"confirm-pc"]))
    }
    pub fn confirm_phone(key: &[u8; 32]) -> String {
        hex::encode(hmac(key, &[b"confirm-phone"]))
    }
    pub fn check(expected: &str, got: &str) -> bool {
        ct_eq(expected.as_bytes(), got.as_bytes())
    }
}

/// Desafio-resposta do modo normal e chaves de sessão.
pub mod auth {
    use super::*;

    pub fn phone_mac(key: &[u8; 32], pc_id: &str, dev_id: &str, nc: &str, np: &str) -> String {
        hex::encode(hmac(key, &[b"phone", pc_id.as_bytes(), dev_id.as_bytes(), nc.as_bytes(), np.as_bytes()]))
    }
    pub fn pc_mac(key: &[u8; 32], pc_id: &str, dev_id: &str, nc: &str, np: &str) -> String {
        hex::encode(hmac(key, &[b"pc", pc_id.as_bytes(), dev_id.as_bytes(), nc.as_bytes(), np.as_bytes()]))
    }
    pub fn check(expected: &str, got: &str) -> bool {
        ct_eq(expected.as_bytes(), got.as_bytes())
    }

    /// (chave PC->celular, chave celular->PC)
    pub fn session_keys(key: &[u8; 32], nc: &str, np: &str) -> ([u8; 32], [u8; 32]) {
        (
            hmac(key, &[b"k-pc2phone", nc.as_bytes(), np.as_bytes()]),
            hmac(key, &[b"k-phone2pc", nc.as_bytes(), np.as_bytes()]),
        )
    }
}

pub fn key_from_hex(s: &str) -> Option<[u8; 32]> {
    let v = hex::decode(s).ok()?;
    v.try_into().ok()
}

// ---------------------------------------------------------------------------------------
// Cifra da sessão: um contador por sentido vira o nonce; repetir/reordenar quebra a sessão.

pub struct Sealer {
    aead: ChaCha20Poly1305,
    n: u64,
}

pub struct Opener {
    aead: ChaCha20Poly1305,
    n: u64,
}

fn nonce(n: u64) -> Nonce {
    let mut b = [0u8; 12];
    b[4..].copy_from_slice(&n.to_le_bytes());
    *Nonce::from_slice(&b)
}

impl Sealer {
    pub fn new(key: &[u8; 32]) -> Self {
        Sealer { aead: ChaCha20Poly1305::new(Key::from_slice(key)), n: 0 }
    }
    pub fn seal(&mut self, plain: &[u8]) -> Vec<u8> {
        let ct = self.aead.encrypt(&nonce(self.n), plain).expect("cifra em memória não falha");
        self.n += 1;
        ct
    }
    pub fn send(&mut self, w: &mut impl Write, msg: &Msg) -> io::Result<()> {
        let ct = self.seal(&msg.encode());
        write_frame(w, &ct)
    }
}

impl Opener {
    pub fn new(key: &[u8; 32]) -> Self {
        Opener { aead: ChaCha20Poly1305::new(Key::from_slice(key)), n: 0 }
    }
    pub fn open(&mut self, ct: &[u8]) -> io::Result<Vec<u8>> {
        let p = self
            .aead
            .decrypt(&nonce(self.n), ct)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "falha na verificação da cifra"))?;
        self.n += 1;
        Ok(p)
    }
    pub fn recv(&mut self, r: &mut impl Read) -> io::Result<Msg> {
        let ct = read_frame(r)?;
        let p = self.open(&ct)?;
        Msg::decode(&p)
    }
}

// ---------------------------------------------------------------------------------------
// Mensagens depois do aperto de mão

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct StreamCfg {
    /// ID da câmera no celular ("0" traseira, "1" frontal...)
    pub camera: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct LiveCfg {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exposure: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub torch: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<u32>,
    /// exposição, foco e branco guiados pelo rosto (modo de cena "prioridade de rosto")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<bool>,
    /// enquadramento automático do próprio Android (14+, se o celular tiver)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framing: Option<bool>,
    /// estabilização óptica e digital (para celular na mão; no tripé, deixe desligada)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stabilize: Option<bool>,
    /// desfoque de fundo feito pela câmera do celular (se tiver): o PC não gasta nada
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bokeh: Option<bool>,
}

/// Áudio do PC tocando no celular (o celular vira caixa de som).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AudioCfg {
    /// amostras por segundo (48000)
    pub rate: u32,
    /// 1 ou 2
    pub channels: u16,
    /// "low" = baixa latência (buffer curto, Wi-Fi sem economia);
    /// "eco" = economia (buffer longo, pacotes maiores, Wi-Fi pode cochilar)
    pub mode: String,
    /// atraso alvo no celular, em ms
    pub buffer_ms: u32,
}

impl AudioCfg {
    pub fn eco(&self) -> bool {
        self.mode == "eco"
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "cmd")]
pub enum Control {
    Start(StreamCfg),
    Stop,
    KeyFrame,
    Ping,
    Set(LiveCfg),
    AudioStart(AudioCfg),
    AudioStop,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct CamInfo {
    pub id: String,
    /// "back", "front" ou "external"
    pub facing: String,
    pub orientation: i32,
    pub sizes: Vec<(u32, u32)>,
    pub fps: Vec<(i32, i32)>,
    pub max_zoom: f32,
    pub ev_min: i32,
    pub ev_max: i32,
    /// passo da exposição em EV (ex.: 1/6)
    pub ev_step: f32,
    pub flash: bool,
    /// o que a câmera sabe fazer sozinha (APK antigo não manda: tudo falso)
    #[serde(default)]
    pub face: bool,
    #[serde(default)]
    pub framing: bool,
    #[serde(default)]
    pub stabilize: bool,
    #[serde(default)]
    pub bokeh: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub battery: i32,
    pub temp_c: f32,
    pub charging: bool,
    pub streaming: bool,
    pub camera: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub cameras: Vec<CamInfo>,
    #[serde(default)]
    pub error: Option<String>,
    /// quadros codificados por segundo no celular (medido lá)
    #[serde(default)]
    pub enc_fps: f32,
    /// corrente da bateria em mA (positivo = descarregando); 0 se desconhecida
    #[serde(default)]
    pub current_ma: i32,
    /// CPU usada pelo processo do app (100% = um núcleo inteiro)
    #[serde(default)]
    pub app_cpu: f32,
    /// taxa que o codificador usa agora (o controle de congestionamento baixa quando a rede aperta)
    #[serde(default)]
    pub bitrate_now: u32,
    /// quadros descartados no celular para não acumular atraso (desde o início da conexão)
    #[serde(default)]
    pub drops: u64,
    /// áudio do PC tocando no celular
    #[serde(default)]
    pub audio: bool,
    /// áudio guardado no celular esperando para tocar, em ms
    #[serde(default)]
    pub audio_buf_ms: f32,
    /// pacotes de áudio descartados para não acumular atraso
    #[serde(default)]
    pub audio_drops: u64,
}

pub const VF_KEY: u8 = 1;
pub const VF_CONFIG: u8 = 2;

#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
    Control(Control),
    Status(Status),
    /// H.264 Annex-B; `pts` em microssegundos
    Video { flags: u8, pts: u64, data: Vec<u8> },
    /// PCM 16 bits little-endian intercalado (PC -> celular); `seq` conta os pacotes
    Audio { seq: u32, data: Vec<u8> },
}

impl Msg {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Msg::Control(c) => {
                let mut v = vec![1u8];
                v.extend(serde_json::to_vec(c).unwrap_or_default());
                v
            }
            Msg::Status(s) => {
                let mut v = vec![2u8];
                v.extend(serde_json::to_vec(s).unwrap_or_default());
                v
            }
            Msg::Video { flags, pts, data } => {
                let mut v = Vec::with_capacity(10 + data.len());
                v.push(3u8);
                v.push(*flags);
                v.extend_from_slice(&pts.to_le_bytes());
                v.extend_from_slice(data);
                v
            }
            Msg::Audio { seq, data } => {
                let mut v = Vec::with_capacity(5 + data.len());
                v.push(4u8);
                v.extend_from_slice(&seq.to_le_bytes());
                v.extend_from_slice(data);
                v
            }
        }
    }

    pub fn decode(b: &[u8]) -> io::Result<Msg> {
        let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
        match b.first() {
            Some(1) => serde_json::from_slice(&b[1..]).map(Msg::Control).map_err(|e| bad(&e.to_string())),
            Some(2) => serde_json::from_slice(&b[1..]).map(Msg::Status).map_err(|e| bad(&e.to_string())),
            Some(3) if b.len() >= 10 => Ok(Msg::Video {
                flags: b[1],
                pts: u64::from_le_bytes(b[2..10].try_into().unwrap()),
                data: b[10..].to_vec(),
            }),
            Some(4) if b.len() >= 5 => Ok(Msg::Audio { seq: u32::from_le_bytes(b[1..5].try_into().unwrap()), data: b[5..].to_vec() }),
            _ => Err(bad("mensagem desconhecida")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_same_code_agrees() {
        let pc = pair::Side::pc("123456", "pc1", "dev1");
        let ph = pair::Side::phone("123456", "pc1", "dev1");
        let (pm, hm) = (pc.msg.clone(), ph.msg.clone());
        let k1 = pc.finish(&hm).unwrap();
        let k2 = ph.finish(&pm).unwrap();
        assert_eq!(k1, k2);
        assert!(pair::check(&pair::confirm_pc(&k1), &pair::confirm_pc(&k2)));
    }

    #[test]
    fn pairing_wrong_code_differs() {
        let pc = pair::Side::pc("123456", "pc1", "dev1");
        let ph = pair::Side::phone("654321", "pc1", "dev1");
        let (pm, hm) = (pc.msg.clone(), ph.msg.clone());
        let k1 = pc.finish(&hm).unwrap();
        let k2 = ph.finish(&pm).unwrap();
        assert_ne!(k1, k2);
    }

    #[test]
    fn seal_roundtrip_and_tamper() {
        let k = [7u8; 32];
        let mut s = Sealer::new(&k);
        let mut o = Opener::new(&k);
        let m = Msg::Video { flags: VF_KEY, pts: 42, data: vec![0, 0, 0, 1, 0x65, 1, 2, 3] };
        let mut ct = s.seal(&m.encode());
        assert_eq!(Msg::decode(&o.open(&ct).unwrap()).unwrap(), m);
        let mut ct2 = s.seal(&m.encode());
        ct2[3] ^= 1;
        assert!(o.open(&ct2).is_err());
        ct[0] ^= 0; // replay do primeiro com contador errado tem que falhar
        let mut o2 = Opener::new(&k);
        o2.open(&ct).unwrap();
        assert!(o2.open(&ct).is_err());
    }

    #[test]
    fn auth_macs() {
        let k = [9u8; 32];
        let a = auth::phone_mac(&k, "pc", "dev", "n1", "n2");
        assert!(auth::check(&a, &auth::phone_mac(&k, "pc", "dev", "n1", "n2")));
        assert!(!auth::check(&a, &auth::pc_mac(&k, "pc", "dev", "n1", "n2")));
        let (x, y) = auth::session_keys(&k, "n1", "n2");
        assert_ne!(x, y);
    }

    #[test]
    fn control_json() {
        let c = Control::Start(StreamCfg { camera: "0".into(), width: 1920, height: 1080, fps: 30, bitrate: 8_000_000 });
        let m = Msg::Control(c);
        assert_eq!(Msg::decode(&m.encode()).unwrap(), m);
        let au = Msg::Audio { seq: 7, data: vec![1, 2, 3, 4] };
        assert_eq!(Msg::decode(&au.encode()).unwrap(), au);
        let ac = Msg::Control(Control::AudioStart(AudioCfg { rate: 48000, channels: 2, mode: "eco".into(), buffer_ms: 250 }));
        assert_eq!(Msg::decode(&ac.encode()).unwrap(), ac);
        let a = Announce { v: 1, id: "x".into(), name: "G54".into(), port: 49400, pairing: true };
        assert_eq!(decode_announce(&encode_announce(&a)).unwrap(), a);
    }
}
