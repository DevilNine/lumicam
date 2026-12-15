//! Ícone na bandeja, numa thread própria com o seu laço de mensagens do Windows: continua
//! respondendo (e o "Sair" sempre funciona) mesmo com a janela escondida.
use crate::i18n::{t, tf};
use crate::core::{Cmd, Phase, Shared};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, QS_ALLINPUT};

fn icon_with_dot(base: &[u8], w: u32, h: u32, color: Option<[u8; 3]>) -> Icon {
    let mut px = base.to_vec();
    if let Some(c) = color {
        // bolinha de status no canto inferior direito, com borda escura
        let (cx, cy, r) = (w as f32 - 7.0, h as f32 - 7.0, 6.0f32);
        for y in 0..h {
            for x in 0..w {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                let i = ((y * w + x) * 4) as usize;
                if d <= r - 1.4 {
                    px[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
                } else if d <= r {
                    px[i..i + 4].copy_from_slice(&[14, 16, 22, 255]);
                }
            }
        }
    }
    Icon::from_rgba(px, w, h).expect("ícone da bandeja")
}

pub fn spawn(sh: Arc<Shared>) {
    std::thread::Builder::new().name("bandeja".into()).spawn(move || run(sh)).ok();
}

fn label(sh: &Shared) -> (String, Option<[u8; 3]>) {
    let s = sh.status();
    match s.phase {
        Phase::Streaming => (tf("tray.streaming", &[&format!("{:.0}", s.fps_in)]), Some([61, 220, 151])),
        Phase::Paused => (t("phase.paused").into(), Some([139, 144, 160])),
        Phase::Connected => (t("phase.connected").into(), Some([61, 220, 151])),
        Phase::NotPaired => (t("phase.not_paired").into(), Some([248, 113, 113])),
        Phase::Retrying => (t("tray.no_signal").into(), Some([251, 191, 36])),
        Phase::Choosing => (t("phase.choosing").into(), Some([251, 191, 36])),
        _ => (t("phase.connecting").into(), Some([251, 191, 36])),
    }
}

fn run(sh: Arc<Shared>) {
    let img = image::load_from_memory(include_bytes!("../assets/tray.png")).expect("tray.png").to_rgba8();
    let (w, h) = img.dimensions();
    let base = img.into_raw();

    let status = MenuItem::new("Lumicam", false, None);
    let open = MenuItem::new(t("act.open"), true, None);
    let reconnect = MenuItem::new(t("act.reconnect"), true, None);
    let pause = MenuItem::new(t("act.pause"), true, None);
    let swap = MenuItem::new(t("act.swap"), true, None);
    let quit = MenuItem::new(t("act.quit_tray"), true, None);
    let menu = Menu::new();
    let _ = menu.append_items(&[&status, &PredefinedMenuItem::separator(), &open, &reconnect, &pause, &swap, &PredefinedMenuItem::separator(), &quit]);

    let tray = match TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Lumicam")
        .with_icon(icon_with_dot(&base, w, h, Some([251, 191, 36])))
        .with_menu_on_left_click(false)
        .build()
    {
        Ok(t) => t,
        Err(e) => {
            crate::log(&format!("bandeja: {e}"));
            return;
        }
    };

    let mut last = String::new();
    let mut tick = Instant::now() - Duration::from_secs(1);
    loop {
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        while let Ok(e) = MenuEvent::receiver().try_recv() {
            if e.id == open.id() {
                crate::ui::show_window(&sh);
            } else if e.id == reconnect.id() {
                sh.send(Cmd::Reconnect);
            } else if e.id == pause.id() {
                let on = sh.cfg().enabled;
                sh.send(Cmd::Enable(!on));
            } else if e.id == swap.id() {
                crate::ui::swap_camera(&sh);
            } else if e.id == quit.id() {
                crate::quit(&sh);
            }
        }
        while let Ok(e) = TrayIconEvent::receiver().try_recv() {
            match e {
                TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } | TrayIconEvent::DoubleClick { .. } => {
                    crate::ui::show_window(&sh)
                }
                _ => {}
            }
        }
        if tick.elapsed() >= Duration::from_millis(500) {
            tick = Instant::now();
            let (text, color) = label(&sh);
            if text != last {
                let _ = tray.set_tooltip(Some(tf("tray.tip", &[&text])));
                status.set_text(&text);
                let _ = tray.set_icon(Some(icon_with_dot(&base, w, h, color)));
                last = text;
            }
            pause.set_text(if sh.cfg().enabled { t("act.pause") } else { t("act.turn_on") });
        }
        unsafe {
            MsgWaitForMultipleObjects(0, std::ptr::null(), 0, 100, QS_ALLINPUT);
        }
    }
}
