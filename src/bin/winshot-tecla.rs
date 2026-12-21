#![windows_subsystem = "windows"]
//! winshot-tecla: abre o winshot com Print Screen ou Win+Shift+S.
//!
//! Auxiliar opcional que fica residente, dormindo até a tecla ser apertada. Abre o `winshot.exe`
//! que estiver na mesma pasta. Quem ativa e desativa é o `instalar.ps1` (`-Tecla` e `-RemoverTecla`),
//! que também desliga os atalhos nativos do Windows.
//!
//! Códigos de saída: 0 se já houver outra instância, 1 se não achar a própria pasta, 2 se não
//! conseguir registrar nenhuma das teclas.

use std::process::{Child, Command};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MOD_NOREPEAT, RegisterHotKey,
    SendInput, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_SNAPSHOT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, PostThreadMessageW, SetWindowsHookExW,
    WH_KEYBOARD_LL, WM_APP, WM_HOTKEY, WM_KEYUP, WM_SYSKEYUP,
};

const ID_PRINT_SCREEN: i32 = 1;
const WM_CAPTURAR: u32 = WM_APP + 1;
const TECLA_S: u32 = b'S' as u32;
/// Código sem função atribuída: evita que soltar o Win abra o Menu Iniciar.
const TECLA_NEUTRA: u16 = 0xE8;

static THREAD_PRINCIPAL: AtomicU32 = AtomicU32::new(0);
/// O S do atalho está apertado e foi engolido; o soltar dele também precisa ser.
static S_ENGOLIDO: AtomicBool = AtomicBool::new(false);

/// O que fazer com um evento da tecla S.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Acao {
    /// Deixa a tecla seguir para o programa em uso.
    Passar,
    /// Descarta a tecla.
    Engolir,
    /// Descarta a tecla e abre o winshot.
    Capturar,
}

/// Decide pelo estado atual. `atalho` é Win+Shift apertados, sem Ctrl nem Alt.
fn decidir(soltou: bool, engolido: bool, atalho: bool) -> Acao {
    match (soltou, engolido, atalho) {
        // O soltar do S engolido, ou a repetição dele enquanto fica apertado.
        (_, true, _) => Acao::Engolir,
        (false, false, true) => Acao::Capturar,
        _ => Acao::Passar,
    }
}

fn apertada(tecla: u16) -> bool {
    // SAFETY: consulta sem pré-condições; o bit mais alto (sinal) indica tecla apertada.
    unsafe { GetAsyncKeyState(i32::from(tecla)) < 0 }
}

fn atalho_apertado() -> bool {
    (apertada(VK_LWIN) || apertada(VK_RWIN)) && apertada(VK_SHIFT) && !apertada(VK_CONTROL) && !apertada(VK_MENU)
}

fn enviar_tecla_neutra() {
    let evento = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: TECLA_NEUTRA, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };
    let eventos = [evento(0), evento(KEYEVENTF_KEYUP)];
    // SAFETY: o ponteiro e a contagem descrevem o array local, e o tamanho é o de INPUT.
    unsafe { SendInput(eventos.len() as u32, eventos.as_ptr(), size_of::<INPUT>() as i32) };
}

/// O Windows reserva Win+Shift+S e recusa `RegisterHotKey`, por isso o hook de teclado.
unsafe extern "system" fn hook(codigo: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if codigo == HC_ACTION as i32 {
        // SAFETY: com HC_ACTION, lparam aponta para um KBDLLHOOKSTRUCT válido durante a chamada.
        let tecla = unsafe { (*(lparam as *const KBDLLHOOKSTRUCT)).vkCode };
        if tecla == TECLA_S {
            let soltou = matches!(wparam as u32, WM_KEYUP | WM_SYSKEYUP);
            let acao = decidir(soltou, S_ENGOLIDO.load(Ordering::Relaxed), atalho_apertado());
            if acao != Acao::Passar {
                S_ENGOLIDO.store(!soltou, Ordering::Relaxed);
                if acao == Acao::Capturar {
                    enviar_tecla_neutra();
                    // SAFETY: só envia uma mensagem sem ponteiros para a thread principal.
                    unsafe { PostThreadMessageW(THREAD_PRINCIPAL.load(Ordering::Relaxed), WM_CAPTURAR, 0, 0) };
                }
                return 1;
            }
        }
    }
    // SAFETY: repassa os mesmos argumentos recebidos do sistema.
    unsafe { CallNextHookEx(null_mut(), codigo, wparam, lparam) }
}

fn rodar() -> i32 {
    // SAFETY: nome literal terminado em nulo. O handle fica aberto até o processo encerrar, de
    // propósito: é ele que garante a instância única.
    let repetida = unsafe {
        let mutex = CreateMutexW(null(), 0, windows_sys::w!("Local\\1155dosilicon.winshot-tecla"));
        mutex.is_null() || GetLastError() == ERROR_ALREADY_EXISTS
    };
    if repetida {
        return 0;
    }
    let Ok(winshot) = std::env::current_exe().map(|exe| exe.with_file_name("winshot.exe")) else {
        return 1;
    };

    // SAFETY: a tecla e o hook ficam ligados a esta thread, que roda o laço de mensagens abaixo;
    // `hook` tem a assinatura exigida e vive enquanto o processo existir.
    let ativo = unsafe {
        THREAD_PRINCIPAL.store(GetCurrentThreadId(), Ordering::Relaxed);
        let tecla = RegisterHotKey(null_mut(), ID_PRINT_SCREEN, MOD_NOREPEAT, u32::from(VK_SNAPSHOT)) != 0;
        let gancho = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), GetModuleHandleW(null()), 0);
        tecla || !gancho.is_null()
    };
    if !ativo {
        return 2;
    }

    let mut captura: Option<Child> = None;
    let mut msg = MSG::default();
    // SAFETY: msg é uma estrutura local válida; hwnd nulo recebe as mensagens da thread.
    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        let pedida = msg.message == WM_CAPTURAR || (msg.message == WM_HOTKEY && msg.wParam == ID_PRINT_SCREEN as usize);
        // Ignora a tecla enquanto a captura anterior estiver aberta.
        let aberta = captura.as_mut().is_some_and(|processo| matches!(processo.try_wait(), Ok(None)));
        if pedida && !aberta {
            captura = Command::new(&winshot).spawn().ok();
        }
    }
    0
}

fn main() {
    std::process::exit(rodar());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atalho_captura_uma_vez_e_engole_ate_soltar() {
        assert_eq!(decidir(false, false, true), Acao::Capturar);
        // Repetição com a tecla segurada, mesmo se Win ou Shift já foram soltos.
        assert_eq!(decidir(false, true, true), Acao::Engolir);
        assert_eq!(decidir(false, true, false), Acao::Engolir);
        assert_eq!(decidir(true, true, false), Acao::Engolir);
    }

    #[test]
    fn s_comum_passa_direto() {
        assert_eq!(decidir(false, false, false), Acao::Passar);
        assert_eq!(decidir(true, false, false), Acao::Passar);
        // Soltar um S que não foi engolido não pode sumir, senão a tecla fica presa.
        assert_eq!(decidir(true, false, true), Acao::Passar);
    }
}
