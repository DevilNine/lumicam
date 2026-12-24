//! Decodifica o H.264 (na GPU pelo Media Foundation do Windows; OpenH264 na CPU de reserva) e escreve na câmera nativa já girada/espelhada/escalada
//! para 1920x1080 (NV12), em paralelo por faixas de linhas.
use crate::core::Shared;
use crate::fx::Fx;
use crate::vcam::{Shm, H, W};
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;
use rayon::prelude::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub enum VIn {
    /// unidade de acesso completa (modo Wi-Fi: um pacote = um quadro)
    Frame(Vec<u8>),
    /// pedaço de fluxo Annex-B sem fronteiras (modo ADB/scrcpy)
    Stream(Vec<u8>),
    Reset,
}

/// Sem vídeo chegando por este tempo (pausado, celular fora), solta o decodificador e os efeitos.
const IDLE: Duration = Duration::from_millis(if cfg!(test) { 2000 } else { 5000 });

pub const PREVIEW_W: usize = 640;
pub const PREVIEW_H: usize = 360;

pub fn spawn(sh: Arc<Shared>, shm: Shm) -> SyncSender<VIn> {
    // fila curta: se o decodificador atrasar, o leitor pula até o próximo quadro-chave em vez de
    // acumular segundos de vídeo velho (era 90 quadros = 3 s de atraso possível)
    let (tx, rx) = sync_channel::<VIn>(8);
    std::thread::Builder::new().name("video".into()).spawn(move || run(rx, sh, shm)).expect("thread de vídeo");
    tx
}

/// Posição do último código de início (00 00 01 ou 00 00 00 01) depois do começo.
fn last_start_code(b: &[u8]) -> Option<usize> {
    if b.len() < 4 {
        return None;
    }
    let mut i = b.len() - 3;
    while i > 0 {
        if b[i] == 0 && b[i + 1] == 0 && b[i + 2] == 1 {
            let p = if b[i - 1] == 0 { i - 1 } else { i };
            return if p == 0 { None } else { Some(p) };
        }
        i -= 1;
    }
    None
}

#[derive(Default)]
struct Meter {
    pkts: u32,
    ok: u32,
    none: u32,
    err: u32,
    dec_us: u64,
    t0: Option<std::time::Instant>,
}

/// Quadro já decodificado (YUV 4:2:0 num buffer só), entregue à thread de conversão. A cor é lida
/// no formato em que cada decodificador entrega, sem separar nem juntar planos no caminho.
struct Yuv {
    w: usize,
    h: usize,
    /// bytes por linha do Y e da cor
    ys: usize,
    cs: usize,
    /// distância entre duas amostras da mesma cor: 2 no NV12 (UV intercalado), 1 no I420
    step: usize,
    /// onde U e V começam em `data`
    u: usize,
    v: usize,
    data: Vec<u8>,
}

impl Yuv {
    fn from_nv12(f: crate::hwdec::Nv12) -> Yuv {
        let n = f.w * f.h;
        Yuv { w: f.w, h: f.h, ys: f.w, cs: f.w, step: 2, u: n, v: n + 1, data: f.data }
    }

    /// Copia os planos separados do OpenH264 para `data` (um buffer já usado, se houver).
    fn copy(f: &impl YUVSource, mut data: Vec<u8>) -> Yuv {
        let (w, h) = f.dimensions();
        let (ys, us, vs) = f.strides();
        debug_assert_eq!(us, vs);
        let (n, c) = (ys * h, us * h.div_ceil(2));
        data.clear();
        data.extend_from_slice(&f.y()[..n]);
        data.extend_from_slice(&f.u()[..c]);
        data.extend_from_slice(&f.v()[..c]);
        Yuv { w, h, ys, cs: us, step: 1, u: n, v: n + c, data }
    }
}

/// Qual decodificador está em uso.
enum Dec {
    Mf(crate::hwdec::MfDecoder),
    Oh(Decoder),
}

/// Padrão: decodificador da Microsoft na CPU. Medido com o celular (1080p30, 10 Mb/s) ele gasta a
/// mesma CPU que o OpenH264, mas leva 7,7 ms por quadro em vez de 12 e usa menos RAM. Na placa de
/// vídeo a CPU caiu pouco (~40% → ~33% de um núcleo), mas cada quadro levou 25 ms e a RAM subiu
/// ~70 MB, então a placa só entra com `LUMICAM_DECODER=gpu`. `cpu` força o OpenH264.
fn new_dec(allow_mf: bool) -> Option<Dec> {
    let pref = std::env::var("LUMICAM_DECODER").unwrap_or_default();
    if allow_mf && pref != "cpu" {
        match crate::hwdec::MfDecoder::new(pref == "gpu") {
            Ok(d) => {
                crate::log(if d.gpu { "decodificador: placa de vídeo (Media Foundation)" } else { "decodificador: Media Foundation na CPU" });
                crate::telemetry::decoder(if d.gpu { "gpu" } else { "mf-cpu" });
                return Some(Dec::Mf(d));
            }
            Err(e) => crate::log(&format!("Media Foundation não abriu ({e}); usando OpenH264")),
        }
    }
    crate::telemetry::decoder("openh264");
    Decoder::new().ok().map(Dec::Oh)
}


/// Vaga de um quadro só entre decodificar e converter: a conversão sempre pega o mais novo.
/// Se ela atrasar (efeitos pesados, 60 FPS), o quadro velho é trocado pelo novo sem estragar
/// nada, porque o decodificador já processou todos (não precisa esperar outro quadro-chave).
#[derive(Default)]
struct Slot {
    frame: Mutex<Option<Yuv>>,
    /// pedido para a conversão soltar a memória dela
    release: AtomicBool,
    cv: Condvar,
    replaced: AtomicU64,
    /// buffers de quadros já convertidos, para o decodificador usar de novo (3 MB cada)
    spare: Mutex<Vec<Vec<u8>>>,
}

impl Slot {
    fn give_back(&self, f: Yuv) {
        let mut s = self.spare.lock().unwrap();
        // um na conversão, um esperando e um no decodificador
        if s.len() < 3 {
            s.push(f.data);
        }
    }

    fn release(&self) {
        let mut g = self.frame.lock().unwrap();
        *g = None;
        self.spare.lock().unwrap().clear();
        self.release.store(true, Ordering::Relaxed);
        self.cv.notify_one();
    }
}

fn run(rx: Receiver<VIn>, sh: Arc<Shared>, shm: Shm) {
    crate::boost_thread();
    let slot = Arc::new(Slot::default());
    {
        let (slot, sh) = (slot.clone(), sh.clone());
        std::thread::Builder::new().name("conversao".into()).spawn(move || convert_loop(slot, sh, shm)).expect("thread de conversão");
    }
    // se o Media Foundation falhar muitas vezes seguidas, fica no OpenH264 até fechar o app
    let mut allow_mf = true;
    let mut mf_fails = 0u32;
    // abre só quando chega vídeo: parado na bandeja, sem dispositivo da GPU (~40 MB a menos)
    let mut dec: Option<Dec> = None;
    let mut buf: Vec<u8> = Vec::new();
    let mut m = Meter { t0: Some(Instant::now()), ..Default::default() };
    // diagnóstico: LUMICAM_DUMP=1 grava o H.264 recebido em %TEMP%\lumicam_dump.h264
    let mut dump = std::env::var_os("LUMICAM_DUMP").and_then(|_| std::fs::File::create(std::env::temp_dir().join("lumicam_dump.h264")).ok());
    // `open`: há algo na memória para soltar; `resumed`: soltou, e o vídeo pode voltar no meio
    let (mut open, mut resumed) = (false, false);
    loop {
        let msg = if open {
            match rx.recv_timeout(IDLE) {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => {
                    dec = None;
                    buf = Vec::new();
                    slot.release();
                    (open, resumed) = (false, true);
                    sh.video_open.store(false, Ordering::Relaxed);
                    crate::log("sem vídeo: decodificador e efeitos soltos");
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(m) => m,
                Err(_) => break,
            }
        };
        if !matches!(msg, VIn::Reset) && !open {
            open = true;
            sh.video_open.store(true, Ordering::Relaxed);
            // o decodificador novo não conhece os quadros de antes da pausa
            if std::mem::take(&mut resumed) {
                sh.need_key.store(true, Ordering::Relaxed);
            }
        }
        match msg {
            VIn::Reset => {
                dec = None;
                buf.clear();
                // começo de transmissão: o celular já manda um quadro-chave
                resumed = false;
            }
            VIn::Frame(data) => {
                if dec.is_none() {
                    dec = new_dec(allow_mf);
                }
                if let Some(f) = dump.as_mut() {
                    use std::io::Write;
                    let _ = f.write_all(&data);
                }
                feed(&mut dec, &data, &sh, &slot, &mut m, &mut allow_mf, &mut mf_fails);
            }
            VIn::Stream(chunk) => {
                if dec.is_none() {
                    dec = new_dec(allow_mf);
                }
                buf.extend_from_slice(&chunk);
                if let Some(cut) = last_start_code(&buf) {
                    let complete: Vec<u8> = buf.drain(..cut).collect();
                    feed(&mut dec, &complete, &sh, &slot, &mut m, &mut allow_mf, &mut mf_fails);
                }
                if buf.len() > 16 << 20 {
                    buf.clear();
                }
            }
        }
        if m.t0.map(|t| t.elapsed().as_secs() >= 10).unwrap_or(true) {
            crate::telemetry::decode_us((m.dec_us / m.pkts.max(1) as u64) as u32);
            if m.pkts > 0 {
                crate::log(&format!(
                    "vídeo (10 s): {} pacotes, {} quadros, {} vazios, {} erros; decodificar {:.1} ms/pacote; {} quadros trocados por um mais novo na conversão",
                    m.pkts,
                    m.ok,
                    m.none,
                    m.err,
                    m.dec_us as f64 / 1000.0 / m.pkts.max(1) as f64,
                    slot.replaced.swap(0, Ordering::Relaxed)
                ));
            }
            m = Meter { t0: Some(Instant::now()), ..Default::default() };
        }
    }
}

fn feed(dec: &mut Option<Dec>, data: &[u8], sh: &Arc<Shared>, slot: &Slot, m: &mut Meter, allow_mf: &mut bool, fails: &mut u32) {
    match dec {
        Some(Dec::Mf(d)) => {
            m.pkts += 1;
            let t = Instant::now();
            match d.decode(data, &mut || slot.spare.lock().unwrap().pop().unwrap_or_default()) {
                Ok(frames) => {
                    m.dec_us += t.elapsed().as_micros() as u64;
                    *fails = 0;
                    if frames.is_empty() {
                        m.none += 1;
                    }
                    for f in frames {
                        m.ok += 1;
                        deliver(Yuv::from_nv12(f), sh, slot);
                    }
                }
                Err(e) => {
                    m.dec_us += t.elapsed().as_micros() as u64;
                    if m.err == 0 {
                        crate::log(&format!("erro do Media Foundation: {e}"));
                    }
                    m.err += 1;
                    *fails += 1;
                    sh.need_key.store(true, Ordering::Relaxed);
                    if *fails >= 30 {
                        crate::log("Media Foundation falhou 30 vezes seguidas; trocando para o OpenH264");
                        *allow_mf = false;
                        *dec = new_dec(false);
                    }
                }
            }
        }
        Some(Dec::Oh(d)) => {
            for nal in openh264::nal_units(data) {
                decode(d, nal, sh, slot, m);
            }
        }
        None => {}
    }
}

fn deliver(f: Yuv, sh: &Arc<Shared>, slot: &Slot) {
    sh.src_size.store(((f.w as u64) << 32) | f.h as u64, Ordering::Relaxed);
    let old = slot.frame.lock().unwrap().replace(f);
    if let Some(old) = old {
        slot.give_back(old);
        slot.replaced.fetch_add(1, Ordering::Relaxed);
    }
    slot.cv.notify_one();
}

fn decode(d: &mut Decoder, data: &[u8], sh: &Arc<Shared>, slot: &Slot, m: &mut Meter) {
    m.pkts += 1;
    let t = Instant::now();
    let r = d.decode(data);
    match r {
        Ok(Some(yuv)) => {
            let f = Yuv::copy(&yuv, slot.spare.lock().unwrap().pop().unwrap_or_default());

            m.dec_us += t.elapsed().as_micros() as u64;
            m.ok += 1;
            deliver(f, sh, slot);
        }
        Ok(None) => {
            m.dec_us += t.elapsed().as_micros() as u64;
            m.none += 1
        }
        Err(e) => {
            m.dec_us += t.elapsed().as_micros() as u64;
            if m.err == 0 {
                crate::log(&format!("erro do decodificador: {e}"));
            }
            m.err += 1;
            sh.need_key.store(true, Ordering::Relaxed);
        }
    }
}

/// Gira/espelha/escala, aplica os efeitos e publica na câmera do Windows.
fn convert_loop(slot: Arc<Slot>, sh: Arc<Shared>, mut shm: Shm) {
    crate::boost_thread();
    let mut fx = Fx::new(sh.fx_stats.clone());
    let mut frame: Vec<u8> = Vec::new();
    let mut n: u64 = 0;
    loop {
        let f = {
            let g = slot.frame.lock().unwrap();
            let mut g = slot.cv.wait_while(g, |f| f.is_none() && !slot.release.load(Ordering::Relaxed)).unwrap();
            if slot.release.swap(false, Ordering::Relaxed) {
                fx.release();
                frame = Vec::new();
            }
            match g.take() {
                Some(f) => f,
                None => continue,
            }
        };
        let rot = sh.rotation.load(Ordering::Relaxed);
        let mirror = sh.mirror.load(Ordering::Relaxed);
        let fxc = sh.cfg.lock().unwrap().fx.clone();
        render(&f, rot, mirror, &mut fx, &fxc, &mut frame, &mut shm);
        slot.give_back(f);
        crate::telemetry::frame();
        n += 1;
        sh.frames.fetch_add(1, Ordering::Relaxed);
        if sh.preview_wanted() && n % 2 == 0 {
            sh.set_preview(make_preview(&frame));
        }
    }
}

/// Monta o quadro, aplica os efeitos e entrega na câmera.
/// Só NV12 (o que Zoom, Teams, Discord e navegadores pedem); se um app pedir RGB32, a DLL da
/// câmera converte do NV12, sem custo aqui.
///
/// Tudo acontece em `frame`: a memória da câmera só recebe a imagem pronta. Quando o quadro era
/// montado direto nela, quem lesse no meio via a imagem sem o fundo trocado.
fn render(f: &Yuv, rot: u32, mirror: bool, fx: &mut Fx, cfg: &crate::fx::FxConfig, frame: &mut Vec<u8>, shm: &mut Shm) {
    frame.resize(W * H * 3 / 2, 0);
    convert(f, rot, mirror, frame);
    fx.apply(cfg, frame);
    shm.publish(frame);
}

fn make_preview(nv12: &[u8]) -> Vec<u8> {
    let (yp, uv) = nv12.split_at(W * H);
    let mut out = vec![0u8; PREVIEW_W * PREVIEW_H * 4];
    out.par_chunks_mut(PREVIEW_W * 4).enumerate().for_each(|(y, row)| {
        let sy = y * H / PREVIEW_H;
        for x in 0..PREVIEW_W {
            let sx = (x * W / PREVIEW_W) & !1;
            let c = (sy / 2) * W + sx;
            let (r, g, b) = crate::fx::yuv_to_rgb(yp[sy * W + sx], uv[c], uv[c + 1]);
            row[x * 4..x * 4 + 4].copy_from_slice(&[r, g, b, 255]);
        }
    });
    out
}


/// Converte YUV420p de qualquer tamanho para NV12 1920x1080, girando (0/90/180/270,
/// sentido horário), espelhando e encaixando com faixas pretas se a proporção mudar.
fn convert(src: &Yuv, rot: u32, mirror: bool, nv12: &mut [u8]) {
    let Yuv { w: sw, h: sh, ys, cs, step, .. } = *src;
    let (yp, up, vp) = (&src.data[..], &src.data[src.u..], &src.data[src.v..]);
    let (ypl, uvpl) = nv12.split_at_mut(W * H);

    // caminho rápido: mesmo tamanho, sem girar nem espelhar
    if rot == 0 && !mirror && sw == W && sh == H {
        ypl.par_chunks_mut(W * 2)
            .zip(uvpl.par_chunks_mut(W))
            .enumerate()
            .for_each(|(j, (yrows, uvrow))| {
                for k in 0..2 {

                    let srow = &yp[(2 * j + k) * ys..(2 * j + k) * ys + W];
                    yrows[k * W..k * W + W].copy_from_slice(srow);
                }
                if step == 2 {
                    uvrow.copy_from_slice(&up[j * cs..j * cs + W]);
                } else {
                    let (u_row, v_row) = (&up[j * cs..j * cs + W / 2], &vp[j * cs..j * cs + W / 2]);
                    for x in 0..W / 2 {
                        uvrow[2 * x] = u_row[x];
                        uvrow[2 * x + 1] = v_row[x];
                    }
                }
            });
        return;
    }

    let rot = rot % 360;
    let (rw, rh) = if rot == 90 || rot == 270 { (sh, sw) } else { (sw, sh) };
    let s = (W as f64 / rw as f64).min(H as f64 / rh as f64);
    let (cw, ch) = ((rw as f64 * s).round() as usize, (rh as f64 * s).round() as usize);
    let (ox, oy) = ((W - cw.min(W)) / 2, (H - ch.min(H)) / 2);
    let inv = 1.0 / s;
    const ONE: f64 = 65536.0;
    let (swm, shm) = ((sw - 1) as i64, (sh - 1) as i64);

    // coordenada no espaço girado -> coordenada na fonte
    let map = |ru: f64, rv: f64| -> (f64, f64) {
        let ru = if mirror { (rw - 1) as f64 - ru } else { ru };
        match rot {
            90 => (rv, (sh - 1) as f64 - ru),
            180 => ((sw - 1) as f64 - ru, (sh - 1) as f64 - rv),
            270 => ((sw - 1) as f64 - rv, ru),
            _ => (ru, rv),
        }
    };

    ypl.par_chunks_mut(W * 2)
        .zip(uvpl.par_chunks_mut(W))
        .enumerate()
        .for_each(|(j, (yrows, uvrow))| {
            for k in 0..2 {
                let y = 2 * j + k;
                let yrow = &mut yrows[k * W..(k + 1) * W];
                if y < oy || y >= oy + ch {
                    yrow.fill(16);
                    if k == 0 {
                        for p in uvrow.iter_mut() {
                            *p = 128;
                        }
                    }
                    continue;
                }
                let rv = (y - oy) as f64 * inv + 0.5 * inv - 0.5;
                let x0 = ox;
                let (a0, b0) = map(0.5 * inv - 0.5, rv);
                let (a1, b1) = map(1.0 * inv + 0.5 * inv - 0.5, rv);
                let (mut fx, mut fy) = ((a0 * ONE) as i64, (b0 * ONE) as i64);
                let (dx, dy) = (((a1 - a0) * ONE) as i64, ((b1 - b0) * ONE) as i64);
                for x in 0..W {
                    if x < x0 || x >= x0 + cw {
                        yrow[x] = 16;
                        if k == 0 && x % 2 == 0 {
                            uvrow[x] = 128;
                            uvrow[x + 1] = 128;
                        }
                        continue;
                    }
                    let cx = fx.clamp(0, swm << 16);
                    let cy = fy.clamp(0, shm << 16);
                    let (ix, iy) = ((cx >> 16) as usize, (cy >> 16) as usize);
                    let (wx, wy) = ((cx & 0xFFFF) as i64, (cy & 0xFFFF) as i64);
                    let ix1 = (ix + 1).min(sw - 1);
                    let iy1 = (iy + 1).min(sh - 1);
                    let p00 = yp[iy * ys + ix] as i64;
                    let p01 = yp[iy * ys + ix1] as i64;
                    let p10 = yp[iy1 * ys + ix] as i64;
                    let p11 = yp[iy1 * ys + ix1] as i64;
                    let top = p00 * (65536 - wx) + p01 * wx;
                    let bot = p10 * (65536 - wx) + p11 * wx;
                    let lum = (((top >> 16) * (65536 - wy) + (bot >> 16) * wy) >> 16) as u8;
                    yrow[x] = lum;
                    if k == 0 && x % 2 == 0 {
                        let c = (iy / 2) * cs + (ix / 2) * step;
                        uvrow[x] = up[c];
                        uvrow[x + 1] = vp[c];
                    }
                    fx += dx;
                    fy += dy;
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Caminho inteiro do app: H.264 -> Media Foundation -> NV12 -> planos -> vaga da conversão.
    #[test]
    fn media_foundation_feeds_the_converter() {
        use openh264::encoder::{BitRate, Encoder, EncoderConfig};
        let (w, h) = (1280usize, 720usize);
        let cfg = EncoderConfig::new().skip_frames(false).bitrate(BitRate::from_bps(6_000_000));
        let mut enc = Encoder::with_api_config(openh264::OpenH264API::from_source(), cfg).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let sh = Arc::new(Shared::new(crate::config::AppConfig::default(), tx));
        let slot = Slot::default();
        let mut m = Meter::default();
        let (mut allow, mut fails) = (true, 0);
        let mut dec = new_dec(true);
        assert!(matches!(dec, Some(Dec::Mf(_))), "Media Foundation não abriu");
        let mut last_y = vec![];
        for i in 0..10 {
            let mut yuv = vec![128u8; w * h * 3 / 2];
            for (k, p) in yuv[..w * h].iter_mut().enumerate() {
                *p = (16 + (k % w + i * 10) % 200) as u8;
            }
            let buf = openh264::formats::YUVBuffer::from_vec(yuv, w, h);
            last_y = buf.y().to_vec();
            let au = enc.encode(&buf).unwrap().to_vec();
            feed(&mut dec, &au, &sh, &slot, &mut m, &mut allow, &mut fails);
        }
        assert_eq!(m.err, 0);
        assert!(m.ok >= 9, "só {} quadros", m.ok);
        let f = slot.frame.lock().unwrap().take().expect("nenhum quadro chegou à conversão");
        assert_eq!((f.w, f.h, f.step), (w, h, 2));
        let diff = f.data.iter().zip(&last_y).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
        assert!(diff < 40, "imagem diferente (maior diferença {diff})");
        assert!(f.data[f.u..].iter().step_by(2).all(|&u| (120..=136).contains(&u)), "cor errada no U");
    }

    struct Img {
        w: usize,
        h: usize,
        y: Vec<u8>,
        u: Vec<u8>,
        v: Vec<u8>,
    }
    impl YUVSource for Img {
        fn dimensions(&self) -> (usize, usize) {
            (self.w, self.h)
        }
        fn strides(&self) -> (usize, usize, usize) {
            (self.w, self.w / 2, self.w / 2)
        }
        fn y(&self) -> &[u8] {
            &self.y
        }
        fn u(&self) -> &[u8] {
            &self.u
        }
        fn v(&self) -> &[u8] {
            &self.v
        }
    }

    fn img(w: usize, h: usize) -> Img {
        // luma = coluna: a esquerda é escura e a direita clara
        let y = (0..w * h).map(|i| 16 + ((i % w) * 200 / w) as u8).collect();
        Img { w, h, y, u: vec![128; w * h / 4], v: vec![128; w * h / 4] }
    }

    fn nv12() -> Vec<u8> {
        vec![0u8; W * H * 3 / 2]
    }

    /// Quem lê a memória da câmera (a DLL não usa trava) nunca pode achar o quadro sem o efeito:
    /// com o fundo trocado, isso seria mostrar o quarto da pessoa por um instante.
    #[test]
    fn camera_never_sees_the_frame_before_the_effects() {
        use crate::fx::{Bg, Cutout, FxConfig};
        use std::sync::atomic::AtomicBool;
        const RAW: u8 = 200;
        let src = Img { w: W, h: H, y: vec![RAW; W * H], u: vec![128; W * H / 4], v: vec![128; W * H / 4] };
        // tudo é "fundo" (a cor-chave é o próprio cinza da imagem) e vira uma cor lisa escura
        let cfg = FxConfig { bg: Bg::Color, cutout: Cutout::Chroma, key_color: [128; 3], ..Default::default() };
        let mut shm = Shm::create().unwrap();
        let seen = shm.nv12().as_ptr() as usize;
        let (stop, leaks) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        let reader = {
            let (stop, leaks) = (stop.clone(), leaks.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    for i in (0..W * H).step_by(W * 60 + 97) {
                        // SAFETY: a memória vive até o fim do teste (o leitor termina antes)
                        if unsafe { (seen as *const u8).add(i).read_volatile() } == RAW {
                            leaks.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            })
        };
        let (mut fx, mut frame) = (Fx::new(Default::default()), Vec::new());
        for _ in 0..40 {
            render(&Yuv::copy(&src, Vec::new()), 0, false, &mut fx, &cfg, &mut frame, &mut shm);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        stop.store(true, Ordering::Relaxed);
        reader.join().unwrap();
        assert!(shm.nv12()[W * 540 + 960] < 60, "o efeito não foi aplicado");
        assert_eq!(leaks.load(Ordering::Relaxed), 0, "o quadro cru apareceu na memória da câmera");
    }

    /// Vídeo parou (pausa, celular fora): decodificador e efeitos saem da memória. Voltou: funciona
    /// de novo e pede um quadro-chave.
    #[test]
    fn idle_video_is_released_and_comes_back() {
        let video = crate::core::fake_phone::sample_video(4, 30);
        let (ctx, _crx) = std::sync::mpsc::channel();
        let mut cfg = crate::config::AppConfig::default();
        cfg.fx.preset = crate::fx::Preset::Enhance;
        let sh = Arc::new(Shared::new(cfg, ctx));
        let tx = spawn(sh.clone(), Shm::create().unwrap());
        let wait = |what: &str, f: &dyn Fn() -> bool| {
            let t = Instant::now();
            while !f() {
                assert!(t.elapsed() < Duration::from_secs(20), "não aconteceu: {what}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let play = || video.iter().for_each(|v| tx.send(VIn::Frame(v.clone())).unwrap());
        tx.send(VIn::Reset).unwrap();
        play();
        // antes da imagem: numa máquina lenta ela pode ficar pronta só depois de soltar
        wait("abrir", &|| sh.video_open.load(Ordering::Relaxed));
        wait("chegar imagem", &|| sh.frames.load(Ordering::Relaxed) > 0);
        assert!(!sh.need_key.load(Ordering::Relaxed));
        wait("soltar", &|| !sh.video_open.load(Ordering::Relaxed));
        let n = sh.frames.load(Ordering::Relaxed);
        play();
        wait("voltar", &|| sh.frames.load(Ordering::Relaxed) > n);
        assert!(sh.need_key.load(Ordering::Relaxed), "não pediu quadro-chave");
    }

    /// O quadro do decodificador da Microsoft (cor intercalada) dá a mesma imagem que o do
    /// OpenH264 (planos separados), em toda posição.
    #[test]
    fn both_color_layouts_give_the_same_picture() {
        for (w, h) in [(W, H), (1280, 720)] {
            let i = img(w, h);
            let mut data = i.y().to_vec();
            for (u, v) in i.u().iter().zip(i.v()) {
                data.extend([*u, *v]);
            }
            let mix = Yuv::from_nv12(crate::hwdec::Nv12 { w, h, data });
            let apart = Yuv::copy(&i, vec![7; 99]);
            for rot in [0, 90, 180, 270] {
                for mirror in [false, true] {
                    let (mut a, mut b) = (nv12(), nv12());
                    convert(&mix, rot, mirror, &mut a);
                    convert(&apart, rot, mirror, &mut b);
                    assert!(a == b, "{w}x{h} {rot} {mirror}");
                }
            }
        }
    }

    #[test]
    fn identity_fast_path() {
        let i = img(W, H);
        let mut n = nv12();
        convert(&Yuv::copy(&i, Vec::new()), 0, false, &mut n);
        assert_eq!(&n[..W], &i.y[..W]);
        assert_eq!(n[W * H], 128);
        let mut b = vec![0u8; W * H * 4];
        crate::fx::nv12_to_bgra(&n, &mut b);
        assert_eq!(b[3], 255);
        // canto esquerdo escuro (Y 16, cinza) vira preto no BGRA
        assert!(b[0] < 8 && b[1] < 8 && b[2] < 8, "{:?}", &b[..4]);
    }

    #[test]
    fn preview_from_nv12_is_rgba() {
        let i = img(W, H);
        let mut n = nv12();
        convert(&Yuv::copy(&i, Vec::new()), 0, false, &mut n);
        let p = make_preview(&n);
        assert_eq!(p.len(), PREVIEW_W * PREVIEW_H * 4);
        assert_eq!(p[3], 255);
        let last = (PREVIEW_W - 1) * 4;
        assert!(p[last] > p[0], "direita clara na prévia");
    }

    #[test]
    fn mirror_flips_columns() {
        let i = img(W, H);
        let mut n = nv12();
        convert(&Yuv::copy(&i, Vec::new()), 0, true, &mut n);
        assert!(n[0] > n[W - 1], "espelhado: esquerda clara");
    }

    #[test]
    fn upscale_720p_fills_frame() {
        let i = img(1280, 720);
        let mut n = nv12();
        convert(&Yuv::copy(&i, Vec::new()), 0, false, &mut n);
        assert!(n[W * 540 + 1900] > n[W * 540 + 20]);
        assert!(n[W * 540 + 1900] > 150);
    }

    #[test]
    fn rotate_90_letterboxes() {
        let i = img(W, H);
        let mut n = nv12();
        convert(&Yuv::copy(&i, Vec::new()), 90, false, &mut n);
        // retrato dentro de paisagem: laterais pretas
        assert_eq!(n[W * 540 + 10], 16);
        assert_eq!(n[W * 540 + 1910], 16);
        // girado 90° no sentido horário: a coluna da esquerda da fonte vira o topo
        let top = n[W * 5 + W / 2];
        let bottom = n[W * (H - 5) + W / 2];
        assert!(top < bottom, "topo {top} base {bottom}");
    }

    #[test]
    fn start_codes() {
        assert_eq!(last_start_code(&[0, 0, 0, 1, 9, 9, 0, 0, 1, 5]), Some(6));
        assert_eq!(last_start_code(&[0, 0, 0, 1, 9, 9, 0, 0, 0, 1, 5]), Some(6));
        assert_eq!(last_start_code(&[0, 0, 0, 1, 9]), None);
    }
}
