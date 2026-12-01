//! Desenha o ícone do app (vetorial) e grava:
//!   desktop/assets/icon.ico, desktop/assets/icon.png (256)
//!   android/res/mipmap-*/ic_launcher.png e android/res/drawable-*/ic_stat.png
//! Uso: cargo run -p iconer --release   (a partir da raiz do repositório)
use tiny_skia::*;

fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish().unwrap()
}

fn circle(cx: f32, cy: f32, r: f32) -> Path {
    PathBuilder::from_circle(cx, cy, r).unwrap()
}

fn arc(cx: f32, cy: f32, r: f32, a0: f32, a1: f32) -> Path {
    let mut pb = PathBuilder::new();
    let steps = 32;
    for i in 0..=steps {
        let a = a0 + (a1 - a0) * i as f32 / steps as f32;
        let (x, y) = (cx + r * a.cos(), cy + r * a.sin());
        if i == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
    }
    pb.finish().unwrap()
}

fn solid(r: u8, g: u8, b: u8, a: u8) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(r, g, b, a);
    p.anti_alias = true;
    p
}

/// `silhouette`: só a forma em branco (ícone de notificação do Android).
/// Desenho: anel de lente limão aberto no canto superior direito, com uma faísca na abertura
/// (a luz entrando / "no ar") e uma pupila escura com um reflexo. Ver ICON.md.
fn draw(size: u32, silhouette: bool, full_bleed: bool) -> Pixmap {
    let mut pm = Pixmap::new(size, size).unwrap();
    let s = size as f32;
    let t = Transform::identity();
    let u = |v: f32| v * s;
    // ícones minúsculos precisam de traço proporcionalmente mais grosso para a abertura aparecer
    let small = size <= 24;

    if !silhouette {
        let bg = if full_bleed { rrect(0.0, 0.0, s, s, 0.0) } else { rrect(u(0.03), u(0.03), u(0.94), u(0.94), u(0.24)) };
        let mut p = Paint::default();
        p.anti_alias = true;
        p.shader = LinearGradient::new(
            Point::from_xy(0.0, 0.0),
            Point::from_xy(0.0, s),
            vec![GradientStop::new(0.0, Color::from_rgba8(28, 28, 32, 255)), GradientStop::new(1.0, Color::from_rgba8(14, 14, 16, 255))],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        pm.fill_path(&bg, &p, FillRule::Winding, t, None);
        if !full_bleed && size >= 48 {
            // filete de luz no topo da placa
            let mut edge = Stroke::default();
            edge.width = u(0.008).max(1.0);
            pm.stroke_path(&rrect(u(0.03), u(0.03), u(0.94), u(0.94), u(0.24)), &solid(255, 255, 255, 18), &edge, t, None);
        }
    }

    let k = if full_bleed { 0.72 } else { 1.0 };
    let (cx, cy) = (u(0.5), u(0.5));
    let lime = if silhouette { solid(255, 255, 255, 255) } else { solid(198, 244, 50, 255) };

    // anel aberto: começa logo depois da faísca e dá a volta (ângulos em radianos, 0 = direita, sentido horário)
    let r_ring = u(0.275 * k);
    let mut ring = Stroke::default();
    ring.width = u(if small { 0.13 } else { 0.095 } * k);
    ring.line_cap = LineCap::Round;
    let gap_mid = -std::f32::consts::FRAC_PI_4; // canto superior direito
    let gap = if small { 1.15 } else { 0.98 };
    pm.stroke_path(&arc(cx, cy, r_ring, gap_mid + gap / 2.0, gap_mid + std::f32::consts::TAU - gap / 2.0), &lime, &ring, t, None);

    // faísca na abertura, um pouco para fora do anel
    let (sx, sy) = (cx + r_ring * gap_mid.cos(), cy + r_ring * gap_mid.sin());
    pm.fill_path(&circle(sx, sy, u(if small { 0.068 } else { 0.05 } * k)), &lime, FillRule::Winding, t, None);

    // pupila
    let r_pupil = u(0.145 * k);
    if silhouette {
        pm.fill_path(&circle(cx, cy, r_pupil * 0.62), &lime, FillRule::Winding, t, None);
    } else {
        let mut pp = Paint::default();
        pp.anti_alias = true;
        pp.shader = RadialGradient::new(
            Point::from_xy(cx - r_pupil * 0.3, cy - r_pupil * 0.3),
            Point::from_xy(cx, cy),
            r_pupil,
            vec![GradientStop::new(0.0, Color::from_rgba8(74, 86, 44, 255)), GradientStop::new(0.55, Color::from_rgba8(38, 42, 30, 255)), GradientStop::new(1.0, Color::from_rgba8(24, 26, 22, 255))],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        pm.fill_path(&circle(cx, cy, r_pupil), &pp, FillRule::Winding, t, None);
        if size >= 32 {
            // um único reflexo, como vidro
            pm.fill_path(&circle(cx - r_pupil * 0.36, cy - r_pupil * 0.36, r_pupil * 0.17), &solid(255, 255, 255, 235), FillRule::Winding, t, None);
        }
    }
    pm
}

fn write_ico(path: &str, sizes: &[u32]) {
    let pngs: Vec<Vec<u8>> = sizes.iter().map(|&s| draw(s, false, false).encode_png().unwrap()).collect();
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (s, png) in sizes.iter().zip(&pngs) {
        let b = if *s >= 256 { 0 } else { *s as u8 };
        out.extend_from_slice(&[b, b, 0, 0, 1, 0, 32, 0]);
        out.extend_from_slice(&(png.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for p in &pngs {
        out.extend_from_slice(p);
    }
    std::fs::write(path, out).unwrap();
}

fn main() {
    std::fs::create_dir_all("desktop/assets").unwrap();
    write_ico("desktop/assets/icon.ico", &[16, 20, 24, 32, 40, 48, 64, 128, 256]);
    draw(256, false, false).save_png("desktop/assets/icon.png").unwrap();
    draw(32, false, false).save_png("desktop/assets/tray.png").unwrap();
    for (dir, px) in [("mdpi", 48), ("hdpi", 72), ("xhdpi", 96), ("xxhdpi", 144), ("xxxhdpi", 192)] {
        let d = format!("android/res/mipmap-{dir}");
        std::fs::create_dir_all(&d).unwrap();
        draw(px, false, false).save_png(format!("{d}/ic_launcher.png")).unwrap();
    }
    for (dir, px) in [("mdpi", 24), ("hdpi", 36), ("xhdpi", 48), ("xxhdpi", 72), ("xxxhdpi", 96)] {
        let d = format!("android/res/drawable-{dir}");
        std::fs::create_dir_all(&d).unwrap();
        draw(px, true, false).save_png(format!("{d}/ic_stat.png")).unwrap();
    }
    draw(512, false, false).save_png("tools/icone-preview.png").unwrap();
    println!("ícones gravados");
}
