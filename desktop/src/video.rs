//! Decodifica o H.264 (openh264) e escreve na câmera nativa já girada/espelhada/escalada
//! para 1920x1080 (NV12 + BGRA), em paralelo por faixas de linhas.
use crate::core::Shared;
use crate::fx::Fx;
use crate::vcam::{Shm, H, W};
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;
use rayon::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

pub enum VIn {
    /// unidade de acesso completa (modo Wi-Fi: um pacote = um quadro)
    Frame(Vec<u8>),
    /// pedaço de fluxo Annex-B sem fronteiras (modo ADB/scrcpy)
    Stream(Vec<u8>),
    Reset,
}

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

/// Quadro já decodificado (cópia dos planos YUV 4:2:0), entregue à thread de conversão.
struct Yuv {
    w: usize,
    h: usize,
    ys: usize,
    us: usize,
    vs: usize,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

impl YUVSource for Yuv {
    fn dimensions(&self) -> (usize, usize) {
        (self.w, self.h)
    }
    fn strides(&self) -> (usize, usize, usize) {
        (self.ys, self.us, self.vs)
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

/// Vaga de um quadro só entre decodificar e converter: a conversão sempre pega o mais novo.
/// Se ela atrasar (efeitos pesados, 60 FPS), o quadro velho é trocado pelo novo sem estragar
/// nada, porque o decodificador já processou todos (não precisa esperar outro quadro-chave).
#[derive(Default)]
struct Slot {
    frame: Mutex<Option<Yuv>>,
    cv: Condvar,
    replaced: AtomicU64,
}

fn run(rx: Receiver<VIn>, sh: Arc<Shared>, shm: Shm) {
    let slot = Arc::new(Slot::default());
    {
        let (slot, sh) = (slot.clone(), sh.clone());
        std::thread::Builder::new().name("conversao".into()).spawn(move || convert_loop(slot, sh, shm)).expect("thread de conversão");
    }
    let mut dec = Decoder::new().ok();
    let mut buf: Vec<u8> = Vec::new();
    let mut m = Meter { t0: Some(Instant::now()), ..Default::default() };
    // diagnóstico: LUMICAM_DUMP=1 grava o H.264 recebido em %TEMP%\lumicam_dump.h264
    let mut dump = std::env::var_os("LUMICAM_DUMP").and_then(|_| std::fs::File::create(std::env::temp_dir().join("lumicam_dump.h264")).ok());
    for msg in rx {
        match msg {
            VIn::Reset => {
                dec = Decoder::new().ok();
                buf.clear();
            }
            VIn::Frame(data) => {
                if let Some(f) = dump.as_mut() {
                    use std::io::Write;
                    let _ = f.write_all(&data);
                }
                for nal in openh264::nal_units(&data) {
                    decode(&mut dec, nal, &sh, &slot, &mut m);
                }
            }
            VIn::Stream(chunk) => {
                buf.extend_from_slice(&chunk);
                if let Some(cut) = last_start_code(&buf) {
                    let complete: Vec<u8> = buf.drain(..cut).collect();
                    for nal in openh264::nal_units(&complete) {
                        decode(&mut dec, nal, &sh, &slot, &mut m);
                    }
                }
                if buf.len() > 16 << 20 {
                    buf.clear();
                }
            }
        }
        if m.t0.map(|t| t.elapsed().as_secs() >= 10).unwrap_or(true) {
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

fn decode(dec: &mut Option<Decoder>, data: &[u8], sh: &Arc<Shared>, slot: &Slot, m: &mut Meter) {
    let Some(d) = dec.as_mut() else { return };
    m.pkts += 1;
    let t = Instant::now();
    let r = d.decode(data);
    match r {
        Ok(Some(yuv)) => {
            let (w, h) = yuv.dimensions();
            let (ys, us, vs) = yuv.strides();
            let f = Yuv { w, h, ys, us, vs, y: yuv.y()[..ys * h].to_vec(), u: yuv.u()[..us * h.div_ceil(2)].to_vec(), v: yuv.v()[..vs * h.div_ceil(2)].to_vec() };
            m.dec_us += t.elapsed().as_micros() as u64;
            m.ok += 1;
            sh.src_size.store(((w as u64) << 32) | h as u64, Ordering::Relaxed);
            if slot.frame.lock().unwrap().replace(f).is_some() {
                slot.replaced.fetch_add(1, Ordering::Relaxed);
            }
            slot.cv.notify_one();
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
    let mut fx = Fx::new(sh.fx_stats.clone());
    let mut n: u64 = 0;
    loop {
        let f = {
            let g = slot.frame.lock().unwrap();
            let mut g = slot.cv.wait_while(g, |f| f.is_none()).unwrap();
            g.take().unwrap()
        };
        let rot = sh.rotation.load(Ordering::Relaxed);
        let mirror = sh.mirror.load(Ordering::Relaxed);
        let (nv12, bgra) = shm.buffers();
        convert(&f, rot, mirror, nv12, bgra);
        let fxc = sh.cfg.lock().unwrap().fx.clone();
        fx.apply(&fxc, nv12, bgra);
        shm.publish();
        n += 1;
        sh.frames.fetch_add(1, Ordering::Relaxed);
        if sh.preview_wanted() && n % 2 == 0 {
            let (_, bgra) = shm.buffers();
            sh.set_preview(make_preview(bgra));
        }
    }
}

fn make_preview(bgra: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; PREVIEW_W * PREVIEW_H * 4];
    out.par_chunks_mut(PREVIEW_W * 4).enumerate().for_each(|(y, row)| {
        let sy = y * H / PREVIEW_H;
        for x in 0..PREVIEW_W {
            let sx = x * W / PREVIEW_W;
            let s = (sy * W + sx) * 4;
            row[x * 4] = bgra[s + 2];
            row[x * 4 + 1] = bgra[s + 1];
            row[x * 4 + 2] = bgra[s];
            row[x * 4 + 3] = 255;
        }
    });
    out
}

#[inline(always)]
fn bgra_px(y: u8, u: u8, v: u8, out: &mut [u8]) {
    let c = (y as i32 - 16) * 298;
    let d = u as i32 - 128;
    let e = v as i32 - 128;
    let r = (c + 409 * e + 128) >> 8;
    let g = (c - 100 * d - 208 * e + 128) >> 8;
    let b = (c + 516 * d + 128) >> 8;
    out[0] = b.clamp(0, 255) as u8;
    out[1] = g.clamp(0, 255) as u8;
    out[2] = r.clamp(0, 255) as u8;
    out[3] = 255;
}

/// Converte YUV420p de qualquer tamanho para NV12+BGRA 1920x1080, girando (0/90/180/270,
/// sentido horário), espelhando e encaixando com faixas pretas se a proporção mudar.
pub fn convert(src: &impl YUVSource, rot: u32, mirror: bool, nv12: &mut [u8], bgra: &mut [u8]) {
    let (sw, sh) = src.dimensions();
    let (ys, us, vs) = src.strides();
    let (yp, up, vp) = (src.y(), src.u(), src.v());
    let (ypl, uvpl) = nv12.split_at_mut(W * H);

    // caminho rápido: mesmo tamanho, sem girar nem espelhar
    if rot == 0 && !mirror && sw == W && sh == H {
        ypl.par_chunks_mut(W * 2)
            .zip(uvpl.par_chunks_mut(W))
            .zip(bgra.par_chunks_mut(W * 8))
            .enumerate()
            .for_each(|(j, ((yrows, uvrow), brows))| {
                let (u_row, v_row) = (&up[j * us..j * us + W / 2], &vp[j * vs..j * vs + W / 2]);
                for k in 0..2 {
                    let srow = &yp[(2 * j + k) * ys..(2 * j + k) * ys + W];
                    yrows[k * W..k * W + W].copy_from_slice(srow);
                    let b = &mut brows[k * W * 4..(k + 1) * W * 4];
                    for x in 0..W {
                        bgra_px(srow[x], u_row[x / 2], v_row[x / 2], &mut b[x * 4..x * 4 + 4]);
                    }
                }
                for x in 0..W / 2 {
                    uvrow[2 * x] = u_row[x];
                    uvrow[2 * x + 1] = v_row[x];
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
        .zip(bgra.par_chunks_mut(W * 8))
        .enumerate()
        .for_each(|(j, ((yrows, uvrow), brows))| {
            for k in 0..2 {
                let y = 2 * j + k;
                let yrow = &mut yrows[k * W..(k + 1) * W];
                let brow = &mut brows[k * W * 4..(k + 1) * W * 4];
                if y < oy || y >= oy + ch {
                    yrow.fill(16);
                    for p in brow.chunks_exact_mut(4) {
                        p.copy_from_slice(&[0, 0, 0, 255]);
                    }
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
                        brow[x * 4..x * 4 + 4].copy_from_slice(&[0, 0, 0, 255]);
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
                    let (cu, cv) = (up[(iy / 2) * us + ix / 2], vp[(iy / 2) * vs + ix / 2]);
                    yrow[x] = lum;
                    bgra_px(lum, cu, cv, &mut brow[x * 4..x * 4 + 4]);
                    if k == 0 && x % 2 == 0 {
                        uvrow[x] = cu;
                        uvrow[x + 1] = cv;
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

    fn bufs() -> (Vec<u8>, Vec<u8>) {
        (vec![0u8; W * H * 3 / 2], vec![0u8; W * H * 4])
    }

    #[test]
    fn identity_fast_path() {
        let i = img(W, H);
        let (mut n, mut b) = bufs();
        convert(&i, 0, false, &mut n, &mut b);
        assert_eq!(&n[..W], &i.y[..W]);
        assert_eq!(n[W * H], 128);
        assert_eq!(b[3], 255);
    }

    #[test]
    fn mirror_flips_columns() {
        let i = img(W, H);
        let (mut n, mut b) = bufs();
        convert(&i, 0, true, &mut n, &mut b);
        assert!(n[0] > n[W - 1], "espelhado: esquerda clara");
    }

    #[test]
    fn upscale_720p_fills_frame() {
        let i = img(1280, 720);
        let (mut n, mut b) = bufs();
        convert(&i, 0, false, &mut n, &mut b);
        assert!(n[W * 540 + 1900] > n[W * 540 + 20]);
        assert!(n[W * 540 + 1900] > 150);
    }

    #[test]
    fn rotate_90_letterboxes() {
        let i = img(W, H);
        let (mut n, mut b) = bufs();
        convert(&i, 90, false, &mut n, &mut b);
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
