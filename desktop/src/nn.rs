//! Roda o modelo de recorte da pessoa (ONNX) sem biblioteca de IA: só as operações que ele usa.
//!
//! Antes isto era o `tract`, que traz centenas de operações para um modelo que usa dez. Aqui o
//! arquivo .onnx é lido direto e cada operação foi conferida contra o `tract` (ver os testes).
//!
//! Desempenho: quase toda a conta está nas convoluções 1x1. Elas andam em tiras de 16 pixels
//! copiadas para um bloco contíguo, com AVX2+FMA quando o processador tem (detectado ao abrir);
//! sem isso, a mesma conta roda no conjunto de instruções básico. Os buffers são reaproveitados.
use std::collections::HashMap;

/// Pixels por tira na convolução 1x1.
const T: usize = 16;
/// Saídas calculadas juntas na convolução 1x1.
const O: usize = 4;

enum Op {
    /// saída = pesos x entrada, ponto a ponto. `w` já arrumado em blocos de `O` saídas.
    Point { w: Vec<f32>, b: Vec<f32> },
    /// convolução comum (só a primeira): vira 1x1 depois de abrir a janela em canais
    Conv { w: Vec<f32>, b: Vec<f32>, win: Win },
    /// uma janela por canal
    Depth { w: Vec<f32>, b: Vec<f32>, win: Win },
    /// dobra o tamanho: 1x1 com 4 saídas, espalhadas num bloco 2x2
    Up2 { w: Vec<f32>, b: Vec<f32> },
    Relu,
    HardSwish,
    Sigmoid,
    /// média de cada canal
    Mean,
    Add,
    /// o segundo pode ser um valor por canal
    Mul,
    /// bilinear para (altura, largura)
    Resize(usize, usize),
}

#[derive(Clone, Copy)]
struct Win {
    k: usize,
    stride: usize,
    /// cima, esquerda, baixo, direita
    pads: [usize; 4],
}

struct Step {
    op: Op,
    a: usize,
    b: Option<usize>,
    out: usize,
    /// valores que ninguém mais lê depois deste passo
    free: Vec<usize>,
}

#[derive(Default)]
struct Val {
    c: usize,
    h: usize,
    w: usize,
    d: Vec<f32>,
}

pub struct Net {
    steps: Vec<Step>,
    input: usize,
    output: usize,
    vals: Vec<Val>,
    /// buffers livres
    pool: Vec<Vec<f32>>,
    tmp: Vec<f32>,
    fast: bool,
}

// ---- leitura do .onnx (protobuf) ----------------------------------------------------------------

struct Pb<'a>(&'a [u8]);

enum F<'a> {
    Int(u64),
    Bytes(&'a [u8]),
}

impl<'a> Pb<'a> {
    fn varint(&mut self) -> Option<u64> {
        let (mut r, mut s) = (0u64, 0u32);
        loop {
            let (&c, rest) = self.0.split_first()?;
            self.0 = rest;
            r |= ((c & 127) as u64).checked_shl(s)?;
            if c < 128 {
                return Some(r);
            }
            s += 7;
        }
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let v = self.0.get(..n)?;
        self.0 = &self.0[n..];
        Some(v)
    }
}

impl<'a> Iterator for Pb<'a> {
    type Item = (u64, F<'a>);
    fn next(&mut self) -> Option<Self::Item> {
        let k = self.varint()?;
        let v = match k & 7 {
            0 => F::Int(self.varint()?),
            1 => F::Bytes(self.take(8)?),
            2 => {
                let n = self.varint()? as usize;
                F::Bytes(self.take(n)?)
            }
            5 => F::Bytes(self.take(4)?),
            _ => return None,
        };
        Some((k >> 3, v))
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn ints(f: &F, out: &mut Vec<i64>) {
    match f {
        F::Int(v) => out.push(*v as i64),
        F::Bytes(b) => {
            let mut p = Pb(b);
            while let Some(v) = p.varint() {
                out.push(v as i64);
            }
        }
    }
}

/// Peso do modelo: dimensões e valores (ou inteiros, nos tamanhos de `Resize`).
#[derive(Default)]
struct Tensor {
    dims: Vec<usize>,
    f: Vec<f32>,
    i: Vec<i64>,
}

fn tensor(b: &[u8]) -> (String, Tensor) {
    let (mut name, mut kind, mut raw) = (String::new(), 0, &b[..0]);
    let (mut dims, mut t) = (vec![], Tensor::default());
    for (k, f) in Pb(b) {
        match (k, &f) {
            (1, _) => ints(&f, &mut dims),
            (2, F::Int(v)) => kind = *v,
            (4, F::Bytes(v)) | (9, F::Bytes(v)) => raw = v,
            (7, _) => ints(&f, &mut t.i),
            (8, F::Bytes(v)) => name = text(v),
            _ => {}
        }
    }
    t.dims = dims.iter().map(|d| *d as usize).collect();
    match kind {
        1 => t.f = raw.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect(),
        7 if t.i.is_empty() => t.i = raw.chunks_exact(8).map(|c| i64::from_le_bytes(c.try_into().unwrap())).collect(),
        _ => {}
    }
    (name, t)
}

#[derive(Default)]
struct Node {
    op: String,
    ins: Vec<String>,
    out: String,
    attrs: HashMap<String, Vec<i64>>,
}

fn node(b: &[u8]) -> Node {
    let mut n = Node::default();
    for (k, f) in Pb(b) {
        match (k, f) {
            (1, F::Bytes(v)) => n.ins.push(text(v)),
            (2, F::Bytes(v)) => n.out = text(v),
            (4, F::Bytes(v)) => n.op = text(v),
            (5, F::Bytes(v)) => {
                let (mut name, mut vals) = (String::new(), vec![]);
                for (k, f) in Pb(v) {
                    match (k, &f) {
                        (1, F::Bytes(s)) => name = text(s),
                        (3, _) | (8, _) => ints(&f, &mut vals),
                        _ => {}
                    }
                }
                n.attrs.insert(name, vals);
            }
            _ => {}
        }
    }
    n
}

/// Pesos [saída][entrada] -> blocos de `O` saídas, entrada por entrada.
fn pack(w: &[f32], co: usize, ci: usize) -> Vec<f32> {
    let mut p = Vec::with_capacity(co * ci);
    for o in (0..co).step_by(O) {
        for i in 0..ci {
            for k in 0..O {
                p.push(w[(o + k) * ci + i]);
            }
        }
    }
    p
}

impl Net {
    pub fn load(model: &[u8]) -> Result<Net, String> {
        let bad = |m: &str| format!("modelo: {m}");
        let graph = Pb(model).find_map(|(k, f)| if let (7, F::Bytes(b)) = (k, f) { Some(b) } else { None }).ok_or_else(|| bad("sem grafo"))?;
        let (mut nodes, mut consts, mut input, mut output) = (vec![], HashMap::new(), None, None);
        let first_name = |b: &[u8]| Pb(b).find_map(|(k, f)| if let (1, F::Bytes(n)) = (k, f) { Some(text(n)) } else { None });
        for (k, f) in Pb(graph) {
            let F::Bytes(b) = f else { continue };
            match k {
                1 => nodes.push(node(b)),
                5 => {
                    let (n, t) = tensor(b);
                    consts.insert(n, t);
                }
                11 => input = first_name(b),
                12 => output = first_name(b),
                _ => {}
            }
        }
        let mut ids: HashMap<String, usize> = HashMap::new();
        let mut id = |n: &str| {
            let next = ids.len();
            *ids.entry(n.to_string()).or_insert(next)
        };
        let input = id(&input.ok_or_else(|| bad("sem entrada"))?);
        let output = id(&output.ok_or_else(|| bad("sem saída"))?);
        // tamanho pedido por cada Resize: vem de um Concat com dois números fixos
        let mut sizes: HashMap<String, (usize, usize)> = HashMap::new();
        let mut steps: Vec<Step> = vec![];
        for n in &nodes {
            let name = |i: usize| n.ins.get(i).map(String::as_str).unwrap_or("");
            let weights = || -> Result<(&Tensor, Vec<f32>), String> {
                let w = consts.get(name(1)).filter(|w| w.dims.len() == 4 && w.f.len() == w.dims.iter().product::<usize>()).ok_or_else(|| bad("pesos"))?;
                Ok((w, consts.get(name(2)).map(|b| b.f.clone()).ok_or_else(|| bad("pesos"))?))
            };
            let attr = |k: &str| n.attrs.get(k).map(Vec::as_slice).unwrap_or(&[]);
            let op = match n.op.as_str() {
                "Shape" | "Slice" => continue,
                "Concat" => {
                    if let Some([h, w]) = consts.get(name(1)).map(|t| t.i.as_slice()) {
                        sizes.insert(n.out.clone(), (*h as usize, *w as usize));
                    }
                    continue;
                }
                "Conv" => {
                    let (w, b) = weights()?;
                    let [co, ci, k, k2] = w.dims[..] else { return Err(bad("pesos")) };
                    let (stride, pads, group) = (attr("strides"), attr("pads"), attr("group").first().copied().unwrap_or(1) as usize);
                    if k != k2 || b.len() != co || attr("dilations").iter().any(|d| *d != 1) || stride.len() != 2 || stride[0] != stride[1] || !(1..=2).contains(&stride[0]) || pads.len() != 4 {
                        return Err(bad("convolução fora do esperado"));
                    }
                    let win = Win { k, stride: stride[0] as usize, pads: [0, 1, 2, 3].map(|i| pads[i] as usize) };
                    if group == co && ci == 1 && group > 1 {
                        if k != 3 && k != 5 {
                            return Err(bad("janela fora do esperado"));
                        }
                        Op::Depth { w: w.f.clone(), b, win }
                    } else if group != 1 || co % O != 0 {
                        return Err(bad("grupos fora do esperado"));
                    } else if k == 1 && win.stride == 1 {
                        Op::Point { w: pack(&w.f, co, ci), b }
                    } else {
                        Op::Conv { w: pack(&w.f, co, ci * k * k), b, win }
                    }
                }
                "ConvTranspose" => {
                    let (w, b) = weights()?;
                    if w.dims[1..] != [1, 2, 2] || attr("strides") != [2, 2] || attr("pads").iter().any(|p| *p != 0) || b.len() != 1 {
                        return Err(bad("ampliação fora do esperado"));
                    }
                    // [entrada][saída 2x2] -> [saída][entrada]
                    let ci = w.dims[0];
                    let t: Vec<f32> = (0..4 * ci).map(|k| w.f[(k % ci) * 4 + k / ci]).collect();
                    Op::Up2 { w: pack(&t, 4, ci), b: vec![b[0]; 4] }
                }
                "Relu" => Op::Relu,
                "HardSwish" => Op::HardSwish,
                "Sigmoid" => Op::Sigmoid,
                "ReduceMean" => Op::Mean,
                "Add" => Op::Add,
                "Mul" => Op::Mul,
                "Resize" => {
                    let (h, w) = *sizes.get(name(3)).ok_or_else(|| bad("tamanho do Resize"))?;
                    Op::Resize(h, w)
                }
                o => return Err(bad(&format!("operação {o} não suportada"))),
            };
            let b = matches!(op, Op::Add | Op::Mul).then(|| id(name(1)));
            steps.push(Step { a: id(name(0)), b, out: id(&n.out), op, free: vec![] });
        }
        let n = ids.len();
        for v in (0..n).filter(|v| *v != output) {
            if let Some(s) = steps.iter_mut().rev().find(|s| s.a == v || s.b == Some(v)) {
                s.free.push(v);
            }
        }
        let fast = std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma");
        Ok(Net { steps, input, output, vals: (0..n).map(|_| Val::default()).collect(), pool: vec![], tmp: vec![], fast })
    }

    /// Entrada CxHxW; devolve a saída (o buffer volta para a rede na próxima chamada).
    pub fn run(&mut self, c: usize, h: usize, w: usize, input: &[f32]) -> Result<&[f32], String> {
        if input.len() != c * h * w {
            return Err("entrada do tamanho errado".into());
        }
        let old = std::mem::take(&mut self.vals[self.output].d);
        self.pool.push(old);
        let mut d = grab(&mut self.pool, input.len());
        d.copy_from_slice(input);
        self.vals[self.input] = Val { c, h, w, d };
        if self.fast {
            // SAFETY: AVX2 e FMA foram detectados em `load`
            unsafe { self.steps_avx2()? };
        } else {
            self.steps_impl::<false>()?;
        }
        Ok(&self.vals[self.output].d)
    }

    #[target_feature(enable = "avx2,fma")]
    unsafe fn steps_avx2(&mut self) -> Result<(), String> {
        self.steps_impl::<true>()
    }

    #[inline(always)]
    fn steps_impl<const A: bool>(&mut self) -> Result<(), String> {
        let Net { steps, vals, pool, tmp, .. } = self;
        for s in steps.iter() {
            let (c, h, w) = (vals[s.a].c, vals[s.a].h, vals[s.a].w);
            let own = s.free.contains(&s.a);
            let out = match &s.op {
                Op::Relu | Op::HardSwish | Op::Sigmoid => {
                    // no lugar, se ninguém mais lê a entrada
                    let mut d = if own {
                        std::mem::take(&mut vals[s.a].d)
                    } else {
                        let mut d = grab(pool, c * h * w);
                        d.copy_from_slice(&vals[s.a].d);
                        d
                    };
                    match s.op {
                        Op::Relu => d.iter_mut().for_each(|v| *v = v.max(0.0)),
                        Op::HardSwish => d.iter_mut().for_each(|v| *v *= (*v * (1.0 / 6.0) + 0.5).clamp(0.0, 1.0)),
                        _ => d.iter_mut().for_each(|v| *v = sigmoid(*v)),
                    }
                    Val { c, h, w, d }
                }
                Op::Add | Op::Mul => {
                    let b = s.b.ok_or("modelo: falta uma entrada")?;
                    let mut d = grab(pool, c * h * w);
                    let (x, y) = (&vals[s.a], &vals[b]);
                    if y.d.len() == x.d.len() {
                        if matches!(s.op, Op::Add) {
                            d.iter_mut().zip(&x.d).zip(&y.d).for_each(|((o, a), b)| *o = a + b);
                        } else {
                            d.iter_mut().zip(&x.d).zip(&y.d).for_each(|((o, a), b)| *o = a * b);
                        }
                    } else if y.d.len() == c && matches!(s.op, Op::Mul) {
                        for ((o, a), k) in d.chunks_exact_mut(h * w).zip(x.d.chunks_exact(h * w)).zip(&y.d) {
                            o.iter_mut().zip(a).for_each(|(o, a)| *o = a * k);
                        }
                    } else {
                        return Err("modelo: tamanhos diferentes".into());
                    }
                    Val { c, h, w, d }
                }
                Op::Mean => {
                    let mut d = grab(pool, c);
                    for (o, p) in d.iter_mut().zip(vals[s.a].d.chunks_exact(h * w)) {
                        *o = sum(p) / (h * w) as f32;
                    }
                    Val { c, h: 1, w: 1, d }
                }
                Op::Point { w: k, b } => {
                    let mut d = grab(pool, b.len() * h * w);
                    if k.len() != c * b.len() {
                        return Err("modelo: canais diferentes".into());
                    }
                    point::<A>(&vals[s.a].d, c, h * w, k, b, &mut d);
                    Val { c: b.len(), h, w, d }
                }
                Op::Conv { w: k, b, win } => {
                    let (oh, ow) = win.out(h, w);
                    let n = c * win.k * win.k;
                    if k.len() != n * b.len() {
                        return Err("modelo: canais diferentes".into());
                    }
                    let mut wide = grab(pool, n * oh * ow);
                    unfold(&vals[s.a].d, h, w, win, oh, ow, &mut wide);
                    let mut d = grab(pool, b.len() * oh * ow);
                    point::<A>(&wide, n, oh * ow, k, b, &mut d);
                    pool.push(wide);
                    Val { c: b.len(), h: oh, w: ow, d }
                }
                Op::Depth { w: k, b, win } => {
                    let (oh, ow) = win.out(h, w);
                    if b.len() != c {
                        return Err("modelo: canais diferentes".into());
                    }
                    let mut d = grab(pool, c * oh * ow);
                    let kk = win.k * win.k;
                    for i in 0..c {
                        let (src, dst) = (&vals[s.a].d[i * h * w..(i + 1) * h * w], &mut d[i * oh * ow..(i + 1) * oh * ow]);
                        let k = &k[i * kk..(i + 1) * kk];
                        if win.k == 3 {
                            depth::<3, A>(src, h, w, win, k, b[i], ow, dst, tmp);
                        } else {
                            depth::<5, A>(src, h, w, win, k, b[i], ow, dst, tmp);
                        }
                    }
                    Val { c, h: oh, w: ow, d }
                }
                Op::Up2 { w: k, b } => {
                    if k.len() != 4 * c {
                        return Err("modelo: canais diferentes".into());
                    }
                    let n = h * w;
                    let mut q = grab(pool, 4 * n);
                    point::<A>(&vals[s.a].d, c, n, k, b, &mut q);
                    let mut d = grab(pool, 4 * n);
                    for y in 0..h {
                        for x in 0..w {
                            for k in 0..4 {
                                d[(2 * y + k / 2) * 2 * w + 2 * x + k % 2] = q[k * n + y * w + x];
                            }
                        }
                    }
                    pool.push(q);
                    Val { c: 1, h: 2 * h, w: 2 * w, d }
                }
                Op::Resize(oh, ow) => {
                    let mut d = grab(pool, c * oh * ow);
                    resize(&vals[s.a].d, h, w, *oh, *ow, &mut d, tmp);
                    Val { c, h: *oh, w: *ow, d }
                }
            };
            for f in &s.free {
                let d = std::mem::take(&mut vals[*f].d);
                if d.capacity() > 0 {
                    pool.push(d);
                }
            }
            vals[s.out] = out;
        }
        Ok(())
    }
}

/// Buffer de `n` valores (conteúdo qualquer): o menor livre em que caiba, senão o maior cresce.
fn grab(pool: &mut Vec<Vec<f32>>, n: usize) -> Vec<f32> {
    let fit = (0..pool.len()).filter(|i| pool[*i].capacity() >= n).min_by_key(|i| pool[*i].capacity());
    let i = fit.or_else(|| (0..pool.len()).max_by_key(|i| pool[*i].capacity()));
    let mut v = i.map(|i| pool.swap_remove(i)).unwrap_or_default();
    if v.capacity() < n {
        // não copia o conteúdo velho
        v = Vec::with_capacity(n);
    }
    v.resize(n, 0.0);
    v
}

#[inline(always)]
fn sum(p: &[f32]) -> f32 {
    let mut acc = [0f32; 8];
    let it = p.chunks_exact(8);
    let rest: f32 = it.remainder().iter().sum();
    for c in it {
        for (a, v) in acc.iter_mut().zip(c) {
            *a += v;
        }
    }
    acc.iter().sum::<f32>() + rest
}

/// 1/(1+e^-x) com e^x por polinômio (erro relativo ~1e-7): sem chamada de função, vai em SIMD.
#[inline(always)]
fn sigmoid(x: f32) -> f32 {
    let x = (-x).clamp(-87.0, 87.0);
    let n = (x * std::f32::consts::LOG2_E + 0.5).floor();
    let r = x - n * 0.693_359_4 - n * -2.121_944_4e-4;
    let p = 1.987_569_1e-4_f32;
    let p = p * r + 1.398_199_9e-3;
    let p = p * r + 8.333_452e-3;
    let p = p * r + 4.166_579_6e-2;
    let p = p * r + 1.666_666_6e-1;
    let p = p * r + 0.5;
    let e = p * r * r + r + 1.0;
    let two_n = f32::from_bits(((n as i32 + 127) << 23) as u32);
    1.0 / (1.0 + e * two_n)
}

impl Win {
    fn out(&self, h: usize, w: usize) -> (usize, usize) {
        let [t, l, b, r] = self.pads;
        ((h + t + b - self.k) / self.stride + 1, (w + l + r - self.k) / self.stride + 1)
    }
}

/// Abre cada posição da janela num canal: a convolução comum vira uma 1x1.
fn unfold(x: &[f32], h: usize, w: usize, win: &Win, oh: usize, ow: usize, out: &mut [f32]) {
    let mut planes = out.chunks_exact_mut(oh * ow);
    for p in x.chunks_exact(h * w) {
        for ky in 0..win.k {
            for kx in 0..win.k {
                let Some(o) = planes.next() else { return };
                for (oy, row) in o.chunks_exact_mut(ow).enumerate() {
                    let y = (oy * win.stride + ky).wrapping_sub(win.pads[0]);
                    for (ox, v) in row.iter_mut().enumerate() {
                        let x = (ox * win.stride + kx).wrapping_sub(win.pads[1]);
                        *v = if y < h && x < w { p[y * w + x] } else { 0.0 };
                    }
                }
            }
        }
    }
}

/// Convolução 1x1: `n` pixels, `ci` canais de entrada, `b.len()` de saída.
#[inline(always)]
fn point<const A: bool>(x: &[f32], ci: usize, n: usize, w: &[f32], b: &[f32], out: &mut [f32]) {
    assert!(x.len() == ci * n && w.len() == ci * b.len() && out.len() == n * b.len() && ci <= 256);
    // a tira fica junta na memória: os canais ficam a uma distância que briga pelo mesmo cache
    let mut strip = [0f32; 256 * T];
    let mut p = 0;
    while p < n {
        let m = T.min(n - p);
        for i in 0..ci {
            strip[i * T..i * T + m].copy_from_slice(&x[i * n + p..i * n + p + m]);
        }
        for (o, (w, b)) in w.chunks_exact(ci * O).zip(b.chunks_exact(O)).enumerate() {
            let mut acc = [[0f32; T]; O];
            if A {
                // SAFETY: A só é verdadeiro com AVX2+FMA; `strip` tem ci*T e `w` tem ci*O valores
                unsafe { kernel_avx2(ci, &strip, w, b, &mut acc) };
            } else {
                for (a, b) in acc.iter_mut().zip(b) {
                    *a = [*b; T];
                }
                for (s, w) in strip.chunks_exact(T).zip(w.chunks_exact(O)) {
                    for (a, k) in acc.iter_mut().zip(w) {
                        for (a, s) in a.iter_mut().zip(s) {
                            *a += s * k;
                        }
                    }
                }
            }
            for (k, a) in acc.iter().enumerate() {
                let i = (o * O + k) * n + p;
                out[i..i + m].copy_from_slice(&a[..m]);
            }
        }
        p += m;
    }
}

#[target_feature(enable = "avx2,fma")]
unsafe fn kernel_avx2(ci: usize, x: &[f32], w: &[f32], b: &[f32], acc: &mut [[f32; T]; O]) {
    use std::arch::x86_64::*;
    debug_assert!(x.len() >= ci * T && w.len() >= ci * O && b.len() >= O);
    let (mut x, mut w) = (x.as_ptr(), w.as_ptr());
    let mut a = [[_mm256_setzero_ps(); 2]; O];
    for (a, b) in a.iter_mut().zip(b) {
        *a = [_mm256_set1_ps(*b); 2];
    }
    for _ in 0..ci {
        let (x0, x1) = (_mm256_loadu_ps(x), _mm256_loadu_ps(x.add(8)));
        for (k, a) in a.iter_mut().enumerate() {
            let k = _mm256_broadcast_ss(&*w.add(k));
            a[0] = _mm256_fmadd_ps(k, x0, a[0]);
            a[1] = _mm256_fmadd_ps(k, x1, a[1]);
        }
        x = x.add(T);
        w = w.add(O);
    }
    for (o, a) in acc.iter_mut().zip(&a) {
        _mm256_storeu_ps(o.as_mut_ptr(), a[0]);
        _mm256_storeu_ps(o.as_mut_ptr().add(8), a[1]);
    }
}

/// Uma janela KxK num canal só. As linhas vão para `tmp` com a borda de zeros; com passo 2, as
/// colunas pares e ímpares são separadas, e a conta vira sempre "K linhas deslocadas".
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn depth<const K: usize, const A: bool>(src: &[f32], h: usize, w: usize, win: &Win, k: &[f32], b: f32, ow: usize, dst: &mut [f32], tmp: &mut Vec<f32>) {
    let [pt, pl, _, _] = win.pads;
    let two = win.stride == 2;
    // folga para as K colunas deslocadas
    let line = ow + K;
    tmp.clear();
    tmp.resize(h * line * win.stride, 0.0);
    for (y, row) in src.chunks_exact(w).enumerate() {
        let t = &mut tmp[y * line * win.stride..(y + 1) * line * win.stride];
        if two {
            let (even, odd) = t.split_at_mut(line);
            for (x, v) in row.iter().enumerate() {
                let p = x + pl;
                let half = if p % 2 == 0 { &mut even[..] } else { &mut odd[..] };
                if let Some(o) = half.get_mut(p / 2) {
                    *o = *v;
                }
            }
        } else {
            let m = w.min(line - pl);
            t[pl..pl + m].copy_from_slice(&row[..m]);
        }
    }
    for (oy, out) in dst.chunks_exact_mut(ow).enumerate() {
        out.fill(b);
        for ky in 0..K {
            let y = (oy * win.stride + ky).wrapping_sub(pt);
            if y >= h {
                continue;
            }
            let t = &tmp[y * line * win.stride..(y + 1) * line * win.stride];
            let rows: [&[f32]; K] = std::array::from_fn(|kx| {
                let at = if two { (kx % 2) * line + kx / 2 } else { kx };
                &t[at..at + ow]
            });
            let k: &[f32; K] = k[ky * K..(ky + 1) * K].try_into().unwrap();
            for x in 0..ow {
                let mut v = out[x];
                for i in 0..K {
                    v = if A { rows[i][x].mul_add(k[i], v) } else { v + rows[i][x] * k[i] };
                }
                out[x] = v;
            }
        }
    }
}

/// Posição e peso de cada saída no eixo (centro do pixel).
///
/// Antes do primeiro pixel o peso fica negativo, como no tract, que fazia esta conta até a 2.3: o ONNX
/// manda repetir a borda, mas mudar isso mudaria a máscara na beirada do quadro.
fn axis(n: usize, on: usize) -> impl Iterator<Item = (usize, usize, f32)> {
    let k = n as f32 / on as f32;
    (0..on).map(move |i| {
        let f = (i as f32 + 0.5) * k - 0.5;
        let a = (f.max(0.0) as usize).min(n - 1);
        (a, (a + 1).min(n - 1), f - a as f32)
    })
}

#[inline(always)]
fn resize(x: &[f32], h: usize, w: usize, oh: usize, ow: usize, out: &mut [f32], tmp: &mut Vec<f32>) {
    let cols: Vec<_> = axis(w, ow).collect();
    let rows: Vec<_> = axis(h, oh).collect();
    tmp.clear();
    tmp.resize(h * ow, 0.0);
    for (p, o) in x.chunks_exact(h * w).zip(out.chunks_exact_mut(oh * ow)) {
        for (row, t) in p.chunks_exact(w).zip(tmp.chunks_exact_mut(ow)) {
            for (v, (a, b, k)) in t.iter_mut().zip(&cols) {
                *v = row[*a] + (row[*b] - row[*a]) * k;
            }
        }
        for (o, (a, b, k)) in o.chunks_exact_mut(ow).zip(&rows) {
            let (ra, rb) = (&tmp[a * ow..(a + 1) * ow], &tmp[b * ow..(b + 1) * ow]);
            for ((o, x), y) in o.iter_mut().zip(ra).zip(rb) {
                *o = x + (y - x) * k;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fx::{MH, MW};
    use tract_onnx::prelude::*;

    const MODEL: &[u8] = include_bytes!("../assets/models/selfie_landscape.onnx");

    /// Entradas bem diferentes: uma "pessoa" que muda de lugar, ruído, degradê, preto e branco.
    fn inputs() -> Vec<Vec<f32>> {
        let mut seed = 0x9E37_79B9u32;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed % 1000) as f32 / 999.0
        };
        let mut v = vec![vec![0.0; 3 * MW * MH], vec![1.0; 3 * MW * MH]];
        v.push((0..3 * MW * MH).map(|_| rnd()).collect());
        v.push((0..3 * MW * MH).map(|i| (i % MW) as f32 / MW as f32).collect());
        for (cx, cy, r) in [(128i32, 60i32, 26i32), (60, 70, 34), (200, 50, 18)] {
            let skin = [0.80f32, 0.60, 0.50];
            let shirt = [0.20f32, 0.25, 0.45];
            v.push(
                (0..3 * MW * MH)
                    .map(|i| {
                        let (c, y, x) = (i / (MW * MH), (i / MW % MH) as i32, (i % MW) as i32);
                        let (dx, dy) = (x - cx, y - cy);
                        let (u, v) = (dx as f32 / r as f32, dy as f32 / r as f32);
                        let oval = |cu: f32, cv: f32, a: f32, b: f32| ((u - cu) / a).powi(2) + ((v - cv) / b).powi(2) < 1.0;
                        let shade = 1.0 - 0.25 * u.clamp(-1.0, 1.0).abs() - 0.1 * v.clamp(-1.0, 1.0);
                        let base = if oval(-0.32, -0.1, 0.13, 0.07) || oval(0.32, -0.1, 0.13, 0.07) {
                            0.08
                        } else if oval(0.0, 0.5, 0.28, 0.07) {
                            [0.60f32, 0.25, 0.25][c]
                        } else if oval(0.0, 0.1, 0.72, 0.95) {
                            skin[c] * shade
                        } else if oval(0.0, -0.25, 0.9, 0.95) {
                            [0.13f32, 0.09, 0.07][c]
                        } else if u.abs() < 0.36 && (0.8..1.45).contains(&v) {
                            skin[c] * 0.75
                        } else if v > 1.2 && u.abs() < 0.5 + 1.6 * (v - 1.2).sqrt().min(1.0) {
                            shirt[c] * (1.0 - 0.15 * u.abs())
                        } else {
                            [0.72f32, 0.70, 0.66][c] - 0.15 * y as f32 / MH as f32
                        };
                        (base + rnd() * 0.03).clamp(0.0, 1.0)
                    })
                    .collect(),
            );
        }
        v
    }

    fn check(fast: bool) {
        let plan = tract_onnx::onnx().model_for_read(&mut std::io::Cursor::new(MODEL)).unwrap().with_input_fact(0, f32::fact([1, 3, MH, MW]).into()).unwrap().into_optimized().unwrap().into_runnable().unwrap();
        let mut net = Net::load(MODEL).unwrap();
        net.fast &= fast;
        let (mut worst, mut person) = (0f32, 0f32);
        for (n, inp) in inputs().into_iter().enumerate() {
            let t = tract_ndarray::Array4::from_shape_vec((1, 3, MH, MW), inp.clone()).unwrap();
            let want = plan.run(tvec!(tract_onnx::prelude::Tensor::from(t).into())).unwrap();
            let want = want[0].to_array_view::<f32>().unwrap();
            let got = net.run(3, MH, MW, &inp).unwrap();
            assert_eq!(got.len(), want.len());
            let d = got.iter().zip(want.iter()).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
            worst = worst.max(d);
            // a máscara usada é de 0 a 255: um quarto de nível, e quase nenhum ponto muda de nível
            assert!(d < 1e-3, "entrada {n}: diferença {d}");
            let level = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as i32;
            let off = got.iter().zip(want.iter()).filter(|(a, b)| level(**a) != level(**b)).count();
            assert!(off * 200 < got.len(), "entrada {n}: {off} pontos em outro nível");
            let lit = got.iter().sum::<f32>() / got.len() as f32;
            println!("entrada {n}: diferença {d:e}, {off} pontos em outro nível, máscara {:.1}% cheia", lit * 100.0);
            person = person.max(lit);
        }
        assert!(person > 0.02, "nenhuma entrada acendeu a máscara: o teste não provaria nada");
        println!("maior diferença contra o tract (rápido={}): {worst:e}; máscara mais cheia {:.0}%", net.fast, person * 100.0);
    }

    #[test]
    fn same_mask_as_tract() {
        check(true);
    }

    #[test]
    fn same_mask_as_tract_without_avx2() {
        check(false);
    }

    #[test]
    fn broken_model_is_an_error() {
        assert!(Net::load(&[]).is_err());
        assert!(Net::load(&MODEL[..MODEL.len() / 2]).is_err());
        let mut net = Net::load(MODEL).unwrap();
        assert!(net.run(3, MH, MW, &[0.0; 10]).is_err());
    }

    /// `cargo test --release -p lumicam nn_speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn nn_speed() {
        let inp = &inputs()[4];
        let plan = tract_onnx::onnx().model_for_read(&mut std::io::Cursor::new(MODEL)).unwrap().with_input_fact(0, f32::fact([1, 3, MH, MW]).into()).unwrap().into_optimized().unwrap().into_runnable().unwrap();
        let time = |f: &mut dyn FnMut()| {
            for _ in 0..10 {
                f();
            }
            let mut v: Vec<f64> = (0..200)
                .map(|_| {
                    let t = std::time::Instant::now();
                    f();
                    t.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            v.sort_by(f64::total_cmp);
            (v[100], v[190])
        };
        let (mut fast, mut slow) = (Net::load(MODEL).unwrap(), Net::load(MODEL).unwrap());
        slow.fast = false;
        for _ in 0..2 {
            let a = time(&mut || {
                let t = tract_ndarray::Array4::from_shape_vec((1, 3, MH, MW), inp.clone()).unwrap();
                std::hint::black_box(plan.run(tvec!(tract_onnx::prelude::Tensor::from(t).into())).unwrap());
            });
            let b = time(&mut || {
                std::hint::black_box(fast.run(3, MH, MW, inp).unwrap());
            });
            let c = time(&mut || {
                std::hint::black_box(slow.run(3, MH, MW, inp).unwrap());
            });
            println!("mediana / 95%: tract {:.2} / {:.2} ms; próprio {:.2} / {:.2} ms; próprio sem AVX2 {:.2} / {:.2} ms", a.0, a.1, b.0, b.1, c.0, c.1);
        }
    }
}
