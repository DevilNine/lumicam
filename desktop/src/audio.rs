//! Som do PC tocando no celular (o celular vira caixa de som), sem driver nenhum.
//!
//! Captura pelo WASAPI em modo *loopback*: o Windows entrega uma cópia do que está tocando
//! na saída escolhida. O áudio vai em PCM 16 bits 48 kHz pela mesma conexão cifrada do vídeo.
//!
//! Escolhas para gastar pouca bateria no celular (ver `android/src/audio.rs`):
//! * PCM puro: o celular não decodifica nada, só copia para a saída de som;
//! * silêncio não trafega: blocos sem som não são enviados (o Wi-Fi do celular pode dormir);
//! * modo economia: blocos de 60 ms (menos pacotes = rádio acordando menos vezes).
use crate::core::Shared;
use crate::log;
use lumicam_proto::{AudioCfg, Msg, Sealer};
use std::collections::VecDeque;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const RATE: u32 = 48_000;
pub const CHANNELS: u16 = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize, Default)]
pub enum AudioMode {
    /// buffer curto (~80 ms no celular), blocos de 10 ms
    #[default]
    Low,
    /// buffer longo (~300 ms), blocos de 60 ms, Wi-Fi do celular pode cochilar
    Eco,
}

impl AudioMode {
    pub fn cfg(self) -> AudioCfg {
        match self {
            AudioMode::Low => AudioCfg { rate: RATE, channels: CHANNELS, mode: "low".into(), buffer_ms: 80 },
            AudioMode::Eco => AudioCfg { rate: RATE, channels: CHANNELS, mode: "eco".into(), buffer_ms: 300 },
        }
    }
    fn chunk_ms(self) -> u32 {
        match self {
            AudioMode::Low => 10,
            AudioMode::Eco => 60,
        }
    }
}

/// Medidas para a tela (nível do som e descartes).
#[derive(Default)]
pub struct AudioMeter {
    /// pico do último bloco, 0..=1000
    pub level: AtomicU32,
    pub sent: AtomicU64,
    pub dropped: AtomicU64,
    pub running: AtomicBool,
    pub device: Mutex<String>,
    pub error: Mutex<String>,
}

pub type Writer = Arc<Mutex<(TcpStream, Sealer)>>;

pub struct AudioTx {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl AudioTx {
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// Saídas de som do Windows: (id, nome). A primeira entrada vazia é "a saída padrão".
pub fn outputs() -> Vec<(String, String)> {
    let mut v = Vec::new();
    let _ = wasapi::initialize_mta();
    if let Ok(e) = wasapi::DeviceEnumerator::new() {
        if let Ok(c) = e.get_device_collection(wasapi::Direction::Render) {
            for d in c.into_iter().flatten() {
                if let (Ok(id), Ok(name)) = (d.get_id(), d.get_friendlyname()) {
                    v.push((id, name));
                }
            }
        }
    }
    v
}

pub fn start(sh: Arc<Shared>, writer: Writer, mode: AudioMode, device_id: String) -> AudioTx {
    let stop = Arc::new(AtomicBool::new(false));
    let meter = sh.audio.clone();
    meter.running.store(true, Ordering::Relaxed);
    meter.error.lock().unwrap().clear();
    let (tx, rx) = sync_channel::<Vec<u8>>(if mode == AudioMode::Eco { 8 } else { 12 });

    // envio: separado da captura para a rede lenta nunca atrasar a leitura do WASAPI
    let sender = {
        let (stop, meter) = (stop.clone(), meter.clone());
        std::thread::Builder::new()
            .name("audio-envio".into())
            .spawn(move || {
                let mut seq = 0u32;
                while !stop.load(Ordering::Relaxed) {
                    let Ok(pcm) = rx.recv_timeout(Duration::from_millis(200)) else { continue };
                    let mut g = writer.lock().unwrap();
                    let (sock, sealer) = &mut *g;
                    if sealer.send(sock, &Msg::Audio { seq, data: pcm }).is_err() {
                        break;
                    }
                    seq = seq.wrapping_add(1);
                    meter.sent.fetch_add(1, Ordering::Relaxed);
                }
            })
            .expect("thread de envio de áudio")
    };

    let capture = {
        let (stop, meter) = (stop.clone(), meter.clone());
        std::thread::Builder::new()
            .name("audio-captura".into())
            .spawn(move || {
                keep_capturing(&stop, &meter, || capture(&stop, &meter, mode, &device_id, &tx));
                meter.running.store(false, Ordering::Relaxed);
                meter.level.store(0, Ordering::Relaxed);
            })
            .expect("thread de captura de áudio")
    };
    AudioTx { stop, threads: vec![capture, sender] }
}

/// Por que uma sessão de captura terminou sem erro.
enum End {
    /// a saída padrão mudou (fone, HDMI), ou mandaram parar
    Reopen,
    /// quem envia para o celular já saiu (a rede caiu): não há para quem capturar
    Closed,
}

fn keep_capturing(stop: &AtomicBool, meter: &AudioMeter, mut capture: impl FnMut() -> Result<End, String>) {
    while !stop.load(Ordering::Relaxed) {
        match capture() {
            Ok(End::Reopen) => {}
            Ok(End::Closed) => return,
            Err(e) => {
                log(&format!("áudio: {e}"));
                *meter.error.lock().unwrap() = e;
                // espera um pouco antes de tentar de novo (saída desconectada etc.)
                for _ in 0..20 {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }
}

/// Uma sessão de captura.
fn capture(stop: &AtomicBool, meter: &AudioMeter, mode: AudioMode, device_id: &str, tx: &std::sync::mpsc::SyncSender<Vec<u8>>) -> Result<End, String> {
    use wasapi::*;
    let _ = initialize_mta();
    let en = DeviceEnumerator::new().map_err(|e| e.to_string())?;
    let follow_default = device_id.is_empty();
    let dev = if follow_default { en.get_default_device(Direction::Render) } else { en.get_device(device_id) }.map_err(|e| format!("saída de som: {e}"))?;
    let dev_id = dev.get_id().unwrap_or_default();
    *meter.device.lock().unwrap() = dev.get_friendlyname().unwrap_or_default();
    let mut client = dev.get_iaudioclient().map_err(|e| e.to_string())?;
    let fmt = WaveFormat::new(16, 16, SampleType::Int, RATE as usize, CHANNELS as usize, None);
    // capturar de uma saída = loopback; o Windows converte para 48 kHz 16 bits
    let modo = StreamMode::PollingShared { autoconvert: true, buffer_duration_hns: 2_000_000 };
    client.initialize_client(&fmt, Direction::Capture, modo, None).map_err(|e| format!("abrir loopback: {e}"))?;
    let cap = client.get_audiocaptureclient().map_err(|e| e.to_string())?;
    client.start_stream().map_err(|e| e.to_string())?;
    log(&format!("áudio: capturando \"{}\" em modo {:?}", meter.device.lock().unwrap(), mode));

    let block = 4usize; // 2 canais x 16 bits
    let chunk = (RATE * mode.chunk_ms() / 1000) as usize * block;
    let mut q: VecDeque<u8> = VecDeque::with_capacity(chunk * 8);
    let mut last_check = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(if mode == AudioMode::Eco { 20 } else { 4 }));
        loop {
            match cap.get_next_packet_size() {
                Ok(Some(n)) if n > 0 => {
                    cap.read_from_device_to_deque(&mut q).map_err(|e| format!("ler áudio: {e}"))?;
                }
                Ok(_) => break,
                Err(e) => return Err(format!("ler áudio: {e}")),
            }
        }
        while q.len() >= chunk {
            let pcm: Vec<u8> = q.drain(..chunk).collect();
            let peak = pcm.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs()).max().unwrap_or(0);
            meter.level.store(peak as u32 * 1000 / 32768, Ordering::Relaxed);
            // silêncio digital (nada tocando): não manda nada
            if peak <= 2 {
                continue;
            }
            match tx.try_send(pcm) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    meter.dropped.fetch_add(1, Ordering::Relaxed);
                }
                Err(TrySendError::Disconnected(_)) => return Ok(End::Closed),
            }
        }
        if follow_default && last_check.elapsed() > Duration::from_secs(2) {
            last_check = Instant::now();
            if let Ok(d) = en.get_default_device(Direction::Render) {
                if d.get_id().unwrap_or_default() != dev_id {
                    log("áudio: a saída padrão mudou, reabrindo");
                    let _ = client.stop_stream();
                    return Ok(End::Reopen);
                }
            }
        }
    }
    let _ = client.stop_stream();
    Ok(End::Reopen)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A rede caiu e o envio saiu: a captura termina, em vez de reabrir a saída de som sem parar.
    #[test]
    fn capture_ends_when_the_sender_is_gone() {
        let (stop, meter) = (Arc::new(AtomicBool::new(false)), AudioMeter::default());
        let s = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            s.store(true, Ordering::Relaxed);
        });
        let mut opened = 0;
        keep_capturing(&stop, &meter, || {
            opened += 1;
            std::thread::sleep(Duration::from_millis(5));
            Ok(End::Closed)
        });
        assert_eq!(opened, 1, "reabriu a captura sem ter para quem mandar");
    }
}
