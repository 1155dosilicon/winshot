#![windows_subsystem = "windows"]
//! winshot: captura de tela para Windows 10/11.
//!
//! Programa de uso único — abre, captura, salva e/ou copia, e encerra. Não fica residente.
//!
//! Modos:
//!   `winshot.exe`            congela a tela e deixa escolher um retângulo com o mouse
//!   `winshot.exe --tela`     captura na hora a tela virtual inteira (todos os monitores)
//!   `winshot.exe --janela`   captura a janela em primeiro plano, sem a sombra invisível
//!
//! Flags, combináveis com os modos:
//!   `--pasta <DIR>`   grava o PNG em `<DIR>` em vez da pasta da config
//!   `--so-salvar`     só grava o PNG; não mexe no clipboard
//!   `--so-copiar`     só copia para o clipboard; não grava arquivo
//!   `--help` / `-h`   mostra o uso no terminal (ou numa caixa) e sai sem capturar
//!
//! Lançado de um terminal ou script, o uso, os erros e o caminho do PNG salvo saem como
//! texto (stdout/stderr); sem terminal, os erros vão para uma caixa de mensagem.
//!
//! No overlay: arrastar com o botão esquerdo confirma o recorte, Enter captura a tela inteira,
//! Esc ou o botão direito cancela. A config fica em `%LOCALAPPDATA%\winshot\config.toml`.

mod captura;
mod config;
mod console;
mod overlay;
mod saida;
mod tempo;

use std::ffi::OsString;
use std::ptr::null_mut;

use captura::ImagemBgra;
use config::QualidadePng;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW,
};
use windows_sys::core::BOOL;

/// Como capturar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Modo {
    /// Modo padrão: overlay para escolher um retângulo.
    Selecao,
    /// `--tela`: a tela virtual inteira.
    Tela,
    /// `--janela`: a janela em primeiro plano.
    Janela,
}

/// Flag de saída da linha de comando; sobrescreve a config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Saida {
    /// `--so-salvar`
    SoSalvar,
    /// `--so-copiar`
    SoCopiar,
}

impl Saida {
    /// (grava o arquivo?, copia para o clipboard?)
    fn flags(&self) -> (bool, bool) {
        match self {
            Self::SoSalvar => (true, false),
            Self::SoCopiar => (false, true),
        }
    }
}

/// Opções válidas da linha de comando.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Cli {
    modo: Modo,
    /// `--pasta`: pasta de saída que vence a da config.
    pasta: Option<OsString>,
    /// `--so-salvar` ou `--so-copiar`; `None` usa a config.
    saida: Option<Saida>,
}

const USO: &str = "Uso: winshot.exe [--tela | --janela] [--pasta <pasta>] [--so-salvar | --so-copiar]";

/// Texto completo do `--help`: o uso e o efeito de cada flag.
const AJUDA: &str = concat!(
    "winshot - captura de tela para Windows 10/11\n\n",
    "Uso: winshot.exe [--tela | --janela] [--pasta <pasta>] [--so-salvar | --so-copiar]\n\n",
    "Sem flags de modo, abre o overlay para selecionar um retângulo com o mouse.\n\n",
    "  --tela          captura a tela virtual inteira (todos os monitores), sem overlay\n",
    "  --janela        captura a janela em primeiro plano\n",
    "  --pasta <DIR>   grava o PNG em <DIR> em vez da pasta configurada\n",
    "  --so-salvar     apenas grava o PNG (não altera o clipboard)\n",
    "  --so-copiar     apenas copia para o clipboard (não grava arquivo)\n",
    "  --help, -h      mostra esta ajuda e sai\n\n",
    "Ao salvar, imprime o caminho do PNG no stdout quando há terminal.\n",
    "Config: %LOCALAPPDATA%\\winshot\\config.toml"
);

/// `--help`, `-h` ou `/?` em qualquer posição pedem a ajuda em vez da captura.
fn pediu_ajuda(args: &[OsString]) -> bool {
    args.iter().any(|arg| arg == "--help" || arg == "-h" || arg == "/?")
}

/// Interpreta os argumentos (sem o nome do programa). Modos incompatíveis, flags de saída
/// incompatíveis, `--pasta` sem caminho e argumentos desconhecidos são erro.
fn parsear_args(args: &[OsString]) -> Result<Cli, String> {
    let mut cli = Cli { modo: Modo::Selecao, pasta: None, saida: None };
    let mut indice = 0;
    while let Some(arg) = args.get(indice).map(OsString::as_os_str) {
        if arg == "--tela" || arg == "--janela" {
            let modo = if arg == "--tela" { Modo::Tela } else { Modo::Janela };
            if cli.modo != Modo::Selecao && cli.modo != modo {
                return Err(format!("--tela e --janela não podem ser usados juntos.\n\n{USO}"));
            }
            cli.modo = modo;
        } else if arg == "--so-salvar" || arg == "--so-copiar" {
            let saida = if arg == "--so-salvar" { Saida::SoSalvar } else { Saida::SoCopiar };
            if cli.saida.is_some() && cli.saida != Some(saida) {
                return Err(format!("--so-salvar e --so-copiar não podem ser usados juntos.\n\n{USO}"));
            }
            cli.saida = Some(saida);
        } else if arg == "--pasta" {
            let Some(pasta) = args.get(indice + 1) else {
                return Err(format!("--pasta precisa de uma pasta depois dela.\n\n{USO}"));
            };
            if pasta.is_empty() {
                return Err(format!("--pasta não pode estar vazia.\n\n{USO}"));
            }
            cli.pasta = Some(pasta.clone());
            indice += 1; // pula o caminho, que não deve ser lido como flag
        } else {
            return Err(format!("Argumento desconhecido: {}\n\n{USO}", arg.to_string_lossy()));
        }
        indice += 1;
    }
    Ok(cli)
}

/// Ativa o DPI por monitor v2: pixels físicos 1:1 entre a captura, o overlay e o cursor.
///
/// `SetProcessDpiAwarenessContext` só existe do Windows 10 1703 em diante, por isso é carregada em
/// tempo de execução: em versões mais antigas a chamada não acontece e vale o manifesto, que é a
/// garantia principal.
fn configurar_dpi() {
    type Funcao = unsafe extern "system" fn(DPI_AWARENESS_CONTEXT) -> BOOL;
    // SAFETY: GetModuleHandleW aceita um nome de módulo literal terminado em nulo; o endereço de
    // SetProcessDpiAwarenessContext só é convertido para a assinatura correta se existir.
    unsafe {
        let user32 = GetModuleHandleW(windows_sys::w!("user32.dll"));
        if user32.is_null() {
            return;
        }
        let Some(endereco) = GetProcAddress(user32, windows_sys::s!("SetProcessDpiAwarenessContext")) else {
            return;
        };
        let funcao: Funcao = std::mem::transmute(endereco);
        funcao(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// Mostra a mensagem numa caixa (para quando não há terminal); `erro` escolhe o ícone.
fn mostrar_caixa(mensagem: &str, erro: bool) {
    let texto: Vec<u16> = mensagem.encode_utf16().chain(std::iter::once(0)).collect();
    let icone = if erro { MB_ICONERROR } else { MB_ICONINFORMATION };
    // SAFETY: as duas strings estão terminadas em nulo e não têm janela dona.
    unsafe {
        MessageBoxW(
            null_mut(),
            texto.as_ptr(),
            windows_sys::w!("winshot"),
            MB_OK | icone | MB_SETFOREGROUND | MB_TOPMOST,
        )
    };
}

/// Executa o programa e devolve o código de saída: 0 em sucesso ou cancelamento, 1 em erro.
fn rodar(args: &[OsString]) -> Result<i32, String> {
    let cli = parsear_args(args)?;
    let config = config::carregar();
    configurar_dpi();

    // As flags da linha de comando vencem a config.
    let (salvar, copiar) =
        cli.saida.map_or((config.geral.salvar_arquivo, config.geral.copiar_clipboard), |saida| saida.flags());
    if !salvar && !copiar {
        let onde =
            config::caminho_config().map_or_else(|| String::from("a config"), |caminho| caminho.display().to_string());
        return Err(format!(
            "nada a fazer: {onde} deixa salvar_arquivo e copiar_clipboard desligados.\n\n\
             Ligue um deles ou use --so-salvar / --so-copiar."
        ));
    }
    let pasta = config::resolver_pasta_saida(&config, cli.pasta.as_deref());

    // Um único ponto de captura: a tela virtual inteira, congelada no instante do disparo.
    let imagem = captura::capturar_tela_virtual().map_err(|erro| format!("falha ao capturar a tela.\n\n{erro}"))?;
    let area = match cli.modo {
        Modo::Tela => imagem.tudo(),
        Modo::Janela => area_da_janela_frente(&imagem)?,
        Modo::Selecao => match overlay::selecionar(&imagem, overlay::Aparencia::de_config(&config.overlay)) {
            Ok(overlay::Desfecho::Selecionado(retangulo)) => retangulo,
            Ok(overlay::Desfecho::TelaInteira) => imagem.tudo(),
            // Esc, botão direito ou clique acidental: sai normalmente, sem salvar nem copiar.
            Ok(overlay::Desfecho::Cancelado) => return Ok(0),
            Err(erro) => return Err(format!("falha ao abrir a seleção na tela.\n\n{erro}")),
        },
    };

    let rgb = saida::recortar_rgb(&imagem, area)?;
    if salvar {
        let carimbo = tempo::formatar(&tempo::agora());
        let qualidade = QualidadePng::parsear(&config.geral.qualidade_png);
        let caminho = saida::salvar_png(&pasta, &carimbo, &rgb, qualidade)
            .map_err(|erro| format!("falha ao salvar o PNG em {}\n\n{erro}", pasta.display()))?;
        // Quem lançou de um terminal/script recebe o caminho do arquivo gravado.
        console::escrever(&caminho.display().to_string(), false);
    }
    if copiar {
        // Sem janela dona: os dados já vão inteiros para o clipboard.
        saida::copiar_para_clipboard(&rgb, null_mut())
            .map_err(|erro| format!("falha ao copiar para o clipboard.\n\n{erro}"))?;
    }
    Ok(0)
}

/// Parte do buffer da tela virtual que ocupa a janela em primeiro plano.
fn area_da_janela_frente(imagem: &ImagemBgra) -> Result<captura::Rect, String> {
    let janela = captura::rect_janela_frente().map_err(|erro| format!("falha ao capturar a janela.\n\n{erro}"))?;
    imagem
        .area_de_tela(janela)
        .ok_or_else(|| "falha ao capturar a janela.\n\na janela em primeiro plano está fora da tela".to_string())
}

fn main() {
    console::anexar();
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if pediu_ajuda(&args) {
        if !console::escrever(AJUDA, false) {
            mostrar_caixa(AJUDA, false);
        }
        std::process::exit(0);
    }
    let codigo = match rodar(&args) {
        Ok(codigo) => codigo,
        Err(mensagem) => {
            // Com terminal, o erro sai como texto (stderr) em vez de travar numa caixa.
            if !console::escrever(&mensagem, true) {
                mostrar_caixa(&mensagem, true);
            }
            1
        }
    };
    std::process::exit(codigo);
}

/// Utilidades compartilhadas dos testes.
#[cfg(test)]
pub(crate) mod testes {
    use std::sync::{Mutex, MutexGuard};

    /// Serializa os testes que criam objetos GDI. A contagem de objetos do processo
    /// (`GetGuiResources`) é global e os testes rodam em paralelo: um teste não pode medir a
    /// contagem enquanto outro cria superfícies.
    static GDI: Mutex<()> = Mutex::new(());

    /// Segura a trava dos testes de GDI até o guard ser solto.
    pub(crate) fn travar_gdi() -> MutexGuard<'static, ()> {
        GDI.lock().unwrap_or_else(|envenenada| envenenada.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Monta `Cli` com os valores padrão e só os campos informados.
    fn esperado(modo: Modo, pasta: Option<&str>, saida: Option<Saida>) -> Cli {
        Cli { modo, pasta: pasta.map(OsString::from), saida }
    }

    fn argumentos(lista: &[&str]) -> Vec<OsString> {
        lista.iter().map(OsString::from).collect()
    }

    #[test]
    fn sem_argumentos_abre_a_selecao() {
        assert_eq!(parsear_args(&[]).expect("padrão"), esperado(Modo::Selecao, None, None));
    }

    #[test]
    fn modos_e_flags_combinam() {
        assert_eq!(parsear_args(&argumentos(&["--tela"])).expect("tela"), esperado(Modo::Tela, None, None));
        assert_eq!(parsear_args(&argumentos(&["--janela"])).expect("janela"), esperado(Modo::Janela, None, None));

        let com_pasta = esperado(Modo::Tela, Some("C:\\Capturas"), Some(Saida::SoSalvar));
        assert_eq!(
            parsear_args(&argumentos(&["--tela", "--pasta", "C:\\Capturas", "--so-salvar"])).expect("combinado"),
            com_pasta
        );
        // A ordem não importa.
        assert_eq!(
            parsear_args(&argumentos(&["--so-salvar", "--pasta", "C:\\Capturas", "--tela"])).expect("combinado"),
            com_pasta
        );
        assert_eq!(
            parsear_args(&argumentos(&["--pasta", "D:\\tmp", "--janela", "--so-copiar"])).expect("combinado"),
            esperado(Modo::Janela, Some("D:\\tmp"), Some(Saida::SoCopiar))
        );
        // A seleção (modo padrão) também aceita as flags.
        assert_eq!(
            parsear_args(&argumentos(&["--so-copiar"])).expect("seleção com flag"),
            esperado(Modo::Selecao, None, Some(Saida::SoCopiar))
        );
        // Repetir a mesma flag não é conflito; a última --pasta vence.
        assert_eq!(
            parsear_args(&argumentos(&["--tela", "--tela", "--pasta", "A", "--pasta", "B"])).expect("repetidos"),
            esperado(Modo::Tela, Some("B"), None)
        );
    }

    #[test]
    fn argumentos_invalidos_sao_erro() {
        // Modos incompatíveis.
        assert!(parsear_args(&argumentos(&["--tela", "--janela"])).is_err());
        assert!(parsear_args(&argumentos(&["--janela", "--tela"])).is_err());
        // Flags de saída incompatíveis.
        assert!(parsear_args(&argumentos(&["--so-salvar", "--so-copiar"])).is_err());
        assert!(parsear_args(&argumentos(&["--so-copiar", "--so-salvar"])).is_err());
        // --pasta sem caminho ou vazia.
        assert!(parsear_args(&argumentos(&["--pasta"])).is_err());
        assert!(parsear_args(&argumentos(&["--tela", "--pasta"])).is_err());
        assert!(parsear_args(&argumentos(&["--pasta", ""])).is_err());
        // Desconhecidos, inclusive variações de grafia.
        for invalido in ["--foo", "-tela", "--TELA", "--tela=1", "tela", "--", "-- ajuda"] {
            assert!(parsear_args(&argumentos(&[invalido])).is_err(), "{invalido} deveria ser recusado");
        }
        // Toda mensagem de erro lembra o uso.
        let erro = parsear_args(&argumentos(&["--tela", "--janela"])).expect_err("conflito");
        assert!(erro.contains(USO), "{erro}");
    }

    #[test]
    fn ajuda_e_reconhecida_em_qualquer_posicao() {
        for pedido in ["--help", "-h", "/?"] {
            assert!(pediu_ajuda(&argumentos(&[pedido])), "{pedido}");
            assert!(pediu_ajuda(&argumentos(&["--tela", pedido])), "{pedido} depois de modo");
        }
        assert!(!pediu_ajuda(&[]));
        assert!(!pediu_ajuda(&argumentos(&["--tela", "--so-salvar"])));
        // Grafias parecidas não são ajuda (e seguem sendo erro no parse).
        assert!(!pediu_ajuda(&argumentos(&["--HELP", "help", "-help"])));
    }

    #[test]
    fn flags_de_saida_definem_o_que_fazer() {
        assert_eq!(Saida::SoSalvar.flags(), (true, false));
        assert_eq!(Saida::SoCopiar.flags(), (false, true));
    }

    #[test]
    fn processo_fica_com_dpi_por_monitor_v2() {
        use windows_sys::Win32::UI::HiDpi::{
            AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetThreadDpiAwarenessContext,
        };
        // O executável de teste embute o mesmo app.manifest do programa; depois dele, configurar_dpi
        // pede o mesmo contexto de novo (sem efeito se já estiver ativo).
        configurar_dpi();
        // SAFETY: consultas sem pré-condições sobre a memória do chamador.
        let (atual, esperado) = unsafe { (GetThreadDpiAwarenessContext(), DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        // SAFETY: os dois contextos são valores válidos.
        let igual = unsafe { AreDpiAwarenessContextsEqual(atual, esperado) };
        assert_ne!(igual, 0, "o manifesto não deixou o processo com DPI por monitor v2");
    }

    #[test]
    fn caminho_com_espacos_e_argumentos_nao_unicode() {
        let pasta = OsString::from("C:\\Minhas Capturas\\área");
        let args = vec![OsString::from("--pasta"), pasta.clone()];
        assert_eq!(parsear_args(&args).expect("pasta com espaços").pasta, Some(pasta));
    }
}
