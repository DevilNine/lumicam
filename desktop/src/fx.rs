//! Efeitos de imagem feitos no PC (o celular não gasta nada com eles):
//! cor (brilho, contraste, saturação, temperatura, tom, gama), nitidez e fundo
//! (desfocado, imagem ou cor), com o recorte da pessoa por IA ou por chroma key.
//!
//! Tudo roda no NV12 1920x1080 que já vai para a câmera do Windows, em paralelo por linhas;
//! o BGRA é refeito do NV12 no fim. Sem efeito ligado, nada disso roda (custo zero).
//!
//! Recorte por IA: MediaPipe Selfie Segmentation (paisagem, 256x144, Apache-2.0) rodando no
//! `tract` (ONNX em Rust puro) numa thread própria. A máscara chega com até um quadro de
//! atraso e é suavizada no tempo, então a câmera nunca espera pela IA.
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use crate::vcam::{H, W};

/// Máscara da IA (largura x altura).
pub const MW: usize = 256;
pub const MH: usize = 144;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Preset {
    #[default]
    Off,
    Enhance,
    Warm,
    Cool,
    Vivid,
    Mono,
    Cinema,
    LowLight,
    Custom,
}

impl Preset {
    pub const ALL: [Preset; 9] = [Preset::Off, Preset::Enhance, Preset::Warm, Preset::Cool, Preset::Vivid, Preset::Cinema, Preset::LowLight, Preset::Mono, Preset::Custom];

    /// Valores de cada filtro pronto. `None` = personalizado (usa os controles).
    pub fn values(self) -> Option<Color> {
        let c = |brightness, contrast, saturation, temperature, tint, sharpness, gamma| Some(Color { brightness, contrast, saturation, temperature, tint, sharpness, gamma });
        match self {
            Preset::Off => c(0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0),
            Preset::Enhance => c(0.02, 1.08, 1.12, 0.0, 0.0, 0.35, 0.95),
            Preset::Warm => c(0.02, 1.04, 1.08, 0.35, 0.05, 0.15, 1.0),
            Preset::Cool => c(0.0, 1.04, 1.0, -0.35, 0.0, 0.15, 1.0),
            Preset::Vivid => c(0.0, 1.15, 1.4, 0.0, 0.0, 0.3, 1.0),
            Preset::Mono => c(0.0, 1.1, 0.0, 0.0, 0.0, 0.2, 1.0),
            Preset::Cinema => c(-0.03, 1.12, 0.85, 0.12, -0.05, 0.2, 1.05),
            Preset::LowLight => c(0.06, 0.96, 1.05, 0.05, 0.0, 0.1, 0.72),
            Preset::Custom => None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(default)]
pub struct Color {
    /// -0,3..0,3
    pub brightness: f32,
    /// 0,5..1,6
    pub contrast: f32,
    /// 0..2
    pub saturation: f32,
    /// -1 (frio) .. 1 (quente)
    pub temperature: f32,
    /// -1 (verde) .. 1 (magenta)
    pub tint: f32,
    /// 0..1
    pub sharpness: f32,
    /// 0,5..1,6 (menor = sombras mais claras)
    pub gamma: f32,
}

impl Default for Color {
    fn default() -> Self {
        Preset::Off.values().unwrap()
    }
}

impl Color {
    fn is_identity(&self) -> bool {
        self.brightness.abs() < 1e-3
            && (self.contrast - 1.0).abs() < 1e-3
            && (self.saturation - 1.0).abs() < 1e-3
            && self.temperature.abs() < 1e-3
            && self.tint.abs() < 1e-3
            && (self.gamma - 1.0).abs() < 1e-3
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Bg {
    #[default]
    None,
    Blur,
    Image,
    Color,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Cutout {
    /// IA: acha a pessoa em qualquer fundo
    #[default]
    Ai,
    /// chroma key: tira uma cor (tela verde)
    Chroma,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct FxConfig {
    pub preset: Preset,
    /// valores do modo personalizado
    pub custom: Color,
    pub bg: Bg,
    pub cutout: Cutout,
    /// 0..1
    pub blur: f32,
    pub bg_image: String,
    pub bg_color: [u8; 3],
    pub key_color: [u8; 3],
    /// 0..1
    pub key_tolerance: f32,
    /// 0..1: borda mais suave
    pub key_softness: f32,
    /// 0..1: aperta a borda do recorte da IA
    pub edge: f32,
}

impl Default for FxConfig {
    fn default() -> Self {
        FxConfig {
            preset: Preset::Off,
            custom: Color::default(),
            bg: Bg::None,
            cutout: Cutout::Ai,
            blur: 0.6,
            bg_image: String::new(),
            bg_color: [24, 24, 27],
            key_color: [0, 177, 64],
            key_tolerance: 0.35,
            key_softness: 0.25,
            edge: 0.5,
        }
    }
}

impl FxConfig {
    pub fn color(&self) -> Color {
        self.preset.values().unwrap_or(self.custom)
    }
    pub fn active(&self) -> bool {
        let c = self.color();
        !c.is_identity() || c.sharpness > 0.01 || self.bg != Bg::None
    }
}

// ---- cor (BT.601, faixa limitada, igual ao resto do app) -------------------------------------

fn rgb_to_yuv(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let (r, g, b) = (r as i32, g as i32, b as i32);
    let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
    let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
    let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
    (y.clamp(0, 255) as u8, u.clamp(0, 255) as u8, v.clamp(0, 255) as u8)
}

#[inline(always)]
pub fn yuv_to_rgb(y: u8, u: u8, v: u8) -> (u8, u8, u8) {
    let c = (y as i32 - 16) * 298;
    let d = u as i32 - 128;
    let e = v as i32 - 128;
    let r = (c + 409 * e + 128) >> 8;
    let g = (c - 100 * d - 208 * e + 128) >> 8;
    let b = (c + 516 * d + 128) >> 8;
    (r.clamp(0, 255) as u8, g.clamp(0, 255) as u8, b.clamp(0, 255) as u8)
}

/// Refaz o BGRA a partir do NV12 (depois dos efeitos).
pub fn nv12_to_bgra(nv12: &[u8], bgra: &mut [u8]) {
    let (yp, uv) = nv12.split_at(W * H);
    bgra.par_chunks_mut(W * 4).enumerate().for_each(|(y, row)| {
        let yr = &yp[y * W..(y + 1) * W];
        let uvr = &uv[(y / 2) * W..(y / 2) * W + W];
        for x in 0..W {
            let (r, g, b) = yuv_to_rgb(yr[x], uvr[x & !1], uvr[(x & !1) + 1]);
            let o = &mut row[x * 4..x * 4 + 4];
            o[0] = b;
            o[1] = g;
            o[2] = r;
            o[3] = 255;
        }
    });
}

struct Luts {
    y: [u8; 256],
    u: [u8; 256],
    v: [u8; 256],
    key: Color,
}

fn build_luts(c: &Color) -> Luts {
    let mut y = [0u8; 256];
    for (i, o) in y.iter_mut().enumerate() {
        let n = ((i as f32 - 16.0) / 219.0).clamp(0.0, 1.0);
        let n = n.powf(c.gamma.clamp(0.3, 3.0));
        let n = (n - 0.5) * c.contrast + 0.5 + c.brightness;
        *o = (16.0 + 219.0 * n.clamp(0.0, 1.0)).round() as u8;
    }
    let (mut u, mut v) = ([0u8; 256], [0u8; 256]);
    // quente = mais vermelho (V) e menos azul (U); tom magenta = U e V para cima
    let du = -c.temperature * 14.0 + c.tint * 7.0;
    let dv = c.temperature * 14.0 + c.tint * 7.0;
    for i in 0..256 {
        let d = i as f32 - 128.0;
        u[i] = (128.0 + d * c.saturation + du).round().clamp(16.0, 240.0) as u8;
        v[i] = (128.0 + d * c.saturation + dv).round().clamp(16.0, 240.0) as u8;
    }
    Luts { y, u, v, key: *c }
}

// ---- recorte por IA ---------------------------------------------------------------------------

type Plan = tract_onnx::prelude::SimplePlan<tract_onnx::prelude::TypedFact, Box<dyn tract_onnx::prelude::TypedOp>, tract_onnx::prelude::Graph<tract_onnx::prelude::TypedFact, Box<dyn tract_onnx::prelude::TypedOp>>>;

const MODEL: &[u8] = include_bytes!("../assets/models/selfie_landscape.onnx");

fn load_model() -> Result<Plan, String> {
    use tract_onnx::prelude::*;
    let m = tract_onnx::onnx()
        .model_for_read(&mut std::io::Cursor::new(MODEL))
        .map_err(|e| format!("{e:?}"))?
        .with_input_fact(0, f32::fact([1, 3, MH, MW]).into())
        .map_err(|e| format!("{e:?}"))?
        .into_optimized()
        .map_err(|e| format!("{e:?}"))?
        .into_runnable()
        .map_err(|e| format!("{e:?}"))?;
    Ok(m)
}

#[derive(Default)]
struct SegShared {
    /// entrada mais recente (RGB 0..1, NCHW); a IA sempre pega a última e ignora as velhas
    input: Mutex<Option<Vec<f32>>>,
    cv: Condvar,
    /// máscara mais recente, 0..255
    mask: Mutex<Vec<u8>>,
    pub ms: AtomicU32,
    stop: std::sync::atomic::AtomicBool,
}

pub struct Segmenter {
    sh: Arc<SegShared>,
    pub error: Option<String>,
}

impl Segmenter {
    fn start() -> Segmenter {
        let sh = Arc::new(SegShared::default());
        *sh.mask.lock().unwrap() = vec![255; MW * MH];
        let s2 = sh.clone();
        let (etx, erx) = std::sync::mpsc::channel::<Option<String>>();
        std::thread::Builder::new()
            .name("ia-recorte".into())
            .spawn(move || {
                let plan = match load_model() {
                    Ok(p) => {
                        let _ = etx.send(None);
                        p
                    }
                    Err(e) => {
                        let _ = etx.send(Some(e));
                        return;
                    }
                };
                let mut smooth = vec![1.0f32; MW * MH];
                loop {
                    let inp = {
                        let g = s2.input.lock().unwrap();
                        let mut g = s2.cv.wait_while(g, |i| i.is_none() && !s2.stop.load(Ordering::Relaxed)).unwrap();
                        if s2.stop.load(Ordering::Relaxed) {
                            return;
                        }
                        g.take().unwrap()
                    };
                    let t = std::time::Instant::now();
                    use tract_onnx::prelude::*;
                    let Ok(tensor) = tract_ndarray::Array4::from_shape_vec((1, 3, MH, MW), inp) else { continue };
                    let out = match plan.run(tvec!(Tensor::from(tensor).into())) {
                        Ok(o) => o,
                        Err(e) => {
                            crate::log(&format!("IA do fundo: {e}"));
                            continue;
                        }
                    };
                    let Ok(a) = out[0].to_array_view::<f32>() else { continue };
                    let a = a.as_slice().map(|s| s.to_vec()).unwrap_or_default();
                    if a.len() != MW * MH {
                        continue;
                    }
                    // suaviza no tempo: tira o tremido da borda sem deixar rastro
                    for (s, v) in smooth.iter_mut().zip(&a) {
                        *s = *s * 0.4 + v * 0.6;
                    }
                    // desfoque 3x3 na máscara: some com os degraus quando ela é ampliada para 1080p
                    let mut m = vec![0u8; MW * MH];
                    for y in 0..MH {
                        for x in 0..MW {
                            let mut acc = 0.0f32;
                            for dy in [-1isize, 0, 1] {
                                for dx in [-1isize, 0, 1] {
                                    let (xx, yy) = ((x as isize + dx).clamp(0, MW as isize - 1) as usize, (y as isize + dy).clamp(0, MH as isize - 1) as usize);
                                    acc += smooth[yy * MW + xx];
                                }
                            }
                            m[y * MW + x] = ((acc / 9.0).clamp(0.0, 1.0) * 255.0) as u8;
                        }
                    }
                    *s2.mask.lock().unwrap() = m;
                    s2.ms.store(t.elapsed().as_micros() as u32, Ordering::Relaxed);
                }
            })
            .ok();
        let error = erx.recv().ok().flatten();
        Segmenter { sh, error }
    }

    fn feed(&self, nv12: &[u8]) {
        let (yp, uv) = nv12.split_at(W * H);
        let mut v = vec![0f32; 3 * MW * MH];
        let (r, rest) = v.split_at_mut(MW * MH);
        let (g, b) = rest.split_at_mut(MW * MH);
        for my in 0..MH {
            let sy = my * H / MH + H / MH / 2;
            for mx in 0..MW {
                let sx = mx * W / MW + W / MW / 2;
                let i = (sy / 2) * W + (sx & !1);
                let (rr, gg, bb) = yuv_to_rgb(yp[sy * W + sx], uv[i], uv[i + 1]);
                let k = my * MW + mx;
                r[k] = rr as f32 / 255.0;
                g[k] = gg as f32 / 255.0;
                b[k] = bb as f32 / 255.0;
            }
        }
        *self.sh.input.lock().unwrap() = Some(v);
        self.sh.cv.notify_one();
    }

    fn mask(&self) -> Vec<u8> {
        self.sh.mask.lock().unwrap().clone()
    }

    pub fn ms(&self) -> f32 {
        self.sh.ms.load(Ordering::Relaxed) as f32 / 1000.0
    }
}

impl Drop for Segmenter {
    fn drop(&mut self) {
        self.sh.stop.store(true, Ordering::Relaxed);
        self.sh.cv.notify_all();
    }
}

// ---- estado dos efeitos (vive na thread de vídeo) -----------------------------------------------

pub struct Fx {
    luts: Option<Luts>,
    scratch: Vec<u8>,
    seg: Option<Segmenter>,
    bg_img: Option<(String, Vec<u8>)>,
    small: Vec<u8>,
    pub stats: Arc<FxStats>,
}

#[derive(Default)]
pub struct FxStats {
    /// tempo dos efeitos por quadro (µs)
    pub us: AtomicU32,
    /// tempo da IA por quadro (µs)
    pub ai_us: AtomicU32,
    pub error: Mutex<String>,
}

impl Fx {
    pub fn new(stats: Arc<FxStats>) -> Fx {
        Fx { luts: None, scratch: Vec::new(), seg: None, bg_img: None, small: Vec::new(), stats }
    }

    /// Aplica os efeitos no NV12 (in-place) e refaz o BGRA. Devolve false se não havia nada a fazer.
    pub fn apply(&mut self, cfg: &FxConfig, nv12: &mut [u8], bgra: &mut [u8]) -> bool {
        if !cfg.active() {
            // sem efeito: solta a IA (memória e thread) até alguém ligar de novo
            self.seg = None;
            return false;
        }
        let t = std::time::Instant::now();
        let c = cfg.color();
        if !c.is_identity() {
            if self.luts.as_ref().map(|l| l.key != c).unwrap_or(true) {
                self.luts = Some(build_luts(&c));
            }
            let l = self.luts.as_ref().unwrap();
            let (yp, uv) = nv12.split_at_mut(W * H);
            yp.par_chunks_mut(W * 8).for_each(|r| r.iter_mut().for_each(|p| *p = l.y[*p as usize]));
            uv.par_chunks_mut(W * 8).for_each(|r| {
                for p in r.chunks_exact_mut(2) {
                    p[0] = l.u[p[0] as usize];
                    p[1] = l.v[p[1] as usize];
                }
            });
        }
        if c.sharpness > 0.01 {
            self.sharpen(nv12, c.sharpness);
        }
        if cfg.bg != Bg::None {
            self.background(cfg, nv12);
        } else {
            self.seg = None;
        }
        nv12_to_bgra(nv12, bgra);
        self.stats.us.store(t.elapsed().as_micros() as u32, Ordering::Relaxed);
        true
    }

    /// Máscara de nitidez (unsharp mask 3x3) só na luminância.
    fn sharpen(&mut self, nv12: &mut [u8], amount: f32) {
        self.scratch.resize(W * H, 0);
        self.scratch.copy_from_slice(&nv12[..W * H]);
        let src = &self.scratch;
        let k = (amount * 1.6 * 256.0) as i32;
        nv12[..W * H].par_chunks_mut(W).enumerate().for_each(|(y, row)| {
            if y == 0 || y == H - 1 {
                return;
            }
            let (a, b, c) = (&src[(y - 1) * W..y * W], &src[y * W..(y + 1) * W], &src[(y + 1) * W..(y + 2) * W]);
            for x in 1..W - 1 {
                let sum = a[x - 1] as i32 + a[x] as i32 + a[x + 1] as i32 + b[x - 1] as i32 + b[x + 1] as i32 + c[x - 1] as i32 + c[x] as i32 + c[x + 1] as i32;
                let p = b[x] as i32;
                let blur = (sum + p) / 9;
                row[x] = (p + (((p - blur) * k) >> 8)).clamp(16, 235) as u8;
            }
        });
    }

    fn background(&mut self, cfg: &FxConfig, nv12: &mut [u8]) {
        // máscara: 0 = fundo, 255 = pessoa, em 256x144 (IA) ou calculada por pixel (chroma)
        let mask: Option<Vec<u8>> = match cfg.cutout {
            Cutout::Ai => {
                if self.seg.is_none() {
                    let s = Segmenter::start();
                    *self.stats.error.lock().unwrap() = s.error.clone().unwrap_or_default();
                    self.seg = Some(s);
                }
                let s = self.seg.as_ref().unwrap();
                if s.error.is_some() {
                    return;
                }
                s.feed(nv12);
                self.stats.ai_us.store((s.ms() * 1000.0) as u32, Ordering::Relaxed);
                Some(s.mask())
            }
            Cutout::Chroma => {
                self.seg = None;
                None
            }
        };
        // fundo em NV12 pequeno (1/4) para o desfoque, ou a imagem/cor
        let bg_y_uv: BgSrc = match cfg.bg {
            Bg::Blur => {
                self.blur_small(nv12, cfg.blur);
                BgSrc::Small
            }
            Bg::Image => {
                if self.bg_img.as_ref().map(|b| b.0 != cfg.bg_image).unwrap_or(true) {
                    self.bg_img = Some((cfg.bg_image.clone(), load_bg(&cfg.bg_image).unwrap_or_default()));
                }
                if self.bg_img.as_ref().map(|b| b.1.is_empty()).unwrap_or(true) {
                    let (y, u, v) = rgb_to_yuv(cfg.bg_color[0], cfg.bg_color[1], cfg.bg_color[2]);
                    BgSrc::Flat(y, u, v)
                } else {
                    BgSrc::Image
                }
            }
            _ => {
                let (y, u, v) = rgb_to_yuv(cfg.bg_color[0], cfg.bg_color[1], cfg.bg_color[2]);
                BgSrc::Flat(y, u, v)
            }
        };
        let (ky, ku, kv) = rgb_to_yuv(cfg.key_color[0], cfg.key_color[1], cfg.key_color[2]);
        let _ = ky;
        // limiar da borda da IA: "edge" alto = recorte mais justo
        let lo = 0.2 + cfg.edge * 0.35;
        let hi = lo + 0.3;
        let tol = 20.0 + cfg.key_tolerance * 90.0;
        let soft = 4.0 + cfg.key_softness * 50.0;
        let img = self.bg_img.as_ref().map(|b| b.1.as_slice()).unwrap_or(&[]);
        let small = self.small.as_slice();
        let (yp, uvp) = nv12.split_at_mut(W * H);
        let sw = W / 4;
        let sh = H / 4;
        // cada par de linhas de Y anda junto com a linha de UV correspondente
        yp.par_chunks_mut(W * 2).zip(uvp.par_chunks_mut(W)).enumerate().for_each(|(j, (yrows, uvrow))| {
            for xb in 0..W / 2 {
                let (u, v) = (uvrow[2 * xb], uvrow[2 * xb + 1]);
                // alfa do bloco 2x2 (0..255)
                let a: i32 = match &mask {
                    Some(m) => {
                        // bilinear na máscara pequena
                        let fx = ((2 * xb) as f32 + 1.0) * MW as f32 / W as f32 - 0.5;
                        let fy = ((2 * j) as f32 + 1.0) * MH as f32 / H as f32 - 0.5;
                        let (x0, y0) = (fx.floor().clamp(0.0, (MW - 1) as f32) as usize, fy.floor().clamp(0.0, (MH - 1) as f32) as usize);
                        let (x1, y1) = ((x0 + 1).min(MW - 1), (y0 + 1).min(MH - 1));
                        let (wx, wy) = ((fx - x0 as f32).clamp(0.0, 1.0), (fy - y0 as f32).clamp(0.0, 1.0));
                        let p = |x: usize, y: usize| m[y * MW + x] as f32 / 255.0;
                        let top = p(x0, y0) * (1.0 - wx) + p(x1, y0) * wx;
                        let bot = p(x0, y1) * (1.0 - wx) + p(x1, y1) * wx;
                        let v = top * (1.0 - wy) + bot * wy;
                        let t = ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
                        (t * t * (3.0 - 2.0 * t) * 255.0) as i32
                    }
                    None => {
                        let d = (((u as f32 - ku as f32).powi(2) + (v as f32 - kv as f32).powi(2)) as f32).sqrt();
                        (((d - tol) / soft).clamp(0.0, 1.0) * 255.0) as i32
                    }
                };
                if a >= 255 {
                    continue;
                }
                let (by, bu, bv): ([u8; 4], u8, u8) = match bg_y_uv {
                    BgSrc::Flat(y, u, v) => ([y; 4], u, v),
                    BgSrc::Image if !img.is_empty() => {
                        let i0 = (2 * j) * W + 2 * xb;
                        let i1 = i0 + W;
                        let uvi = W * H + j * W + 2 * xb;
                        ([img[i0], img[i0 + 1], img[i1], img[i1 + 1]], img[uvi], img[uvi + 1])
                    }
                    BgSrc::Small if !small.is_empty() => {
                        let sx = (xb / 2).min(sw - 1);
                        let sy = (j / 2).min(sh - 1);
                        let k = (sy * sw + sx) * 3;
                        ([small[k]; 4], small[k + 1], small[k + 2])
                    }
                    _ => ([16; 4], 128, 128),
                };
                let mix = |f: u8, b: u8| ((f as i32 * a + b as i32 * (255 - a)) / 255) as u8;
                yrows[2 * xb] = mix(yrows[2 * xb], by[0]);
                yrows[2 * xb + 1] = mix(yrows[2 * xb + 1], by[1]);
                yrows[W + 2 * xb] = mix(yrows[W + 2 * xb], by[2]);
                yrows[W + 2 * xb + 1] = mix(yrows[W + 2 * xb + 1], by[3]);
                // no chroma key, a borda verde que sobra na pessoa vira cinza (tira o "vazamento")
                let (fu, fv) = if mask.is_none() && a > 0 {
                    let k = (255 - a) as f32 / 255.0;
                    ((u as f32 + (128.0 - u as f32) * k) as u8, (v as f32 + (128.0 - v as f32) * k) as u8)
                } else {
                    (u, v)
                };
                uvrow[2 * xb] = mix(fu, bu);
                uvrow[2 * xb + 1] = mix(fv, bv);
            }
        });
    }

    /// Fundo desfocado: reduz para 1/4 (YUV 4:4:4), desfoca com caixas e guarda em `small`.
    fn blur_small(&mut self, nv12: &[u8], strength: f32) {
        let (sw, sh) = (W / 4, H / 4);
        let (yp, uv) = nv12.split_at(W * H);
        let mut s = vec![0u8; sw * sh * 3];
        s.par_chunks_mut(sw * 3).enumerate().for_each(|(y, row)| {
            for x in 0..sw {
                let mut acc = 0u32;
                for dy in 0..4 {
                    for dx in 0..4 {
                        acc += yp[(y * 4 + dy) * W + x * 4 + dx] as u32;
                    }
                }
                let i = (y * 2) * W + x * 4;
                row[x * 3] = (acc / 16) as u8;
                row[x * 3 + 1] = ((uv[i] as u32 + uv[i + 2] as u32) / 2) as u8;
                row[x * 3 + 2] = ((uv[i + 1] as u32 + uv[i + 3] as u32) / 2) as u8;
            }
        });
        let r = (2.0 + strength.clamp(0.0, 1.0) * 14.0) as usize;
        // 3 passadas de caixa = quase gaussiano
        for _ in 0..3 {
            box_h(&mut s, sw, sh, r);
            box_v(&mut s, sw, sh, r);
        }
        self.small = s;
    }
}

enum BgSrc {
    Flat(u8, u8, u8),
    Image,
    Small,
}

fn box_h(s: &mut [u8], w: usize, _h: usize, r: usize) {
    s.par_chunks_mut(w * 3).for_each(|row| {
        let src = row.to_vec();
        for c in 0..3 {
            let mut acc: u32 = 0;
            let n = (2 * r + 1) as u32;
            let at = |x: isize| src[(x.clamp(0, w as isize - 1) as usize) * 3 + c] as u32;
            for x in -(r as isize)..=(r as isize) {
                acc += at(x);
            }
            for x in 0..w {
                row[x * 3 + c] = (acc / n) as u8;
                acc += at(x as isize + r as isize + 1);
                acc -= at(x as isize - r as isize);
            }
        }
    });
}

fn box_v(s: &mut [u8], w: usize, h: usize, r: usize) {
    let src = s.to_vec();
    let n = (2 * r + 1) as u32;
    // por coluna; paralelo por faixas de colunas
    let cols: Vec<Vec<u8>> = (0..w)
        .into_par_iter()
        .map(|x| {
            let mut out = vec![0u8; h * 3];
            for c in 0..3 {
                let at = |y: isize| src[(y.clamp(0, h as isize - 1) as usize * w + x) * 3 + c] as u32;
                let mut acc: u32 = 0;
                for y in -(r as isize)..=(r as isize) {
                    acc += at(y);
                }
                for y in 0..h {
                    out[y * 3 + c] = (acc / n) as u8;
                    acc += at(y as isize + r as isize + 1);
                    acc -= at(y as isize - r as isize);
                }
            }
            out
        })
        .collect();
    for (x, col) in cols.iter().enumerate() {
        for y in 0..h {
            s[(y * w + x) * 3..(y * w + x) * 3 + 3].copy_from_slice(&col[y * 3..y * 3 + 3]);
        }
    }
}

/// Imagem de fundo: cobre 1920x1080 (corta o que sobrar) e vira NV12.
fn load_bg(path: &str) -> Option<Vec<u8>> {
    if path.is_empty() {
        return None;
    }
    let img = image::open(path).ok()?.to_rgb8();
    let (iw, ih) = img.dimensions();
    let s = (W as f32 / iw as f32).max(H as f32 / ih as f32);
    let (nw, nh) = ((iw as f32 * s).ceil() as u32, (ih as f32 * s).ceil() as u32);
    let r = image::imageops::resize(&img, nw.max(W as u32), nh.max(H as u32), image::imageops::FilterType::Triangle);
    let (ox, oy) = ((r.width() as usize - W) / 2, (r.height() as usize - H) / 2);
    let mut out = vec![0u8; W * H * 3 / 2];
    let (yp, uv) = out.split_at_mut(W * H);
    for y in 0..H {
        for x in 0..W {
            let p = r.get_pixel((x + ox) as u32, (y + oy) as u32);
            let (yy, u, v) = rgb_to_yuv(p[0], p[1], p[2]);
            yp[y * W + x] = yy;
            if y % 2 == 0 && x % 2 == 0 {
                uv[(y / 2) * W + x] = u;
                uv[(y / 2) * W + x + 1] = v;
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_loads_and_runs() {
        let s = Segmenter::start();
        assert!(s.error.is_none(), "{:?}", s.error);
        let nv12 = vec![128u8; W * H * 3 / 2];
        s.feed(&nv12);
        for _ in 0..100 {
            if s.ms() > 0.0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(s.ms() > 0.0, "a IA não rodou");
        eprintln!("IA: {:.1} ms por quadro", s.ms());
    }

    #[test]
    fn presets_identity() {
        assert!(Preset::Off.values().unwrap().is_identity());
        assert!(!Preset::Warm.values().unwrap().is_identity());
        let l = build_luts(&Preset::Off.values().unwrap());
        assert_eq!(l.y[100], 100);
        assert_eq!(l.u[90], 90);
    }
}
