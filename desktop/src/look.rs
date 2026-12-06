//! Luz automática e LUT .cube, os dois no NV12 1920x1080 que vai para a câmera.
//!
//! Luz automática: duas vezes por segundo olha o brilho do meio da imagem (onde costuma estar
//! o rosto) e ajusta ganho e gama aos poucos, numa tabela de 256 valores só do Y. O custo por
//! quadro é o mesmo de qualquer filtro de cor (uma consulta por pixel).
//!
//! LUT .cube: o formato que Premiere, DaVinci e Photoshop exportam. Na hora de carregar, a LUT
//! RGB vira uma tabela 33x33x33 já em YUV, então por quadro não há conversão de cor: o Y de cada
//! pixel sai de uma consulta trilinear e o U/V uma vez por bloco 2x2.
use crate::vcam::{H, W};
use rayon::prelude::*;
use std::time::Instant;

// ---- luz automática ---------------------------------------------------------------------------

pub struct AutoLight {
    gain: f32,
    gamma: f32,
    target: (f32, f32),
    last: Option<Instant>,
}

impl Default for AutoLight {
    fn default() -> Self {
        AutoLight { gain: 1.0, gamma: 1.0, target: (1.0, 1.0), last: None }
    }
}

impl AutoLight {
    /// Mede (no máximo 2x por segundo), anda um passo em direção ao alvo e devolve a tabela do Y.
    pub fn step(&mut self, nv12: &[u8]) -> [u8; 256] {
        if self.last.map(|t| t.elapsed().as_millis() >= 500).unwrap_or(true) {
            self.last = Some(Instant::now());
            self.target = measure(&nv12[..W * H]);
        }
        // ~1 s para chegar: sem "piscar" quando alguém passa atrás
        self.gain += (self.target.0 - self.gain) * 0.08;
        self.gamma += (self.target.1 - self.gamma) * 0.08;
        table(self.gain, self.gamma)
    }
}

/// Alvo (ganho, gama) a partir do meio da imagem: numa imagem escura, leva o 98º percentil
/// para ~85% e a média para ~48%; numa imagem boa, não mexe. Limites curtos para nunca estourar nem achatar a imagem.
fn measure(y: &[u8]) -> (f32, f32) {
    let mut hist = [0u32; 256];
    for row in (H * 15 / 100..H * 85 / 100).step_by(4) {
        for x in (W / 4..W * 3 / 4).step_by(4) {
            hist[y[row * W + x] as usize] += 1;
        }
    }
    let n: u32 = hist.iter().sum();
    if n == 0 {
        return (1.0, 1.0);
    }
    let norm = |v: f32| ((v - 16.0) / 219.0).clamp(0.0, 1.0);
    let (mut acc, mut p98) = (0u32, 255usize);
    for (i, c) in hist.iter().enumerate() {
        acc += c;
        if acc as f32 >= n as f32 * 0.98 {
            p98 = i;
            break;
        }
    }
    let mean = norm(hist.iter().enumerate().map(|(i, c)| i as f32 * *c as f32).sum::<f32>() / n as f32);
    // só puxa o ganho quando os claros do meio estão bem abaixo do branco (imagem escura)
    let hi = norm(p98 as f32);
    let gain = if hi >= 0.7 { 1.0 } else { (0.85 / hi.max(0.05)).clamp(1.0, 1.5) };
    let m = (mean * gain).clamp(0.02, 0.98);
    // zona morta: imagem já bem exposta fica como está
    let gamma = if (m - 0.48).abs() < 0.07 { 1.0 } else { (0.48f32.ln() / m.ln()).clamp(0.65, 1.25) };
    (gain, gamma)
}

fn table(gain: f32, gamma: f32) -> [u8; 256] {
    let mut t = [0u8; 256];
    for (i, o) in t.iter_mut().enumerate() {
        let n = ((i as f32 - 16.0) / 219.0).clamp(0.0, 1.0);
        let n = (n * gain).min(1.0).powf(gamma);
        *o = (16.0 + 219.0 * n).round() as u8;
    }
    t
}

// ---- LUT .cube ----------------------------------------------------------------------------------

const N: usize = 33;

pub struct Cube {
    /// [y][u][v] -> (y, u, v) de saída, em u8
    t: Vec<[u8; 3]>,
}

/// Lê um .cube 3D (LUT_3D_SIZE de 2 a 65, vermelho variando mais rápido).
pub fn load_cube(path: &str) -> Result<Cube, String> {
    let txt = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    parse_cube(&txt)
}

pub fn parse_cube(txt: &str) -> Result<Cube, String> {
    let mut size = 0usize;
    let (mut lo, mut hi) = ([0f32; 3], [1f32; 3]);
    let mut data: Vec<[f32; 3]> = Vec::new();
    for line in txt.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') || l.starts_with("TITLE") {
            continue;
        }
        let parts: Vec<&str> = l.split_whitespace().collect();
        match parts[0] {
            "LUT_3D_SIZE" => size = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            "LUT_1D_SIZE" => return Err("LUT 1D não é suportada; exporte como 3D".into()),
            "DOMAIN_MIN" | "DOMAIN_MAX" => {
                let v: Vec<f32> = parts[1..].iter().filter_map(|s| s.parse().ok()).collect();
                if v.len() == 3 {
                    if parts[0] == "DOMAIN_MIN" {
                        lo = [v[0], v[1], v[2]];
                    } else {
                        hi = [v[0], v[1], v[2]];
                    }
                }
            }
            _ => {
                let v: Vec<f32> = parts.iter().filter_map(|s| s.parse().ok()).collect();
                if v.len() == 3 {
                    data.push([v[0], v[1], v[2]]);
                }
            }
        }
    }
    if !(2..=65).contains(&size) || data.len() != size * size * size {
        return Err(format!("arquivo .cube inválido ({} valores para tamanho {size})", data.len()));
    }
    let sample = |rgb: [f32; 3]| -> [f32; 3] {
        let f: Vec<(usize, usize, f32)> = (0..3)
            .map(|c| {
                let p = ((rgb[c] - lo[c]) / (hi[c] - lo[c]).max(1e-6)).clamp(0.0, 1.0) * (size - 1) as f32;
                let i = (p.floor() as usize).min(size - 2);
                (i, i + 1, p - i as f32)
            })
            .collect();
        let at = |r: usize, g: usize, b: usize| data[b * size * size + g * size + r];
        let mut out = [0f32; 3];
        for (rb, wr) in [(f[0].0, 1.0 - f[0].2), (f[0].1, f[0].2)] {
            for (gb, wg) in [(f[1].0, 1.0 - f[1].2), (f[1].1, f[1].2)] {
                for (bb, wb) in [(f[2].0, 1.0 - f[2].2), (f[2].1, f[2].2)] {
                    let v = at(rb, gb, bb);
                    let w = wr * wg * wb;
                    for c in 0..3 {
                        out[c] += v[c] * w;
                    }
                }
            }
        }
        out
    };
    let mut t = vec![[0u8; 3]; N * N * N];
    t.par_iter_mut().enumerate().for_each(|(k, o)| {
        let (yi, ui, vi) = (k / (N * N), (k / N) % N, k % N);
        let step = 255.0 / (N - 1) as f32;
        let (y, u, v) = (yi as f32 * step, ui as f32 * step, vi as f32 * step);
        // YUV (BT.601 limitada) -> RGB 0..1
        let c = (y - 16.0) * 1.164;
        let (d, e) = (u - 128.0, v - 128.0);
        let rgb = [(c + 1.596 * e) / 255.0, (c - 0.392 * d - 0.813 * e) / 255.0, (c + 2.017 * d) / 255.0];
        let m = sample(rgb.map(|x| x.clamp(0.0, 1.0)));
        let (r, g, b) = (m[0] * 255.0, m[1] * 255.0, m[2] * 255.0);
        let yo = 16.0 + 0.257 * r + 0.504 * g + 0.098 * b;
        let uo = 128.0 - 0.148 * r - 0.291 * g + 0.439 * b;
        let vo = 128.0 + 0.439 * r - 0.368 * g - 0.071 * b;
        *o = [yo.round().clamp(0.0, 255.0) as u8, uo.round().clamp(0.0, 255.0) as u8, vo.round().clamp(0.0, 255.0) as u8];
    });
    Ok(Cube { t })
}

impl Cube {
    /// Consulta trilinear de um canal (0 = Y, 1 = U, 2 = V).
    #[inline(always)]
    fn get(&self, y: u8, u: u8, v: u8, ch: usize) -> i32 {
        // posição na grade em ponto fixo de 8 bits
        let pos = |x: u8| {
            let p = x as u32 * ((N - 1) as u32) * 256 / 255;
            let i = ((p >> 8) as usize).min(N - 2);
            (i, (p - (i as u32) * 256).min(256) as i32)
        };
        let ((yi, wy), (ui, wu), (vi, wv)) = (pos(y), pos(u), pos(v));
        let at = |a: usize, b: usize, c: usize| self.t[(a * N + b) * N + c][ch] as i32;
        let lerp = |a: i32, b: i32, w: i32| a + (((b - a) * w) >> 8);
        let c00 = lerp(at(yi, ui, vi), at(yi, ui, vi + 1), wv);
        let c01 = lerp(at(yi, ui + 1, vi), at(yi, ui + 1, vi + 1), wv);
        let c10 = lerp(at(yi + 1, ui, vi), at(yi + 1, ui, vi + 1), wv);
        let c11 = lerp(at(yi + 1, ui + 1, vi), at(yi + 1, ui + 1, vi + 1), wv);
        lerp(lerp(c00, c01, wu), lerp(c10, c11, wu), wy)
    }

    /// Aplica no NV12 com força 0..1.
    pub fn apply(&self, nv12: &mut [u8], strength: f32) {
        let s = (strength.clamp(0.0, 1.0) * 256.0) as i32;
        let mix = |a: u8, b: i32| (a as i32 + (((b - a as i32) * s) >> 8)).clamp(0, 255) as u8;
        let (yp, uvp) = nv12.split_at_mut(W * H);
        yp.par_chunks_mut(W * 2).zip(uvp.par_chunks_mut(W)).for_each(|(yr, uvr)| {
            for xb in 0..W / 2 {
                let (u, v) = (uvr[2 * xb], uvr[2 * xb + 1]);
                let idx = [2 * xb, 2 * xb + 1, W + 2 * xb, W + 2 * xb + 1];
                let mut sum = 0u32;
                for &i in &idx {
                    let y = yr[i];
                    sum += y as u32;
                    yr[i] = mix(y, self.get(y, u, v, 0));
                }
                let ym = (sum / 4) as u8;
                uvr[2 * xb] = mix(u, self.get(ym, u, v, 1));
                uvr[2 * xb + 1] = mix(v, self.get(ym, u, v, 2));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity_cube(n: usize) -> String {
        let mut s = format!("TITLE \"id\"\nLUT_3D_SIZE {n}\n");
        for b in 0..n {
            for g in 0..n {
                for r in 0..n {
                    let f = |x: usize| x as f32 / (n - 1) as f32;
                    s += &format!("{} {} {}\n", f(r), f(g), f(b));
                }
            }
        }
        s
    }

    /// Cores RGB válidas (as combinações YUV fora do RGB são cortadas por qualquer LUT).
    fn frame() -> Vec<u8> {
        let mut f = vec![128u8; W * H * 3 / 2];
        for y in 0..H {
            for x in 0..W {
                let (r, g, b) = ((x * 255 / W) as u8, (y * 255 / H) as u8, ((x / 64 + y / 64) * 37 % 256) as u8);
                let (yy, u, v) = crate::fx::rgb_to_yuv(r, g, b);
                f[y * W + x] = yy;
                if x % 2 == 0 && y % 2 == 0 {
                    f[W * H + (y / 2) * W + x] = u;
                    f[W * H + (y / 2) * W + x + 1] = v;
                }
            }
        }
        f
    }

    #[test]
    fn identity_cube_keeps_image_and_is_fast() {
        let c = parse_cube(&identity_cube(17)).unwrap();
        let orig = frame();
        let mut f = orig.clone();
        c.apply(&mut f, 1.0); // aquece
        let mut f = orig.clone();
        let t = Instant::now();
        let runs = 20;
        for _ in 0..runs {
            f.copy_from_slice(&orig);
            c.apply(&mut f, 1.0);
        }
        let ms = t.elapsed().as_secs_f64() * 1000.0 / runs as f64;
        let max = f.iter().zip(&orig).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
        println!("LUT .cube 1080p: {ms:.2} ms por quadro, maior diferença na identidade {max}");
        let mean = f.iter().zip(&orig).map(|(a, b)| (*a as i32 - *b as i32).abs() as f64).sum::<f64>() / f.len() as f64;
        println!("diferença média {mean:.2}");
        // arredondamento da grade 33x33x33: alguns níveis no pior pixel, quase nada na média
        assert!(max <= 6 && mean < 1.0, "a LUT identidade mudou a imagem (máx {max}, média {mean:.2})");
    }

    #[test]
    fn cube_rejects_garbage() {
        assert!(parse_cube("LUT_3D_SIZE 2\n0 0 0\n").is_err());
        assert!(parse_cube("LUT_1D_SIZE 16\n").is_err());
    }

    #[test]
    fn auto_light_brightens_dark_frame_and_leaves_good_frame() {
        let mut dark = vec![128u8; W * H * 3 / 2];
        for (i, p) in dark[..W * H].iter_mut().enumerate() {
            *p = (20 + (i % W) * 60 / W) as u8; // 20..80: subexposta
        }
        let mut a = AutoLight::default();
        let mut t = a.step(&dark);
        for _ in 0..60 {
            t = a.step(&dark);
        }
        println!("luz automática: escura 50 -> {}", t[50]);
        assert!(t[50] > 70, "não clareou: 50 -> {}", t[50]);
        let mut ok = vec![128u8; W * H * 3 / 2];
        for (i, p) in ok[..W * H].iter_mut().enumerate() {
            *p = (16 + (i % W) * 219 / W) as u8; // faixa toda
        }
        let mut b = AutoLight::default();
        for _ in 0..60 {
            t = b.step(&ok);
        }
        println!("luz automática: boa 126 -> {}", t[126]);
        assert!((t[126] as i32 - 126).abs() <= 12, "mexeu demais numa imagem boa: 126 -> {}", t[126]);
    }
}
