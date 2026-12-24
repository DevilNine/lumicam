//! Janela (egui): prévia ao vivo à esquerda, abas de ajustes à direita.
//!
//! Sistema visual (dezembro/2026):
//! * Fonte Geist (texto) e Geist Mono (números que mudam), OFL, embutidas no .exe.
//! * Ícones Phosphor (regular), sempre acompanhando um texto.
//! * Régua de espaço 4/8/12/16/24/32; margem 24; rótulos de ajuste numa coluna de 104.
//! * Grafite neutro; uma cor de ação (limão, a luz de "no ar" de uma câmera); estados em
//!   verde, âmbar e vermelho, sempre com texto junto (a cor nunca é o único sinal).
use crate::audio::AudioMode;
use crate::config::{Mode, PairedDevice};
use crate::core::{Cmd, PairState, Phase, Shared, Status};
use crate::fx::{Bg, CutQuality, Cutout, FxConfig, Preset};
use crate::i18n::{self, num, t, tf};
use crate::net::Found;
use crate::video::{PREVIEW_H, PREVIEW_W};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, ColorImage, CornerRadius, FontData, FontFamily, FontId, Frame, Id, Layout, Margin, Rect, RichText, Sense,
    Stroke, StrokeKind, TextEdit, TextureHandle, TextureOptions, Ui, ViewportCommand,
};
use egui_phosphor::regular as ic;
use lumicam_proto::{CamInfo, LiveCfg};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub const TITLE: &str = "Lumicam";
pub const REPO: &str = "https://github.com/DevilNine/lumicam";

// ---- cor: cada uma com um papel ----------------------------------------------------------------
const BG: Color32 = Color32::from_rgb(12, 12, 14);
const SURFACE: Color32 = Color32::from_rgb(20, 20, 23);
const WELL: Color32 = Color32::from_rgb(8, 8, 10);
const RAISED: Color32 = Color32::from_rgb(32, 32, 37);
const RAISED_HOVER: Color32 = Color32::from_rgb(42, 42, 48);
const LINE: Color32 = Color32::from_rgb(38, 38, 43);
/// botão em cima de RAISED
const LINE_STRONG: Color32 = Color32::from_rgb(56, 56, 63);
const TEXT: Color32 = Color32::from_rgb(237, 237, 239);
/// texto de apoio: 7:1 sobre SURFACE
const DIM: Color32 = Color32::from_rgb(161, 161, 170);
/// a única cor de ação: botão principal, item ligado, trilho do controle, foco
const ACCENT: Color32 = Color32::from_rgb(198, 244, 50);
const ON_ACCENT: Color32 = Color32::from_rgb(12, 12, 14);
const OK: Color32 = Color32::from_rgb(61, 220, 151);
const WARN: Color32 = Color32::from_rgb(245, 184, 65);
const ERR: Color32 = Color32::from_rgb(242, 101, 90);
/// lâmpada de "no ar" (só no selo Ao vivo)
const LIVE: Color32 = Color32::from_rgb(255, 69, 58);

// ---- espaço -------------------------------------------------------------------------------------
const S1: f32 = 4.0;
const S2: f32 = 8.0;
const S3: f32 = 12.0;
const S4: f32 = 16.0;
const S6: f32 = 24.0;
const EDGE: i8 = 24;
const ROW_H: f32 = 32.0;
const LABEL_W: f32 = 104.0;
const PANEL_W: f32 = 392.0;
const CTRL_H: f32 = 32.0;
/// cada opção de "Qual celular usar?"
const CHOICE_H: f32 = 44.0;

// ---- texto: base 14, passo ~1,125 ----------------------------------------------------------------
const T_SMALL: f32 = 12.5;
const T_BODY: f32 = 14.0;
const T_SUB: f32 = 15.5;
const T_TITLE: f32 = 20.0;

fn semi(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semi".into()))
}
fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

/// Thread da interface: é nela que a janela abre, e é ela que `show_window` acorda.
static UI_THREAD: AtomicU32 = AtomicU32::new(0);

/// O que a janela deixa guardado enquanto está fechada: aba, código digitado, tamanho e lugar.
#[derive(Default)]
struct Kept {
    app: Option<App>,
    place: Option<windows_sys::Win32::UI::WindowsAndMessaging::WINDOWPLACEMENT>,
}

/// Cuida da janela até o programa sair. Na bandeja não existe janela: aberta, ela segura dezenas
/// de MB do OpenGL e do driver de vídeo, mesmo sem desenhar nada.
pub fn run(sh: &Arc<Shared>) -> eframe::Result {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId, SetProcessWorkingSetSize};
    use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, PeekMessageW, TranslateMessage, MSG, PM_NOREMOVE};
    // SAFETY: MSG é só números e ponteiros; zerada é um valor válido
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // esta chamada cria a fila de mensagens da thread; sem ela, o aviso de abrir se perderia
    unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };
    UI_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
    let kept = Arc::new(Mutex::new(Kept::default()));
    while !sh.quitting.load(Ordering::SeqCst) {
        if sh.ui_visible.load(Ordering::SeqCst) {
            let r = open(sh, &kept);
            *sh.ctx.lock().unwrap() = None;
            sh.preview.lock().unwrap().1 = Vec::new();
            // o driver do OpenGL não devolve o que reservou (~75 MB na NVIDIA) enquanto o programa
            // vive; isto tira da RAM as páginas paradas, e as que estão em uso voltam sozinhas
            unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
            r?;
        } else if unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
            // sem isto, um aviso do Windows para todas as janelas ficaria esperando esta thread
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    Ok(())
}

/// Abre a janela e só volta quando ela fecha.
fn open(sh: &Arc<Shared>, kept: &Arc<Mutex<Kept>>) -> eframe::Result {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png")).expect("icon.png").to_rgba8();
    let (w, h) = img.dimensions();
    let icon = egui::IconData { rgba: img.into_raw(), width: w, height: h };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_inner_size([1200.0, 740.0])
            .with_min_inner_size([1000.0, 640.0])
            .with_icon(Arc::new(icon)),
        centered: true,
        ..Default::default()
    };
    let (sh, kept) = (sh.clone(), kept.clone());
    eframe::run_native(
        TITLE,
        options,
        Box::new(move |cc| {
            let ctx = &cc.egui_ctx;
            setup_style(ctx);
            let (app, place) = {
                let mut k = kept.lock().unwrap();
                (k.app.take(), k.place)
            };
            if let Some(p) = place {
                restore_place(ctx, p);
            }
            let app = match app {
                Some(mut a) => {
                    a.logo = logo(ctx);
                    a.closing = false;
                    a
                }
                None => App::new(sh.clone(), ctx),
            };
            *sh.ctx.lock().unwrap() = Some(ctx.clone());
            Ok(Box::new(Window { app: Some(app), kept }))
        }),
    )
}

/// A janela aberta. Ao fechar, devolve o estado para a próxima vez.
struct Window {
    app: Option<App>,
    kept: Arc<Mutex<Kept>>,
}

impl eframe::App for Window {
    fn clear_color(&self, _v: &egui::Visuals) -> [f32; 4] {
        [BG.r() as f32 / 255.0, BG.g() as f32 / 255.0, BG.b() as f32 / 255.0, 1.0]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(a) = &mut self.app {
            a.update(ctx);
            if !a.sh.ui_visible.load(Ordering::Relaxed) {
                self.kept.lock().unwrap().place = place();
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if let Some(mut a) = self.app.take() {
            // a textura é da janela que fechou
            a.tex = None;
            a.tex_seq = 0;
            self.kept.lock().unwrap().app = Some(a);
        }
    }
}

fn place() -> Option<windows_sys::Win32::UI::WindowsAndMessaging::WINDOWPLACEMENT> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, WINDOWPLACEMENT};
    // SAFETY: WINDOWPLACEMENT é só números; `length` é preenchido antes do uso
    let mut p: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
    p.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    (unsafe { GetWindowPlacement(own_window(), &mut p) } != 0).then_some(p)
}

/// Mesmo lugar e tamanho de antes. Se o monitor saiu, o próprio Windows traz a janela para a tela.
fn restore_place(ctx: &egui::Context, mut p: windows_sys::Win32::UI::WindowsAndMessaging::WINDOWPLACEMENT) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPlacement, SW_HIDE, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, WPF_RESTORETOMAXIMIZED};
    let max = p.showCmd == SW_SHOWMAXIMIZED as u32 || (p.showCmd == SW_SHOWMINIMIZED as u32 && p.flags & WPF_RESTORETOMAXIMIZED != 0);
    // o eframe mostra a janela depois do primeiro quadro
    p.showCmd = SW_HIDE as u32;
    p.flags = 0;
    unsafe { SetWindowPlacement(own_window(), &p) };
    if max {
        ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
    }
}

fn logo(ctx: &egui::Context) -> TextureHandle {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png")).expect("icon").to_rgba8();
    let (w, h) = img.dimensions();
    ctx.load_texture("logo", ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &img.into_raw()), TextureOptions::LINEAR)
}

fn setup_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut fonts = egui::FontDefinitions::default();
    let font = |b: &'static [u8]| Arc::new(FontData::from_static(b));
    fonts.font_data.insert("geist".into(), font(include_bytes!("../assets/fonts/Geist-400.ttf")));
    fonts.font_data.insert("geist-semi".into(), font(include_bytes!("../assets/fonts/Geist-600.ttf")));
    fonts.font_data.insert("geist-mono".into(), font(include_bytes!("../assets/fonts/GeistMono-500.ttf")));
    fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "geist".into());
    fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "geist-mono".into());
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    // ícones também na fonte mono (selos com número + ícone)
    let ph = fonts.families.get(&FontFamily::Proportional).and_then(|f| f.iter().find(|n| n.contains("phosphor")).cloned());
    if let Some(ph) = ph {
        fonts.families.entry(FontFamily::Monospace).or_default().push(ph);
    }
    let mut semi_fam = vec!["geist-semi".to_string()];
    semi_fam.extend(fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(FontFamily::Name("semi".into()), semi_fam);
    ctx.set_fonts(fonts);

    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.window_stroke = Stroke::new(1.0_f32, LINE);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(10);
    v.extreme_bg_color = WELL;
    v.faint_bg_color = SURFACE;
    // a seleção pinta a trilha dos controles deslizantes: cor de ação cheia, texto escuro por cima
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0_f32, ON_ACCENT);
    v.slider_trailing_fill = true;
    v.hyperlink_color = ACCENT;
    v.text_cursor.stroke = Stroke::new(2.0_f32, ACCENT);
    v.popup_shadow = egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(140) };
    let r = CornerRadius::same(8);
    for (wv, fill) in [
        (&mut v.widgets.noninteractive, SURFACE),
        (&mut v.widgets.inactive, RAISED),
        (&mut v.widgets.hovered, RAISED_HOVER),
        (&mut v.widgets.active, Color32::from_rgb(52, 52, 58)),
        (&mut v.widgets.open, RAISED_HOVER),
    ] {
        wv.bg_fill = fill;
        wv.weak_bg_fill = fill;
        wv.corner_radius = r;
        wv.fg_stroke = Stroke::new(1.0_f32, TEXT);
        wv.expansion = 0.0;
        wv.bg_stroke = Stroke::NONE;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, LINE);
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = vec2(S2, S2);
        s.spacing.button_padding = vec2(S3, 6.0);
        s.spacing.interact_size.y = 28.0;
        s.spacing.slider_rail_height = 4.0;
        s.spacing.combo_width = 220.0;
        s.visuals.handle_shape = egui::style::HandleShape::Circle;
        use egui::TextStyle::*;
        s.text_styles.insert(Body, FontId::proportional(T_BODY));
        s.text_styles.insert(Button, FontId::proportional(T_BODY));
        s.text_styles.insert(Small, FontId::proportional(T_SMALL));
        s.text_styles.insert(Heading, semi(T_TITLE));
        s.text_styles.insert(Monospace, mono(13.0));
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Camera,
    Effects,
    Sound,
    Phone,
    App,
}

struct App {
    sh: Arc<Shared>,
    /// o próprio programa mandou fechar esta janela (não foi o X)
    closing: bool,
    tex: Option<TextureHandle>,
    logo: TextureHandle,
    tex_seq: u64,
    tab: Tab,
    pair_open: bool,
    /// ID do celular cujo "Esquecer" está pedindo confirmação
    forget_confirm: Option<String>,
    /// a janela "Nova atualização" está aberta (fica aberta durante o download)
    upd_modal: bool,
    code: String,
    bitrate_mbps: f32,
    outputs: Vec<(String, String)>,
    installing: Arc<AtomicBool>,
    install_msg: Arc<Mutex<String>>,
    cam_installed: Option<bool>,
    was_installing: bool,
    /// janela "Apps pesados" aberta e os apps marcados nela (começam todos desmarcados)
    hv_open: bool,
    hv_sel: std::collections::HashSet<String>,
}

impl App {
    fn new(sh: Arc<Shared>, ctx: &egui::Context) -> App {
        let c = sh.cfg();
        let pair_open = c.device.is_none() && c.mode == Mode::Wifi;
        if pair_open {
            sh.send(Cmd::Scan);
        }
        App {
            bitrate_mbps: c.bitrate as f32 / 1e6,
            tab: if pair_open { Tab::Phone } else { Tab::Camera },
            sh,
            closing: false,
            tex: None,
            logo: logo(ctx),
            tex_seq: 0,
            pair_open,
            forget_confirm: None,
            upd_modal: false,
            code: String::new(),
            outputs: Vec::new(),
            installing: Arc::new(AtomicBool::new(false)),
            install_msg: Arc::new(Mutex::new(String::new())),
            cam_installed: Some(crate::vcam::installed()),
            was_installing: false,
            hv_open: false,
            hv_sel: Default::default(),
        }
    }
}

// ---- peças ------------------------------------------------------------------------------------

/// Título de seção: 24 acima (a não ser no topo), 8 até o conteúdo.
fn section(ui: &mut Ui, first: bool, icon: &str, title: &str) {
    if !first {
        ui.add_space(S6 - S2);
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = S2;
        ui.label(RichText::new(icon).size(16.0).color(DIM));
        ui.label(RichText::new(title).font(semi(T_SUB)).color(TEXT));
    });
    ui.add_space(S1);
}

fn hint(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(T_SMALL).color(DIM)).wrap());
}

fn row<R>(ui: &mut Ui, label: &str, tip: Option<&str>, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        let (r, resp) = ui.allocate_exact_size(vec2(LABEL_W, ROW_H), Sense::hover());
        ui.painter().text(r.left_center(), Align2::LEFT_CENTER, label, FontId::proportional(T_BODY), TEXT);
        if let Some(t) = tip {
            resp.on_hover_text(t);
        }
        add(ui)
    })
    .inner
}

fn slider_row(ui: &mut Ui, label: &str, tip: Option<&str>, value: String, slider: egui::Slider) -> egui::Response {
    row(ui, label, tip, |ui| {
        const VALUE_W: f32 = 64.0;
        ui.spacing_mut().slider_width = (ui.available_width() - VALUE_W - S2).max(60.0);
        let r = ui.add(slider.show_value(false));
        let (vr, _) = ui.allocate_exact_size(vec2(VALUE_W, ROW_H), Sense::hover());
        ui.painter().text(vr.right_center(), Align2::RIGHT_CENTER, value, mono(13.0), TEXT);
        r
    })
}

fn toggle(ui: &mut Ui, on: &mut bool) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(40.0, 22.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, *on, ""));
    let k = ui.ctx().animate_bool_with_time(resp.id, *on, 0.15);
    let p = ui.painter();
    let off = if resp.hovered() { RAISED_HOVER } else { RAISED };
    p.rect_filled(rect, 11.0, lerp(off, ACCENT, k));
    let x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), k);
    p.circle_filled(pos2(x, rect.center().y), 8.0, lerp(TEXT, ON_ACCENT, k));
    if resp.has_focus() {
        p.rect_stroke(rect.expand(3.0), 14.0, Stroke::new(2.0_f32, ACCENT), StrokeKind::Outside);
    }
    resp
}

fn toggle_row(ui: &mut Ui, label: &str, tip: Option<&str>, on: &mut bool) -> bool {
    row(ui, label, tip, |ui| ui.with_layout(Layout::right_to_left(Align::Center), |ui| toggle(ui, on).changed()).inner)
}

/// Largura de cada opção do seletor e quantas cabem por linha: todas iguais numa linha só; se uma
/// não couber na parte dela, cada uma com o seu tamanho; se nem assim, grade de colunas iguais.
fn segments(avail: f32, gap: f32, need: &[f32]) -> (usize, Vec<f32>) {
    let n = need.len().max(1);
    let widest = need.iter().copied().fold(0.0, f32::max);
    let equal = |cols: usize| (avail - gap * (cols - 1) as f32) / cols as f32;
    let spare = avail - gap * (n - 1) as f32 - need.iter().sum::<f32>();
    if equal(n) < widest && spare >= 0.0 {
        return (n, need.iter().map(|w| w + spare / n as f32).collect());
    }
    let fit = (1..=n).rev().find(|&c| equal(c) >= widest).unwrap_or(1);
    // mesma quantidade de linhas, mais cheias por igual: 5 opções ficam 3 + 2, não 4 + 1
    let cols = n.div_ceil(n.div_ceil(fit));
    (cols, vec![equal(cols); n])
}

/// Seletor lado a lado. Raio do trilho (10) = raio do item (7) + respiro (3).
fn segmented<T: PartialEq + Clone>(ui: &mut Ui, tag: &str, value: &mut T, opts: &[(T, String)]) -> bool {
    const GAP: f32 = 2.0;
    const PAD: f32 = 4.0;
    let mut changed = false;
    Frame::new().fill(WELL).corner_radius(10).inner_margin(Margin::same(3)).show(ui, |ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(GAP, 0.0);
            ui.spacing_mut().button_padding.x = PAD;
            // medida com a letra da opção escolhida, a mais larga: escolher outra não muda nada de lugar
            let need: Vec<f32> = ui.fonts(|f| opts.iter().map(|(_, l)| f.layout_no_wrap(l.clone(), semi(T_BODY), TEXT).size().x.ceil() + 2.0 * PAD).collect());
            let (cols, widths) = segments(ui.available_width(), GAP, &need);
            for (line, chunk) in opts.chunks(cols).enumerate() {
                ui.horizontal(|ui| {
                    for (c, (v, label)) in chunk.iter().enumerate() {
                        let i = line * cols + c;
                        let sel = value == v;
                        let k = ui.ctx().animate_bool_with_time(Id::new((tag, i)), sel, 0.12);
                        let txt = RichText::new(label).color(lerp(DIM, TEXT, k));
                        let b = Button::new(if sel { txt.font(semi(T_BODY)) } else { txt })
                            .fill(lerp(Color32::TRANSPARENT, RAISED_HOVER, k))
                            .stroke(Stroke::NONE)
                            .corner_radius(7)
                            .min_size(vec2(widths[i], 26.0));
                        if ui.add(b).clicked() && !sel {
                            *value = v.clone();
                            changed = true;
                        }
                    }
                });
            }
        });
    });
    changed
}

fn primary(text: String) -> Button<'static> {
    Button::new(RichText::new(text).color(ON_ACCENT).font(semi(T_BODY))).fill(ACCENT).corner_radius(8).min_size(vec2(0.0, 36.0))
}
fn secondary(text: String) -> Button<'static> {
    Button::new(RichText::new(text).color(TEXT)).fill(RAISED).corner_radius(8).min_size(vec2(0.0, CTRL_H))
}
fn quiet(text: String) -> Button<'static> {
    Button::new(RichText::new(text).color(TEXT)).fill(Color32::TRANSPARENT).stroke(Stroke::new(1.0_f32, LINE)).corner_radius(8).min_size(vec2(0.0, CTRL_H))
}
fn danger(text: String) -> Button<'static> {
    Button::new(RichText::new(text).color(ERR)).fill(Color32::TRANSPARENT).corner_radius(8).min_size(vec2(0.0, CTRL_H))
}
/// Opção de "Qual celular usar?": nome em destaque e uma nota (último usado ou IP) ao lado.
fn phone_button(name: &str, note: &str) -> Button<'static> {
    let mut job = egui::text::LayoutJob::default();
    let fmt = |font: FontId, color: Color32| egui::TextFormat { font_id: font, color, valign: Align::Center, ..Default::default() };
    // nome comprido não pode empurrar a nota para fora do botão
    let short: String = if name.chars().count() > 24 { name.chars().take(23).chain(std::iter::once('…')).collect() } else { name.into() };
    job.append(&short, 0.0, fmt(semi(T_BODY), TEXT));
    job.append(note, S3, fmt(FontId::proportional(T_SMALL), DIM));
    Button::new(job).fill(RAISED).corner_radius(8)
}
fn with_icon(icon: &str, text: &str) -> String {
    format!("{icon}  {text}")
}

fn phase_style(s: &Status) -> (Color32, &'static str) {
    match s.phase {
        Phase::Streaming => (LIVE, t("phase.streaming")),
        Phase::Connected => (OK, t("phase.connected")),
        Phase::Paused => (DIM, t("phase.paused")),
        Phase::NotPaired => (DIM, t("phase.not_paired")),
        Phase::Retrying => (WARN, t("phase.retrying")),
        Phase::Searching => (WARN, t("phase.searching")),
        Phase::Choosing => (WARN, t("phase.choosing")),
        Phase::Connecting => (WARN, t("phase.connecting")),
        Phase::Starting => (WARN, t("phase.starting")),
        Phase::Stopped => (DIM, t("phase.stopped")),
    }
}

fn busy(s: &Status) -> bool {
    matches!(s.phase, Phase::Connecting | Phase::Searching | Phase::Retrying | Phase::Starting)
}

pub fn camera_label(cams: &[CamInfo], c: &CamInfo) -> String {
    let same: Vec<&CamInfo> = cams.iter().filter(|x| x.facing == c.facing).collect();
    let base = match c.facing.as_str() {
        "back" => t("cam.back"),
        "front" => t("cam.front"),
        _ => t("cam.external"),
    };
    match same.iter().position(|x| x.id == c.id) {
        Some(0) | None => base.to_string(),
        Some(i) => format!("{base} {}", i + 1),
    }
}

fn default_cams() -> Vec<CamInfo> {
    vec![CamInfo { id: "0".into(), facing: "back".into(), ..Default::default() }, CamInfo { id: "1".into(), facing: "front".into(), ..Default::default() }]
}

/// Alterna entre a primeira câmera frontal e a primeira traseira.
pub fn swap_camera(sh: &Arc<Shared>) {
    let st = sh.status();
    let cur = sh.cfg().camera;
    let cams = if st.cameras.is_empty() { default_cams() } else { st.cameras };
    let cur_facing = cams.iter().find(|c| c.id == cur).map(|c| c.facing.clone()).unwrap_or_else(|| "back".into());
    let want = if cur_facing == "front" { "back" } else { "front" };
    if let Some(n) = cams.iter().find(|c| c.facing == want) {
        let id = n.id.clone();
        sh.update_cfg(|c| {
            c.camera = id;
            c.zoom = 1.0;
        });
        sh.send(Cmd::Restart);
    }
}

/// A janela principal deste processo. Procura pelo título só entre as janelas do próprio
/// processo: uma pasta do Explorer chamada "Lumicam" tem o mesmo título.
fn own_window() -> windows_sys::Win32::Foundation::HWND {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, GetWindowThreadProcessId};
    unsafe extern "system" fn each(h: HWND, out: LPARAM) -> i32 {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, &mut pid);
        if pid != std::process::id() {
            return 1;
        }
        let mut buf = [0u16; 64];
        let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
        if String::from_utf16_lossy(&buf[..n]) == TITLE {
            *(out as *mut HWND) = h;
            return 0;
        }
        1
    }
    let mut found: HWND = std::ptr::null_mut();
    unsafe {
        EnumWindows(Some(each), &mut found as *mut HWND as LPARAM);
    }
    found
}

pub fn show_window(sh: &Arc<Shared>) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_NULL};
    sh.set_visible(true);
    if let Some(c) = sh.window() {
        // já aberta: restaura e dá o foco pelo egui (o winit guarda se ela está minimizada; mexer
        // direto pelo Windows deixava esse estado errado e a janela voltava a minimizar)
        c.send_viewport_cmd(ViewportCommand::Minimized(false));
        c.send_viewport_cmd(ViewportCommand::Focus);
        c.request_repaint();
    }
    // fechada: acorda a thread da interface, que abre
    unsafe { PostThreadMessageW(UI_THREAD.load(Ordering::SeqCst), WM_NULL, 0, 0) };
}

fn timecode(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

impl App {
    fn update(&mut self, ctx: &egui::Context) {
        // o X fecha a janela, não o programa: ele continua na bandeja
        if ctx.input(|i| i.viewport().close_requested()) {
            // se mandaram mostrar de novo enquanto ela fechava, `run` abre outra em seguida
            if !self.closing {
                self.sh.ui_visible.store(false, Ordering::Relaxed);
            }
            return;
        }
        let visible = self.sh.ui_visible.load(Ordering::Relaxed);
        if !visible {
            self.closing = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
            ctx.request_repaint();
            return;
        }
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let shown = visible && !minimized;
        if shown {
            self.sh.ui_seen();
        }
        let st = self.sh.status();
        {
            let p = self.sh.preview.lock().unwrap();
            if p.0 != self.tex_seq && p.1.len() == PREVIEW_W * PREVIEW_H * 4 {
                let img = ColorImage::from_rgba_unmultiplied([PREVIEW_W, PREVIEW_H], &p.1);
                match &mut self.tex {
                    Some(t) => t.set(img, TextureOptions::LINEAR),
                    None => self.tex = Some(ctx.load_texture("preview", img, TextureOptions::LINEAR)),
                }
                self.tex_seq = p.0;
            }
        }

        egui::TopBottomPanel::top("topo")
            .exact_height(56.0)
            .frame(Frame::new().fill(SURFACE).inner_margin(Margin::symmetric(EDGE, 0)).stroke(Stroke::new(1.0_f32, LINE)))
            .show(ctx, |ui| self.header(ui, &st));

        if let Some(f) = &st.offer {
            egui::TopBottomPanel::top("outro-celular")
                .exact_height(48.0)
                .frame(Frame::new().fill(RAISED).inner_margin(Margin::symmetric(EDGE, 0)).stroke(Stroke::new(1.0_f32, LINE)))
                .show(ctx, |ui| self.other_phone(ui, f));
        }

        egui::SidePanel::right("ajustes")
            .exact_width(PANEL_W)
            .resizable(false)
            .frame(Frame::new().fill(SURFACE).inner_margin(Margin::ZERO).stroke(Stroke::new(1.0_f32, LINE)))
            .show(ctx, |ui| {
                self.tabs(ui);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    Frame::new().inner_margin(Margin { left: EDGE, right: EDGE, top: 20, bottom: EDGE }).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        match self.tab {
                            Tab::Camera => self.tab_camera(ui, &st),
                            Tab::Effects => self.tab_effects(ui),
                            Tab::Sound => self.tab_sound(ui, &st),
                            Tab::Phone => self.tab_phone(ui, &st),
                            Tab::App => self.tab_app(ui, &st),
                        }
                    });
                });
            });

        egui::CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(Margin::same(EDGE))).show(ctx, |ui| {
            self.preview(ui, &st);
            ui.add_space(S4);
            self.telemetry(ui, &st);
            ui.add_space(S4);
            self.actions(ui, &st);
        });

        if shown {
            self.update_modal(ctx);
            if !self.upd_modal {
                self.heavy_modal(ctx);
            }
        }

        let anim = matches!(st.phase, Phase::Streaming | Phase::Connected) || busy(&st) || st.scanning || self.tab == Tab::Sound;
        // escondida ou minimizada: nada agendado (ao restaurar, o Windows manda pintar de novo)
        if shown {
            ctx.request_repaint_after(std::time::Duration::from_millis(if anim { 50 } else { 300 }));
        }
    }
}

impl App {
    fn header(&mut self, ui: &mut Ui, st: &Status) {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = S3;
            ui.add(egui::Image::new((self.logo.id(), vec2(24.0, 24.0))));
            let name = crate::config::profile().map(|p| format!("Lumicam ({p})")).unwrap_or_else(|| "Lumicam".into());
            ui.label(RichText::new(name).font(semi(16.0)).color(TEXT));
            if !st.device_name.is_empty() {
                let (r, _) = ui.allocate_exact_size(vec2(1.0, 20.0), Sense::hover());
                ui.painter().vline(r.center().x, r.y_range(), Stroke::new(1.0_f32, LINE));
                let dev = if st.device_ip.is_empty() { st.device_name.clone() } else { format!("{}  ·  {}", st.device_name, st.device_ip) };
                ui.label(RichText::new(format!("{}  {dev}", ic::DEVICE_MOBILE)).size(T_SMALL).color(DIM));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (color, text) = phase_style(st);
                Frame::new().fill(color.gamma_multiply(0.14)).corner_radius(14).inner_margin(Margin::symmetric(12, 5)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = S2;
                        let (r, _) = ui.allocate_exact_size(vec2(8.0, 18.0), Sense::hover());
                        let a = if busy(st) || st.phase == Phase::Streaming { 0.55 + 0.45 * (ui.input(|i| i.time) as f32 * 2.5).sin().abs() } else { 1.0 };
                        ui.painter().circle_filled(r.center(), 4.0, color.gamma_multiply(a));
                        ui.label(RichText::new(text).font(semi(13.0)).color(if st.phase == Phase::Streaming { TEXT } else { color }));
                    });
                });
                if self.sh.cfg().audio_enabled && self.sh.audio.running.load(Ordering::Relaxed) {
                    ui.label(RichText::new(ic::SPEAKER_HIGH).size(16.0).color(DIM)).on_hover_text(t("snd.title"));
                }
            });
        });
    }

    /// Aviso: outro celular pareado abriu o app. Não interrompe a imagem.
    fn other_phone(&mut self, ui: &mut Ui, f: &Found) {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.add(quiet(t("ph.keep_current").into())).clicked() {
                self.sh.send(Cmd::KeepCurrent);
            }
            // sobre RAISED, o botão secundário comum sumiria
            if ui.add(secondary(with_icon(ic::ARROWS_LEFT_RIGHT, t("ph.switch"))).fill(LINE_STRONG)).clicked() {
                self.sh.send(Cmd::Choose(f.ann.id.clone()));
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.label(RichText::new(ic::DEVICE_MOBILE).size(16.0).color(DIM));
                ui.add(egui::Label::new(RichText::new(tf("ph.also_open", &[&f.ann.name])).color(TEXT)).truncate());
            });
        });
    }

    fn tabs(&mut self, ui: &mut Ui) {
        let tabs = [
            (Tab::Camera, ic::CAMERA, t("tab.camera")),
            (Tab::Effects, ic::SPARKLE, t("tab.effects")),
            (Tab::Sound, ic::SPEAKER_HIGH, t("tab.sound")),
            (Tab::Phone, ic::DEVICE_MOBILE, t("tab.phone")),
            (Tab::App, ic::GEAR_SIX, t("tab.app")),
        ];
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 64.0), Sense::hover());
        let p = ui.painter_at(rect);
        p.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0_f32, LINE));
        let inner = rect.shrink2(vec2(S3, S2));
        let w = inner.width() / tabs.len() as f32;
        for (i, (tab, icon, label)) in tabs.into_iter().enumerate() {
            let r = Rect::from_min_size(pos2(inner.left() + w * i as f32, inner.top()), vec2(w, inner.height())).shrink2(vec2(2.0, 0.0));
            let resp = ui.interact(r, Id::new(("tab", i)), Sense::click());
            let sel = self.tab == tab;
            let k = ui.ctx().animate_bool_with_time(Id::new(("tab-k", i)), sel, 0.12);
            let fill = if sel { RAISED } else if resp.hovered() { RAISED.gamma_multiply(0.5) } else { Color32::TRANSPARENT };
            p.rect_filled(r, 8.0, fill);
            let col = lerp(DIM, TEXT, k);
            p.text(pos2(r.center().x, r.top() + 15.0), Align2::CENTER_CENTER, icon, FontId::proportional(18.0), if sel { ACCENT } else { col });
            p.text(pos2(r.center().x, r.bottom() - 11.0), Align2::CENTER_CENTER, label, if sel { semi(12.0) } else { FontId::proportional(12.0) }, col);
            if resp.clicked() {
                self.tab = tab;
                if tab == Tab::Sound {
                    self.outputs = crate::audio::outputs();
                }
                if tab == Tab::App {
                    self.cam_installed = Some(crate::vcam::installed());
                }
            }
            resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        }
    }

    /// A ação que destrava o estado atual (no meio do visor quando não está no ar).
    fn main_action(&self, st: &Status) -> Option<(String, Cmd)> {
        let cfg = self.sh.cfg();
        if cfg.device.is_none() && cfg.mode == Mode::Wifi {
            Some((with_icon(ic::LINK, t("pair.phone")), Cmd::Scan))
        } else if !cfg.enabled {
            Some((with_icon(ic::CAMERA, t("act.turn_on")), Cmd::Enable(true)))
        } else if matches!(st.phase, Phase::Retrying | Phase::Searching | Phase::Stopped) {
            Some((with_icon(ic::ARROWS_CLOCKWISE, t("act.reconnect")), Cmd::Reconnect))
        } else {
            None
        }
    }

    fn preview(&mut self, ui: &mut Ui, st: &Status) {
        let full_w = ui.available_width();
        let h = (full_w * 9.0 / 16.0).min(ui.available_height() - 64.0 - 40.0 - 2.0 * S4).max(200.0);
        let w = h * 16.0 / 9.0;
        let (alloc, _) = ui.allocate_exact_size(vec2(full_w, h), Sense::hover());
        let rect = Rect::from_center_size(alloc.center(), vec2(w, h));
        let p = ui.painter_at(rect.expand(2.0));
        let radius = 14.0;
        p.rect_filled(rect, radius, WELL);
        let streaming = st.phase == Phase::Streaming;
        let show = ui.ctx().animate_bool_with_time(Id::new("prev-fade"), streaming && self.tex.is_some(), 0.25);
        if let Some(tx) = &self.tex {
            if show > 0.0 {
                egui::Image::new((tx.id(), rect.size())).corner_radius(radius as u8).tint(Color32::from_white_alpha((255.0 * show) as u8)).paint_at(ui, rect);
            }
        }
        // contorno de 1px em branco translúcido: a imagem não "suja" na borda
        p.rect_stroke(rect, radius, Stroke::new(1.0_f32, Color32::from_white_alpha(24)), StrokeKind::Inside);

        if streaming {
            let r = rect.shrink(S4);
            let secs = st.streaming_since.map(|t| t.elapsed().as_secs()).unwrap_or(0);
            let g1 = ui.fonts(|f| f.layout_no_wrap(t("phase.streaming").into(), semi(12.5), TEXT));
            let g2 = ui.fonts(|f| f.layout_no_wrap(timecode(secs), mono(12.0), TEXT.gamma_multiply(0.85)));
            let (w1, w2) = (g1.size().x, g2.size().x);
            let tag = Rect::from_min_size(r.min, vec2(S3 + 8.0 + S2 + w1 + S2 + w2 + S3, 26.0));
            p.rect_filled(tag, 13.0, Color32::from_black_alpha(170));
            let pulse = 0.55 + 0.45 * (ui.input(|i| i.time) as f32 * 2.0).sin().abs();
            p.circle_filled(pos2(tag.min.x + S3 + 4.0, tag.center().y), 4.0, LIVE.gamma_multiply(pulse));
            let x1 = tag.min.x + S3 + 8.0 + S2;
            p.galley(pos2(x1, tag.center().y - g1.size().y / 2.0), g1, TEXT);
            p.galley(pos2(x1 + w1 + S2, tag.center().y - g2.size().y / 2.0), g2, TEXT);
            let src = self.sh.src_size.load(Ordering::Relaxed);
            let mut chips: Vec<String> = Vec::new();
            if src != 0 {
                chips.push(format!("{}×{}", src >> 32, src & 0xFFFF_FFFF));
            }
            if self.sh.cfg().fx.active() {
                chips.push(format!("{} FX", ic::SPARKLE));
            }
            let mut x = r.right();
            for c in chips {
                let g = ui.fonts(|f| f.layout_no_wrap(c, mono(12.0), TEXT));
                let b = Rect::from_min_size(pos2(x - g.size().x - 2.0 * S3, r.top()), vec2(g.size().x + 2.0 * S3, 26.0));
                p.rect_filled(b, 13.0, Color32::from_black_alpha(170));
                p.galley(b.center() - g.size() / 2.0, g, TEXT);
                x = b.left() - S2;
            }
            return;
        }

        // fora do ar: ícone do estado, título, mensagem e a ação que resolve
        let c = rect.center();
        let (color, title) = phase_style(st);
        let action = self.main_action(st);
        let icon = match st.phase {
            Phase::NotPaired | Phase::Choosing => ic::DEVICE_MOBILE,
            Phase::Paused => ic::PAUSE,
            Phase::Connected => ic::SPEAKER_HIGH,
            Phase::Retrying => ic::WIFI_SLASH,
            _ => ic::CAMERA,
        };
        let mut msg = st.msg.clone();
        if let (Phase::Retrying, Some(at)) = (st.phase, st.retry_at) {
            let left = at.saturating_duration_since(std::time::Instant::now()).as_secs_f32();
            if left > 0.1 {
                msg = format!("{msg}\n{}", tf("msg.retry_in", &[&format!("{left:.0}")]));
            }
        }
        let mut job = egui::text::LayoutJob::simple(msg, FontId::proportional(T_BODY), DIM, (w - 96.0).clamp(160.0, 460.0));
        job.halign = Align::Center;
        let galley = ui.fonts(|f| f.layout_job(job));
        let gh = galley.size().y;
        // quatro cabem no visor da menor janela; com mais, os outros ficam na aba Celular
        let choices = if st.phase == Phase::Choosing { &st.choices[..st.choices.len().min(4)] } else { &[] };
        let choices_h = if choices.is_empty() { 0.0 } else { S6 + choices.len() as f32 * (CHOICE_H + S2) - S2 };
        let block_h = 40.0 + S4 + 28.0 + S2 + gh + choices_h + if action.is_some() { S6 + 38.0 } else { 0.0 };
        let mut y = c.y - block_h / 2.0;
        p.circle_filled(pos2(c.x, y + 20.0), 20.0, color.gamma_multiply(0.14));
        if busy(st) {
            let sr = Rect::from_center_size(pos2(c.x, y + 20.0), vec2(22.0, 22.0));
            ui.new_child(egui::UiBuilder::new().max_rect(sr)).add(egui::Spinner::new().size(20.0).color(color));
        } else {
            p.text(pos2(c.x, y + 20.0), Align2::CENTER_CENTER, icon, FontId::proportional(20.0), color);
        }
        y += 40.0 + S4;
        p.text(pos2(c.x, y + 14.0), Align2::CENTER_CENTER, title, semi(T_TITLE), TEXT);
        y += 28.0 + S2;
        p.galley(pos2(c.x, y), galley, DIM);
        y += gh;
        let last = self.sh.cfg().device.map(|d| d.id);
        for (i, f) in choices.iter().enumerate() {
            let bw = (w - 48.0).min(340.0);
            let br = Rect::from_min_size(pos2(c.x - bw / 2.0, y + S6 + i as f32 * (CHOICE_H + S2)), vec2(bw, CHOICE_H));
            let note = if last.as_ref() == Some(&f.ann.id) { t("ph.last_used").to_string() } else { f.ip.to_string() };
            if ui.new_child(egui::UiBuilder::new().max_rect(br)).add_sized(br.size(), phone_button(&f.ann.name, &note)).on_hover_text(f.ip.to_string()).clicked() {
                self.sh.send(Cmd::Choose(f.ann.id.clone()));
            }
        }
        if let Some((label, cmd)) = action {
            let bw = 200.0;
            let br = Rect::from_min_size(pos2(c.x - bw / 2.0, y + S6), vec2(bw, 38.0));
            if ui.new_child(egui::UiBuilder::new().max_rect(br)).add_sized(br.size(), primary(label)).clicked() {
                if matches!(cmd, Cmd::Scan) {
                    self.pair_open = true;
                    self.tab = Tab::Phone;
                }
                self.sh.send(cmd);
            }
        }
    }

    fn telemetry(&mut self, ui: &mut Ui, st: &Status) {
        const NONE: &str = "—";
        let ph = st.phone.clone().unwrap_or_default();
        let has = st.phone.is_some();
        let live = st.phase == Phase::Streaming;
        let delay = self.sh.delay_ms.load(Ordering::Relaxed);
        let target = self.sh.cfg().bitrate;
        let adapting = live && ph.bitrate_now > 0 && (ph.bitrate_now as f32) < target as f32 * 0.95;
        let cells: Vec<(&str, String, Color32, String, Option<&str>)> = vec![
            (
                t("tel.fps"),
                if live && st.fps_in > 0.0 { num(st.fps_in, 0) } else { NONE.into() },
                if st.fps_in >= 24.0 || !live { TEXT } else { WARN },
                if live && st.fps_in > 0.0 && st.fps_in < 24.0 { t("tel.low").into() } else { String::new() },
                None,
            ),
            (
                t("tel.delay"),
                if live { format!("+{delay} ms") } else { NONE.into() },
                if delay > 250 { ERR } else if delay > 100 { WARN } else { TEXT },
                String::new(),
                Some(t("tel.delay_tip")),
            ),
            (
                t("tel.rate"),
                if live && st.mbps > 0.0 { format!("{} Mb/s", num(st.mbps, 1)) } else { NONE.into() },
                if adapting { WARN } else { TEXT },
                if adapting { t("tel.adapting").into() } else { String::new() },
                None,
            ),
            (
                t("tel.battery"),
                if has && ph.battery >= 0 { format!("{}%", ph.battery) } else { NONE.into() },
                if has && ph.battery >= 0 && ph.battery < 20 { ERR } else { TEXT },
                if has && ph.charging { t("ph.charging").into() } else if has && ph.battery >= 0 && ph.battery < 20 { t("ph.low").into() } else { String::new() },
                None,
            ),
            (
                t("tel.temp"),
                if has && ph.temp_c > 0.0 { format!("{} °C", num(ph.temp_c, 1)) } else { NONE.into() },
                if ph.temp_c >= 43.0 { ERR } else if ph.temp_c >= 39.0 { WARN } else { TEXT },
                if ph.temp_c >= 43.0 { t("ph.hot").into() } else if ph.temp_c >= 39.0 { t("ph.warm").into() } else { String::new() },
                None,
            ),
        ];
        let w = ui.available_width();
        let h = 64.0;
        let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 12.0, SURFACE);
        p.rect_stroke(rect, 12.0, Stroke::new(1.0_f32, LINE), StrokeKind::Inside);
        let cw = w / cells.len() as f32;
        for (i, (label, value, color, note, tip)) in cells.into_iter().enumerate() {
            let x = rect.left() + cw * i as f32;
            let cell = Rect::from_min_size(pos2(x, rect.top()), vec2(cw, h));
            if i > 0 {
                p.vline(x, (rect.top() + S3)..=(rect.bottom() - S3), Stroke::new(1.0_f32, LINE));
            }
            let left = x + S4;
            p.text(pos2(left, rect.top() + 19.0), Align2::LEFT_CENTER, label, FontId::proportional(T_SMALL), DIM);
            let vcol = if value == NONE { DIM } else { color };
            let g = ui.fonts(|f| f.layout_no_wrap(value, mono(17.0), vcol));
            let gw = g.size().x;
            p.galley(pos2(left, rect.top() + 30.0), g, vcol);
            if !note.is_empty() {
                p.text(pos2(left + gw + S2, rect.top() + 41.0), Align2::LEFT_CENTER, note, FontId::proportional(T_SMALL), color);
            }
            if let Some(tip) = tip {
                ui.interact(cell, Id::new(("tel", i)), Sense::hover()).on_hover_text(tip);
            }
        }
    }

    fn actions(&mut self, ui: &mut Ui, _st: &Status) {
        let cfg = self.sh.cfg();
        let unpaired = cfg.device.is_none() && cfg.mode == Mode::Wifi;
        ui.horizontal(|ui| {
            if !unpaired {
                if cfg.enabled {
                    if ui.add(secondary(with_icon(ic::PAUSE, t("act.pause")))).on_hover_text(t("act.pause_tip")).clicked() {
                        self.sh.send(Cmd::Enable(false));
                    }
                } else if ui.add(secondary(with_icon(ic::PLAY, t("act.resume")))).clicked() {
                    self.sh.send(Cmd::Enable(true));
                }
                if cfg.enabled && ui.add(secondary(with_icon(ic::CAMERA_ROTATE, t("act.swap")))).clicked() {
                    swap_camera(&self.sh);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(quiet(with_icon(ic::POWER, t("act.quit")))).on_hover_text(t("act.quit_tip")).clicked() {
                    crate::quit(&self.sh);
                }
                if ui.add(quiet(with_icon(ic::EYE_SLASH, t("act.hide")))).on_hover_text(t("act.hide_tip")).clicked() {
                    self.sh.set_visible(false);
                }
            });
        });
    }

    // ---- aba Câmera ------------------------------------------------------------------------------

    fn tab_camera(&mut self, ui: &mut Ui, st: &Status) {
        let cfg = self.sh.cfg();
        let cams = if st.cameras.is_empty() { default_cams() } else { st.cameras.clone() };
        let cur = cams.iter().find(|c| c.id == cfg.camera).cloned().unwrap_or_else(|| cams[0].clone());
        section(ui, true, ic::CAMERA, t("cam.section"));
        let mut cam = cfg.camera.clone();
        let opts: Vec<(String, String)> = cams.iter().map(|c| (c.id.clone(), camera_label(&cams, c))).collect();
        if row(ui, t("cam.lens"), None, |ui| segmented(ui, "cam", &mut cam, &opts)) {
            self.sh.update_cfg(|c| {
                c.camera = cam;
                c.zoom = 1.0;
            });
            self.sh.send(Cmd::Restart);
        }
        let mut res = (cfg.width, cfg.height);
        if row(ui, t("cam.resolution"), None, |ui| segmented(ui, "res", &mut res, &[((1280, 720), "720p".into()), ((1920, 1080), "1080p".into())])) {
            self.sh.update_cfg(|c| {
                c.width = res.0;
                c.height = res.1;
            });
            self.sh.send(Cmd::Restart);
        }
        let has60 = cur.fps.iter().any(|r| r.1 >= 60) || st.cameras.is_empty();
        let mut fps = cfg.fps;
        let mut fo = vec![(24u32, "24".to_string()), (30u32, "30".to_string())];
        if has60 {
            fo.push((60, "60".into()));
        }
        if row(ui, t("cam.fps"), None, |ui| segmented(ui, "fps", &mut fps, &fo)) {
            self.sh.update_cfg(|c| c.fps = fps);
            self.sh.send(Cmd::Restart);
        }
        if fps == 60 {
            hint(ui, t("cam.fps60_note"));
        }
        let r = slider_row(ui, t("cam.quality"), Some(t("cam.quality_tip")), format!("{:.0} Mb/s", self.bitrate_mbps), egui::Slider::new(&mut self.bitrate_mbps, 2.0..=20.0).step_by(1.0));
        if r.drag_stopped() || (r.changed() && !r.dragged()) {
            let b = (self.bitrate_mbps * 1e6) as u32;
            self.sh.update_cfg(|c| c.bitrate = b);
            if st.live_ok {
                self.sh.send(Cmd::Live(LiveCfg { bitrate: Some(b), ..Default::default() }));
            } else {
                self.sh.send(Cmd::Restart);
            }
        }

        if st.live_ok || cfg.mode == Mode::Wifi {
            let any = cur.max_zoom > 1.01 || cur.ev_max > cur.ev_min || cur.flash || cur.face || cur.framing || cur.stabilize || cur.bokeh;
            if any {
                section(ui, false, ic::APERTURE, t("cam.controls"));
            }
            if cur.max_zoom > 1.01 {
                let mut z = cfg.zoom;
                if slider_row(ui, t("cam.zoom"), None, format!("{}×", num(z, 1)), egui::Slider::new(&mut z, 1.0..=cur.max_zoom.min(8.0)).step_by(0.1)).changed() {
                    self.sh.update_cfg(|c| c.zoom = z);
                    self.sh.send(Cmd::Live(LiveCfg { zoom: Some(z), ..Default::default() }));
                }
            }
            if cur.ev_max > cur.ev_min {
                let mut ev = cfg.exposure;
                let step = if cur.ev_step > 0.0 { cur.ev_step } else { 1.0 };
                let v = ev as f32 * step;
                let label = format!("{}{} EV", if v > 0.0 { "+" } else { "" }, num(v, 1));
                if slider_row(ui, t("cam.exposure"), None, label, egui::Slider::new(&mut ev, cur.ev_min..=cur.ev_max)).changed() {
                    self.sh.update_cfg(|c| c.exposure = ev);
                    self.sh.send(Cmd::Live(LiveCfg { exposure: Some(ev), ..Default::default() }));
                }
            }
            if cur.flash {
                let mut on = cfg.torch;
                if toggle_row(ui, t("cam.torch"), None, &mut on) {
                    self.sh.update_cfg(|c| c.torch = on);
                    self.sh.send(Cmd::Live(LiveCfg { torch: Some(on), ..Default::default() }));
                }
            }
            // recursos do próprio celular: só aparecem se a câmera escolhida tiver
            if cur.face {
                let mut on = cfg.cam_face;
                if toggle_row(ui, t("cam.face"), Some(t("cam.face_tip")), &mut on) {
                    self.sh.update_cfg(|c| c.cam_face = on);
                    self.sh.send(Cmd::Live(LiveCfg { face: Some(on), ..Default::default() }));
                }
            }
            if cur.framing {
                let mut on = cfg.cam_framing;
                if toggle_row(ui, t("cam.framing"), Some(t("cam.framing_tip")), &mut on) {
                    self.sh.update_cfg(|c| c.cam_framing = on);
                    self.sh.send(Cmd::Live(LiveCfg { framing: Some(on), ..Default::default() }));
                }
            }
            if cur.bokeh {
                let mut on = cfg.cam_bokeh;
                if toggle_row(ui, t("cam.bokeh"), Some(t("cam.bokeh_tip")), &mut on) {
                    self.sh.update_cfg(|c| c.cam_bokeh = on);
                    self.sh.send(Cmd::Live(LiveCfg { bokeh: Some(on), ..Default::default() }));
                }
            }
            if cur.stabilize {
                let mut on = cfg.cam_stabilize;
                if toggle_row(ui, t("cam.stabilize"), Some(t("cam.stabilize_tip")), &mut on) {
                    self.sh.update_cfg(|c| c.cam_stabilize = on);
                    self.sh.send(Cmd::Live(LiveCfg { stabilize: Some(on), ..Default::default() }));
                }
            }
        }

        section(ui, false, ic::IMAGE, t("cam.image"));
        let tip = Some(t("cam.pc_side"));
        let mut rot = cfg.rotation;
        if row(ui, t("cam.rotate"), tip, |ui| segmented(ui, "rot", &mut rot, &[(0, "0°".into()), (90, "90°".into()), (180, "180°".into()), (270, "270°".into())])) {
            self.sh.update_cfg(|c| c.rotation = rot);
        }
        let mut m = cfg.mirror;
        if toggle_row(ui, t("cam.mirror"), tip, &mut m) {
            self.sh.update_cfg(|c| c.mirror = m);
        }
    }

    // ---- aba Efeitos -----------------------------------------------------------------------------

    /// Muda os efeitos na hora (a câmera lê da memória); grava no disco só quando `save`.
    fn set_fx(&self, save: bool, f: impl FnOnce(&mut FxConfig)) {
        if save {
            self.sh.update_cfg(|c| f(&mut c.fx));
        } else {
            f(&mut self.sh.cfg.lock().unwrap().fx);
        }
    }

    fn tab_effects(&mut self, ui: &mut Ui) {
        let fx = self.sh.cfg().fx;
        section(ui, true, ic::PALETTE, t("fx.look"));
        // filtros prontos em grade 3x3
        let cols = 3;
        let gap = S2;
        let cw = (ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32;
        for chunk in Preset::ALL.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for p in chunk {
                    let sel = fx.preset == *p;
                    let label = t(&format!("fx.preset.{p:?}"));
                    let txt = RichText::new(label).color(if sel { ON_ACCENT } else { TEXT });
                    let b = Button::new(if sel { txt.font(semi(T_BODY)) } else { txt }).fill(if sel { ACCENT } else { RAISED }).corner_radius(8).min_size(vec2(cw, CTRL_H));
                    if ui.add(b).clicked() && !sel {
                        let p = *p;
                        self.set_fx(true, |c| {
                            if p == Preset::Custom {
                                c.custom = c.color();
                            }
                            c.preset = p;
                        });
                    }
                }
            });
        }
        ui.add_space(S2);
        let mut col = fx.color();
        let mut moved = false;
        let mut done = false;
        {
            let mut slider = |ui: &mut Ui, key: &str, v: &mut f32, range: std::ops::RangeInclusive<f32>, shown: String| {
                let r = slider_row(ui, t(key), None, shown, egui::Slider::new(v, range));
                moved |= r.changed();
                done |= r.drag_stopped() || (r.changed() && !r.dragged());
            };
            let pct = |v: f32| format!("{:+.0}", v * 100.0);
            let mul = |v: f32| format!("{:.0}%", v * 100.0);
            let (b, c, s, te, ti, g, sh) = (col.brightness, col.contrast, col.saturation, col.temperature, col.tint, col.gamma, col.sharpness);
            slider(ui, "fx.brightness", &mut col.brightness, -0.3..=0.3, pct(b / 0.3));
            slider(ui, "fx.contrast", &mut col.contrast, 0.5..=1.6, mul(c));
            slider(ui, "fx.saturation", &mut col.saturation, 0.0..=2.0, mul(s));
            slider(ui, "fx.temperature", &mut col.temperature, -1.0..=1.0, pct(te));
            slider(ui, "fx.tint", &mut col.tint, -1.0..=1.0, pct(ti));
            slider(ui, "fx.gamma", &mut col.gamma, 0.5..=1.6, format!("{:+.0}", (1.0 - g) * 100.0));
            slider(ui, "fx.sharpness", &mut col.sharpness, 0.0..=1.0, format!("{:.0}%", sh * 100.0));
        }
        if moved || done {
            self.set_fx(done, |c| {
                c.preset = Preset::Custom;
                c.custom = col;
            });
        }
        ui.horizontal(|ui| {
            hint(ui, t("fx.custom_hint"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if fx.preset != Preset::Off && ui.add(quiet(with_icon(ic::ARROW_COUNTER_CLOCKWISE, t("fx.reset")))).clicked() {
                    self.set_fx(true, |c| c.preset = Preset::Off);
                }
            });
        });
        let mut auto = fx.auto_light;
        if toggle_row(ui, t("fx.auto_light"), Some(t("fx.auto_light_tip")), &mut auto) {
            self.set_fx(true, |c| c.auto_light = auto);
        }
        row(ui, t("fx.lut"), Some(t("fx.lut_tip")), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !fx.lut.is_empty() && ui.add(quiet(t("fx.lut_remove").to_string())).clicked() {
                    self.set_fx(true, |c| c.lut.clear());
                }
                if ui.add(secondary(with_icon(ic::FOLDER_OPEN, t("fx.pick_lut")))).clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("LUT", &["cube"]).pick_file() {
                        let p = p.display().to_string();
                        self.set_fx(true, |c| c.lut = p);
                    }
                }
            });
        });
        if !fx.lut.is_empty() {
            hint(ui, &std::path::Path::new(&fx.lut).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
            let mut st = fx.lut_strength;
            let r = slider_row(ui, t("fx.lut_strength"), None, format!("{:.0}%", st * 100.0), egui::Slider::new(&mut st, 0.0..=1.0));
            if r.changed() || r.drag_stopped() {
                self.set_fx(r.drag_stopped() || !r.dragged(), |c| c.lut_strength = st);
            }
        }

        section(ui, false, ic::USER_FOCUS, t("fx.background"));
        let mut bg = fx.bg;
        let bg_opts = [Bg::None, Bg::Blur, Bg::Image, Bg::Color].map(|b| (b, t(&format!("fx.bg.{b:?}")).to_string()));
        if row(ui, t("fx.background"), None, |ui| segmented(ui, "bg", &mut bg, &bg_opts)) {
            self.set_fx(true, |c| c.bg = bg);
        }
        if bg != Bg::None {
            let mut cut = fx.cutout;
            let cut_opts = [(Cutout::Ai, t("fx.cut.Ai").to_string()), (Cutout::Chroma, t("fx.cut.Chroma").to_string())];
            if row(ui, t("fx.cutout"), None, |ui| segmented(ui, "cut", &mut cut, &cut_opts)) {
                self.set_fx(true, |c| c.cutout = cut);
            }
            hint(ui, if cut == Cutout::Ai { t("fx.cut_ai_tip") } else { t("fx.cut_chroma_tip") });
            if cut == Cutout::Ai {
                let mut q = fx.quality;
                let q_opts = [(CutQuality::Fast, t("fx.q.Fast").to_string()), (CutQuality::High, t("fx.q.High").to_string())];
                if row(ui, t("fx.quality"), Some(t("fx.quality_tip")), |ui| segmented(ui, "cutq", &mut q, &q_opts)) {
                    self.set_fx(true, |c| c.quality = q);
                }
            }
            ui.add_space(S1);
            let mut fxm = fx.clone();
            let mut moved = false;
            let mut done = false;
            let sl = |ui: &mut Ui, key: &str, tip: Option<&str>, v: &mut f32, moved: &mut bool, done: &mut bool| {
                let r = slider_row(ui, t(key), tip, format!("{:.0}%", *v * 100.0), egui::Slider::new(v, 0.0..=1.0));
                *moved |= r.changed();
                *done |= r.drag_stopped() || (r.changed() && !r.dragged());
            };
            match bg {
                Bg::Blur => sl(ui, "fx.blur", None, &mut fxm.blur, &mut moved, &mut done),
                Bg::Image => {
                    row(ui, t("fx.bg.Image"), None, |ui| {
                        if ui.add(secondary(with_icon(ic::FOLDER_OPEN, t("fx.pick_image")))).clicked() {
                            if let Some(p) = rfd::FileDialog::new().add_filter("Image", &["png", "jpg", "jpeg", "webp"]).pick_file() {
                                fxm.bg_image = p.display().to_string();
                                done = true;
                            }
                        }
                    });
                    let name = std::path::Path::new(&fxm.bg_image).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| t("fx.no_image").into());
                    hint(ui, &name);
                }
                _ => {}
            }
            if bg == Bg::Color {
                row(ui, t("fx.color"), None, |ui| {
                    if ui.color_edit_button_srgb(&mut fxm.bg_color).changed() {
                        done = true;
                    }
                });
            }
            if cut == Cutout::Ai {
                sl(ui, "fx.edge", Some(t("fx.edge_tip")), &mut fxm.edge, &mut moved, &mut done);
            } else {
                row(ui, t("fx.key_color"), None, |ui| {
                    if ui.color_edit_button_srgb(&mut fxm.key_color).changed() {
                        done = true;
                    }
                    for (c, name) in [([0u8, 177, 64], "Verde · Green"), ([0, 71, 187], "Azul · Blue")] {
                        let b = Button::new("").fill(Color32::from_rgb(c[0], c[1], c[2])).corner_radius(6).min_size(vec2(28.0, 22.0));
                        if ui.add(b).on_hover_text(name).clicked() {
                            fxm.key_color = c;
                            done = true;
                        }
                    }
                });
                sl(ui, "fx.tolerance", None, &mut fxm.key_tolerance, &mut moved, &mut done);
                sl(ui, "fx.softness", None, &mut fxm.key_softness, &mut moved, &mut done);
            }
            if moved || done {
                self.set_fx(done, move |c| *c = fxm);
            }
        }
        let fs = self.sh.fx_stats.clone();
        if fx.active() {
            ui.add_space(S3);
            let us = fs.us.load(Ordering::Relaxed) as f32 / 1000.0;
            let mut line = tf("fx.cost", &[&num(us, 1)]);
            if fx.bg != Bg::None && fx.cutout == Cutout::Ai {
                let ai = fs.ai_us.load(Ordering::Relaxed) as f32 / 1000.0;
                line = format!("{line}  ·  {}", tf("fx.ai_cost", &[&num(ai, 1)]));
            }
            ui.label(RichText::new(line).font(mono(12.0)).color(DIM));
            let err = fs.error.lock().unwrap().clone();
            if !err.is_empty() {
                ui.label(RichText::new(tf("fx.ai_error", &[&err])).size(T_SMALL).color(ERR));
            }
        }
    }

    // ---- aba Som ---------------------------------------------------------------------------------

    fn tab_sound(&mut self, ui: &mut Ui, st: &Status) {
        let cfg = self.sh.cfg();
        section(ui, true, ic::SPEAKER_HIGH, t("snd.title"));
        hint(ui, t("snd.desc"));
        ui.add_space(S2);
        if cfg.mode == Mode::Adb {
            ui.label(RichText::new(t("snd.adb")).size(T_SMALL).color(WARN));
            return;
        }
        let mut on = cfg.audio_enabled;
        if toggle_row(ui, t("snd.enable"), None, &mut on) {
            self.sh.update_cfg(|c| c.audio_enabled = on);
            self.sh.send(Cmd::AudioChanged);
        }
        let mut mode = cfg.audio_mode;
        let opts = [(AudioMode::Low, t("snd.mode.Low").to_string()), (AudioMode::Eco, t("snd.mode.Eco").to_string())];
        if row(ui, t("snd.mode"), None, |ui| segmented(ui, "amode", &mut mode, &opts)) {
            self.sh.update_cfg(|c| c.audio_mode = mode);
            self.sh.send(Cmd::AudioChanged);
        }
        hint(ui, if mode == AudioMode::Eco { t("snd.eco_tip") } else { t("snd.low_tip") });
        ui.add_space(S2);
        if self.outputs.is_empty() {
            self.outputs = crate::audio::outputs();
        }
        let mut dev = cfg.audio_device.clone();
        let cur_name = self.outputs.iter().find(|o| o.0 == dev).map(|o| o.1.clone()).unwrap_or_else(|| t("snd.default").to_string());
        let mut changed = false;
        let outputs = self.outputs.clone();
        row(ui, t("snd.output"), None, |ui| {
            egui::ComboBox::from_id_salt("saida").selected_text(cur_name).width(ui.available_width()).truncate().show_ui(ui, |ui| {
                changed |= ui.selectable_value(&mut dev, String::new(), t("snd.default")).changed();
                for (id, name) in &outputs {
                    changed |= ui.selectable_value(&mut dev, id.clone(), name).changed();
                }
            });
        });
        if changed {
            self.sh.update_cfg(|c| c.audio_device = dev);
            self.sh.send(Cmd::AudioChanged);
        }

        // medidor de nível
        let m = self.sh.audio.clone();
        let running = m.running.load(Ordering::Relaxed);
        row(ui, t("snd.level"), None, |ui| {
            let w = ui.available_width();
            let (r0, _) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::hover());
            let r = Rect::from_center_size(r0.center(), vec2(w, 8.0));
            let lvl = if running { (m.level.load(Ordering::Relaxed) as f32 / 1000.0).sqrt() } else { 0.0 };
            let k = ui.ctx().animate_value_with_time(Id::new("vu"), lvl, 0.08);
            ui.painter().rect_filled(r, 4.0, WELL);
            if k > 0.005 {
                ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(r.width() * k.min(1.0), r.height())), 4.0, if k > 0.95 { WARN } else { ACCENT });
            }
        });
        if let Some(p) = st.phone.as_ref().filter(|p| p.audio) {
            row(ui, t("snd.buffer"), None, |ui| {
                ui.label(RichText::new(format!("{:.0} ms", p.audio_buf_ms)).font(mono(13.0)).color(TEXT));
            });
            if p.audio_drops > 0 {
                hint(ui, &tf("snd.drops", &[&p.audio_drops]));
            }
        }
        let err = m.error.lock().unwrap().clone();
        if on && !err.is_empty() {
            ui.label(RichText::new(err).size(T_SMALL).color(ERR));
        }
        ui.add_space(S3);
        hint(ui, &format!("{}  {}", ic::LEAF, t("snd.silence")));
        hint(ui, &format!("{}  {}", ic::INFO, t("snd.tip_only_phone")));
    }

    // ---- aba Celular -----------------------------------------------------------------------------

    fn tab_phone(&mut self, ui: &mut Ui, st: &Status) {
        let cfg = self.sh.cfg();
        section(ui, true, ic::DEVICE_MOBILE, t("tab.phone"));
        let mut mode = cfg.mode;
        if row(ui, t("ph.connection"), Some(t("ph.conn_tip")), |ui| segmented(ui, "modo", &mut mode, &[(Mode::Wifi, t("ph.wifi").into()), (Mode::Adb, t("ph.adb").into())])) {
            self.sh.update_cfg(|c| c.mode = mode);
            self.sh.send(Cmd::ModeChanged);
        }
        if mode == Mode::Adb {
            hint(ui, t("ph.adb_hint"));
        } else {
            ui.add_space(S1);
            if cfg.devices.is_empty() {
                hint(ui, t("ph.none"));
            }
            for d in &cfg.devices {
                if self.forget_confirm.as_ref() == Some(&d.id) {
                    self.forget_card(ui, d);
                } else {
                    self.device_card(ui, d, st);
                }
            }
            if !cfg.devices.is_empty() && !self.pair_open && ui.add(quiet(with_icon(ic::PLUS, t("ph.pair_other")))).clicked() {
                self.pair_open = true;
                // sem isto, reabrir mostrava o "Pareado com…" da vez anterior
                self.sh.send(Cmd::PairCancel);
                self.sh.send(Cmd::Scan);
            }
            if self.pair_open {
                ui.add_space(S1);
                self.pairing(ui, st);
            }
        }

        if let Some(p) = &st.phone {
            section(ui, false, ic::HEARTBEAT, t("ph.health"));
            let line = |ui: &mut Ui, k: &str, v: String| {
                row(ui, t(k), None, |ui| {
                    ui.label(RichText::new(v).font(mono(13.0)).color(TEXT));
                });
            };
            if p.battery >= 0 {
                line(ui, "ph.battery", format!("{}%{}", p.battery, if p.charging { format!("  ·  {}", t("ph.charging")) } else { String::new() }));
            }
            if p.temp_c > 0.0 {
                line(ui, "ph.temp", format!("{} °C", num(p.temp_c, 1)));
            }
            if p.current_ma != 0 {
                line(ui, "ph.current", format!("{} mA", p.current_ma.abs()));
            }
            line(ui, "ph.cpu", format!("{:.0}%", p.app_cpu));
            let skipped = p.drops + self.sh.pc_drops.load(Ordering::Relaxed);
            if skipped > 0 {
                hint(ui, &tf("tel.skipped", &[&skipped]));
            }
            if let Some(e) = &p.error {
                ui.label(RichText::new(crate::i18n_err(e)).size(T_SMALL).color(ERR));
            }
        }

        self.section_heavy(ui);

        section(ui, false, ic::SHIELD_CHECK, t("ph.security"));
        hint(ui, t("ph.security_desc"));
    }

    /// Apps pesados no celular: ligar o aviso automático, procurar agora e o último resultado.
    fn section_heavy(&mut self, ui: &mut Ui) {
        section(ui, false, ic::GAUGE, t("hv.title"));
        let mut on = self.sh.cfg().heavy_watch;
        if toggle_row(ui, t("hv.watch"), Some(t("hv.watch_tip")), &mut on) {
            self.sh.update_cfg(|c| c.heavy_watch = on);
        }
        let (busy, msg, n) = {
            let st = crate::heavy::state();
            (st.busy, st.msg.clone(), st.report.as_ref().map(|r| r.apps.len()).unwrap_or(0))
        };
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy, secondary(with_icon(ic::MAGNIFYING_GLASS, t("hv.scan")))).clicked() {
                crate::heavy::scan_now(&self.sh);
            }
            if n > 0 && ui.add_enabled(!busy, quiet(format!("{} ({n})", t("hv.review")))).clicked() {
                let mut st = crate::heavy::state();
                st.prompt = true;
                st.done = false;
            }
            if busy {
                ui.add(egui::Spinner::new().size(14.0).color(ACCENT));
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
            }
        });
        if !msg.is_empty() {
            ui.add(egui::Label::new(RichText::new(msg).size(T_SMALL).color(TEXT)).wrap());
        }
        hint(ui, t("hv.needs_adb"));
    }

    /// Janela "Apps pesados": lista com caixas desmarcadas; só fecha o que for marcado.
    fn heavy_modal(&mut self, ctx: &egui::Context) {
        let (prompt, busy, done, msg, report) = {
            let st = crate::heavy::state();
            (st.prompt, st.busy, st.done, st.msg.clone(), st.report.clone())
        };
        if !prompt {
            self.hv_open = false;
            return;
        }
        if !self.hv_open {
            self.hv_open = true;
            self.hv_sel.clear();
        }
        let Some(report) = report else { return };
        let mut action: Option<bool> = None; // Some(true) = fechar, Some(false) = agora não
        let mut finish = false;
        let resp = egui::Modal::new(Id::new("apps_pesados"))
            .backdrop_color(Color32::from_black_alpha(150))
            .frame(Frame::new().fill(SURFACE).stroke(Stroke::new(1.0_f32, LINE)).corner_radius(12).inner_margin(Margin::same(S6 as i8)))
            .show(ctx, |ui| {
                ui.set_width(400.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = S3;
                    ui.label(RichText::new(ic::GAUGE).size(28.0).color(WARN));
                    ui.label(RichText::new(t("hv.title")).font(semi(T_TITLE)).color(TEXT));
                });
                ui.add_space(S3);
                if done {
                    ui.add(egui::Label::new(RichText::new(&msg).color(TEXT)).wrap());
                    ui.add_space(S4);
                    if ui.add(primary(t("hv.ok").into())).clicked() {
                        finish = true;
                    }
                    return;
                }
                if !msg.is_empty() {
                    ui.label(RichText::new(&msg).font(mono(12.5)).color(DIM));
                    ui.add_space(S1);
                }
                ui.add(egui::Label::new(RichText::new(t("hv.ask")).color(TEXT)).wrap());
                ui.add_space(S2);
                for a in &report.apps {
                    let mut on = self.hv_sel.contains(&a.pkg);
                    let why = match a.group {
                        crate::heavy::Group::InUse => t("hv.in_use"),
                        crate::heavy::Group::Cached => t("hv.cached"),
                        _ => t("hv.bg"),
                    };
                    let mut detail = format!("{} MB", a.pss_kb / 1024);
                    if a.cpu >= 1.0 {
                        detail.push_str(&format!("  ·  CPU {:.0}%", a.cpu));
                    }
                    Frame::new().fill(RAISED).corner_radius(8).inner_margin(Margin::symmetric(S3 as i8, 6)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut on, "").changed() {
                                if on {
                                    self.hv_sel.insert(a.pkg.clone());
                                } else {
                                    self.hv_sel.remove(&a.pkg);
                                }
                            }
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.label(RichText::new(crate::heavy::label(&a.pkg)).font(semi(T_BODY)).color(TEXT)).on_hover_text(&a.pkg);
                                let c = if a.group == crate::heavy::Group::InUse { WARN } else { DIM };
                                ui.label(RichText::new(format!("{detail}  ·  {why}")).size(T_SMALL).color(c));
                            });
                        });
                    });
                    ui.add_space(S1);
                }
                ui.add_space(S1);
                hint(ui, t("hv.warn"));
                ui.add_space(S4);
                ui.horizontal(|ui| {
                    if busy {
                        ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                        ui.label(RichText::new(t("hv.closing")).color(TEXT));
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
                        return;
                    }
                    if ui.add_enabled(!self.hv_sel.is_empty(), danger(with_icon(ic::X_CIRCLE, t("hv.close")))).clicked() {
                        action = Some(true);
                    }
                    if ui.add(quiet(t("hv.not_now").into())).clicked() {
                        action = Some(false);
                    }
                });
            });
        // Esc ou clique fora: o mesmo que "Agora não" (menos durante o fechamento)
        if !busy && resp.should_close() {
            if done {
                finish = true;
            } else {
                action = Some(false);
            }
        }
        match action {
            Some(true) => crate::heavy::close_selected(&self.sh, self.hv_sel.iter().cloned().collect()),
            Some(false) => crate::heavy::dismiss(),
            None => {}
        }
        if finish {
            crate::heavy::finish();
        }
    }

    /// Um celular pareado: nome, situação e as ações dele.
    fn device_card(&mut self, ui: &mut Ui, d: &PairedDevice, st: &Status) {
        Frame::new().fill(RAISED).corner_radius(10).inner_margin(Margin::symmetric(S3 as i8, 10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(ic::DEVICE_MOBILE).size(20.0).color(DIM));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(danger(t("ph.forget").into())).clicked() {
                        self.forget_confirm = Some(d.id.clone());
                    }
                    let in_use = st.current == d.id;
                    let open = st.others.iter().chain(&st.choices).find(|f| f.ann.id == d.id);
                    if open.is_some() && ui.add(secondary(t("ph.use").into()).fill(LINE_STRONG)).clicked() {
                        self.sh.send(Cmd::Choose(d.id.clone()));
                    }
                    let (text, color) = match open {
                        _ if in_use => (tf("ph.in_use", &[&st.device_ip]), OK),
                        Some(_) => (t("ph.open_now").into(), TEXT),
                        None => (tf("ph.last_ip", &[&d.last_ip]), DIM),
                    };
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.add(egui::Label::new(RichText::new(&d.name).font(semi(T_BODY))).truncate()).on_hover_text(format!("{}  ·  {}  ·  ID {}", d.name, d.last_ip, d.id));
                        ui.add(egui::Label::new(RichText::new(text).size(T_SMALL).color(color)).truncate());
                    });
                });
            });
        });
    }

    fn forget_card(&mut self, ui: &mut Ui, d: &PairedDevice) {
        Frame::new().fill(WELL).corner_radius(10).inner_margin(Margin::same(S4 as i8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(tf("ph.forget_q", &[&d.name])).font(semi(T_BODY)));
            hint(ui, t("ph.forget_desc"));
            ui.add_space(S1);
            ui.horizontal(|ui| {
                if ui.add(secondary(t("ph.keep").into())).clicked() {
                    self.forget_confirm = None;
                }
                if ui.add(danger(with_icon(ic::TRASH, t("ph.forget")))).clicked() {
                    self.forget_confirm = None;
                    self.sh.send(Cmd::Forget(d.id.clone()));
                    // era o último: o próximo passo é parear
                    if self.sh.cfg().devices.len() <= 1 {
                        self.pair_open = true;
                        self.sh.send(Cmd::Scan);
                    }
                }
            });
        });
    }

    fn pairing(&mut self, ui: &mut Ui, st: &Status) {
        Frame::new().fill(WELL).corner_radius(10).inner_margin(Margin::same(S4 as i8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            match &st.pair {
                PairState::WaitingCode(name) => {
                    ui.label(RichText::new(tf("pair.type_code", &[name])).color(TEXT));
                    let r = ui.add(
                        TextEdit::singleline(&mut self.code)
                            .font(mono(28.0))
                            .hint_text("000000")
                            .char_limit(6)
                            .horizontal_align(Align::Center)
                            .margin(Margin::symmetric(8, 8))
                            .desired_width(f32::INFINITY),
                    );
                    self.code.retain(|c| c.is_ascii_digit());
                    if !r.has_focus() && self.code.is_empty() {
                        r.request_focus();
                    }
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        let ok = self.code.len() == 6;
                        let confirm = ui.add_enabled(ok, primary(t("pair.confirm").into())).on_disabled_hover_text(t("pair.code_hint"));
                        if (confirm.clicked() || enter) && ok {
                            self.sh.send(Cmd::PairCode(self.code.clone()));
                            self.code.clear();
                        }
                        if ui.add(quiet(t("act.cancel").into())).clicked() {
                            self.sh.send(Cmd::PairCancel);
                            self.code.clear();
                        }
                    });
                }
                PairState::Connecting(name) => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().color(DIM));
                        ui.label(tf("pair.asking", &[name]));
                    });
                }
                PairState::Checking => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().color(DIM));
                        ui.label(t("pair.checking"));
                    });
                }
                PairState::Done(name) => {
                    ui.label(RichText::new(format!("{}  {}", ic::CHECK_CIRCLE, tf("pair.done", &[name]))).font(semi(T_BODY)).color(OK));
                    hint(ui, t("pair.done_hint"));
                    if ui.add(secondary(t("act.close").into())).clicked() {
                        self.pair_open = false;
                        self.sh.send(Cmd::PairCancel);
                    }
                }
                PairState::Failed(e) => {
                    ui.label(RichText::new(e).color(ERR));
                    hint(ui, t("pair.retry_hint"));
                    self.device_list(ui, st);
                }
                PairState::Idle => {
                    ui.label(RichText::new(t("pair.title")).font(semi(T_BODY)));
                    hint(ui, t("pair.how"));
                    self.device_list(ui, st);
                }
            }
        });
    }

    fn device_list(&mut self, ui: &mut Ui, st: &Status) {
        ui.add_space(S1);
        if st.discovered.is_empty() {
            ui.horizontal(|ui| {
                if st.scanning {
                    ui.add(egui::Spinner::new().color(DIM));
                    ui.label(RichText::new(t("pair.searching")).color(DIM));
                } else {
                    ui.label(RichText::new(t("pair.none")).color(WARN));
                }
            });
        }
        for f in st.discovered.clone() {
            Frame::new().fill(SURFACE).corner_radius(8).inner_margin(Margin::symmetric(S3 as i8, S2 as i8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(primary(t("pair.button").into()).min_size(vec2(0.0, CTRL_H))).clicked() {
                            self.code.clear();
                            self.sh.send(Cmd::PairWith(f.clone()));
                        }
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.add(egui::Label::new(RichText::new(&f.ann.name).font(semi(T_BODY))).truncate());
                            let h = if f.ann.pairing { t("pair.ready") } else { t("pair.open_app") };
                            ui.add(egui::Label::new(RichText::new(format!("{}  ·  {h}", f.ip)).size(T_SMALL).color(if f.ann.pairing { OK } else { DIM })).truncate()).on_hover_text(&f.ann.name);
                        });
                    });
                });
            });
        }
        ui.horizontal(|ui| {
            if !st.scanning && ui.add(quiet(with_icon(ic::ARROWS_CLOCKWISE, t("pair.again")))).clicked() {
                self.sh.send(Cmd::Scan);
            }
            if self.sh.cfg().device.is_some() && ui.add(quiet(t("act.close").into())).clicked() {
                self.pair_open = false;
                self.sh.send(Cmd::PairCancel);
            }
        });
    }

    // ---- aba App ---------------------------------------------------------------------------------

    /// Janela "Nova atualização disponível": Atualizar / Depois.
    fn update_modal(&mut self, ctx: &egui::Context) {
        use crate::update::{self, State};
        let state = update::state();
        if !self.upd_modal {
            if update::prompt().is_none() {
                return;
            }
            self.upd_modal = true;
        }
        let busy = matches!(state, State::Downloading | State::Restarting);
        let mut close = false;
        let resp = egui::Modal::new(Id::new("atualizacao"))
            .backdrop_color(Color32::from_black_alpha(150))
            .frame(Frame::new().fill(SURFACE).stroke(Stroke::new(1.0_f32, LINE)).corner_radius(12).inner_margin(Margin::same(S6 as i8)))
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = S3;
                    ui.label(RichText::new(ic::ARROW_CIRCLE_UP).size(28.0).color(ACCENT));
                    ui.label(RichText::new(t("upd.title")).font(semi(T_TITLE)).color(TEXT));
                });
                ui.add_space(S3);
                match &state {
                    State::Available(r) => {
                        ui.add(egui::Label::new(RichText::new(tf("upd.body", &[&r.version, &update::current()])).color(TEXT)).wrap());
                        ui.add_space(S1);
                        hint(ui, t("upd.how"));
                        ui.add_space(S4);
                        ui.horizontal(|ui| {
                            if ui.add(primary(with_icon(ic::DOWNLOAD_SIMPLE, t("upd.now")))).clicked() {
                                update::install(&self.sh);
                            }
                            if ui.add(quiet(t("upd.later").into())).clicked() {
                                update::later();
                                close = true;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.add(egui::Button::new(RichText::new(t("upd.notes")).size(T_SMALL).color(DIM)).frame(false)).clicked() {
                                    crate::open_url(&r.page);
                                }
                            });
                        });
                    }
                    State::Downloading | State::Restarting => {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                            ui.label(RichText::new(if matches!(state, State::Restarting) { t("upd.restarting") } else { t("upd.downloading") }).color(TEXT));
                        });
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                    }
                    State::Error(e) => {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(ic::WARNING).size(16.0).color(ERR));
                            ui.add(egui::Label::new(RichText::new(t("upd.failed")).color(TEXT)).wrap());
                        });
                        hint(ui, t(e));
                        ui.add_space(S4);
                        ui.horizontal(|ui| {
                            if ui.add(secondary(t("upd.close").into())).clicked() {
                                close = true;
                            }
                            if ui.add(quiet(with_icon(ic::GITHUB_LOGO, t("upd.manual")))).clicked() {
                                crate::open_url(update::RELEASES);
                            }
                        });
                    }
                    _ => close = true,
                }
            });
        // Esc ou clique fora: o mesmo que "Depois" (menos durante o download)
        if !busy && resp.should_close() {
            update::later();
            close = true;
        }
        if close {
            self.upd_modal = false;
        }
    }

    fn section_updates(&mut self, ui: &mut Ui) {
        use crate::update::{self, State};
        section(ui, false, ic::ARROWS_CLOCKWISE, t("upd.section"));
        let state = update::state();
        ui.horizontal(|ui| {
            let (icon, color, text) = match &state {
                State::Checking => (ic::SPINNER, DIM, t("upd.checking").to_string()),
                State::Available(r) => (ic::ARROW_CIRCLE_UP, ACCENT, tf("upd.available", &[&r.version])),
                State::Downloading | State::Restarting => (ic::DOWNLOAD_SIMPLE, ACCENT, t("upd.downloading").to_string()),
                State::Error(_) => (ic::WARNING, WARN, t("upd.check_failed").to_string()),
                State::UpToDate => (ic::CHECK_CIRCLE, OK, tf("upd.latest", &[&update::current()])),
                State::Idle => (ic::INFO, DIM, tf("upd.version", &[&update::current()])),
            };
            ui.label(RichText::new(icon).size(16.0).color(color));
            ui.label(RichText::new(text).color(TEXT));
        });
        if let State::Error(e) = &state {
            hint(ui, t(e));
        }
        ui.add_space(S1);
        ui.horizontal(|ui| {
            let working = matches!(state, State::Checking | State::Downloading | State::Restarting);
            if let State::Available(_) = state {
                if ui.add(primary(with_icon(ic::DOWNLOAD_SIMPLE, t("upd.now")))).clicked() {
                    self.upd_modal = true;
                    update::install(&self.sh);
                }
            }
            if ui.add_enabled(!working, quiet(with_icon(ic::ARROWS_CLOCKWISE, t("upd.check")))).clicked() {
                update::check(&self.sh);
            }
        });
        let mut auto = self.sh.cfg().update_check;
        if toggle_row(ui, t("upd.auto"), Some(t("upd.auto_tip")), &mut auto) {
            self.sh.update_cfg(|c| c.update_check = auto);
        }
    }

    fn section_report(&mut self, ui: &mut Ui) {
        section(ui, false, ic::CHART_LINE, t("tel.section"));
        let mut on = self.sh.cfg().telemetry;
        if toggle_row(ui, t("tel.toggle"), None, &mut on) {
            self.sh.update_cfg(|c| c.telemetry = on);
            crate::telemetry::set_enabled(&self.sh, on);
        }
        hint(ui, t("tel.desc"));
        if on {
            ui.add_space(S1);
            ui.horizontal(|ui| {
                if ui.add(quiet(with_icon(ic::FILE_TEXT, t("tel.view")))).clicked() {
                    crate::telemetry::open_report(&self.sh);
                }
                if ui.add(quiet(with_icon(ic::PAPER_PLANE_TILT, t("tel.send")))).on_hover_text(t("tel.send_tip")).clicked() {
                    crate::telemetry::send_issue(&self.sh);
                }
            });
        }
    }

    fn tab_app(&mut self, ui: &mut Ui, st: &Status) {
        let cfg = self.sh.cfg();
        section(ui, true, ic::GLOBE, t("app.language"));
        let mut lang = cfg.lang.clone();
        let opts = [("auto".to_string(), t("app.lang.auto").to_string()), ("pt".to_string(), "Português".to_string()), ("en".to_string(), "English".to_string())];
        if row(ui, t("app.language"), None, |ui| segmented(ui, "lang", &mut lang, &opts)) {
            i18n::set(&lang);
            self.sh.update_cfg(|c| c.lang = lang);
        }

        section(ui, false, ic::MONITOR, t("app.wincam"));
        let installed = self.cam_installed.unwrap_or(false);
        let installing = self.installing.load(Ordering::Relaxed);
        if installed && st.vcam_err.is_empty() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(ic::CHECK_CIRCLE).size(16.0).color(OK));
                ui.label(RichText::new(tf("app.wincam_ok", &[&crate::vcam::CAMERA_NAME])).color(TEXT));
            });
        } else {
            ui.horizontal(|ui| {
                ui.label(RichText::new(ic::WARNING).size(16.0).color(WARN));
                let msg = if !installed { t("app.wincam_missing").to_string() } else { st.vcam_err.clone() };
                ui.add(egui::Label::new(RichText::new(msg).color(TEXT)).wrap());
            });
            hint(ui, t("app.wincam_needs11"));
            let label = if installing { t("app.wincam_installing") } else { t("app.wincam_install") };
            if ui.add_enabled(!installing, primary(with_icon(ic::DOWNLOAD_SIMPLE, label))).on_hover_text(t("app.wincam_install_tip")).clicked() {
                self.installing.store(true, Ordering::Relaxed);
                let (flag, msg) = (self.installing.clone(), self.install_msg.clone());
                std::thread::spawn(move || {
                    let r = crate::vcam::request_install();
                    *msg.lock().unwrap() = r.err().unwrap_or_default();
                    flag.store(false, Ordering::Relaxed);
                });
            }
            let m = self.install_msg.lock().unwrap().clone();
            if !m.is_empty() {
                ui.label(RichText::new(m).size(T_SMALL).color(ERR));
            }
            // confere de novo só quando a instalação acaba (reg.exe não pode rodar a cada quadro)
            if self.was_installing && !installing {
                self.cam_installed = Some(crate::vcam::installed());
            }
            self.was_installing = installing;
        }

        self.section_updates(ui);
        self.section_report(ui);

        section(ui, false, ic::INFO, t("app.about"));
        ui.label(RichText::new(format!("Lumicam {}", env!("CARGO_PKG_VERSION"))).font(semi(T_BODY)));
        hint(ui, t("app.about_desc"));
        ui.horizontal(|ui| {
            if ui.add(quiet(with_icon(ic::GITHUB_LOGO, t("app.repo")))).clicked() {
                let _ = std::process::Command::new("explorer.exe").arg(REPO).spawn();
            }
            let dir = crate::config::dir();
            if ui.add(quiet(with_icon(ic::FOLDER_OPEN, t("app.log")))).on_hover_text(dir.join("lumicam.log").display().to_string()).clicked() {
                let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
            }
        });
        ui.add_space(S2);
        ui.add(egui::Label::new(RichText::new(t("app.commands")).font(mono(11.5)).color(DIM)).wrap());
    }
}

/// A janela de verdade, sem tela: desenha, acha o texto do botão e clica nele.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use std::sync::mpsc::{channel, Receiver};

    struct Win {
        app: App,
        ctx: egui::Context,
        sh: Arc<Shared>,
        rx: Receiver<Cmd>,
    }

    /// Celular com `n` lentes (a segunda é a frontal) e todos os controles.
    fn lenses(n: usize) -> Vec<CamInfo> {
        (0..n)
            .map(|i| CamInfo {
                id: i.to_string(),
                facing: if i == 1 { "front" } else { "back" }.into(),
                fps: vec![(15, 60)],
                max_zoom: 8.0,
                ev_min: -12,
                ev_max: 12,
                ev_step: 1.0 / 6.0,
                flash: true,
                face: true,
                framing: true,
                stabilize: true,
                bokeh: true,
                ..Default::default()
            })
            .collect()
    }

    fn found(id: &str, name: &str) -> Found {
        Found { ann: lumicam_proto::Announce { v: 2, id: id.into(), name: name.into(), port: 1, pairing: true }, ip: "127.0.0.9".parse().unwrap() }
    }

    const LONG: &str = "Celular com um nome muito comprido, daqueles que não cabem em lugar nenhum da janela";

    impl Win {
        fn new(tab: Tab) -> Win {
            let mut cfg = AppConfig::default();
            for (id, name) in [("a", "Galaxy"), ("b", LONG)] {
                cfg.add_device(PairedDevice { id: id.into(), name: name.into(), key_protected: String::new(), last_ip: "192.168.100.200".into() });
            }
            let (tx, rx) = channel();
            let sh = Arc::new(Shared::new(cfg, tx));
            sh.ui_visible.store(true, Ordering::Relaxed);
            let ctx = egui::Context::default();
            setup_style(&ctx);
            let mut app = App::new(sh.clone(), &ctx);
            app.tab = tab;
            Win { app, ctx, sh, rx }
        }

        /// Um quadro na menor janela permitida. Devolve cada texto e onde ele ficou.
        fn frame(&mut self, events: Vec<egui::Event>) -> Vec<(String, Rect)> {
            let mut v = Vec::new();
            for s in &self.draw(640.0, events) {
                if let egui::Shape::Text(t) = &s.shape {
                    v.push((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2())));
                }
            }
            v
        }

        fn draw(&mut self, height: f32, events: Vec<egui::Event>) -> Vec<egui::epaint::ClippedShape> {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, height))), events, ..Default::default() };
            let app = &mut self.app;
            self.ctx.run(input, |ctx| app.update(ctx)).shapes
        }

        /// O painel da direita inteiro, sem rolagem: nada passa da margem e todos os seletores
        /// começam e terminam no mesmo lugar.
        fn check_panel(&mut self, case: &str) {
            // a borda de 1 px do painel empurra o conteúdo
            let (left, right) = (1001.0 - PANEL_W + EDGE as f32, 1001.0 - EDGE as f32);
            self.draw(4000.0, vec![]);
            self.draw(4000.0, vec![]);
            let mut tracks = 0;
            for s in self.draw(4000.0, vec![]) {
                let r = s.shape.visual_bounding_rect();
                // só o conteúdo: fora o visor, o cabeçalho, as abas e o fundo do painel
                if !r.is_positive() || r.left() < 1000.0 - PANEL_W + 2.0 || r.top() < 56.0 + 64.0 {
                    continue;
                }
                let what = match &s.shape {
                    egui::Shape::Text(t) => t.galley.text().to_string(),
                    _ => "forma".into(),
                };
                assert!(r.left() >= left - 1.0 && r.right() <= right + 1.0, "{case}: {what} fora da margem, {r:?}");
                if let egui::Shape::Rect(b) = &s.shape {
                    if b.fill == WELL && b.corner_radius == CornerRadius::same(10) && b.rect.left() > left + 1.0 {
                        tracks += 1;
                        assert!((b.rect.left() - (left + LABEL_W + S2)).abs() < 1.0 && (b.rect.right() - right).abs() < 1.0, "{case}: seletor desalinhado, {:?}", b.rect);
                    }
                }
            }
            assert!(tracks > 0, "{case}: nenhum seletor achado");
        }

        /// Um quadro em que o Windows avisa que a janela vai fechar.
        fn close_frame(&mut self) {
            let mut input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 640.0))), ..Default::default() };
            input.viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
            let app = &mut self.app;
            let _ = self.ctx.run(input, |ctx| app.update(ctx));
        }

        fn rects(&mut self, text: &str) -> Vec<Rect> {
            self.frame(vec![]);
            self.frame(vec![]).into_iter().filter(|(s, _)| s.contains(text)).map(|(_, r)| r).collect()
        }

        fn click(&mut self, text: &str, nth: usize) {
            let all = self.rects(text);
            self.click_at(all.get(nth).unwrap_or_else(|| panic!("\"{text}\" não está na tela")).center());
        }

        fn click_at(&mut self, pos: egui::Pos2) {
            let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            self.frame(vec![egui::Event::PointerMoved(pos)]);
            self.frame(vec![button(true)]);
            self.frame(vec![button(false)]);
        }

        fn sent(&self) -> Vec<String> {
            self.rx
                .try_iter()
                .map(|c| match c {
                    Cmd::Choose(id) => format!("usar {id}"),
                    Cmd::Forget(id) => format!("esquecer {id}"),
                    Cmd::KeepCurrent => "manter".into(),
                    Cmd::Scan => "procurar".into(),
                    _ => "outro".into(),
                })
                .collect()
        }
    }

    #[test]
    fn clicking_a_phone_answers_the_question() {
        let mut w = Win::new(Tab::Camera);
        w.sh.set(|s| {
            s.phase = Phase::Choosing;
            s.choices = vec![found("a", "Galaxy"), found("b", LONG)];
        });
        w.click("Galaxy", 0);
        assert_eq!(w.sent(), ["usar a"]);
        w.click("Celular com um nome", 0);
        assert_eq!(w.sent(), ["usar b"]);
    }

    #[test]
    fn notice_switches_or_keeps() {
        let mut w = Win::new(Tab::Camera);
        w.sh.set(|s| {
            s.phase = Phase::Streaming;
            s.current = "a".into();
            s.offer = Some(found("b", LONG));
        });
        w.click(t("ph.switch"), 0);
        w.click(t("ph.keep_current"), 0);
        assert_eq!(w.sent(), ["usar b", "manter"]);
    }

    #[test]
    fn phone_tab_acts_on_the_right_phone() {
        let mut w = Win::new(Tab::Phone);
        w.sh.set(|s| {
            s.phase = Phase::Streaming;
            s.current = "a".into();
            s.device_ip = "192.168.100.200".into();
            s.others = vec![found("b", LONG)];
        });
        assert_eq!(w.rects(t("ph.use")).len(), 1, "o que está em uso não tem \"Usar este\"");
        w.click(t("ph.use"), 0);
        assert_eq!(w.sent(), ["usar b"]);
        // esquecer pede confirmação, e só do celular clicado
        w.click(t("ph.forget"), 1);
        assert!(w.sent().is_empty());
        assert_eq!(w.app.forget_confirm.as_deref(), Some("b"));
        let all = w.rects(t("ph.forget"));
        w.click(t("ph.forget"), all.len() - 1);
        assert_eq!(w.sent(), ["esquecer b"], "sobrou um pareado: não abre o pareamento");
        assert!(!w.app.pair_open);
    }

    #[test]
    fn long_names_stay_inside_the_window() {
        let mut w = Win::new(Tab::Phone);
        w.sh.set(|s| {
            s.phase = Phase::Choosing;
            s.choices = (0..5).map(|i| found(&i.to_string(), LONG)).collect();
            s.offer = Some(found("b", LONG));
        });
        for (s, r) in { w.frame(vec![]); w.frame(vec![]) } {
            if s.contains("Celular com um nome") {
                assert!(r.left() >= 0.0 && r.right() <= 1000.0 && r.bottom() <= 640.0, "{s}: {r:?}");
            }
        }
        // sobrepor a etiqueta de "Usar este" ou "Esquecer" também é vazar
        let name = w.rects("Celular com um nome").into_iter().filter(|r| r.left() > 1000.0 - PANEL_W).last().unwrap();
        let forget = w.rects(t("ph.forget")).into_iter().last().unwrap();
        assert!(name.right() < forget.left(), "{name:?} x {forget:?}");
    }

    #[test]
    fn panel_stays_aligned_with_any_number_of_lenses() {
        for lang in ["pt", "en"] {
            i18n::set(lang);
            for n in [1, 2, 3, 4, 5, 6, 8, 12] {
                let mut w = Win::new(Tab::Camera);
                w.sh.set(|s| s.cameras = lenses(n));
                w.check_panel(&format!("{lang}, {n} lentes"));
            }
        }
    }

    #[test]
    fn every_tab_stays_inside_the_panel() {
        for lang in ["pt", "en"] {
            i18n::set(lang);
            for (tab, name) in [(Tab::Effects, "Efeitos"), (Tab::Sound, "Som"), (Tab::Phone, "Celular"), (Tab::App, "App")] {
                for bg in [Bg::None, Bg::Blur, Bg::Image, Bg::Color] {
                    let mut w = Win::new(tab);
                    w.app.outputs = vec![("x".into(), LONG.into())];
                    w.sh.update_cfg(|c| {
                        c.fx.bg = bg;
                        c.fx.cutout = if bg == Bg::Color { Cutout::Chroma } else { Cutout::Ai };
                        c.fx.preset = Preset::Enhance;
                        c.fx.lut = format!("C:\\{LONG}.cube");
                        c.audio_device = "x".into();
                        c.telemetry = true;
                    });
                    w.app.pair_open = true;
                    w.app.forget_confirm = Some("b".into());
                    w.sh.set(|s| {
                        s.phase = Phase::Streaming;
                        s.others = vec![found("b", LONG)];
                        s.discovered = vec![found("c", LONG)];
                        s.phone = Some(lumicam_proto::Status { battery: 100, charging: true, temp_c: 45.5, current_ma: -1234, audio: true, audio_drops: 99_999, ..Default::default() });
                    });
                    w.check_panel(&format!("{lang}, aba {name}, fundo {bg:?}"));
                }
            }
        }
    }

    #[test]
    fn each_lens_button_picks_its_own_lens() {
        for lang in ["pt", "en"] {
            i18n::set(lang);
            for n in [1, 2, 3, 5, 8] {
                let mut w = Win::new(Tab::Camera);
                let cams = lenses(n);
                w.sh.set(|s| s.cameras = cams.clone());
                // da última para a primeira: cada clique troca de verdade
                for c in cams.iter().rev() {
                    let label = camera_label(&cams, c);
                    w.frame(vec![]);
                    let r = w.frame(vec![]).into_iter().find(|(s, _)| *s == label).unwrap_or_else(|| panic!("{lang}, {n} lentes: falta {label}")).1;
                    w.click_at(r.center());
                    assert_eq!(w.sh.cfg().camera, c.id, "{lang}, {n} lentes: {label}");
                }
            }
        }
    }

    #[test]
    fn close_button_hides_to_the_tray() {
        let mut w = Win::new(Tab::Camera);
        w.frame(vec![]);
        w.close_frame();
        assert!(!w.sh.ui_visible.load(Ordering::Relaxed));
    }

    #[test]
    fn showing_again_while_it_closes_wins() {
        let mut w = Win::new(Tab::Camera);
        w.frame(vec![]);
        w.sh.set_visible(false);
        w.frame(vec![]);
        w.sh.set_visible(true);
        w.close_frame();
        assert!(w.sh.ui_visible.load(Ordering::Relaxed), "a última ordem foi mostrar");
    }
}
