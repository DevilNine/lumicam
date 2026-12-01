//! Celular como caixa de som: toca o PCM que o PC manda, direto no AAudio (NDK).
//!
//! Por que gasta pouca bateria:
//! * nenhum decodificador: o PC manda PCM 16 bits, aqui é só copiar para o AAudio;
//! * modo "eco": AAudio em POWER_SAVING (o Android usa o caminho de buffer grande e o
//!   processador dorme entre os blocos), pacotes de 60 ms e o Wi-Fi pode cochilar
//!   (sem a trava de baixa latência), porque o buffer de ~300 ms cobre os atrasos do cochilo;
//! * silêncio não trafega: o PC não manda nada quando o som do Windows está parado.
//!
//! Atraso sob controle: se a fila passar do alvo (rede engasgou e chegou tudo de uma vez),
//! os pacotes velhos são descartados até voltar ao alvo, em vez de tocar atrasado para sempre.
#![allow(non_camel_case_types)]

use lumicam_proto::AudioCfg;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};

#[repr(C)]
pub struct AAudioStreamBuilder {
    _p: [u8; 0],
}
#[repr(C)]
pub struct AAudioStream {
    _p: [u8; 0],
}

#[link(name = "aaudio")]
extern "C" {
    fn AAudio_createStreamBuilder(b: *mut *mut AAudioStreamBuilder) -> i32;
    fn AAudioStreamBuilder_setDirection(b: *mut AAudioStreamBuilder, d: i32);
    fn AAudioStreamBuilder_setSharingMode(b: *mut AAudioStreamBuilder, m: i32);
    fn AAudioStreamBuilder_setSampleRate(b: *mut AAudioStreamBuilder, r: i32);
    fn AAudioStreamBuilder_setChannelCount(b: *mut AAudioStreamBuilder, c: i32);
    fn AAudioStreamBuilder_setFormat(b: *mut AAudioStreamBuilder, f: i32);
    fn AAudioStreamBuilder_setPerformanceMode(b: *mut AAudioStreamBuilder, m: i32);
    fn AAudioStreamBuilder_setUsage(b: *mut AAudioStreamBuilder, u: i32);
    fn AAudioStreamBuilder_setContentType(b: *mut AAudioStreamBuilder, c: i32);
    fn AAudioStreamBuilder_setBufferCapacityInFrames(b: *mut AAudioStreamBuilder, n: i32);
    fn AAudioStreamBuilder_openStream(b: *mut AAudioStreamBuilder, s: *mut *mut AAudioStream) -> i32;
    fn AAudioStreamBuilder_delete(b: *mut AAudioStreamBuilder) -> i32;
    fn AAudioStream_requestStart(s: *mut AAudioStream) -> i32;
    fn AAudioStream_requestStop(s: *mut AAudioStream) -> i32;
    fn AAudioStream_close(s: *mut AAudioStream) -> i32;
    fn AAudioStream_write(s: *mut AAudioStream, buf: *const c_void, frames: i32, timeout_ns: i64) -> i32;
    fn AAudioStream_getFramesWritten(s: *mut AAudioStream) -> i64;
    fn AAudioStream_getFramesRead(s: *mut AAudioStream) -> i64;
    fn AAudioStream_setBufferSizeInFrames(s: *mut AAudioStream, n: i32) -> i32;
    fn AAudioStream_getBufferCapacityInFrames(s: *mut AAudioStream) -> i32;
    fn AAudioStream_getSampleRate(s: *mut AAudioStream) -> i32;
    fn AAudioStream_getState(s: *mut AAudioStream) -> i32;
}

const DIR_OUTPUT: i32 = 0;
const SHARING_SHARED: i32 = 1;
const FORMAT_I16: i32 = 1;
const PERF_POWER_SAVING: i32 = 11;
const PERF_LOW_LATENCY: i32 = 12;
const USAGE_MEDIA: i32 = 1;
const CONTENT_MUSIC: i32 = 2;
/// estados em que o fluxo morreu (desconectado ou fechado): precisa abrir de novo
const STATE_DISCONNECTED: i32 = 13;

pub struct AudioOut {
    s: *mut AAudioStream,
    pub cfg: AudioCfg,
    rate: i32,
    target: i64,
    pub drops: AtomicU64,
    last_seq: Option<u32>,
    written: u64,
    /// menor fila vista na janela atual e quadros a cortar (latência acima do alvo)
    min_q: i64,
    trim: i64,
    t_diag: std::time::Instant,
    w_diag: (i64, i64),
}

// o ponteiro só é usado pela thread de leitura da conexão (dona do AudioOut)
unsafe impl Send for AudioOut {}

impl AudioOut {
    pub fn start(cfg: &AudioCfg) -> Result<AudioOut, String> {
        let ch = cfg.channels.clamp(1, 2) as i32;
        let rate = if cfg.rate == 0 { 48000 } else { cfg.rate as i32 };
        unsafe {
            let mut b: *mut AAudioStreamBuilder = std::ptr::null_mut();
            if AAudio_createStreamBuilder(&mut b) != 0 || b.is_null() {
                return Err("AAudio indisponível".into());
            }
            AAudioStreamBuilder_setDirection(b, DIR_OUTPUT);
            AAudioStreamBuilder_setSharingMode(b, SHARING_SHARED);
            AAudioStreamBuilder_setSampleRate(b, rate);
            AAudioStreamBuilder_setChannelCount(b, ch);
            AAudioStreamBuilder_setFormat(b, FORMAT_I16);
            AAudioStreamBuilder_setPerformanceMode(b, if cfg.eco() { PERF_POWER_SAVING } else { PERF_LOW_LATENCY });
            AAudioStreamBuilder_setUsage(b, USAGE_MEDIA);
            AAudioStreamBuilder_setContentType(b, CONTENT_MUSIC);
            // espaço para meio segundo: a fila nunca passa disso (o resto é descartado)
            AAudioStreamBuilder_setBufferCapacityInFrames(b, rate / 2);
            let mut s: *mut AAudioStream = std::ptr::null_mut();
            let r = AAudioStreamBuilder_openStream(b, &mut s);
            AAudioStreamBuilder_delete(b);
            if r != 0 || s.is_null() {
                return Err(format!("abrir o áudio falhou ({r})"));
            }
            let real_rate = AAudioStream_getSampleRate(s);
            let cap = AAudioStream_getBufferCapacityInFrames(s);
            let target = (real_rate as i64 * cfg.buffer_ms.clamp(20, 480) as i64 / 1000).min(cap as i64);
            // o buffer do AAudio fica do tamanho do alvo + folga: escrever além disso não cabe
            // buffer = alvo x2: aguenta a rajada que chega depois de um engasgo do Wi-Fi; o corte
            // automático em push() traz a fila de volta para o alvo em até 2 s
            AAudioStream_setBufferSizeInFrames(s, (target * 2).min(cap as i64) as i32);
            if AAudioStream_requestStart(s) != 0 {
                AAudioStream_close(s);
                return Err("iniciar o áudio falhou".into());
            }
            log::info!("áudio: {} Hz, {} canais, modo {}, alvo {} quadros, capacidade {}", real_rate, ch, cfg.mode, target, cap);
            Ok(AudioOut { s, cfg: cfg.clone(), rate: real_rate, target, drops: AtomicU64::new(0), last_seq: None, written: 0, min_q: i64::MAX, trim: 0, t_diag: std::time::Instant::now(), w_diag: (0, 0) })
        }
    }

    /// Áudio esperando para tocar, em ms.
    pub fn queued_ms(&self) -> f32 {
        unsafe {
            let q = AAudioStream_getFramesWritten(self.s) - AAudioStream_getFramesRead(self.s);
            q.max(0) as f32 * 1000.0 / self.rate.max(1) as f32
        }
    }

    pub fn dead(&self) -> bool {
        unsafe { AAudioStream_getState(self.s) >= STATE_DISCONNECTED }
    }

    /// Toca um pacote PCM 16 bits intercalado. Nunca bloqueia.
    pub fn push(&mut self, seq: u32, pcm: &[u8]) {
        let ch = self.cfg.channels.clamp(1, 2) as usize;
        let frames = (pcm.len() / (2 * ch)) as i64;
        if frames == 0 {
            return;
        }
        self.last_seq = Some(seq);
        unsafe {
            // a fila mínima da janela passou do alvo: o excesso é atraso fixo (rajada que encheu o
            // buffer e nunca esvaziou, porque entra e sai na mesma velocidade). Corta de uma vez.
            if self.trim > 0 {
                self.trim -= frames;
                self.drops.fetch_add(1, Ordering::Relaxed);
                return;
            }
            let q = AAudioStream_getFramesWritten(self.s) - AAudioStream_getFramesRead(self.s);
            self.min_q = self.min_q.min(q);
            // timeout 0: escreve só o que cabe no buffer do AAudio (do tamanho do alvo x2) e nunca
            // segura a thread da rede. O que não coube é áudio que chegou atrasado de uma vez:
            // fica de fora para o som continuar no presente.
            let n = AAudioStream_write(self.s, pcm.as_ptr() as *const c_void, frames as i32, 0);
            if n >= 0 {
                self.written += n as u64;
            }
            if n < 0 || (n as i64) < frames {
                self.drops.fetch_add(1, Ordering::Relaxed);
            }
            if self.t_diag.elapsed().as_secs() >= 2 {
                let (w, r) = (AAudioStream_getFramesWritten(self.s), AAudioStream_getFramesRead(self.s));
                log::info!(
                    "áudio diag: escritos +{} lidos +{} em {:.1} s, fila {:.0} ms, descartes {}",
                    w - self.w_diag.0,
                    r - self.w_diag.1,
                    self.t_diag.elapsed().as_secs_f32(),
                    self.queued_ms(),
                    self.drops.load(Ordering::Relaxed)
                );
                self.w_diag = (w, r);
                self.t_diag = std::time::Instant::now();
                // folga de 20 ms acima do alvo antes de cortar
                let slack = self.rate as i64 / 50;
                if self.min_q != i64::MAX && self.min_q > self.target + slack {
                    self.trim = self.min_q - self.target;
                }
                self.min_q = i64::MAX;
            }
        }
    }
}

impl Drop for AudioOut {
    fn drop(&mut self) {
        unsafe {
            AAudioStream_requestStop(self.s);
            AAudioStream_close(self.s);
        }
        log::info!("áudio fechado");
    }
}
