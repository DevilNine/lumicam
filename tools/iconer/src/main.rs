//! Desenha o ícone do app (vetorial) e grava:
//!   pc/assets/icon.ico, pc/assets/icon.png (256)
//!   android/res/mipmap-*/ic_launcher.png e android/res/drawable-*/ic_stat.png
//! Uso: cargo run -p iconer --release   (a partir da pasta rust/)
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

/// `silhouette`: só a forma em branco (ícone de notificação do Android)
fn draw(size: u32, silhouette: bool, full_bleed: bool) -> Pixmap {
    let mut pm = Pixmap::new(size, size).unwrap();
    let s = size as f32;
    let t = Transform::identity();
    let u = |v: f32| v * s;

    if !silhouette {
        // fundo: grafite quente (mesma família da janela), degradê só de luz, de cima para baixo
        let bg = if full_bleed { rrect(0.0, 0.0, s, s, 0.0) } else { rrect(u(0.04), u(0.04), u(0.92), u(0.92), u(0.22)) };
        let mut p = Paint::default();
        p.anti_alias = true;
        p.shader = LinearGradient::new(
            Point::from_xy(0.0, 0.0),
            Point::from_xy(0.0, s),
            vec![
                GradientStop::new(0.0, Color::from_rgba8(62, 58, 52, 255)),
                GradientStop::new(1.0, Color::from_rgba8(30, 28, 26, 255)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        pm.fill_path(&bg, &p, FillRule::Winding, t, None);
        // brilho suave no topo
        let mut gl = Paint::default();
        gl.anti_alias = true;
        gl.shader = RadialGradient::new(
            Point::from_xy(u(0.3), u(0.15)),
            Point::from_xy(u(0.3), u(0.15)),
            u(0.75),
            vec![
                GradientStop::new(0.0, Color::from_rgba8(255, 255, 255, 22)),
                GradientStop::new(1.0, Color::from_rgba8(255, 255, 255, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        pm.fill_path(&bg, &gl, FillRule::Winding, t, None);
    }

    // proporções da arte dentro do ícone (o ícone adaptativo do Android recorta as bordas)
    let k = if full_bleed { 0.78 } else { 1.0 };
    let off = (1.0 - k) / 2.0;
    let x = |v: f32| u(off + v * k);

    // corpo do celular
    let white = if silhouette { solid(255, 255, 255, 255) } else { solid(242, 239, 234, 255) };
    let body = rrect(x(0.27), x(0.17), u(0.40 * k), u(0.66 * k), u(0.075 * k));
    pm.fill_path(&body, &white, FillRule::Winding, t, None);

    // lente
    let (lx, ly) = (x(0.47), x(0.38));
    if silhouette {
        let mut hole = solid(0, 0, 0, 0);
        hole.blend_mode = BlendMode::Clear;
        pm.fill_path(&circle(lx, ly, u(0.11 * k)), &hole, FillRule::Winding, t, None);
        pm.fill_path(&circle(lx, ly, u(0.06 * k)), &white, FillRule::Winding, t, None);
    } else {
        pm.fill_path(&circle(lx, ly, u(0.125 * k)), &solid(24, 23, 21, 255), FillRule::Winding, t, None);
        let mut ring = Paint::default();
        ring.anti_alias = true;
        ring.shader = LinearGradient::new(
            Point::from_xy(lx - u(0.08), ly - u(0.08)),
            Point::from_xy(lx + u(0.08), ly + u(0.08)),
            vec![
                GradientStop::new(0.0, Color::from_rgba8(96, 150, 245, 255)),
                GradientStop::new(1.0, Color::from_rgba8(47, 111, 235, 255)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        pm.fill_path(&circle(lx, ly, u(0.085 * k)), &ring, FillRule::Winding, t, None);
        pm.fill_path(&circle(lx, ly, u(0.05 * k)), &solid(12, 12, 11, 255), FillRule::Winding, t, None);
        pm.fill_path(&circle(lx - u(0.022 * k), ly - u(0.022 * k), u(0.017 * k)), &solid(255, 255, 255, 220), FillRule::Winding, t, None);
        // ponto "ao vivo"
        pm.fill_path(&circle(x(0.47), x(0.70), u(0.035 * k)), &solid(255, 77, 77, 255), FillRule::Winding, t, None);
    }

    // ondas de transmissão saindo do celular
    let mut stroke = Stroke::default();
    stroke.width = u(0.045 * k);
    stroke.line_cap = LineCap::Round;
    let (cx, cy) = (x(0.62), x(0.30));
    for (i, r) in [0.12f32, 0.21].iter().enumerate() {
        let a = if silhouette { 255 } else { [230u8, 150][i] };
        pm.stroke_path(&arc(cx, cy, u(r * k), -1.35, -0.05), &solid(242, 239, 234, a), &stroke, t, None);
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
    std::fs::create_dir_all("pc/assets").unwrap();
    write_ico("pc/assets/icon.ico", &[16, 20, 24, 32, 40, 48, 64, 128, 256]);
    draw(256, false, false).save_png("pc/assets/icon.png").unwrap();
    draw(32, false, false).save_png("pc/assets/tray.png").unwrap();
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
