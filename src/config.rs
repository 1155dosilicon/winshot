//! Config em `%LOCALAPPDATA%\winshot\config.toml`, criada automaticamente na primeira execução.
//!
//! Campos ausentes recebem os valores padrão (`serde` default) e um TOML inválido faz o programa
//! usar os padrões em vez de quebrar. O arquivo do usuário nunca é reescrito depois de criado.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::slice;

use serde::Deserialize;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{FOLDERID_Pictures, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

/// Conteúdo gravado em `config.toml` na primeira execução (e valor padrão de cada campo).
pub const CONTEUDO_PADRAO: &str = "[geral]\n\
pasta_saida = \"\"          # vazio = pasta Imagens do usuário\\Capturas\n\
salvar_arquivo = true\n\
copiar_clipboard = true\n\
qualidade_png = \"rapida\"  # \"rapida\" | \"padrao\" | \"maxima\"\n\
\n\
[overlay]\n\
cor_borda = \"#00B4FF\"\n\
opacidade_mascara = 120   # 0..255\n\
mostrar_dimensoes = true\n";

/// Nome da subpasta de `Imagens` usada quando `pasta_saida` está vazia.
pub const SUBPASTA_PADRAO: &str = "Capturas";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    pub geral: Geral,
    pub overlay: Overlay,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Geral {
    /// Pasta onde o PNG é gravado; vazia = `Imagens\Capturas` do usuário.
    pub pasta_saida: String,
    pub salvar_arquivo: bool,
    pub copiar_clipboard: bool,
    /// `"rapida"` | `"padrao"` | `"maxima"` (ver [`QualidadePng::parsear`]).
    pub qualidade_png: String,
}

impl Default for Geral {
    fn default() -> Self {
        Self {
            pasta_saida: String::new(),
            salvar_arquivo: true,
            copiar_clipboard: true,
            qualidade_png: "rapida".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Overlay {
    /// Cor da borda da seleção, no formato `#RRGGBB`.
    pub cor_borda: String,
    /// Opacidade da máscara preta fora da seleção, de 0 a 255 (fora do intervalo é ajustada).
    pub opacidade_mascara: i64,
    pub mostrar_dimensoes: bool,
}

impl Default for Overlay {
    fn default() -> Self {
        Self { cor_borda: "#00B4FF".to_string(), opacidade_mascara: 120, mostrar_dimensoes: true }
    }
}

impl Overlay {
    /// Opacidade da máscara ajustada para o intervalo 0..255.
    pub fn mascara(&self) -> u8 {
        opacidade_mascara(self.opacidade_mascara)
    }
}

/// Ajusta a opacidade lida da config (aceita qualquer inteiro) para 0..255.
pub fn opacidade_mascara(valor: i64) -> u8 {
    valor.clamp(0, 255) as u8
}

/// Nível de compressão do PNG (`qualidade_png` na config).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualidadePng {
    Rapida,
    Padrao,
    Maxima,
}

impl QualidadePng {
    /// Converte o texto da config; qualquer valor desconhecido (ou vazio) vira `"padrao"`.
    pub fn parsear(valor: &str) -> Self {
        match valor.trim().to_lowercase().as_str() {
            "rapida" | "rápida" => Self::Rapida,
            "maxima" | "máxima" => Self::Maxima,
            _ => Self::Padrao,
        }
    }
}

/// Caminho do arquivo de config, ou `None` se `%LOCALAPPDATA` não estiver definida.
pub fn caminho_config() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("winshot").join("config.toml"))
}

/// Lê a config; se o arquivo não existir, cria com o conteúdo padrão. Nunca falha: qualquer erro
/// (leitura, parse) devolve os valores padrão.
pub fn carregar() -> Config {
    let Some(caminho) = caminho_config() else {
        return Config::default();
    };
    match fs::read_to_string(&caminho) {
        Ok(texto) => parsear(&texto),
        Err(_) => {
            // Arquivo ilegível ou inválido (ex.: salvo em UTF-16) não é sobrescrito.
            if !caminho.exists() {
                criar_padrao(&caminho);
            }
            Config::default()
        }
    }
}

/// Interpreta o texto de um `config.toml`; TOML inválido devolve os valores padrão.
pub fn parsear(texto: &str) -> Config {
    toml::from_str(texto).unwrap_or_default()
}

/// Grava a config padrão (criando as pastas). Falha em silêncio: o programa segue com os padrões.
fn criar_padrao(caminho: &Path) {
    if let Some(pasta) = caminho.parent()
        && fs::create_dir_all(pasta).is_ok()
    {
        let _ = fs::write(caminho, CONTEUDO_PADRAO);
    }
}

/// Pasta de saída efetiva: `--pasta` da linha de comando, senão `pasta_saida` da config, senão
/// `Imagens\Capturas`.
pub fn resolver_pasta_saida(config: &Config, pasta_cli: Option<&OsStr>) -> PathBuf {
    if let Some(pasta) = pasta_cli {
        return PathBuf::from(pasta);
    }
    if !config.geral.pasta_saida.trim().is_empty() {
        return PathBuf::from(config.geral.pasta_saida.trim());
    }
    pasta_imagens().map_or_else(|| PathBuf::from("."), |imagens| imagens.join(SUBPASTA_PADRAO))
}

/// Pasta `Imagens` conhecida do usuário (funciona em Windows localizado). Se a API falhar, usa
/// `%USERPROFILE%\Pictures`; sem essa variável, devolve `None`.
pub fn pasta_imagens() -> Option<PathBuf> {
    if let Some(pasta) = pasta_imagens_conhecida() {
        return Some(pasta);
    }
    std::env::var_os("USERPROFILE").map(|perfil| PathBuf::from(perfil).join("Pictures"))
}

fn pasta_imagens_conhecida() -> Option<PathBuf> {
    // SAFETY: `rfid` aponta para uma GUID estática, `caminho` só é lido depois de a chamada dar
    // certo e a memória devolvida pelo sistema é liberada com CoTaskMemFree.
    unsafe {
        let mut caminho: *mut u16 = ptr::null_mut();
        let resultado = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT as u32, ptr::null_mut(), &mut caminho);
        if resultado < 0 || caminho.is_null() {
            return None;
        }
        let texto = ler_string_larga(caminho);
        CoTaskMemFree(caminho.cast());
        (!texto.is_empty()).then(|| PathBuf::from(texto))
    }
}

/// Copia uma string UTF-16 terminada em nulo devolvida pelo sistema.
///
/// # Safety
///
/// `ptr` precisa apontar para uma string UTF-16 terminada em nulo válida.
unsafe fn ler_string_larga(ptr: *const u16) -> String {
    // SAFETY: garantido pelo chamador (terminador nulo presente), então o avanço nunca passa dele.
    let comprimento = unsafe {
        let mut comprimento = 0;
        while *ptr.add(comprimento) != 0 {
            comprimento += 1;
        }
        comprimento
    };
    // SAFETY: `comprimento` caracteres foram verificados até o terminador.
    unsafe { String::from_utf16_lossy(slice::from_raw_parts(ptr, comprimento)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conteudo_padrao_tem_os_campos_do_formato() {
        // Mesmo texto da especificação, comentários incluídos.
        assert!(CONTEUDO_PADRAO.contains("pasta_saida = \"\"          # vazio = pasta Imagens do usuário\\Capturas"));
        assert!(CONTEUDO_PADRAO.contains("qualidade_png = \"rapida\"  # \"rapida\" | \"padrao\" | \"maxima\""));
        assert!(CONTEUDO_PADRAO.contains("cor_borda = \"#00B4FF\"\n"));
        assert!(CONTEUDO_PADRAO.contains("opacidade_mascara = 120   # 0..255\n"));
        assert!(CONTEUDO_PADRAO.contains("mostrar_dimensoes = true\n"));
        assert_eq!(CONTEUDO_PADRAO.lines().count(), 10);
    }

    #[test]
    fn conteudo_padrao_e_valido_e_igual_aos_defaults() {
        assert_eq!(parsear(CONTEUDO_PADRAO), Config::default());
    }

    #[test]
    fn toml_vazio_usa_todos_os_defaults() {
        assert_eq!(parsear(""), Config::default());
    }

    #[test]
    fn campos_ausentes_ganham_default() {
        let cfg = parsear("[geral]\nsalvar_arquivo = false\n");
        assert!(!cfg.geral.salvar_arquivo);
        assert_eq!(cfg.geral, Geral { salvar_arquivo: false, ..Geral::default() });
        assert_eq!(cfg.overlay, Overlay::default());

        let cfg = parsear("[overlay]\nopacidade_mascara = 200\ncor_borda = \"#FF0000\"\n");
        assert_eq!(cfg.geral, Geral::default());
        assert_eq!(cfg.overlay.opacidade_mascara, 200);
        assert_eq!(cfg.overlay.cor_borda, "#FF0000");
        assert!(cfg.overlay.mostrar_dimensoes);
    }

    #[test]
    fn toml_invalido_usa_defaults_sem_quebrar() {
        assert_eq!(parsear("[geral quebra"), Config::default());
        assert_eq!(parsear("pasta_saida = "), Config::default());
        // Tipo errado também é inválido.
        assert_eq!(parsear("[geral]\nsalvar_arquivo = \"sim\"\n"), Config::default());
        assert_eq!(parsear("[overlay]\nopacidade_mascara = \"meio\"\n"), Config::default());
        // Chave duplicada.
        assert_eq!(parsear("[geral]\nsalvar_arquivo = true\nsalvar_arquivo = false\n"), Config::default());
    }

    #[test]
    fn chaves_desconhecidas_sao_ignoradas() {
        let cfg = parsear("[geral]\npasta_saida = \"D:\\\\shots\"\napelido = \"x\"\n[overlay]\nnova_opcao = 1\n");
        assert_eq!(cfg.geral.pasta_saida, "D:\\shots");
        assert_eq!(cfg.overlay, Overlay::default());
    }

    #[test]
    fn opacidade_e_ajustada_ao_intervalo() {
        assert_eq!(opacidade_mascara(-5), 0);
        assert_eq!(opacidade_mascara(0), 0);
        assert_eq!(opacidade_mascara(120), 120);
        assert_eq!(opacidade_mascara(255), 255);
        assert_eq!(opacidade_mascara(300), 255);
        assert_eq!(opacidade_mascara(i64::MAX), 255);
        assert_eq!(opacidade_mascara(i64::MIN), 0);
    }

    #[test]
    fn qualidade_png_mapeia_valores_conhecidos_e_desconhecidos() {
        assert_eq!(QualidadePng::parsear("rapida"), QualidadePng::Rapida);
        assert_eq!(QualidadePng::parsear("padrao"), QualidadePng::Padrao);
        assert_eq!(QualidadePng::parsear("maxima"), QualidadePng::Maxima);
        assert_eq!(QualidadePng::parsear(" Maxima "), QualidadePng::Maxima);
        // Desconhecido ou vazio cai em "padrao".
        assert_eq!(QualidadePng::parsear(""), QualidadePng::Padrao);
        assert_eq!(QualidadePng::parsear("ultra"), QualidadePng::Padrao);
    }

    #[test]
    fn pasta_de_saida_segue_a_precedencia() {
        let mut cfg = Config::default();

        // Padrão: pasta Imagens + Capturas.
        let padrao = resolver_pasta_saida(&cfg, None);
        assert_eq!(padrao.file_name().and_then(OsStr::to_str), Some(SUBPASTA_PADRAO));
        let imagens = pasta_imagens();
        assert_eq!(padrao.parent(), imagens.as_deref());

        // Config.
        cfg.geral.pasta_saida = "E:\\capturas".to_string();
        assert_eq!(resolver_pasta_saida(&cfg, None), PathBuf::from("E:\\capturas"));

        // A linha de comando vence a config.
        cfg.geral.pasta_saida = "  ".to_string(); // só espaços = vazia
        assert_eq!(resolver_pasta_saida(&cfg, Some(OsStr::new("C:\\tmp"))), PathBuf::from("C:\\tmp"));
        assert_eq!(resolver_pasta_saida(&cfg, None), padrao);
    }

    #[test]
    fn criar_o_arquivo_padrao_grava_o_conteudo_exato() {
        let dir = tempfile::tempdir().expect("pasta temporária");
        let caminho = dir.path().join("winshot").join("config.toml");
        criar_padrao(&caminho);
        assert_eq!(fs::read_to_string(&caminho).expect("config criada"), CONTEUDO_PADRAO);
        assert_eq!(parsear(&fs::read_to_string(&caminho).unwrap()), Config::default());
    }
}
