//! Atalho "Lumicam" no menu Iniciar, para achar o app pela pesquisa do Windows.
//!
//! Na instalação da câmera (que roda como administrador) o atalho vai para o menu de todos os
//! usuários. Quem já tem o app em `Program Files` e ainda não tem atalho ganha um no menu do
//! próprio usuário ao abrir o app, sem pedir administrador.

use std::path::{Path, PathBuf};
use windows::core::{Interface, HSTRING};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

const FOLDER: &str = "Lumicam";
const NAME: &str = "Lumicam.lnk";

fn programs(all_users: bool) -> Option<PathBuf> {
    let base = std::env::var(if all_users { "ProgramData" } else { "APPDATA" }).ok()?;
    Some(PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs").join(FOLDER))
}

/// Já existe um atalho, em qualquer um dos dois menus?
pub fn exists() -> bool {
    [true, false].iter().any(|&a| programs(a).map(|d| d.join(NAME).exists()).unwrap_or(false))
}

/// Cria (ou refaz) o atalho apontando para este .exe.
pub fn create(all_users: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = programs(all_users).ok_or("pasta do menu Iniciar não encontrada")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("criar {}: {e}", dir.display()))?;
    let lnk = dir.join(NAME);
    // thread própria: o COM precisa de um apartamento só dele, sem mexer no da janela
    std::thread::spawn(move || write_lnk(&exe, &lnk)).join().map_err(|_| "falha ao criar o atalho".to_string())?
}

fn write_lnk(exe: &Path, lnk: &Path) -> Result<(), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
        link.SetPath(&HSTRING::from(exe.as_os_str())).map_err(|e| e.to_string())?;
        if let Some(d) = exe.parent() {
            let _ = link.SetWorkingDirectory(&HSTRING::from(d.as_os_str()));
        }
        let _ = link.SetDescription(&HSTRING::from("Celular como webcam e caixa de som do PC"));
        let _ = link.SetIconLocation(&HSTRING::from(exe.as_os_str()), 0);
        link.cast::<IPersistFile>().map_err(|e| e.to_string())?.Save(&HSTRING::from(lnk.as_os_str()), true).map_err(|e| e.to_string())
    }
}

/// Apaga a pasta do atalho nos dois menus (ao remover a câmera).
pub fn remove() {
    for a in [true, false] {
        if let Some(d) = programs(a) {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cria no menu de um APPDATA falso: `cargo test -p lumicam start_menu -- --ignored`
    #[test]
    #[ignore]
    fn start_menu() {
        let fake = std::env::temp_dir().join(format!("lumicam-appdata-{}", std::process::id()));
        std::env::set_var("APPDATA", &fake);
        create(false).unwrap();
        let lnk = fake.join(r"Microsoft\Windows\Start Menu\Programs\Lumicam\Lumicam.lnk");
        assert!(lnk.exists());
        assert!(exists());
        let _ = std::fs::remove_dir_all(&fake);
    }

    #[test]
    fn writes_a_shortcut() {
        let dir = std::env::temp_dir().join(format!("lumicam-lnk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lnk = dir.join(NAME);
        write_lnk(&std::env::current_exe().unwrap(), &lnk).unwrap();
        let bytes = std::fs::read(&lnk).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        // cabeçalho de um .lnk: tamanho 0x4C e a CLSID do ShellLink
        assert_eq!(&bytes[..4], &[0x4C, 0, 0, 0]);
        assert!(bytes.len() > 100);
    }
}
