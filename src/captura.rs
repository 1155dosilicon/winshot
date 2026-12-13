//! Captura da tela com GDI: `BitBlt` da tela para uma DIB section de 32 bpp (BGRA, top-down).
//!
//! Todo handle GDI fica atrás de um tipo com `Drop`, então nada vaza — nem quando uma captura falha
//! no meio do caminho.

use std::ffi::c_void;
use std::io;
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::slice;

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GetDC, HDC, HGDIOBJ, ReleaseDC, SRCCOPY, SelectObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetSystemMetrics, GetWindowRect, IsIconic, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

/// Mensagem de erro com a descrição do sistema (no idioma do Windows).
pub(crate) fn erro_os(oque: &str) -> String {
    format!("{oque} falhou: {}", io::Error::last_os_error())
}

/// Retângulo em pixels. `(x, y)` é o canto superior esquerdo (inclusivo) e `(direita, baixo)` é o
/// canto oposto (exclusivo).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub direita: i32,
    pub baixo: i32,
}

impl Rect {
    /// Cria a partir de dois cantos quaisquer; a ordem é normalizada.
    pub fn novo(x1: i32, y1: i32, x2: i32, y2: i32) -> Self {
        Self { x: x1.min(x2), y: y1.min(y2), direita: x1.max(x2), baixo: y1.max(y2) }
    }

    /// Retângulo que vai do pixel `a` ao pixel `b` (ambos inclusivos), em qualquer direção de
    /// arrasto. Um clique sem arrastar dá um retângulo de 1x1.
    pub fn de_pontos(a: (i32, i32), b: (i32, i32)) -> Self {
        // Cada ponto vira um pixel de 1x1 e a união dá o retângulo entre eles: assim o lado
        // exclusivo fica sempre à direita e abaixo, qual quer que seja a direção do arrasto.
        Self::novo(a.0, a.1, a.0 + 1, a.1 + 1).uniao(Self::novo(b.0, b.1, b.0 + 1, b.1 + 1))
    }

    pub fn de_rect_gdi(rc: RECT) -> Self {
        Self::novo(rc.left, rc.top, rc.right, rc.bottom)
    }

    pub fn para_rect_gdi(self) -> RECT {
        RECT { left: self.x, top: self.y, right: self.direita, bottom: self.baixo }
    }

    pub fn largura(&self) -> i32 {
        self.direita - self.x
    }

    pub fn altura(&self) -> i32 {
        self.baixo - self.y
    }

    /// Menor retângulo que contém os dois.
    pub fn uniao(&self, outro: Self) -> Self {
        Self::novo(
            self.x.min(outro.x),
            self.y.min(outro.y),
            self.direita.max(outro.direita),
            self.baixo.max(outro.baixo),
        )
    }

    /// Parte comum aos dois retângulos; `None` se eles não se sobrepõem.
    pub fn intersecao(&self, outro: Self) -> Option<Self> {
        // Os limites são comparados antes de qualquer normalização: uma interseção vazia tem o
        // lado direito antes do esquerdo e precisa ser descartada, não reordenada.
        let (x, y) = (self.x.max(outro.x), self.y.max(outro.y));
        let (direita, baixo) = (self.direita.min(outro.direita), self.baixo.min(outro.baixo));
        (direita > x && baixo > y).then_some(Self { x, y, direita, baixo })
    }

    /// Converte de coordenadas de tela para coordenadas do buffer (a partir de 0) e corta o que
    /// estiver fora dele. `origem` é a posição de tela do canto do buffer. Devolve `None` se nada
    /// do retângulo estiver dentro do buffer.
    pub fn para_buffer(self, origem: (i32, i32), tamanho: (i32, i32)) -> Option<Self> {
        Self::novo(self.x - origem.0, self.y - origem.1, self.direita - origem.0, self.baixo - origem.1)
            .intersecao(Self::novo(0, 0, tamanho.0, tamanho.1))
    }
}

/// Imagem capturada em BGRA (4 bytes por pixel, linha 0 no topo).
#[derive(Debug, Clone)]
pub struct ImagemBgra {
    pub width: usize,
    pub height: usize,
    /// Posição do canto superior esquerdo em coordenadas de tela (negativa em monitores à esquerda
    /// ou acima do primário).
    pub origem: (i32, i32),
    /// O canal alfa não é confiável: o GDI costuma deixá-lo em zero.
    pub pixels: Vec<u8>,
}

impl ImagemBgra {
    /// A imagem inteira, em coordenadas do buffer (a partir de 0).
    pub fn tudo(&self) -> Rect {
        Rect::novo(0, 0, self.width as i32, self.height as i32)
    }

    /// Converte um retângulo de tela para coordenadas do buffer, cortando o que estiver fora.
    pub fn area_de_tela(&self, rect: Rect) -> Option<Rect> {
        rect.para_buffer(self.origem, (self.width as i32, self.height as i32))
    }
}

/// HDC da tela obtido com `GetDC`; solto com `ReleaseDC`.
pub(crate) struct DcTela {
    janela: HWND,
    dc: HDC,
}

impl DcTela {
    /// DC da tela inteira (janela nula).
    pub(crate) fn tela() -> Result<Self, String> {
        // SAFETY: GetDC aceita HWND nulo, que significa a tela inteira.
        let dc = unsafe { GetDC(null_mut()) };
        if dc.is_null() {
            return Err(erro_os("GetDC"));
        }
        Ok(Self { janela: null_mut(), dc })
    }

    pub(crate) fn handle(&self) -> HDC {
        self.dc
    }
}

impl Drop for DcTela {
    fn drop(&mut self) {
        // SAFETY: o DC veio de GetDC com esta mesma janela e só é solto aqui.
        unsafe { ReleaseDC(self.janela, self.dc) };
    }
}

/// DC de memória; apagado com `DeleteDC`.
pub(crate) struct DcMemoria(pub(crate) HDC);

impl Drop for DcMemoria {
    fn drop(&mut self) {
        // SAFETY: o DC foi criado por este programa e só é apagado aqui.
        unsafe { DeleteDC(self.0) };
    }
}

/// Objeto GDI criado por este programa (bitmap, pincel, fonte); apagado com `DeleteObject`.
/// Não use com objetos de estoque (`GetStockObject`), que não devem ser apagados.
pub(crate) struct ObjetoGdi(pub(crate) HGDIOBJ);

impl ObjetoGdi {
    /// `handle` pode ser nulo (criação falhou): o Drop não tenta apagar.
    pub(crate) fn novo(handle: HGDIOBJ) -> Self {
        Self(handle)
    }

    pub(crate) fn handle(&self) -> HGDIOBJ {
        self.0
    }
}

impl Drop for ObjetoGdi {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: objeto criado por este programa e que não está selecionado em nenhum DC.
            unsafe { DeleteObject(self.0) };
        }
    }
}

/// DIB section de 32 bpp, top-down, com um DC de memória próprio e o bitmap já selecionado nele.
pub(crate) struct Superficie {
    /// DC de memória que recebe o bitmap. Solto com `DeleteDC` no `Drop` dos campos.
    dc: DcMemoria,
    /// O bitmap, solto com `DeleteObject` depois do DC (os campos são soltos em ordem de declaração).
    /// Só existe para ser mantido vivo e apagado no `Drop`.
    _bitmap: ObjetoGdi,
    /// Objeto que estava selecionado no DC antes do bitmap (restaurado no `Drop`).
    anterior: HGDIOBJ,
    bits: *mut c_void,
    largura: usize,
    altura: usize,
}

impl Superficie {
    /// Cria uma superfície vazia de `largura`x`altura`. `referencia` é um DC válido qualquer (só
    /// serve de referência de formato para o GDI).
    pub(crate) fn nova(referencia: HDC, largura: i32, altura: i32) -> Result<Self, String> {
        if largura <= 0 || altura <= 0 {
            return Err(format!("tamanho inválido para uma superfície GDI: {largura}x{altura}"));
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: largura,
                // Altura negativa = top-down: a linha 0 do buffer é a de cima.
                biHeight: -altura,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = null_mut();
        // SAFETY: `info` é um BITMAPINFO preenchido corretamente e `bits` recebe o ponteiro dos pixels.
        let bitmap = unsafe { CreateDIBSection(referencia, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0) };
        if bitmap.is_null() || bits.is_null() {
            if !bitmap.is_null() {
                // SAFETY: bitmap válido criado acima, ainda fora de qualquer DC.
                unsafe { DeleteObject(bitmap) };
            }
            return Err(erro_os("CreateDIBSection"));
        }
        // SAFETY: `referencia` é um DC válido.
        let dc = unsafe { CreateCompatibleDC(referencia) };
        if dc.is_null() {
            // SAFETY: bitmap válido e fora de qualquer DC.
            unsafe { DeleteObject(bitmap) };
            return Err(erro_os("CreateCompatibleDC"));
        }
        // Daqui para baixo os guards cuidam da limpeza em caso de erro.
        let dc = DcMemoria(dc);
        let bitmap = ObjetoGdi::novo(bitmap);
        // SAFETY: DC e bitmap são válidos; nada mais pode falhar depois desta chamada.
        let anterior = unsafe { SelectObject(dc.0, bitmap.0) };
        if anterior.is_null() || anterior as isize == -1 {
            return Err(erro_os("SelectObject"));
        }
        Ok(Self { dc, _bitmap: bitmap, anterior, bits, largura: largura as usize, altura: altura as usize })
    }

    pub(crate) fn handle(&self) -> HDC {
        self.dc.0
    }

    fn comprimento(&self) -> usize {
        self.largura * self.altura * 4
    }

    /// Copia os pixels para um `Vec` (BGRA, top-down).
    pub(crate) fn copiar_pixels(&self) -> Vec<u8> {
        // SAFETY: CreateDIBSection reservou `comprimento()` bytes em `bits`, válidos enquanto o bitmap existir.
        unsafe { slice::from_raw_parts(self.bits.cast::<u8>(), self.comprimento()) }.to_vec()
    }

    /// Copia `pixels` (BGRA, mesmo tamanho da superfície) para os bits do bitmap.
    pub(crate) fn preencher(&mut self, pixels: &[u8]) -> Result<(), String> {
        if pixels.len() != self.comprimento() {
            return Err(format!(
                "pixels com tamanho errado: recebido {} bytes, esperado {}",
                pixels.len(),
                self.comprimento()
            ));
        }
        // SAFETY: o destino tem exatamente o comprimento verificado acima e não se sobrepõe à origem.
        unsafe { copy_nonoverlapping(pixels.as_ptr(), self.bits.cast::<u8>(), pixels.len()) };
        Ok(())
    }
}

impl Drop for Superficie {
    fn drop(&mut self) {
        // Tira o bitmap do DC antes de apagar os dois: DeleteObject falha se o objeto ainda
        // estiver selecionado num DC. Depois deste método os campos são soltos na ordem: DC
        // (DeleteDC) e bitmap (DeleteObject).
        // SAFETY: os handles foram criados em `nova` e só são usados aqui pela última vez.
        unsafe { SelectObject(self.dc.0, self.anterior) };
    }
}

/// Retângulo da tela virtual (todos os monitores), em coordenadas de tela.
pub fn rect_tela_virtual() -> Rect {
    // SAFETY: GetSystemMetrics apenas consulta métricas do sistema.
    let (x, y, largura, altura) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    Rect::novo(x, y, x + largura, y + altura)
}

/// Captura a tela virtual inteira (todos os monitores).
pub fn capturar_tela_virtual() -> Result<ImagemBgra, String> {
    capturar_rect(rect_tela_virtual())
}

/// Retângulo visível de `janela` em coordenadas de tela, sem a borda de sombra invisível.
///
/// Vem de `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS)`; se o DWM não responder (sem
/// composição), usa `GetWindowRect`, que inclui a borda invisível.
pub fn rect_janela(janela: HWND) -> Result<Rect, String> {
    // SAFETY: `janela` não é nula e os ponteiros apontam para structs locais do tamanho declarado.
    let (limites, resultado) = unsafe {
        let mut limites = RECT::default();
        let resultado = DwmGetWindowAttribute(
            janela,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut limites as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        );
        (limites, resultado)
    };
    let mut rect = Rect::de_rect_gdi(limites);
    if resultado < 0 {
        // Sem composição do DWM: usa o retângulo clássico, que inclui a borda invisível.
        let mut rc = RECT::default();
        // SAFETY: `janela` não é nula e `rc` é um RECT local válido.
        if unsafe { GetWindowRect(janela, &mut rc) } == 0 {
            return Err(erro_os("GetWindowRect"));
        }
        rect = Rect::de_rect_gdi(rc);
    }
    // SAFETY: `janela` não é nula.
    if unsafe { IsIconic(janela) } != 0 {
        return Err("a janela em primeiro plano está minimizada; restaure-a antes de capturar".to_string());
    }
    Ok(rect)
}

/// Retângulo da janela em primeiro plano, em coordenadas de tela e sem a borda de sombra
/// invisível. O recorte é feito depois, do buffer da tela virtual (ver [`ImagemBgra::area_de_tela`]).
///
/// O retângulo é limitado ao que aparece na tela virtual: uma janela parcialmente fora da tela
/// gera só a parte visível.
pub fn rect_janela_frente() -> Result<Rect, String> {
    // SAFETY: consulta sem pré-condições.
    let janela = unsafe { GetForegroundWindow() };
    if janela.is_null() {
        return Err("não há janela em primeiro plano para capturar".to_string());
    }
    let rect = rect_janela(janela)?;
    // Janela minimizada fica em (-32000, -32000): fora da tela, o recorte fica vazio.
    rect.intersecao(rect_tela_virtual())
        .ok_or_else(|| "a janela em primeiro plano está fora da área visível da tela".to_string())
}

/// Captura `rect` (coordenadas de tela) com um único `BitBlt`.
fn capturar_rect(rect: Rect) -> Result<ImagemBgra, String> {
    let (largura, altura) = (rect.largura(), rect.altura());
    if largura <= 0 || altura <= 0 {
        return Err("nada para capturar: o retângulo está vazio".to_string());
    }
    let tela = DcTela::tela()?;
    let superficie = Superficie::nova(tela.handle(), largura, altura)?;
    // CAPTUREBLT inclui as janelas em camadas (efeitos, alguns menus).
    // SAFETY: os DCs e o bitmap são válidos e o retângulo está dentro da tela virtual.
    let copiou = unsafe {
        BitBlt(superficie.handle(), 0, 0, largura, altura, tela.handle(), rect.x, rect.y, SRCCOPY | CAPTUREBLT)
    };
    if copiou == 0 {
        return Err(erro_os("BitBlt"));
    }
    let pixels = superficie.copiar_pixels();
    Ok(ImagemBgra { width: largura as usize, height: altura as usize, origem: (rect.x, rect.y), pixels })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::{GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, SW_SHOWNOACTIVATE, ShowWindow, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_OVERLAPPEDWINDOW,
    };

    /// Menor lado de uma seleção para não ser tratada como clique acidental.
    const LADO_MINIMO: i32 = 4;

    fn r(x: i32, y: i32, direita: i32, baixo: i32) -> Rect {
        Rect { x, y, direita, baixo }
    }

    #[test]
    fn arrasto_em_qualquer_direcao_da_o_mesmo_retangulo() {
        let esperado = r(10, 20, 100, 50); // 90x30
        assert_eq!(Rect::de_pontos((10, 20), (99, 49)), esperado); // para a direita e para baixo
        assert_eq!(Rect::de_pontos((99, 49), (10, 20)), esperado); // para a esquerda e para cima
        assert_eq!(Rect::de_pontos((99, 20), (10, 49)), esperado); // para a esquerda e para baixo
        assert_eq!(Rect::de_pontos((10, 49), (99, 20)), esperado); // para a direita e para cima
        assert_eq!(esperado.largura(), 90);
        assert_eq!(esperado.altura(), 30);
        // Só na horizontal e só na vertical, nos dois sentidos.
        assert_eq!(Rect::de_pontos((40, 20), (49, 20)), r(40, 20, 50, 21));
        assert_eq!(Rect::de_pontos((49, 20), (40, 20)), r(40, 20, 50, 21));
        assert_eq!(Rect::de_pontos((40, 20), (40, 29)), r(40, 20, 41, 30));
        assert_eq!(Rect::de_pontos((40, 29), (40, 20)), r(40, 20, 41, 30));
    }

    #[test]
    fn arrasto_com_coordenadas_negativas_e_um_clique_isolado() {
        // Seleção num monitor à esquerda/acima do primário (coordenadas negativas).
        assert_eq!(Rect::de_pontos((-5, -8), (-101, -33)), r(-101, -33, -4, -7));
        // Clique sem arrastar: 1x1.
        let clique = Rect::de_pontos((7, 9), (7, 9));
        assert_eq!((clique.largura(), clique.altura()), (1, 1));
        // Menor que 4x4 = clique acidental (3 de largura, ou 3 de altura), nos dois sentidos.
        for (inicio, fim) in [((10, 0), (12, 10)), ((12, 0), (10, 10)), ((0, 10), (10, 12)), ((0, 12), (10, 10))] {
            let pequeno = Rect::de_pontos(inicio, fim);
            assert!(pequeno.largura() < LADO_MINIMO || pequeno.altura() < LADO_MINIMO, "{inicio:?} -> {fim:?}");
        }
        // Exatamente 4x4 não é acidental.
        let minimo = Rect::de_pontos((0, 0), (3, 3));
        assert_eq!((minimo.largura(), minimo.altura()), (4, 4));
    }

    #[test]
    fn uniao_e_intersecao() {
        let a = r(0, 0, 10, 10);
        let b = r(5, 5, 15, 15);
        assert_eq!(a.uniao(b), r(0, 0, 15, 15));
        assert_eq!(a.intersecao(b), Some(r(5, 5, 10, 10)));
        assert_eq!(a.intersecao(r(10, 0, 20, 10)), None); // só se tocam
        assert_eq!(a.intersecao(r(11, 11, 12, 12)), None);
        assert_eq!(a.uniao(r(2, 2, 3, 3)), a); // contido
    }

    #[test]
    fn coordenadas_negativas_de_multi_monitor_viram_indice_do_buffer() {
        // Segundo monitor 1920x1080 à esquerda e 200 px acima do primário: a tela virtual começa em
        // (-1920, -200) e tem 3840x1280.
        let origem = (-1920, -200);
        let tamanho = (3840, 1280);

        // Monitor da esquerda: canto superior esquerdo do buffer.
        assert_eq!(Rect::novo(-1920, -200, 0, 880).para_buffer(origem, tamanho), Some(r(0, 0, 1920, 1080)));
        // Monitor primário: deslocado 1920 px para a direita e 200 px para baixo no buffer.
        assert_eq!(Rect::novo(0, 0, 1920, 1080).para_buffer(origem, tamanho), Some(r(1920, 200, 3840, 1280)));
        // Um ponto de tela vira o mesmo índice nos dois eixos.
        assert_eq!(Rect::novo(-1, -1, 0, 0).para_buffer(origem, tamanho), Some(r(1919, 199, 1920, 200)));

        // Tela virtual com um monitor só (origem 0,0): as coordenadas não mudam.
        assert_eq!(Rect::novo(3, 4, 13, 24).para_buffer((0, 0), (1920, 1080)), Some(r(3, 4, 13, 24)));
    }

    #[test]
    fn retangulo_fora_do_buffer_e_cortado_ou_descartado() {
        let origem = (-1920, 0);
        let tamanho = (3840, 1080);
        // Metade fora, à esquerda: fica só a parte de dentro.
        assert_eq!(Rect::novo(-2000, -50, 100, 100).para_buffer(origem, tamanho), Some(r(0, 0, 2020, 100)));
        // Passa das bordas direita e inferior: fica só a parte de dentro (5x15).
        assert_eq!(Rect::novo(1915, 1065, 1935, 1200).para_buffer(origem, tamanho), Some(r(3835, 1065, 3840, 1080)));
        // Inteiramente fora, à direita.
        assert_eq!(Rect::novo(2000, 0, 2010, 10).para_buffer(origem, tamanho), None);
        assert_eq!(Rect::novo(-3000, -10, -2000, -1).para_buffer(origem, tamanho), None);
    }

    #[test]
    fn conversoes_de_rect_do_gdi() {
        let rc = RECT { left: 5, top: 6, right: 45, bottom: 28 };
        let rect = Rect::de_rect_gdi(rc);
        assert_eq!((rect.largura(), rect.altura()), (40, 22));
        let de_volta = rect.para_rect_gdi();
        assert_eq!((de_volta.left, de_volta.top, de_volta.right, de_volta.bottom), (5, 6, 45, 28));
    }

    fn objetos_gdi() -> u32 {
        // SAFETY: o pseudo-handle do processo atual é sempre válido.
        unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) }
    }

    #[test]
    fn superficie_gdi_nao_vaza_handles() {
        let _trava = crate::testes::travar_gdi();
        let antes = objetos_gdi();
        {
            let tela = DcTela::tela().expect("DC da tela");
            assert!(objetos_gdi() > antes, "o DC da tela deveria aparecer na contagem");
            let mut superficie = Superficie::nova(tela.handle(), 64, 32).expect("superfície");
            assert_eq!(superficie.copiar_pixels().len(), 64 * 32 * 4);

            // Preenche e lê de volta: cada pixel é BGRA.
            let pixels: Vec<u8> = (0..64 * 32 * 4).map(|i| (i % 251) as u8).collect();
            superficie.preencher(&pixels).expect("preencher");
            assert_eq!(superficie.copiar_pixels(), pixels);

            // Tamanho errado é recusado sem alterar nada.
            assert!(superficie.preencher(&[0; 10]).is_err());
            assert_eq!(superficie.copiar_pixels(), pixels);

            // Tamanho inválido não cria nada.
            assert!(Superficie::nova(tela.handle(), 0, 10).is_err());
            assert!(Superficie::nova(tela.handle(), 10, -1).is_err());
        }
        assert_eq!(objetos_gdi(), antes, "superfície ou DC da tela não foram liberados");
    }

    #[test]
    fn captura_da_tela_virtual_tem_as_dimensoes_corretas_e_nao_vaza() {
        let _trava = crate::testes::travar_gdi();
        let tela = rect_tela_virtual();
        assert!(tela.largura() > 0 && tela.altura() > 0, "tela virtual vazia: {tela:?}");

        let antes = objetos_gdi();
        let imagem = capturar_tela_virtual().expect("capturar a tela virtual");
        assert_eq!(objetos_gdi(), antes, "a captura vazou handles GDI");

        assert_eq!(imagem.origem, (tela.x, tela.y));
        assert_eq!((imagem.width, imagem.height), (tela.largura() as usize, tela.altura() as usize));
        assert_eq!(imagem.pixels.len(), imagem.width * imagem.height * 4);
        // A área inteira, em coordenadas de buffer.
        assert_eq!(imagem.area_de_tela(tela), Some(imagem.tudo()));
        // Um retângulo que sai da tela é cortado.
        assert_eq!(
            imagem.area_de_tela(Rect::novo(tela.x - 10, tela.y - 10, tela.x + 90, tela.y + 90)),
            Some(Rect::novo(0, 0, 90, 90))
        );
    }

    #[test]
    fn captura_de_um_retangulo_vazio_falha() {
        let _trava = crate::testes::travar_gdi();
        assert!(capturar_rect(Rect::novo(10, 10, 10, 50)).is_err(), "largura zero");
        assert!(capturar_rect(Rect::novo(10, 10, 50, 10)).is_err(), "altura zero");
    }

    /// Janela de teste com a moldura padrão, criada fora da tela: não aparece, não rouba o foco
    /// e não cria botão na barra de tarefas.
    struct JanelaForaDaTela(HWND);

    impl JanelaForaDaTela {
        fn nova() -> Self {
            // SAFETY: "STATIC" é uma classe de sistema e todos os demais argumentos são válidos.
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    windows_sys::w!("STATIC"),
                    windows_sys::w!("winshot teste"),
                    WS_OVERLAPPEDWINDOW,
                    -5000,
                    -5000,
                    300,
                    200,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            assert!(!hwnd.is_null(), "{}", erro_os("CreateWindowExW"));
            // SAFETY: `hwnd` é válida; SW_SHOWNOACTIVATE mostra a janela sem a ativar.
            unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
            Self(hwnd)
        }
    }

    impl Drop for JanelaForaDaTela {
        fn drop(&mut self) {
            // SAFETY: a janela foi criada nesta thread e só é destruída aqui.
            unsafe { DestroyWindow(self.0) };
        }
    }

    #[test]
    fn retangulo_da_janela_exclui_a_borda_invisivel() {
        let _trava = crate::testes::travar_gdi();
        let janela = JanelaForaDaTela::nova();

        let mut rc = RECT::default();
        // SAFETY: `janela` é válida e `rc` é um RECT local.
        assert_ne!(unsafe { GetWindowRect(janela.0, &mut rc) }, 0);

        let visivel = rect_janela(janela.0).expect("retângulo da janela");
        // GetWindowRect inclui as bordas de redimensionamento invisíveis da moldura padrão (à
        // esquerda, à direita e embaixo). O retângulo do DWM é a parte que realmente aparece.
        assert!(
            visivel.x > rc.left && visivel.y == rc.top && visivel.direita < rc.right && visivel.baixo < rc.bottom,
            "GetWindowRect ({}, {})-({}, {}) x retângulo visível {visivel:?}",
            rc.left,
            rc.top,
            rc.right,
            rc.bottom
        );
        // E a parte de cima da moldura (barra de título) continua incluída.
        assert!(visivel.altura() > 0 && visivel.largura() > 0);
    }
}
