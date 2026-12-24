//! Efeitos de imagem feitos no PC (o celular não gasta nada com eles):
//! cor (brilho, contraste, saturação, temperatura, tom, gama), nitidez e fundo
//! (desfocado, imagem ou cor), com o recorte da pessoa por IA ou por chroma key.
//!
//! Tudo roda no NV12 1920x1080 que já vai para a câmera do Windows, em paralelo por linhas;
//! tudo no NV12. Sem efeito ligado, nada disso roda (custo zero).
//!
//! Recorte por IA: MediaPipe Selfie Segmentation (paisagem, 256x144, Apache-2.0) rodando no
//! `nn` (leitor próprio do modelo) numa thread própria. A máscara chega com até um quadro de
//! atraso e é suavizada no tempo, então a câmera nunca espera pela IA.
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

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

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CutQuality {
    /// máscara da IA ampliada direto (mais leve)
    Fast,
    /// máscara encaixada nas bordas reais da imagem (filtro guiado em 960x540)
    #[default]
    High,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct FxConfig {
    pub preset: Preset,
    /// valores do modo personalizado
    pub custom: Color,
    pub bg: Bg,
    pub cutout: Cutout,
    pub quality: CutQuality,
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
    /// ganho e gama automáticos pelo brilho do meio da imagem
    pub auto_light: bool,
    /// LUT .cube (vazio = nenhuma)
    pub lut: String,
    /// 0..1
    pub lut_strength: f32,
}

impl Default for FxConfig {
    fn default() -> Self {
        FxConfig {
            preset: Preset::Off,
            custom: Color::default(),
            bg: Bg::None,
            cutout: Cutout::Ai,
            quality: CutQuality::High,
            blur: 0.6,
            bg_image: String::new(),
            bg_color: [24, 24, 27],
            key_color: [0, 177, 64],
            key_tolerance: 0.35,
            key_softness: 0.25,
            edge: 0.5,
            auto_light: false,
            lut: String::new(),
            lut_strength: 1.0,
        }
    }
}

impl FxConfig {
    pub fn color(&self) -> Color {
        self.preset.values().unwrap_or(self.custom)
    }
    pub fn active(&self) -> bool {
        let c = self.color();
        !c.is_identity() || c.sharpness > 0.01 || self.bg != Bg::None || self.auto_light || !self.lut.is_empty()
    }
}

// ---- cor (BT.601, faixa limitada, igual ao resto do app) -------------------------------------

pub(crate) fn rgb_to_yuv(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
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

/// NV12 -> BGRA na mesma conta da DLL da câmera (usado nos testes para conferir as cores).
#[cfg(test)]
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


const MODEL: &[u8] = include_bytes!("../assets/models/selfie_landscape.onnx");


#[derive(Default)]
struct SegShared {
    /// entrada mais recente (RGB 0..1, NCHW); a IA sempre pega a última e ignora as velhas
    input: Mutex<Option<Vec<f32>>>,
    cv: Condvar,
    /// máscara mais recente, 0..255
    mask: Mutex<Vec<u8>>,
    pub ms: AtomicU32,
    error: Mutex<String>,
    stop: std::sync::atomic::AtomicBool,
}

pub struct Segmenter {
    sh: Arc<SegShared>,
    /// miniatura 64x36 do Y do último quadro entregue à IA
    thumb: Vec<u8>,
    last_feed: Option<std::time::Instant>,
}

/// Miniatura 64x36 do Y (média de algumas amostras por célula): barata e sem ruído do sensor.
const TW: usize = 64;
const TH: usize = 36;
fn thumb(yp: &[u8]) -> Vec<u8> {
    let (cw, ch) = (W / TW, H / TH);
    let mut t = vec![0u8; TW * TH];
    for ty in 0..TH {
        for tx in 0..TW {
            let mut acc = 0u32;
            for dy in (0..ch).step_by(6) {
                for dx in (0..cw).step_by(6) {
                    acc += yp[(ty * ch + dy) * W + tx * cw + dx] as u32;
                }
            }
            t[ty * TW + tx] = (acc / (ch.div_ceil(6) * cw.div_ceil(6)) as u32) as u8;
        }
    }
    t
}

/// Diferença média entre duas miniaturas (0..255).
fn thumb_diff(a: &[u8], b: &[u8]) -> f32 {
    if a.len() != b.len() {
        return 255.0;
    }
    a.iter().zip(b).map(|(x, y)| (*x as i32 - *y as i32).unsigned_abs()).sum::<u32>() as f32 / a.len() as f32
}

/// A IA roda de novo quando a imagem mexeu (no máximo 20x por segundo) ou, parada, 1x por segundo.
const MOVE_DIFF: f32 = 1.5;
const MOVE_MS: u128 = 50;
const STILL_MS: u128 = 1000;

impl Segmenter {
    fn start() -> Segmenter {
        let sh = Arc::new(SegShared::default());
        // sem resposta da IA, tudo é fundo: quem trocou o fundo não quer o de verdade aparecendo
        *sh.mask.lock().unwrap() = vec![0; MW * MH];
        let s2 = sh.clone();
        std::thread::Builder::new()
            .name("ia-recorte".into())
            .spawn(move || {
                let fail = |e: String| {
                    crate::log(&format!("IA do fundo: {e}"));
                    // a máscara antiga não vale mais para a imagem de agora
                    s2.mask.lock().unwrap().fill(0);
                    *s2.error.lock().unwrap() = e;
                };
                let mut net = match crate::nn::Net::load(MODEL) {
                    Ok(n) => n,
                    Err(e) => return fail(e),
                };
                let mut smooth = vec![1.0f32; MW * MH];
                // brilho da entrada anterior: diz onde a imagem mexeu
                let mut prev_l: Vec<f32> = Vec::new();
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
                    let luma: Vec<f32> = (0..MW * MH).map(|k| 0.299 * inp[k] + 0.587 * inp[MW * MH + k] + 0.114 * inp[2 * MW * MH + k]).collect();
                    let a = match net.run(3, MH, MW, &inp) {
                        Ok(a) if a.len() == MW * MH => a,
                        Ok(_) => return fail("a máscara veio de outro tamanho".into()),
                        Err(e) => return fail(e),
                    };
                    // suaviza no tempo, mais onde a imagem ficou parada (tira o tremido da borda) e
                    // quase nada onde ela mexeu (a máscara acompanha o movimento sem rastro)
                    let k = adaptive_k(&luma, &prev_l);
                    for ((s, v), k) in smooth.iter_mut().zip(a).zip(&k) {
                        *s += (v - *s) * k;
                    }
                    prev_l = luma;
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
        Segmenter { sh, thumb: Vec::new(), last_feed: None }

    }

    /// Entrega o quadro à IA se valer a pena. Devolve se entregou.
    fn feed(&mut self, nv12: &[u8]) -> bool {
        let (yp, uv) = nv12.split_at(W * H);
        let t = thumb(yp);
        let since = self.last_feed.map(|l| l.elapsed().as_millis()).unwrap_or(u128::MAX);
        let moved = thumb_diff(&t, &self.thumb) >= MOVE_DIFF;
        if !(since >= STILL_MS || (moved && since >= MOVE_MS)) {
            return false;
        }
        self.thumb = t;
        self.last_feed = Some(std::time::Instant::now());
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
        true
    }

    fn mask(&self) -> Vec<u8> {
        self.sh.mask.lock().unwrap().clone()
    }

    fn error(&self) -> String {
        self.sh.error.lock().unwrap().clone()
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

/// Peso do quadro novo por pixel da máscara: 0,3 onde a imagem não mudou, até 1 onde mudou
/// (maior diferença na vizinhança 3x3, para a borda que anda contar como movimento).
fn adaptive_k(l: &[f32], prev: &[f32]) -> Vec<f32> {
    if prev.len() != l.len() {
        return vec![1.0; l.len()];
    }
    let d: Vec<f32> = l.iter().zip(prev).map(|(a, b)| (a - b).abs()).collect();
    let mut k = vec![0f32; l.len()];
    for y in 0..MH {
        for x in 0..MW {
            let mut m = 0f32;
            for yy in y.saturating_sub(1)..(y + 2).min(MH) {
                for xx in x.saturating_sub(1)..(x + 2).min(MW) {
                    m = m.max(d[yy * MW + xx]);
                }
            }
            k[y * MW + x] = (0.3 + m * 10.0).min(1.0);
        }
    }
    k
}

// ---- estado dos efeitos (vive na thread de vídeo) -----------------------------------------------

/// Buffer de trabalho de um quadro. Volta para uma pilha ao sair de uso, e o próximo quadro pega
/// de lá: com desfoque e recorte eram uns 25 MB pedidos e devolvidos ao Windows a cada quadro.
struct Buf(Vec<f32>);
static BUFS: Mutex<Vec<Vec<f32>>> = Mutex::new(Vec::new());

impl Buf {
    /// `n` valores com conteúdo qualquer: quem pede escreve todos.
    fn new(n: usize) -> Buf {
        let mut g = BUFS.lock().unwrap();
        let i = g.iter().position(|b| b.len() == n);
        let v = i.map(|i| g.swap_remove(i));
        drop(g);
        Buf(v.unwrap_or_else(|| vec![0.0; n]))
    }
}

impl Drop for Buf {
    fn drop(&mut self) {
        let mut g = BUFS.lock().unwrap();
        // muito acima do que um quadro usa: só segura se algo mudar de tamanho
        if g.len() < 32 {
            g.push(std::mem::take(&mut self.0));
        }
    }
}

impl std::ops::Deref for Buf {
    type Target = [f32];
    fn deref(&self) -> &[f32] {
        &self.0
    }
}
impl std::ops::DerefMut for Buf {
    fn deref_mut(&mut self) -> &mut [f32] {
        &mut self.0
    }
}

/// Arquivo escolhido pelo usuário (imagem de fundo, LUT), lido em outra thread: uma foto grande
/// leva centenas de milissegundos, e o vídeo não pode esperar por ela.
struct Lazy<T> {
    path: String,
    slot: Arc<OnceLock<T>>,
}

impl<T: Send + Sync + 'static> Lazy<T> {
    /// O conteúdo de `path`, se já chegou. Outro caminho recomeça a leitura.
    fn get<'a>(me: &'a mut Option<Lazy<T>>, path: &str, load: fn(&str) -> T) -> Option<&'a T> {
        if me.as_ref().map(|l| l.path != path).unwrap_or(true) {
            let slot = Arc::new(OnceLock::new());
            let (s, p) = (slot.clone(), path.to_string());
            let _ = std::thread::Builder::new().name("arquivo".into()).spawn(move || s.set(load(&p)));
            *me = Some(Lazy { path: path.to_string(), slot });
        }
        me.as_ref().and_then(|l| l.slot.get())
    }
}

pub struct Fx {
    luts: Option<Luts>,
    scratch: Vec<u8>,
    seg: Option<Segmenter>,
    bg_img: Option<Lazy<Option<Vec<u8>>>>,
    small: Vec<u8>,
    auto: crate::look::AutoLight,
    cube: Option<Lazy<Option<crate::look::Cube>>>,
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
        Fx { luts: None, scratch: Vec::new(), seg: None, bg_img: None, small: Vec::new(), auto: Default::default(), cube: None, stats }
    }

    /// Vídeo parado: solta tudo (IA, imagens, tabelas). Volta sozinho no próximo quadro.
    pub fn release(&mut self) {
        *self = Fx::new(self.stats.clone());
        BUFS.lock().unwrap().clear();
    }

    /// Aplica os efeitos no NV12 (in-place).
    /// Devolve false se não havia nada a fazer.
    pub fn apply(&mut self, cfg: &FxConfig, nv12: &mut [u8]) -> bool {
        if !cfg.active() {
            // sem efeito: solta tudo (memória e thread da IA) até alguém ligar de novo
            self.release();
            return false;
        }
        let t = std::time::Instant::now();
        let c = cfg.color();
        // luz automática primeiro (acerta a exposição), depois o visual escolhido
        let auto = if cfg.auto_light { Some(self.auto.step(nv12)) } else { None };
        if !c.is_identity() || auto.is_some() {
            if self.luts.as_ref().map(|l| l.key != c).unwrap_or(true) {
                self.luts = Some(build_luts(&c));
            }
            let l = self.luts.as_ref().unwrap();
            let mut ylut = l.y;
            if let Some(a) = auto {
                for (i, o) in ylut.iter_mut().enumerate() {
                    *o = l.y[a[i] as usize];
                }
            }
            let (yp, uv) = nv12.split_at_mut(W * H);
            yp.par_chunks_mut(W * 8).for_each(|r| r.iter_mut().for_each(|p| *p = ylut[*p as usize]));
            if !c.is_identity() {
                uv.par_chunks_mut(W * 8).for_each(|r| {
                    for p in r.chunks_exact_mut(2) {
                        p[0] = l.u[p[0] as usize];
                        p[1] = l.v[p[1] as usize];
                    }
                });
            }
        }
        if !cfg.lut.is_empty() {
            let load = |p: &str| crate::look::load_cube(p).map_err(|e| crate::log(&format!("LUT .cube não carregou: {e}"))).ok();
            if let Some(Some(cube)) = Lazy::get(&mut self.cube, &cfg.lut, load) {
                cube.apply(nv12, cfg.lut_strength);
            }
        } else {
            self.cube = None;
        }
        if c.sharpness > 0.01 {
            self.sharpen(nv12, c.sharpness);
        } else {
            self.scratch = Vec::new();
        }
        if cfg.bg != Bg::Blur {
            self.small = Vec::new();
        }
        if cfg.bg != Bg::Image {
            self.bg_img = None;
        }
        if cfg.bg != Bg::None {
            self.background(cfg, nv12);
        } else {
            self.seg = None;
            BUFS.lock().unwrap().clear();
        }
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
                let s = self.seg.get_or_insert_with(Segmenter::start);
                s.feed(nv12);
                // com erro, a máscara fica toda "fundo" e a janela mostra o motivo
                *self.stats.error.lock().unwrap() = s.error();
                self.stats.ai_us.store((s.ms() * 1000.0) as u32, Ordering::Relaxed);
                Some(s.mask())
            }
            Cutout::Chroma => {
                self.seg = None;
                None
            }
        };
        // limiar da borda da IA: "edge" alto = recorte mais justo
        let lo = 0.2 + cfg.edge * 0.35;
        let hi = lo + 0.3;
        // alfa da IA em meia resolução (um valor por bloco 2x2 do NV12)
        let alpha: Option<Vec<u8>> = mask.as_ref().map(|m| {
            let prob = upscale_mask(m);
            let q = if cfg.quality == CutQuality::High { fast_guided_filter(&half_luma(nv12), &prob, HW, HH, 4, 2e-3) } else { prob };
            q.par_iter()
                .map(|&v| {
                    let t = ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
                    (t * t * (3.0 - 2.0 * t) * 255.0) as u8
                })
                .collect()
        });
        // light wrap: a luz do fundo vaza um pouco sobre a borda da pessoa (some o "recortado e
        // colado"); só na qualidade alta e com fundo desfocado ou imagem
        let wrap: Option<Vec<u8>> = match (&alpha, cfg.quality, cfg.bg) {
            (Some(al), CutQuality::High, Bg::Blur | Bg::Image) => Some(light_wrap(al)),
            _ => None,
        };
        // fundo em NV12 pequeno (1/4) para o desfoque, ou a imagem/cor
        let bg_y_uv: BgSrc = match cfg.bg {
            Bg::Blur => {
                self.blur_small(nv12, cfg.blur, alpha.as_deref());
                BgSrc::Small
            }
            Bg::Image if matches!(Lazy::get(&mut self.bg_img, &cfg.bg_image, load_bg), Some(Some(_))) => BgSrc::Image,
            // a cor também cobre a imagem que ainda está carregando ou não abriu

            _ => {
                let (y, u, v) = rgb_to_yuv(cfg.bg_color[0], cfg.bg_color[1], cfg.bg_color[2]);
                BgSrc::Flat(y, u, v)
            }
        };
        let (ky, ku, kv) = rgb_to_yuv(cfg.key_color[0], cfg.key_color[1], cfg.key_color[2]);
        let _ = ky;
        let tol = 20.0 + cfg.key_tolerance * 90.0;
        let soft = 4.0 + cfg.key_softness * 50.0;
        let img = self.bg_img.as_ref().and_then(|b| b.slot.get()?.as_deref()).unwrap_or(&[]);
        let small = self.small.as_slice();
        let (yp, uvp) = nv12.split_at_mut(W * H);
        let sw = W / 4;
        let sh = H / 4;
        // cada par de linhas de Y anda junto com a linha de UV correspondente
        yp.par_chunks_mut(W * 2).zip(uvp.par_chunks_mut(W)).enumerate().for_each(|(j, (yrows, uvrow))| {
            for xb in 0..W / 2 {
                let (u, v) = (uvrow[2 * xb], uvrow[2 * xb + 1]);
                // alfa do bloco 2x2 (0..255)
                let a: i32 = match &alpha {
                    Some(al) => al[j * HW + xb] as i32,
                    None => {
                        let d = (((u as f32 - ku as f32).powi(2) + (v as f32 - kv as f32).powi(2)) as f32).sqrt();
                        (((d - tol) / soft).clamp(0.0, 1.0) * 255.0) as i32
                    }
                };
                let lw = wrap.as_ref().map(|w| w[j * HW + xb] as i32).unwrap_or(0);
                if a >= 255 && lw == 0 {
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
                let wr = |f: u8, b: u8| ((f as i32 * (255 - lw) + b as i32 * lw) / 255) as u8;
                for (k, o) in [2 * xb, 2 * xb + 1, W + 2 * xb, W + 2 * xb + 1].into_iter().enumerate() {
                    yrows[o] = mix(wr(yrows[o], by[k]), by[k]);
                }
                let (u, v) = (wr(u, bu), wr(v, bv));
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

    /// Fundo desfocado: reduz para 1/4 (YUV 4:4:4) e desfoca. Com o alfa da IA, a pessoa quase não
    /// entra na média (convolução normalizada): sem isso a cor dela "vaza" no fundo e vira um halo.
    fn blur_small(&mut self, nv12: &[u8], strength: f32, alpha: Option<&[u8]>) {
        let (sw, sh) = (W / 4, H / 4);
        let (yp, uv) = nv12.split_at(W * H);
        let n = sw * sh;
        let mut planes = Buf::new(n * 4);
        {
            let (py, rest) = planes.split_at_mut(n);
            let (pu, rest) = rest.split_at_mut(n);
            let (pv, pw) = rest.split_at_mut(n);
            py.par_chunks_mut(sw)
                .zip(pu.par_chunks_mut(sw))
                .zip(pv.par_chunks_mut(sw).zip(pw.par_chunks_mut(sw)))
                .enumerate()
                .for_each(|(y, ((ry, ru), (rv, rw)))| {
                    for x in 0..sw {
                        let mut acc = 0u32;
                        for dy in 0..4 {
                            for dx in 0..4 {
                                acc += yp[(y * 4 + dy) * W + x * 4 + dx] as u32;
                            }
                        }
                        let i = (y * 2) * W + x * 4;
                        // peso do fundo: 1 onde é fundo, quase 0 na pessoa (nunca 0: evita buraco se ela se mexer)
                        let w = match alpha {
                            Some(a) => {
                                let k = (2 * y) * HW + 2 * x;
                                let av = (a[k] as f32 + a[k + 1] as f32 + a[k + HW] as f32 + a[k + HW + 1] as f32) / (4.0 * 255.0);
                                1.0 - av * 0.98
                            }
                            None => 1.0,
                        };
                        ry[x] = acc as f32 / 16.0 * w;
                        ru[x] = (uv[i] as f32 + uv[i + 2] as f32) / 2.0 * w;
                        rv[x] = (uv[i + 1] as f32 + uv[i + 3] as f32) / 2.0 * w;
                        rw[x] = w;
                    }
                });
        }
        let r = (2.0 + strength.clamp(0.0, 1.0) * 14.0) as usize;
        let blurred: Vec<Buf> = planes
            .par_chunks(n)
            .map(|p| {
                // 3 passadas de caixa = quase gaussiano
                let mut b = Buf::new(n);
                b.copy_from_slice(p);
                for _ in 0..3 {
                    b = box_blur(b, sw, sh, r);
                }
                b
            })
            .collect();
        self.small.resize(n * 3, 0);
        self.small.par_chunks_mut(3).enumerate().for_each(|(i, px)| {
            let w = blurred[3][i].max(1e-4);
            px[0] = (blurred[0][i] / w).clamp(0.0, 255.0) as u8;
            px[1] = (blurred[1][i] / w).clamp(0.0, 255.0) as u8;
            px[2] = (blurred[2][i] / w).clamp(0.0, 255.0) as u8;
        });
    }
}

/// Quanto do fundo vaza em cada ponto da pessoa (0..~115): fundo em volta (caixa de raio 2
/// em 1/4 da resolução = ~8 px na imagem) vezes o quanto o ponto é pessoa. O desfoque é feito
/// em 480x270 (um quarto do trabalho) e lido de volta em meia resolução.
fn light_wrap(alpha: &[u8]) -> Vec<u8> {
    let (qw, qh) = (HW / 2, HH / 2);
    let mut inv = Buf::new(qw * qh);
    inv.par_iter_mut().enumerate().for_each(|(i, o)| {
        let (x, y) = (i % qw * 2, i / qw * 2);
        let s = alpha[y * HW + x] as u32 + alpha[y * HW + x + 1] as u32 + alpha[(y + 1) * HW + x] as u32 + alpha[(y + 1) * HW + x + 1] as u32;
        *o = 1.0 - s as f32 / (4.0 * 255.0);
    });
    let b = box_blur(inv, qw, qh, 2);
    alpha
        .par_iter()
        .enumerate()
        .map(|(i, &a)| {
            if a == 0 {
                return 0;
            }
            let (x, y) = ((i % HW / 2).min(qw - 1), (i / HW / 2).min(qh - 1));
            (b[y * qw + x] * (a as f32 / 255.0) * 0.45 * 255.0) as u8
        })
        .collect()
}

/// Meia resolução: um valor por bloco 2x2 do NV12 (bate 1:1 com o laço que mistura o fundo).
const HW: usize = W / 2;
const HH: usize = H / 2;

/// Máscara 256x144 (0..255) -> probabilidade 0..1 em meia resolução, bilinear.
fn upscale_mask(m: &[u8]) -> Buf {
    let mut out = Buf::new(HW * HH);
    out.par_chunks_mut(HW).enumerate().for_each(|(j, row)| {
        let fy = (j as f32 + 0.5) * MH as f32 / HH as f32 - 0.5;
        let y0 = fy.floor().clamp(0.0, (MH - 1) as f32) as usize;
        let y1 = (y0 + 1).min(MH - 1);
        let wy = (fy - y0 as f32).clamp(0.0, 1.0);
        for (xb, o) in row.iter_mut().enumerate() {
            let fx = (xb as f32 + 0.5) * MW as f32 / HW as f32 - 0.5;
            let x0 = fx.floor().clamp(0.0, (MW - 1) as f32) as usize;
            let x1 = (x0 + 1).min(MW - 1);
            let wx = (fx - x0 as f32).clamp(0.0, 1.0);
            let p = |x: usize, y: usize| m[y * MW + x] as f32 / 255.0;
            let top = p(x0, y0) * (1.0 - wx) + p(x1, y0) * wx;
            let bot = p(x0, y1) * (1.0 - wx) + p(x1, y1) * wx;
            *o = top * (1.0 - wy) + bot * wy;
        }
    });
    out
}

/// Luminância em meia resolução, 0..1 (guia do filtro).
fn half_luma(nv12: &[u8]) -> Buf {
    let mut out = Buf::new(HW * HH);
    out.par_chunks_mut(HW).enumerate().for_each(|(j, row)| {
        let (a, b) = (&nv12[(2 * j) * W..(2 * j + 1) * W], &nv12[(2 * j + 1) * W..(2 * j + 2) * W]);
        for (x, o) in row.iter_mut().enumerate() {
            *o = (a[2 * x] as f32 + a[2 * x + 1] as f32 + b[2 * x] as f32 + b[2 * x + 1] as f32) / (4.0 * 255.0);
        }
    });
    out
}

/// Filtro guiado (He, Sun, Tang 2010) na versão rápida (He & Sun 2015): os coeficientes saem em metade da resolução (r já em
/// pixels pequenos) e são aplicados na imagem cheia. ~4x mais barato, quase a mesma borda.
fn fast_guided_filter(i: &[f32], p: &[f32], w: usize, h: usize, r: usize, eps: f32) -> Buf {
    let (sw, sh) = (w / 2, h / 2);
    let down = |src: &[f32]| -> Buf {
        let mut o = Buf::new(sw * sh);
        o.par_chunks_mut(sw).enumerate().for_each(|(y, row)| {
            for (x, v) in row.iter_mut().enumerate() {
                let k = 2 * y * w + 2 * x;
                *v = (src[k] + src[k + 1] + src[k + w] + src[k + w + 1]) * 0.25;
            }
        });
        o
    };
    let (is, ps) = (down(i), down(p));
    let (mut ii, mut ip) = (Buf::new(sw * sh), Buf::new(sw * sh));
    for (((ii, ip), a), b) in ii.iter_mut().zip(ip.iter_mut()).zip(is.iter()).zip(ps.iter()) {
        *ii = a * a;
        *ip = a * b;
    }
    let mut m: Vec<Buf> = vec![is, ps, ii, ip].into_par_iter().map(|b| box_blur(b, sw, sh, r)).collect();
    let (mean_ip, mean_ii, mean_p, mean_i) = (m.pop().unwrap(), m.pop().unwrap(), m.pop().unwrap(), m.pop().unwrap());
    let (mut a, mut b) = (Buf::new(sw * sh), Buf::new(sw * sh));
    a.par_iter_mut().zip(b.par_iter_mut()).enumerate().for_each(|(k, (a, b))| {
        let var = mean_ii[k] - mean_i[k] * mean_i[k];
        let cov = mean_ip[k] - mean_i[k] * mean_p[k];
        *a = cov / (var + eps);
        *b = mean_p[k] - *a * mean_i[k];
    });
    let mut ab: Vec<Buf> = vec![a, b].into_par_iter().map(|x| box_blur(x, sw, sh, r)).collect();
    let (mb, ma) = (ab.pop().unwrap(), ab.pop().unwrap());
    let mut q = Buf::new(w * h);
    q.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let fy = ((y as f32 + 0.5) * 0.5 - 0.5).clamp(0.0, (sh - 1) as f32);
        let (y0, wy) = (fy.floor() as usize, fy.fract());
        let y1 = (y0 + 1).min(sh - 1);
        for (x, o) in row.iter_mut().enumerate() {
            let fx = ((x as f32 + 0.5) * 0.5 - 0.5).clamp(0.0, (sw - 1) as f32);
            let (x0, wx) = (fx.floor() as usize, fx.fract());
            let x1 = (x0 + 1).min(sw - 1);
            let bl = |m: &[f32]| {
                let t = m[y0 * sw + x0] * (1.0 - wx) + m[y0 * sw + x1] * wx;
                let u = m[y1 * sw + x0] * (1.0 - wx) + m[y1 * sw + x1] * wx;
                t * (1.0 - wy) + u * wy
            };
            *o = (bl(&ma) * i[y * w + x] + bl(&mb)).clamp(0.0, 1.0);
        }
    });
    q
}

/// Média em caixa (2r+1)x(2r+1), bordas pela média do que existe. Linhas em paralelo; colunas via transposição.
fn box_blur(b: Buf, w: usize, h: usize, r: usize) -> Buf {
    let mut b = b;
    box_rows(&mut b, w, r);
    let mut t = transpose(&b, w, h);
    box_rows(&mut t, h, r);
    transpose(&t, h, w)
}

fn box_rows(b: &mut [f32], w: usize, r: usize) {
    b.par_chunks_mut(w).for_each_init(Vec::new, |pre, row| {
        pre.clear();
        pre.push(0f32);
        let mut acc = 0f32;
        for v in row.iter() {
            acc += *v;
            pre.push(acc);
        }
        for (x, o) in row.iter_mut().enumerate() {
            let (a, z) = (x.saturating_sub(r), (x + r + 1).min(w));
            *o = (pre[z] - pre[a]) / (z - a) as f32;
        }
    });
}

fn transpose(src: &[f32], w: usize, h: usize) -> Buf {
    let mut out = Buf::new(w * h);
    out.par_chunks_mut(h).enumerate().for_each(|(x, col)| {
        for (y, o) in col.iter_mut().enumerate() {
            *o = src[y * w + x];
        }
    });
    out
}

enum BgSrc {
    Flat(u8, u8, u8),
    Image,
    Small,
}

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

    fn test_frame(shift: usize) -> Vec<u8> {
        let mut f = vec![128u8; W * H * 3 / 2];
        for y in 0..H {
            for x in 0..W {
                let person = (x as isize - 960 - shift as isize).abs() < 300 && y > 200;
                f[y * W + x] = if person { 180 } else { (40 + (x / 40 + y / 40) % 2 * 60) as u8 };
            }
        }
        f
    }

    #[test]
    fn ai_runs_only_when_image_moves() {
        let mut s = Segmenter::start();
        let still = test_frame(0);
        let mut runs = 0;
        for _ in 0..30 {
            runs += s.feed(&still) as u32;
            std::thread::sleep(std::time::Duration::from_millis(33));
        }
        // 1 s de imagem parada: a primeira vez e no máximo uma atualização
        assert!(runs <= 2, "IA rodou {runs} vezes com a imagem parada");
        let mut moving = 0;
        for i in 0..30 {
            moving += s.feed(&test_frame(i * 20)) as u32;
            std::thread::sleep(std::time::Duration::from_millis(33));
        }
        // mexendo: ~20 por segundo (33 ms entre quadros, mínimo 50 ms entre rodadas)
        assert!(moving >= 12, "IA rodou só {moving} vezes com a imagem mexendo");
        println!("IA: {runs}/30 parada, {moving}/30 mexendo");
    }

    #[test]
    fn background_with_light_wrap_cost() {
        let stats = Arc::new(FxStats::default());
        let mut fx = Fx::new(stats.clone());
        let cfg = FxConfig { bg: Bg::Blur, quality: CutQuality::High, ..Default::default() };
        let base = test_frame(0);
        let mut f = base.clone();
        for _ in 0..40 {
            f.copy_from_slice(&base);
            fx.apply(&cfg, &mut f);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let mut tot = 0u32;
        for _ in 0..20 {
            f.copy_from_slice(&base);
            fx.apply(&cfg, &mut f);
            tot += stats.us.load(Ordering::Relaxed);
        }
        println!("fundo desfocado (alta, com light wrap): {:.2} ms por quadro na thread de vídeo", tot as f32 / 20.0 / 1000.0);
    }

    #[test]
    fn light_wrap_only_near_the_edge() {
        // pessoa = metade direita da imagem (meia resolução)
        let alpha: Vec<u8> = (0..HW * HH).map(|i| if i % HW >= HW / 2 { 255 } else { 0 }).collect();
        let w = light_wrap(&alpha);
        let t = std::time::Instant::now();
        for _ in 0..20 {
            std::hint::black_box(light_wrap(&alpha));
        }
        println!("light wrap: {:.2} ms por quadro", t.elapsed().as_secs_f64() * 1000.0 / 20.0);
        let row = HH / 2 * HW;
        assert_eq!(w[row + HW / 2 - 3], 0, "fundo não leva light wrap");
        assert!(w[row + HW / 2] > 40, "a borda da pessoa devia receber luz do fundo: {}", w[row + HW / 2]);
        assert_eq!(w[row + HW / 2 + 20], 0, "o miolo da pessoa mudou");
    }

    /// Fundo trocado e a IA ainda sem resposta: a câmera não pode mostrar o quarto de verdade.
    #[test]
    fn real_background_never_shows_before_the_ai() {
        let mut fx = Fx::new(Default::default());
        let cfg = FxConfig { bg: Bg::Color, bg_color: [200, 30, 30], ..Default::default() };
        let (y, ..) = rgb_to_yuv(200, 30, 30);
        let mut f = test_frame(0);
        fx.apply(&cfg, &mut f);
        let raw = f[..W * H].iter().filter(|p| **p != y).count();
        assert_eq!(raw, 0, "pontos do fundo real no primeiro quadro");
    }

    /// Efeito desligado não fica na memória: imagem de fundo, desfoque e nitidez são uns 5 MB.
    #[test]
    fn unused_effects_leave_the_memory() {
        let mut fx = Fx::new(Default::default());
        let mut f = test_frame(0);
        let base = FxConfig { cutout: Cutout::Chroma, preset: Preset::Enhance, ..Default::default() };
        fx.apply(&FxConfig { bg: Bg::Blur, ..base.clone() }, &mut f);
        fx.apply(&FxConfig { bg: Bg::Image, ..base.clone() }, &mut f);
        assert!(fx.bg_img.is_some() && fx.scratch.capacity() > 0);
        assert_eq!(fx.small.capacity(), 0, "desfoque trocado por imagem");
        fx.apply(&FxConfig { preset: Preset::Warm, ..Default::default() }, &mut f);
        assert!(fx.bg_img.is_none(), "imagem de fundo");
        fx.apply(&FxConfig::default(), &mut f);
        assert_eq!(fx.scratch.capacity(), 0, "nitidez");
    }

    /// Imagem de fundo grande: carrega ao lado, sem segurar o vídeo.
    #[test]
    fn loading_the_background_image_does_not_hold_the_video() {
        let p = std::env::temp_dir().join(format!("lumicam-fundo-{}.png", std::process::id()));
        image::RgbImage::from_fn(5000, 3400, |x, y| image::Rgb([(x * y % 251) as u8, 90, 200])).save(&p).unwrap();
        let mut fx = Fx::new(Default::default());
        let mut cfg = FxConfig { bg: Bg::Image, cutout: Cutout::Chroma, key_color: [128, 128, 128], ..Default::default() };
        let frame = vec![128u8; W * H * 3 / 2];
        let mut step = |cfg: &FxConfig| {
            let mut f = frame.clone();
            let t = std::time::Instant::now();
            fx.apply(cfg, &mut f);
            (t.elapsed(), f)
        };
        let flat = step(&cfg).1;
        cfg.bg_image = p.to_string_lossy().into();
        let t = std::time::Instant::now();
        assert!(load_bg(&cfg.bg_image).is_some());
        let load = t.elapsed();
        let (first, out) = step(&cfg);
        let t = std::time::Instant::now();
        while step(&cfg).1 == flat {
            assert!(t.elapsed().as_secs() < 20, "a imagem de fundo não apareceu");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = std::fs::remove_file(&p);
        // comparado com a própria leitura: uma máquina lenta atrasa as duas
        assert!(out == flat, "o quadro esperou a imagem de fundo");
        assert!(first < load, "segurou o vídeo por {first:?} (ler a imagem leva {load:?})");
    }

    #[test]
    fn model_loads_and_runs() {
        let mut s = Segmenter::start();
        let nv12 = vec![128u8; W * H * 3 / 2];
        s.feed(&nv12);
        for _ in 0..100 {
            if s.ms() > 0.0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(s.ms() > 0.0, "a IA não rodou: {}", s.error());
        eprintln!("IA: {:.1} ms por quadro", s.ms());
    }

    #[test]
    fn guided_filter_snaps_edge_and_is_fast() {
        // imagem: metade esquerda escura, direita clara; máscara borrada em volta da divisa
        let (w, h) = (HW, HH);
        let img: Vec<f32> = (0..w * h).map(|k| if k % w < w / 2 { 0.1 } else { 0.9 }).collect();
        let p: Vec<f32> = (0..w * h).map(|k| (((k % w) as f32 - (w / 2) as f32) / 40.0 + 0.5).clamp(0.0, 1.0)).collect();
        let mut q = fast_guided_filter(&img, &p, w, h, 4, 2e-3);
        let t = std::time::Instant::now();
        for _ in 0..20 {
            q = fast_guided_filter(&img, &p, w, h, 4, 2e-3);
        }
        let ms = t.elapsed().as_secs_f32() * 1000.0 / 20.0;
        let row = h / 2 * w;
        // na divisa da imagem a máscara borrada sobe só 0,025 por pixel; a filtrada tem que dar um degrau
        let (pj, qj) = (p[row + w / 2] - p[row + w / 2 - 1], q[row + w / 2] - q[row + w / 2 - 1]);
        assert!(qj > 0.15 && qj > pj * 5.0, "degrau {qj} vs {pj}");
        println!("filtro guiado {}x{}: {:.1} ms", w, h, ms);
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
