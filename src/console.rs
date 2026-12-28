//! Saída de texto para quem lança o winshot de um terminal ou script.
//!
//! O executável usa o subsistema `windows` e não tem console próprio. Ao ser lançado de um
//! terminal, o processo se anexa ao console do pai; quando lançado com stdio redirecionado
//! (scripts, automação), usa os handles padrão herdados. Sem nenhum canal (duplo clique no
//! Explorer), nada é escrito e os erros continuam indo para a caixa de mensagem.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::WriteFile;
use windows_sys::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetConsoleMode, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    WriteConsoleW,
};

/// Anexa o processo ao console do pai, se houver. Deve ser chamada uma vez, no início.
///
/// Falhar é normal e ignorado: sem console (lançado pelo Explorer) a saída vai para os
/// handles herdados, se existirem, ou para a caixa de mensagem.
pub fn anexar() {
    // SAFETY: AttachConsole não tem pré-condições sobre a memória do chamador.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

/// Handle de stdout (`erro = false`) ou stderr (`erro = true`), se válido.
fn handle(erro: bool) -> Option<HANDLE> {
    // SAFETY: GetStdHandle apenas consulta o handle padrão do processo.
    let handle = unsafe { GetStdHandle(if erro { STD_ERROR_HANDLE } else { STD_OUTPUT_HANDLE }) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE { None } else { Some(handle) }
}

/// Escreve `texto` com uma quebra de linha no stdout (ou stderr) e devolve se escreveu.
///
/// Em console usa `WriteConsoleW` (Unicode independe do code page); em pipe/arquivo usa
/// `WriteFile` com UTF-8. Sem canal disponível devolve `false` sem escrever nada.
pub fn escrever(texto: &str, erro: bool) -> bool {
    let Some(handle) = handle(erro) else { return false };
    let mut modo = 0u32;
    // SAFETY: handle veio de GetStdHandle e é válido; `modo` aponta para memória local.
    let e_console = unsafe { GetConsoleMode(handle, &mut modo) } != 0;
    if e_console {
        let texto: Vec<u16> = texto.encode_utf16().chain("\r\n".encode_utf16()).collect();
        let mut escritos = 0u32;
        // SAFETY: buffer UTF-16 vivo até o fim da chamada, com o comprimento em unidades u16.
        unsafe { WriteConsoleW(handle, texto.as_ptr(), texto.len() as u32, &mut escritos, null()) != 0 }
    } else {
        let bytes = format!("{texto}\r\n");
        let mut escritos = 0u32;
        // SAFETY: buffer vivo até o fim da chamada, com o comprimento em bytes; sem overlapped.
        unsafe { WriteFile(handle, bytes.as_ptr(), bytes.len() as u32, &mut escritos, null_mut()) != 0 }
    }
}
