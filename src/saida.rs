//! Saída: recorte de BGRA para RGB, arquivo PNG e bitmap (CF_DIB) no clipboard.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::ptr::copy_nonoverlapping;
use std::thread;
use std::time::Duration;

use png::{BitDepth, ColorType, Compression, DeflateCompression, Filter};
use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL, HWND};
use windows_sys::Win32::Graphics::Gdi::BI_RGB;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

use crate::captura::{ImagemBgra, Rect};
use crate::config::QualidadePng;

/// Formato de clipboard "device-independent bitmap" do Windows (o valor de `CF_DIB` na Win32).
const CF_DIB: u32 = 8;

/// Tamanho de um `BITMAPINFOHEADER`, sem a tabela de cores.
const TAMANHO_CABECALHO_DIB: usize = 40;

/// Quantos sufixos `_N` são testados antes de desistir de achar um nome de arquivo livre.
const LIMITE_SUFIXOS: u32 = 10_000;

/// Tentativas de abrir o arquivo com nome livre, caso outra instância crie o mesmo nome no meio.
const TENTATIVAS_DE_SALVAR: usize = 3;

/// Imagem RGB, 3 bytes por pixel (sem alfa), linha 0 no topo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgb {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

/// Recorta `area` (coordenadas do buffer, a partir de 0) e converte de BGRA para RGB, descartando
/// o canal alfa (o GDI costuma deixá-lo em zero).
pub fn recortar_rgb(imagem: &ImagemBgra, area: Rect) -> Result<Rgb, String> {
    if imagem.pixels.len() != imagem.width * imagem.height * 4 {
        return Err("imagem com quantidade de pixels inesperada".to_string());
    }
    if area.x < 0 || area.y < 0 || area.direita > imagem.width as i32 || area.baixo > imagem.height as i32 {
        return Err("a área a recortar está fora da imagem".to_string());
    }
    let (largura, altura) = (area.largura() as usize, area.altura() as usize);
    if largura == 0 || altura == 0 {
        return Err("a área a recortar é vazia".to_string());
    }
    let mut pixels = Vec::with_capacity(largura * altura * 3);
    let (linha, inicio) = (imagem.width * 4, area.x as usize * 4);
    for y in area.y as usize..area.y as usize + altura {
        let fonte = &imagem.pixels[y * linha + inicio..][..largura * 4];
        for pixel in fonte.as_chunks::<4>().0 {
            // BGRA na origem, RGB no destino.
            pixels.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
        }
    }
    Ok(Rgb { width: largura, height: altura, pixels })
}

/// Configura o encoder conforme a qualidade pedida.
///
/// `qualidade_png` na config: `"rapida"` prioriza velocidade (DEFLATE ultra rápido e sem filtro),
/// `"padrao"` equilibra (compressão e filtro padrão) e `"maxima"` usa a compressão mais forte com
/// filtro adaptativo.
fn configurar_encoder<W: io::Write>(encoder: &mut png::Encoder<'_, W>, qualidade: QualidadePng) {
    match qualidade {
        QualidadePng::Rapida => {
            encoder.set_deflate_compression(DeflateCompression::FdeflateUltraFast);
            encoder.set_filter(Filter::NoFilter);
        }
        QualidadePng::Padrao => encoder.set_compression(Compression::Balanced),
        QualidadePng::Maxima => encoder.set_compression(Compression::High),
    }
}

/// Grava `rgb` como PNG (RGB de 8 bits) em `destino`.
pub fn codificar_png<W: io::Write>(destino: W, rgb: &Rgb, qualidade: QualidadePng) -> io::Result<()> {
    if rgb.width == 0 || rgb.height == 0 {
        return Err(io::Error::other("não dá para gravar um PNG vazio"));
    }
    if rgb.pixels.len() != rgb.width * rgb.height * 3 {
        return Err(io::Error::other("imagem com quantidade de pixels inesperada"));
    }
    let mut buf = BufWriter::new(destino);
    let Ok(largura) = u32::try_from(rgb.width) else {
        return Err(io::Error::other("imagem larga demais para PNG"));
    };
    let Ok(altura) = u32::try_from(rgb.height) else {
        return Err(io::Error::other("imagem alta demais para PNG"));
    };
    let mut encoder = png::Encoder::new(&mut buf, largura, altura);
    encoder.set_color(ColorType::Rgb);
    encoder.set_depth(BitDepth::Eight);
    configurar_encoder(&mut encoder, qualidade);
    let mut writer = encoder.write_header().map_err(erro_png)?;
    writer.write_image_data(&rgb.pixels).map_err(erro_png)?;
    writer.finish().map_err(erro_png)?;
    buf.flush()
}

fn erro_png(erro: png::EncodingError) -> io::Error {
    io::Error::other(erro)
}

/// Nome com sufixo de colisão: `0` dá `carimbo.png`, `1` dá `carimbo_1.png` e assim por diante.
pub fn nome_com_sufixo(carimbo: &str, sufixo: u32) -> String {
    if sufixo == 0 { format!("{carimbo}.png") } else { format!("{carimbo}_{sufixo}.png") }
}

/// Primeiro nome livre em `pasta` para `carimbo` (ex.: `2026-12-12_14-30-05`), acrescentando
/// `_1`, `_2`... enquanto o nome já existir.
pub fn nome_arquivo_livre(pasta: &Path, carimbo: &str) -> Result<PathBuf, String> {
    nome_livre_ate(pasta, carimbo, LIMITE_SUFIXOS)
        .ok_or_else(|| format!("não há nome de arquivo livre para \"{carimbo}\" em {}", pasta.display()))
}

/// `None` se os `limite` primeiros nomes (sem sufixo e com sufixos `_1`..) já existirem.
fn nome_livre_ate(pasta: &Path, carimbo: &str, limite: u32) -> Option<PathBuf> {
    (0..limite).map(|sufixo| pasta.join(nome_com_sufixo(carimbo, sufixo))).find(|caminho| !caminho.exists())
}

/// Cria a pasta se preciso e grava o PNG com nome livre (`carimbo.png`, `carimbo_1.png`...).
/// Devolve o caminho gravado. Em caso de erro de escrita, o arquivo parcial é removido.
pub fn salvar_png(pasta: &Path, carimbo: &str, rgb: &Rgb, qualidade: QualidadePng) -> io::Result<PathBuf> {
    std::fs::create_dir_all(pasta)?;
    for _ in 0..TENTATIVAS_DE_SALVAR {
        let caminho = nome_arquivo_livre(pasta, carimbo).map_err(io::Error::other)?;
        // `create_new` falha se o nome foi tomado entre a busca e a criação; aí o sufixo seguinte é tentado.
        let arquivo = match File::options().write(true).create_new(true).open(&caminho) {
            Ok(arquivo) => arquivo,
            Err(erro) if erro.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(erro) => return Err(erro),
        };
        if let Err(erro) = codificar_png(arquivo, rgb, qualidade) {
            // Não deixa um PNG pela metade na pasta.
            let _ = std::fs::remove_file(&caminho);
            return Err(erro);
        }
        return Ok(caminho);
    }
    Err(io::Error::other("não foi possível achar um nome de arquivo livre"))
}

/// Cabeçalho `BITMAPINFOHEADER` (40 bytes) de um DIB de 32 bpp BI_RGB, bottom-up.
fn cabecalho_dib(largura: i32, altura: i32, tamanho: u32) -> [u8; TAMANHO_CABECALHO_DIB] {
    let campos: [u32; 10] = [
        TAMANHO_CABECALHO_DIB as u32, // biSize
        largura as u32,               // biWidth
        altura as u32,                // biHeight: positivo = bottom-up
        1 | (32 << 16),               // biPlanes | biBitCount
        BI_RGB,                       // biCompression
        tamanho,                      // biSizeImage
        0,                            // biXPelsPerMeter
        0,                            // biYPelsPerMeter
        0,                            // biClrUsed
        0,                            // biClrImportant
    ];
    let mut bytes = [0u8; TAMANHO_CABECALHO_DIB];
    for (i, campo) in campos.iter().enumerate() {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&campo.to_le_bytes());
    }
    bytes
}

/// Monta o bloco `CF_DIB`: `BITMAPINFOHEADER` seguido dos pixels em BGRA.
///
/// A altura do cabeçalho é **positiva** (bottom-up): a primeira linha do bloco é a de baixo da
/// imagem, como os aplicativos mais antigos esperam. O alfa vai com 255 para nenhum programa
/// enxergar transparência onde não há.
pub fn montar_dib(rgb: &Rgb) -> Result<Vec<u8>, String> {
    if rgb.width == 0 || rgb.height == 0 {
        return Err("imagem vazia: não há o que copiar".to_string());
    }
    if rgb.pixels.len() != rgb.width * rgb.height * 3 {
        return Err("imagem com quantidade de pixels inesperada".to_string());
    }
    let (Ok(largura), Ok(altura)) = (i32::try_from(rgb.width), i32::try_from(rgb.height)) else {
        return Err("imagem grande demais para o clipboard".to_string());
    };
    let Ok(tamanho) = u32::try_from(rgb.pixels.len() / 3 * 4) else {
        return Err("imagem grande demais para o clipboard".to_string());
    };

    let mut dados = Vec::with_capacity(TAMANHO_CABECALHO_DIB + rgb.pixels.len() / 3 * 4);
    dados.extend_from_slice(&cabecalho_dib(largura, altura, tamanho));
    // Linhas na ordem inversa (bottom-up), cada pixel em B, G, R, alfa.
    let linha = rgb.width * 3;
    for y in (0..rgb.height).rev() {
        for pixel in rgb.pixels[y * linha..y * linha + linha].as_chunks::<3>().0 {
            dados.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 0xFF]);
        }
    }
    Ok(dados)
}

/// Número de tentativas de abrir o clipboard (ele fica travado enquanto outro programa o usa).
const TENTATIVAS_CLIPBOARD: usize = 5;

fn abrir_clipboard(dono: HWND) -> Result<(), String> {
    for tentativa in 1..=TENTATIVAS_CLIPBOARD {
        // SAFETY: `dono` é nulo (sem janela dona) ou uma janela válida; não há outras pré-condições.
        if unsafe { OpenClipboard(dono) } != 0 {
            return Ok(());
        }
        if tentativa < TENTATIVAS_CLIPBOARD {
            thread::sleep(Duration::from_millis(10));
        }
    }
    Err(format!(
        "o clipboard está em uso por outro programa ({} tentativas): {}",
        TENTATIVAS_CLIPBOARD,
        io::Error::last_os_error()
    ))
}

/// Bloco de memória global que se libera sozinho, a menos que a posse seja entregue ao clipboard.
struct MemoriaGlobal(HGLOBAL);

impl Drop for MemoriaGlobal {
    fn drop(&mut self) {
        // SAFETY: o handle veio de GlobalAlloc e só é liberado aqui, uma única vez.
        unsafe { GlobalFree(self.0) };
    }
}

/// Coloca a imagem no clipboard no formato CF_DIB, pronta para Ctrl+V.
pub fn copiar_para_clipboard(rgb: &Rgb, dono: HWND) -> Result<(), String> {
    let dados = montar_dib(rgb)?;
    // SAFETY: chamada de alocação sem pré-condições sobre a memória do chamador.
    let memoria = unsafe { GlobalAlloc(GMEM_MOVEABLE, dados.len()) };
    if memoria.is_null() {
        return Err(io::Error::last_os_error().to_string());
    }
    let memoria = MemoriaGlobal(memoria); // libera o bloco se algo falhar antes de entregar ao clipboard
    // SAFETY: handle válido devolvido por GlobalAlloc.
    let destino = unsafe { GlobalLock(memoria.0) };
    if destino.is_null() {
        return Err(io::Error::last_os_error().to_string());
    }
    // SAFETY: o bloco trancado tem exatamente `dados.len()` bytes e não se sobrepõe a `dados`.
    unsafe {
        copy_nonoverlapping(dados.as_ptr(), destino.cast::<u8>(), dados.len());
        GlobalUnlock(memoria.0);
    }

    abrir_clipboard(dono)?;
    // Com o clipboard aberto por esta thread: limpa e entrega o bloco. Se a limpeza falhar,
    // o bloco não é entregue. O último erro do sistema precisa ser capturado antes de
    // CloseClipboard, pois CloseClipboard sobrescreve GetLastError().
    // SAFETY: OpenClipboard acabou de dar certo na thread atual.
    let erro_entrega = unsafe {
        if EmptyClipboard() == 0 || SetClipboardData(CF_DIB, memoria.0).is_null() {
            Some(io::Error::last_os_error().to_string())
        } else {
            None
        }
    };
    // O clipboard é fechado em qualquer caso, com sucesso ou erro acima.
    // SAFETY: o clipboard foi aberto por esta thread e ainda está aberto.
    unsafe { CloseClipboard() };
    if let Some(erro) = erro_entrega {
        // O bloco continua sendo nosso e é liberado pelo guard `memoria`.
        return Err(erro);
    }

    // A posse do bloco passou para o clipboard: ele quem libera a memória daqui em diante.
    std::mem::forget(memoria);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bgra(width: usize, height: usize, pixels: &[[u8; 4]]) -> ImagemBgra {
        ImagemBgra { width, height, origem: (0, 0), pixels: pixels.iter().flatten().copied().collect() }
    }

    fn rgb(width: usize, height: usize, pixels: &[[u8; 3]]) -> Rgb {
        Rgb { width, height, pixels: pixels.iter().flatten().copied().collect() }
    }

    fn area(x: i32, y: i32, direita: i32, baixo: i32) -> Rect {
        Rect::novo(x, y, direita, baixo)
    }

    /// Imagem 3x2 de teste: alfa sempre zero, como o GDI costuma entregar.
    fn imagem_exemplo() -> ImagemBgra {
        bgra(
            3,
            2,
            &[
                [1, 2, 3, 0],
                [4, 5, 6, 0],
                [7, 8, 9, 0], //
                [10, 11, 12, 0],
                [13, 14, 15, 0],
                [16, 17, 18, 0],
            ],
        )
    }

    #[test]
    fn recorte_descarta_o_alfa_e_mantem_bgr() {
        let imagem = imagem_exemplo();
        // [B, G, R] vira [R, G, B].
        let esperada = rgb(3, 2, &[[3, 2, 1], [6, 5, 4], [9, 8, 7], [12, 11, 10], [15, 14, 13], [18, 17, 16]]);
        assert_eq!(recortar_rgb(&imagem, imagem.tudo()).expect("recorte"), esperada);
    }

    #[test]
    fn recorte_de_uma_area_interna() {
        let imagem = imagem_exemplo();
        // Colunas 1 e 2, as duas linhas.
        let recorte = recortar_rgb(&imagem, area(1, 0, 3, 2)).expect("recorte");
        assert_eq!((recorte.width, recorte.height), (2, 2));
        assert_eq!(recorte, rgb(2, 2, &[[6, 5, 4], [9, 8, 7], [15, 14, 13], [18, 17, 16]]));
        // Só a última linha, primeiro pixel.
        let recorte = recortar_rgb(&imagem, area(0, 1, 1, 2)).expect("recorte");
        assert_eq!(recorte, rgb(1, 1, &[[12, 11, 10]]));
    }

    #[test]
    fn recorte_de_area_invalida_falha() {
        let imagem = imagem_exemplo();
        assert!(recortar_rgb(&imagem, area(0, 0, 4, 2)).is_err()); // passa da largura
        assert!(recortar_rgb(&imagem, area(0, 0, 3, 3)).is_err()); // passa da altura
        assert!(recortar_rgb(&imagem, area(-1, 0, 2, 2)).is_err()); // começa fora
        assert!(recortar_rgb(&imagem, area(1, 1, 1, 2)).is_err()); // largura zero
        assert!(recortar_rgb(&imagem, area(1, 1, 2, 1)).is_err()); // altura zero
    }

    #[test]
    fn recorte_com_imagem_de_origem_negativa_usa_coordenadas_do_buffer() {
        // Buffer de 2x1 com origem de tela em (-2, -1): um retângulo de tela vira área do buffer.
        let mut imagem = bgra(2, 1, &[[200, 100, 50, 0], [1, 2, 3, 255]]);
        imagem.origem = (-2, -1);
        let tela = imagem.area_de_tela(Rect::novo(-1, -1, 0, 0)).expect("dentro do buffer");
        assert_eq!(tela, area(1, 0, 2, 1));
        let recorte = recortar_rgb(&imagem, tela).expect("recorte");
        assert_eq!(recorte, rgb(1, 1, &[[3, 2, 1]])); // alfa 255 também é descartado
    }

    fn u32_be(bytes: &[u8], de: usize) -> u32 {
        u32::from_be_bytes([bytes[de], bytes[de + 1], bytes[de + 2], bytes[de + 3]])
    }

    fn codificar(rgb: &Rgb, qualidade: QualidadePng) -> Vec<u8> {
        let mut saida = Vec::new();
        codificar_png(&mut saida, rgb, qualidade).expect("codificar PNG");
        saida
    }

    #[test]
    fn png_tem_cabecalho_valido_e_volta_igual_em_todas_as_qualidades() {
        let original = rgb(
            4,
            3,
            &[
                [255, 0, 0],
                [0, 255, 0],
                [0, 0, 255],
                [12, 34, 56], //
                [255, 255, 255],
                [0, 0, 0],
                [200, 100, 50],
                [1, 2, 3], //
                [9, 8, 7],
                [6, 5, 4],
                [3, 2, 1],
                [128, 128, 128],
            ],
        );
        for qualidade in [QualidadePng::Rapida, QualidadePng::Padrao, QualidadePng::Maxima] {
            let bytes = codificar(&original, qualidade);

            // Assinatura do PNG e IHDR: largura, altura, 8 bits, truecolor (RGB), sem entrelaçamento.
            assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n".as_slice(), "{qualidade:?}");
            assert_eq!(&bytes[12..16], b"IHDR".as_slice(), "{qualidade:?}");
            assert_eq!(u32_be(&bytes, 16), 4, "largura");
            assert_eq!(u32_be(&bytes, 20), 3, "altura");
            assert_eq!(bytes[24], 8, "profundidade de bits");
            assert_eq!(bytes[25], 2, "tipo de cor (RGB)");
            assert_eq!(bytes[28], 0, "entrelaçamento");
            assert!(bytes.ends_with(b"IEND\xaeB`\x82"), "PNG precisa terminar com IEND");

            // Decodifica de volta e compara pixel a pixel.
            let mut leitor = png::Decoder::new(std::io::Cursor::new(&bytes)).read_info().expect("ler PNG");
            let mut buf = vec![0; leitor.output_buffer_size().expect("tamanho do buffer")];
            let info = leitor.next_frame(&mut buf).expect("decodificar");
            assert_eq!((info.width, info.height), (4, 3));
            assert_eq!(info.color_type, png::ColorType::Rgb);
            assert_eq!(info.bit_depth, png::BitDepth::Eight);
            assert_eq!(&buf[..info.buffer_size()], &original.pixels[..], "{qualidade:?}");
        }
    }

    #[test]
    fn imagem_vazia_nao_gera_png_nem_dib() {
        let vazia = Rgb { width: 0, height: 0, pixels: Vec::new() };
        assert!(codificar_png(&mut Vec::new(), &vazia, QualidadePng::Padrao).is_err());
        assert!(montar_dib(&vazia).is_err());
    }

    #[test]
    fn nomes_com_sufixo() {
        assert_eq!(nome_com_sufixo("2026-12-12_14-30-05", 0), "2026-12-12_14-30-05.png");
        assert_eq!(nome_com_sufixo("2026-12-12_14-30-05", 1), "2026-12-12_14-30-05_1.png");
        assert_eq!(nome_com_sufixo("2026-12-12_14-30-05", 27), "2026-12-12_14-30-05_27.png");
    }

    #[test]
    fn nome_livre_pula_arquivos_existentes() {
        let dir = tempfile::tempdir().expect("pasta temporária");
        let carimbo = "2026-12-12_14-30-05";

        // Pasta vazia: o nome base.
        assert_eq!(nome_arquivo_livre(dir.path(), carimbo).expect("nome"), dir.path().join(format!("{carimbo}.png")));

        // Colisão no mesmo segundo: sufixos _1, _2... até achar um livre.
        for nome in [format!("{carimbo}.png"), format!("{carimbo}_1.png"), format!("{carimbo}_2.png")] {
            std::fs::write(dir.path().join(nome), b"x").expect("criar arquivo");
        }
        assert_eq!(nome_arquivo_livre(dir.path(), carimbo).expect("nome"), dir.path().join(format!("{carimbo}_3.png")));

        // Sem nome livre dentro do limite.
        for sufixo in 0..3 {
            std::fs::write(dir.path().join(nome_com_sufixo("cheio", sufixo)), b"x").expect("criar arquivo");
        }
        assert_eq!(nome_livre_ate(dir.path(), "cheio", 3), None);
        assert_eq!(nome_livre_ate(dir.path(), "cheio", 4), Some(dir.path().join("cheio_3.png")));
    }

    #[test]
    fn salvar_png_cria_a_pasta_e_desvia_das_colisoes() {
        let dir = tempfile::tempdir().expect("pasta temporária");
        // A pasta ainda não existe (nem a intermediária): ela é criada.
        let pasta = dir.path().join("ainda").join("não existe");
        let imagem = rgb(2, 1, &[[250, 10, 10], [10, 250, 10]]);

        // Sem colisão: nome base.
        let caminho = salvar_png(&pasta, "carimbo", &imagem, QualidadePng::Rapida).expect("salvar PNG");
        assert_eq!(caminho, pasta.join("carimbo.png"));
        let bytes = std::fs::read(&caminho).expect("ler PNG");
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        // Colisão no mesmo segundo: o nome ocupado e o sufixo _1 são pulados em favor de _2.
        std::fs::write(pasta.join("carimbo_1.png"), b"antigo").expect("criar arquivo");
        let caminho = salvar_png(&pasta, "carimbo", &imagem, QualidadePng::Maxima).expect("salvar PNG");
        assert_eq!(caminho, pasta.join("carimbo_2.png"));
        assert!(std::fs::read(&caminho).expect("ler PNG").starts_with(b"\x89PNG\r\n\x1a\n"));

        // Os arquivos anteriores não são tocados.
        assert_eq!(bytes, std::fs::read(pasta.join("carimbo.png")).unwrap());
        assert_eq!(std::fs::read(pasta.join("carimbo_1.png")).unwrap(), b"antigo");
    }

    #[test]
    fn salvar_png_numa_pasta_impossivel_falha() {
        let dir = tempfile::tempdir().expect("pasta temporária");
        // Um arquivo onde deveria estar a pasta: create_dir_all falha.
        let arquivo = dir.path().join("arquivo");
        std::fs::write(&arquivo, b"x").expect("criar arquivo");
        let erro = salvar_png(&arquivo, "carimbo", &rgb(1, 1, &[[0, 0, 0]]), QualidadePng::Padrao);
        assert!(erro.is_err());
    }

    #[test]
    fn dib_tem_cabecalho_bottom_up_e_pixels_bgra() {
        // 2x2: a linha de cima é vermelha e a de baixo azul.
        let imagem = rgb(2, 2, &[[255, 0, 0], [255, 0, 0], [0, 0, 255], [0, 0, 255]]);
        let dados = montar_dib(&imagem).expect("DIB");
        assert_eq!(dados.len(), 40 + 2 * 2 * 4);

        let cabecalho = &dados[..40];
        let campo = |i: usize| {
            u32::from_le_bytes([cabecalho[i * 4], cabecalho[i * 4 + 1], cabecalho[i * 4 + 2], cabecalho[i * 4 + 3]])
        };
        assert_eq!(campo(0), 40); // biSize
        assert_eq!(campo(1), 2); // biWidth
        assert_eq!(campo(2), 2); // biHeight positivo = bottom-up
        assert_eq!(u16::from_le_bytes([cabecalho[12], cabecalho[13]]), 1); // biPlanes
        assert_eq!(u16::from_le_bytes([cabecalho[14], cabecalho[15]]), 32); // biBitCount
        assert_eq!(campo(4), BI_RGB); // biCompression
        assert_eq!(campo(5), 2 * 2 * 4); // biSizeImage

        // Primeira linha do bloco = última linha da imagem (azul), com alfa 255.
        assert_eq!(&dados[40..48], &[255, 0, 0, 255, 255, 0, 0, 255]);
        assert_eq!(&dados[48..56], &[0, 0, 255, 255, 0, 0, 255, 255]);
    }
}
