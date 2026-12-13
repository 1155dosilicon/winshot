//! Overlay de seleção: a tela já capturada, congelada numa janela sem bordas por cima de tudo.
//!
//! [`selecionar`] recebe a imagem capturada, monta três superfícies GDI (a original, uma versão
//! escurecida e o backbuffer), abre a janela cobrindo a tela virtual e roda o laço de mensagens até
//! o usuário confirmar uma região ou cancelar.
//!
//! O desenho usa double-buffer: cada `WM_PAINT` compõe a área suja no backbuffer e faz um único
//! `BitBlt` para a tela. `WM_ERASEBKGND` não apaga nada, então não há tremição.

use std::mem::size_of;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BeginPaint, BitBlt, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
    DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DrawTextW, EndPaint, FF_DONTCARE, FW_SEMIBOLD, FillRect,
    GetTextExtentPoint32W, HDC, HGDIOBJ, IntersectClipRect, InvalidateRect, MONITOR_DEFAULTTONEAREST, MonitorFromPoint,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, RestoreDC, SRCCOPY, SaveDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
    UpdateWindow,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE, VK_RETURN};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_USERDATA, GetMessageW,
    GetWindowLongPtrW, HCURSOR, HTCLIENT, IDC_CROSS, IsWindow, LoadCursorW, MSG, PostQuitMessage, RegisterClassExW,
    SW_SHOW, SetCursor, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, TranslateMessage, UnregisterClassW,
    WM_CAPTURECHANGED, WM_CLOSE, WM_CREATE, WM_DESTROY, WM_DISPLAYCHANGE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONDOWN, WM_SETCURSOR, WNDCLASSEXW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::captura::{DcTela, ImagemBgra, ObjetoGdi, Rect, Superficie, erro_os};

/// Menor lado de uma seleção para ela valer; abaixo disso é clique acidental e cancela.
pub const LADO_MINIMO: i32 = 4;

/// Espessura da borda da seleção, desenhada por dentro dela.
const ESPESSURA_BORDA: i32 = 2;

/// Distância entre o cursor e o canto vizinho do rótulo de dimensões.
const DESLOCAMENTO_ROTULO: i32 = 12;

/// Margem interna do rótulo de dimensões, em volta do texto.
const MARGEM_ROTULO: i32 = 6;

/// Altura das letras do rótulo, em pixels a 96 DPI (escala com o DPI do monitor do cursor).
const ALTURA_FONTE: i32 = 14;

/// Cor da borda quando a config traz um valor inválido (`#00B4FF`).
pub const COR_BORDA_PADRAO: (u8, u8, u8) = (0x00, 0xB4, 0xFF);

/// Fundo do rótulo de dimensões: preto, com texto branco, para ser legível sobre qualquer conteúdo.
const COR_FUNDO_ROTULO: u32 = 0x000000;

/// Texto do rótulo de dimensões: branco.
const COR_TEXTO_ROTULO: u32 = 0xFFFFFF;

/// O que o usuário decidiu no overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Desfecho {
    /// Recorte escolhido com o mouse, em coordenadas do buffer (a partir de 0).
    Selecionado(Rect),
    /// Enter: a imagem congelada inteira.
    TelaInteira,
    /// Esc, botão direito, clique acidental ou fechamento: nada é salvo nem copiado.
    Cancelado,
}

/// Visual do overlay, já validado a partir da config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Aparencia {
    /// Cor da borda no formato COLORREF do GDI (`0x00BBGGRR`).
    pub cor_borda: u32,
    /// Opacidade da máscara preta fora da seleção: 0 não escurece, 255 é preto total.
    pub opacidade_mascara: u8,
    /// Mostra "larguraxaltura" perto do cursor durante o arrasto.
    pub mostrar_dimensoes: bool,
}

impl Aparencia {
    pub fn de_config(config: &crate::config::Overlay) -> Self {
        let cor = parsear_cor_hex(&config.cor_borda).unwrap_or(COR_BORDA_PADRAO);
        Self {
            cor_borda: colorref(cor),
            opacidade_mascara: config.mascara(),
            mostrar_dimensoes: config.mostrar_dimensoes,
        }
    }
}

/// Cor `#RRGGBB` (sem diferenciar maiúsculas de minúsculas) como (R, G, B).
pub fn parsear_cor_hex(texto: &str) -> Option<(u8, u8, u8)> {
    let digitos = texto.trim().strip_prefix('#')?;
    if digitos.len() != 6 || !digitos.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&digitos[0..2], 16).ok()?;
    let g = u8::from_str_radix(&digitos[2..4], 16).ok()?;
    let b = u8::from_str_radix(&digitos[4..6], 16).ok()?;
    Some((r, g, b))
}

/// (R, G, B) no formato COLORREF do GDI (`0x00BBGGRR`).
fn colorref((r, g, b): (u8, u8, u8)) -> u32 {
    u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16)
}

/// Aplica sobre BGRA uma máscara preta com opacidade `opacidade` (0 = original, 255 = preto total).
pub fn escurecer(pixels: &[u8], opacidade: u8) -> Vec<u8> {
    let fator = u32::from(255 - opacidade);
    pixels.iter().map(|byte| ((u32::from(*byte) * fator + 127) / 255) as u8).collect()
}

/// Onde desenhar um rótulo de `tamanho` perto do `canto` onde está o cursor, sem sair de `limite`
/// (largura e altura da tela): em princípio à direita e abaixo; se não couber, espelha para o
/// outro lado e, se ainda assim não couber, encosta na borda.
pub fn posicionar_rotulo(canto: (i32, i32), tamanho: (i32, i32), limite: (i32, i32)) -> Rect {
    let (largura, altura) = tamanho;
    let mut esquerda = canto.0 + DESLOCAMENTO_ROTULO;
    if esquerda + largura > limite.0 {
        esquerda = canto.0 - DESLOCAMENTO_ROTULO - largura;
    }
    let mut topo = canto.1 + DESLOCAMENTO_ROTULO;
    if topo + altura > limite.1 {
        topo = canto.1 - DESLOCAMENTO_ROTULO - altura;
    }
    let (esquerda, topo) = (esquerda.clamp(0, (limite.0 - largura).max(0)), topo.clamp(0, (limite.1 - altura).max(0)));
    Rect::novo(esquerda, topo, esquerda + largura, topo + altura)
}

/// Objeto GDI selecionado temporariamente num DC; o objeto anterior volta a ser selecionado no `Drop`.
struct Selecao {
    dc: HDC,
    anterior: HGDIOBJ,
}

impl Selecao {
    fn nova(dc: HDC, objeto: HGDIOBJ) -> Self {
        // SAFETY: `dc` e `objeto` são handles válidos; SelectObject não tem outras pré-condições.
        let anterior = unsafe { SelectObject(dc, objeto) };
        // Se a seleção falhou (nulo ou -1) não há o que restaurar.
        let valida = !anterior.is_null() && anterior as isize != -1;
        Self { dc, anterior: if valida { anterior } else { null_mut() } }
    }
}

impl Drop for Selecao {
    fn drop(&mut self) {
        if !self.anterior.is_null() {
            // SAFETY: mesmo DC e handle devolvido pelo SelectObject em `nova`.
            unsafe { SelectObject(self.dc, self.anterior) };
        }
    }
}

/// Texto "larguraxaltura" de um retângulo, pronto para as funções W do Windows.
fn texto_dimensoes(retangulo: Rect) -> Vec<u16> {
    format!("{}x{}", retangulo.largura(), retangulo.altura()).encode_utf16().collect()
}

/// Posição do mouse dentro de `lParam`, em coordenadas do cliente (as duas palavras, com sinal).
fn ponto(lparam: LPARAM) -> (i32, i32) {
    ((lparam as i16).into(), ((lparam >> 16) as i16).into())
}

/// Ações de ciclo de vida da janela que podem disparar mensagens síncronas (`WM_CAPTURECHANGED`,
/// `WM_DESTROY`, `WM_NCDESTROY`) e por isso são executadas no `WndProc` só depois de soltar `&mut Estado`.
#[derive(Debug, Default)]
struct AcoesJanela {
    capturar_mouse: bool,
    soltar_captura: bool,
    destruir: bool,
}

/// Estado do overlay: superfícies GDI, objetos de desenho e a seleção em curso.
struct Estado {
    /// Janela do overlay; nula enquanto a janela ainda não foi criada.
    hwnd: HWND,
    /// A imagem congelada.
    original: Superficie,
    /// A mesma imagem com a máscara preta.
    mascara: Superficie,
    /// Backbuffer onde cada quadro é composto antes de ir para a tela.
    backbuffer: Superficie,
    pincel_borda: ObjetoGdi,
    pincel_rotulo: ObjetoGdi,
    /// Fonte do rótulo, guardada com o DPI para o qual foi criada (muda ao trocar de monitor).
    fonte: Option<(u32, ObjetoGdi)>,
    /// Cursor de mira, carregado do sistema (não precisa ser apagado).
    cursor: HCURSOR,
    aparencia: Aparencia,
    /// (largura, altura) da janela, em pixels.
    dimensoes: (i32, i32),
    /// Posição de tela do canto da janela: serve para achar o monitor onde o cursor está.
    origem: (i32, i32),
    /// Há um arrasto em andamento, de `ancora` até `atual`.
    arrastando: bool,
    ancora: (i32, i32),
    atual: (i32, i32),
    desfecho: Option<Desfecho>,
    acoes: AcoesJanela,
}

impl Estado {
    fn novo(imagem: &ImagemBgra, aparencia: Aparencia) -> Result<Self, String> {
        let (largura, altura) = (imagem.width as i32, imagem.height as i32);
        if largura <= 0 || altura <= 0 {
            return Err("imagem vazia: nada para mostrar no overlay".to_string());
        }
        if imagem.pixels.len() != imagem.width * imagem.height * 4 {
            return Err("imagem com quantidade de pixels inesperada".to_string());
        }
        let tela = DcTela::tela()?;
        let mut original = Superficie::nova(tela.handle(), largura, altura)?;
        let mut mascara = Superficie::nova(tela.handle(), largura, altura)?;
        let backbuffer = Superficie::nova(tela.handle(), largura, altura)?;
        original.preencher(&imagem.pixels)?;
        mascara.preencher(&escurecer(&imagem.pixels, aparencia.opacidade_mascara))?;

        Ok(Self {
            hwnd: null_mut(),
            original,
            mascara,
            backbuffer,
            pincel_borda: ObjetoGdi::novo(criar_pincel(aparencia.cor_borda)),
            pincel_rotulo: ObjetoGdi::novo(criar_pincel(COR_FUNDO_ROTULO)),
            fonte: None,
            cursor: carregar_cursor(),
            aparencia,
            dimensoes: (largura, altura),
            origem: imagem.origem,
            arrastando: false,
            ancora: (0, 0),
            atual: (0, 0),
            desfecho: None,
            acoes: AcoesJanela::default(),
        })
    }

    /// A janela inteira, em coordenadas do cliente (que são as mesmas do buffer).
    fn limite(&self) -> Rect {
        Rect::novo(0, 0, self.dimensoes.0, self.dimensoes.1)
    }

    /// Seleção do arrasto em andamento, limitada à janela.
    fn selecao(&self) -> Option<Rect> {
        if !self.arrastando {
            return None;
        }
        Rect::de_pontos(self.ancora, self.atual).intersecao(self.limite())
    }

    /// Trata uma mensagem do overlay. `Some` é o resultado devolvido ao Windows; `None` deixa a
    /// mensagem para o procedimento padrão.
    fn tratar(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_PAINT => {
                self.pintar();
                Some(0)
            }
            WM_ERASEBKGND => Some(1), // o WM_PAINT redesenha tudo; apagar o fundo só faria tremer
            WM_LBUTTONDOWN => {
                self.ao_pressionar(ponto(lparam));
                Some(0)
            }
            WM_MOUSEMOVE => {
                self.ao_mover(ponto(lparam));
                Some(0)
            }
            WM_LBUTTONUP => {
                self.ao_soltar(ponto(lparam));
                Some(0)
            }
            WM_CAPTURECHANGED => {
                // Alt+Tab, tecla Win ou UAC podem roubar a captura no meio de um arrasto: limpa a
                // seleção em andamento para o overlay não ficar travado esperando WM_LBUTTONUP.
                self.cancelar_arrasto();
                Some(0)
            }
            WM_RBUTTONDOWN => {
                self.encerrar(Desfecho::Cancelado);
                Some(0)
            }
            WM_KEYDOWN if wparam == usize::from(VK_ESCAPE) => {
                self.encerrar(Desfecho::Cancelado);
                Some(0)
            }
            WM_KEYDOWN if wparam == usize::from(VK_RETURN) => {
                self.encerrar(Desfecho::TelaInteira);
                Some(0)
            }
            WM_SETCURSOR if (lparam & 0xFFFF) == HTCLIENT as isize => {
                // SAFETY: cursor válido carregado em `novo`.
                unsafe { SetCursor(self.cursor) };
                Some(1)
            }
            // Alt+F4 ou a tela mudando de tamanho no meio: a imagem congelada não serve mais.
            WM_CLOSE | WM_DISPLAYCHANGE => {
                self.encerrar(Desfecho::Cancelado);
                Some(0)
            }
            _ => None,
        }
    }

    fn limitar_ponto(&self, ponto: (i32, i32)) -> (i32, i32) {
        let (largura, altura) = self.dimensoes;
        (ponto.0.clamp(0, largura - 1), ponto.1.clamp(0, altura - 1))
    }

    fn ao_pressionar(&mut self, ponto: (i32, i32)) {
        if self.arrastando {
            return;
        }
        let ponto = self.limitar_ponto(ponto);
        self.arrastando = true;
        self.ancora = ponto;
        self.atual = ponto;
        if !self.hwnd.is_null() {
            self.acoes.capturar_mouse = true;
        }
        let area = self.regiao_suja();
        self.invalidar(area);
    }

    fn ao_mover(&mut self, ponto: (i32, i32)) {
        if !self.arrastando {
            return;
        }
        // Com a captura do mouse ativa o cursor pode ser informado fora da janela: fica nos limites.
        let ponto = self.limitar_ponto(ponto);
        if ponto == self.atual {
            return;
        }
        let antes = self.regiao_suja();
        self.atual = ponto;
        let depois = self.regiao_suja();
        self.invalidar(antes.map(|a| a.uniao(depois.unwrap_or(a))));
    }

    fn ao_soltar(&mut self, ponto: (i32, i32)) {
        if !self.arrastando {
            return;
        }
        self.atual = self.limitar_ponto(ponto);
        let Some(selecao) = self.selecao() else {
            return;
        };
        let grande = selecao.largura() >= LADO_MINIMO && selecao.altura() >= LADO_MINIMO;
        // Clique acidental (menor que 4x4) cancela sem salvar.
        self.encerrar(if grande { Desfecho::Selecionado(selecao) } else { Desfecho::Cancelado });
    }

    /// Aborta o arrasto em curso (ex.: perda de captura do mouse) sem fechar o overlay.
    fn cancelar_arrasto(&mut self) {
        if !self.arrastando {
            return;
        }
        let area = self.regiao_suja();
        self.arrastando = false;
        self.invalidar(area);
    }

    /// Encerra o overlay com um desfecho, agendando a destruição da janela. O primeiro desfecho vale.
    fn encerrar(&mut self, desfecho: Desfecho) {
        if self.arrastando {
            self.arrastando = false;
            if !self.hwnd.is_null() {
                self.acoes.soltar_captura = true;
            }
        }
        if self.desfecho.is_none() {
            self.desfecho = Some(desfecho);
        }
        if !self.hwnd.is_null() {
            self.acoes.destruir = true;
        }
    }

    /// Área que depende da seleção atual (o recorte e o rótulo de dimensões).
    fn regiao_suja(&mut self) -> Option<Rect> {
        let selecao = self.selecao()?;
        if !self.aparencia.mostrar_dimensoes {
            return Some(selecao);
        }
        Some(selecao.uniao(self.rect_rotulo(selecao)))
    }

    /// Pede para o Windows redesenhar `area` da janela.
    fn invalidar(&self, area: Option<Rect>) {
        if self.hwnd.is_null() {
            return;
        }
        if let Some(area) = area {
            // SAFETY: `hwnd` é válida. O fundo não é apagado: o WM_PAINT redesenha a área inteira.
            unsafe { InvalidateRect(self.hwnd, &area.para_rect_gdi(), 0) };
        }
    }

    fn pintar(&mut self) {
        let mut pintura = PAINTSTRUCT::default();
        // SAFETY: `hwnd` é válida e pertence a esta thread; `pintura` é um struct POD.
        let hdc = unsafe { BeginPaint(self.hwnd, &mut pintura) };
        if !hdc.is_null() {
            self.compor(hdc, Rect::de_rect_gdi(pintura.rcPaint));
        }
        // SAFETY: todo BeginPaint precisa do EndPaint correspondente.
        unsafe { EndPaint(self.hwnd, &pintura) };
    }

    /// Compõe a área `suja` (coordenadas do cliente) no backbuffer e a copia para `destino` com um
    /// único `BitBlt`. Fora da seleção aparece a máscara; dentro, a imagem original.
    fn compor(&mut self, destino: HDC, suja: Rect) {
        let Some(suja) = suja.intersecao(self.limite()) else {
            return;
        };
        let backbuffer = self.backbuffer.handle();
        // O recorte do DC limita todo o desenho à área suja: o arrasto só redesenha o que mudou.
        // SAFETY: os DCs são de memória e pertencem ao estado; os retângulos estão dentro deles.
        let salvo = unsafe { SaveDC(backbuffer) };
        // SAFETY: mesmos DCs e retângulos do bloco acima.
        unsafe {
            IntersectClipRect(backbuffer, suja.x, suja.y, suja.direita, suja.baixo);
            BitBlt(
                backbuffer,
                suja.x,
                suja.y,
                suja.largura(),
                suja.altura(),
                self.mascara.handle(),
                suja.x,
                suja.y,
                SRCCOPY,
            );
        }
        if let Some(selecao) = self.selecao() {
            // SAFETY: mesmos DCs e retângulos do bloco acima.
            unsafe {
                BitBlt(
                    backbuffer,
                    selecao.x,
                    selecao.y,
                    selecao.largura(),
                    selecao.altura(),
                    self.original.handle(),
                    selecao.x,
                    selecao.y,
                    SRCCOPY,
                );
            }
            self.desenhar_borda(backbuffer, selecao);
            if self.aparencia.mostrar_dimensoes {
                self.desenhar_rotulo(backbuffer, selecao);
            }
        }
        // SAFETY: `salvo` vem do SaveDC acima; `destino` é o DC do WM_PAINT (ou de teste) e a área copiada está nos dois.
        unsafe {
            RestoreDC(backbuffer, salvo);
            BitBlt(destino, suja.x, suja.y, suja.largura(), suja.altura(), backbuffer, suja.x, suja.y, SRCCOPY);
        }
    }

    /// Borda de 2 px por dentro da seleção: quatro barras preenchidas.
    fn desenhar_borda(&self, hdc: HDC, selecao: Rect) {
        let (esq, topo, dir, baixo) = (selecao.x, selecao.y, selecao.direita, selecao.baixo);
        let esp = ESPESSURA_BORDA;
        // As barras se sobrepõem nos cantos, então não sobra furo em seleções pequenas.
        let barras = [
            Rect::novo(esq, topo, dir, (topo + esp).min(baixo)),
            Rect::novo(esq, (baixo - esp).max(topo), dir, baixo),
            Rect::novo(esq, topo, (esq + esp).min(dir), baixo),
            Rect::novo((dir - esp).max(esq), topo, dir, baixo),
        ];
        for barra in barras {
            // SAFETY: `hdc` e o pincel são válidos (pincel nulo não pinta nada).
            unsafe { FillRect(hdc, &barra.para_rect_gdi(), self.pincel_borda.handle()) };
        }
    }

    /// Retângulo do rótulo de dimensões, do tamanho exato do texto.
    fn rect_rotulo(&mut self, selecao: Rect) -> Rect {
        let hdc = self.backbuffer.handle();
        let fonte = self.fonte_para(self.dpi_em(self.atual));
        let texto = texto_dimensoes(selecao);
        let mut tamanho = SIZE { cx: 0, cy: 0 };
        {
            let _selecionada = Selecao::nova(hdc, fonte);
            // SAFETY: `hdc` e `fonte` são válidos; `texto` é um buffer UTF-16 com `len` unidades.
            unsafe { GetTextExtentPoint32W(hdc, texto.as_ptr(), texto.len() as i32, &mut tamanho) };
        }
        let (largura, altura) = (tamanho.cx.max(0) + 2 * MARGEM_ROTULO, tamanho.cy.max(0) + 2 * MARGEM_ROTULO);
        posicionar_rotulo(self.atual, (largura, altura), self.dimensoes)
    }

    /// Rótulo "larguraxaltura" perto do cursor: fundo preto e texto branco.
    fn desenhar_rotulo(&mut self, hdc: HDC, selecao: Rect) {
        let rotulo = self.rect_rotulo(selecao);
        let texto = texto_dimensoes(selecao);
        let _selecionada = Selecao::nova(hdc, self.fonte_para(self.dpi_em(self.atual)));
        // SAFETY: `hdc`, o pincel e a fonte são válidos; o retângulo fica dentro do backbuffer.
        unsafe {
            FillRect(hdc, &rotulo.para_rect_gdi(), self.pincel_rotulo.handle());
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, COR_TEXTO_ROTULO);
            let mut caixa = rotulo.para_rect_gdi();
            DrawTextW(
                hdc,
                texto.as_ptr(),
                texto.len() as i32,
                &mut caixa,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    }

    /// Fonte do rótulo para o DPI pedido, criando (e guardando) uma por DPI.
    fn fonte_para(&mut self, dpi: u32) -> HGDIOBJ {
        if let Some((dpi_da_fonte, fonte)) = &self.fonte
            && *dpi_da_fonte == dpi
        {
            return fonte.handle();
        }
        let handle = criar_fonte(dpi);
        self.fonte = Some((dpi, ObjetoGdi::novo(handle)));
        handle
    }

    /// DPI do monitor onde está o cursor. As coordenadas do cliente viram de tela com `origem`.
    fn dpi_em(&self, ponto: (i32, i32)) -> u32 {
        // SAFETY: consultas sem pré-condições sobre a memória do chamador.
        unsafe {
            let monitor = MonitorFromPoint(
                POINT { x: ponto.0 + self.origem.0, y: ponto.1 + self.origem.1 },
                MONITOR_DEFAULTTONEAREST,
            );
            let (mut dpi_x, mut dpi_y) = (0, 0);
            if monitor.is_null()
                || GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) < 0
                || dpi_x == 0
            {
                return 96;
            }
            dpi_x
        }
    }
}

fn criar_pincel(cor: u32) -> HGDIOBJ {
    // SAFETY: chamada de criação sem pré-condições.
    unsafe { CreateSolidBrush(cor) }
}

/// Fonte "Segoe UI" na altura de `ALTURA_FONTE`, escalada pelo DPI.
fn criar_fonte(dpi: u32) -> HGDIOBJ {
    // Altura negativa = altura da célula de caractere em pixels, e não em pontos.
    let altura = -((ALTURA_FONTE * dpi as i32 + 48) / 96);
    // SAFETY: todos os argumentos são valores ou um ponteiro para um literal terminado em nulo.
    unsafe {
        CreateFontW(
            altura,
            0,
            0,
            0,
            FW_SEMIBOLD as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            ANTIALIASED_QUALITY as u32,
            FF_DONTCARE as u32,
            windows_sys::w!("Segoe UI"),
        )
    }
}

fn carregar_cursor() -> HCURSOR {
    // SAFETY: cursor de estoque do sistema: HWND nulo e o identificador IDC_CROSS.
    unsafe { LoadCursorW(null_mut(), IDC_CROSS) }
}

/// Procedimento de janela do overlay. O ponteiro para o [`Estado`] fica em `GWLP_USERDATA`.
unsafe extern "system" fn procedimento_janela(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: leitura sem pré-condições de uma propriedade da janela.
    let ponteiro = unsafe { GetWindowLongPtrW(hwnd, GWL_USERDATA) } as *mut Estado;
    if ponteiro.is_null() {
        if msg == WM_CREATE {
            // SAFETY: em WM_CREATE o lParam aponta para um CREATESTRUCTW preenchido pelo sistema.
            let criacao = unsafe { &*(lparam as *const CREATESTRUCTW) };
            // SAFETY: `hwnd` é válida (a janela está sendo criada) e o valor é o ponteiro do estado.
            unsafe { SetWindowLongPtrW(hwnd, GWL_USERDATA, criacao.lpCreateParams as isize) };
        }
        // SAFETY: chamada padrão do sistema, sem pré-condições.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    if msg == WM_DESTROY {
        // Avisa o laço de mensagens de `selecionar` para terminar.
        // SAFETY: chamada sem pré-condições.
        unsafe { PostQuitMessage(0) };
    }
    if msg == WM_NCDESTROY {
        // A janela deixa de existir: o ponteiro do estado não pode mais ser usado por ela.
        // SAFETY: `hwnd` ainda é válida durante WM_NCDESTROY.
        unsafe { SetWindowLongPtrW(hwnd, GWL_USERDATA, 0) };
    }

    let (resposta, acoes) = {
        // SAFETY: o ponteiro foi gravado em WM_CREATE com o endereço de um estado que vive enquanto
        // a janela existir, e a janela só é usada pela thread que o criou. Nenhum método chamado em
        // `tratar` dispara mensagens síncronas para `hwnd`, então não há reentrância com `&mut Estado`.
        let estado = unsafe { &mut *ponteiro };
        let resposta = estado.tratar(msg, wparam, lparam);
        let acoes = std::mem::take(&mut estado.acoes);
        (resposta, acoes)
    };

    // Ações que podem disparar mensagens síncronas (WM_CAPTURECHANGED, WM_DESTROY, WM_NCDESTROY)
    // só rodam depois que o empréstimo `&mut Estado` acima já terminou.
    if acoes.capturar_mouse {
        // SAFETY: `hwnd` é válida e pertence a esta thread, como SetCapture exige.
        unsafe { SetCapture(hwnd) };
    }
    if acoes.soltar_captura {
        // SAFETY: só a thread que capturou (esta) solta a captura.
        unsafe { ReleaseCapture() };
    }
    if acoes.destruir {
        // SAFETY: `hwnd` é válida e pertence a esta thread, como DestroyWindow exige.
        unsafe { DestroyWindow(hwnd) };
    }

    if let Some(resposta) = resposta {
        return resposta;
    }
    // SAFETY: chamada padrão do sistema, sem pré-condições.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Janela do overlay, já criada, com a classe registrada. O `Drop` destrói a janela (se ainda
/// existir) e remove a classe — sempre antes do [`Estado`] dono, que a janela referencia.
struct JanelaOverlay {
    hwnd: HWND,
    instancia: HINSTANCE,
}

impl JanelaOverlay {
    /// Registra a classe e cria (ainda sem mostrar) a janela sobre `estado`, com o canto superior
    /// esquerdo em `origem` e o tamanho `dimensoes`. `estado` precisa viver enquanto a janela
    /// existir e não pode estar emprestado durante a criação (evita aliasing caso `CreateWindowExW`
    /// envie mensagens depois de `WM_CREATE`).
    fn criar(estado: *mut Estado, origem: (i32, i32), dimensoes: (i32, i32), cursor: HCURSOR) -> Result<Self, String> {
        // SAFETY: nome de módulo nulo = o próprio executável.
        let instancia = unsafe { GetModuleHandleW(null()) };
        if instancia.is_null() {
            return Err(erro_os("GetModuleHandleW"));
        }

        let classe = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(procedimento_janela),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instancia,
            hIcon: null_mut(),
            hCursor: cursor,
            hbrBackground: null_mut(), // sem pincel de fundo: quem pinta é o WM_PAINT
            lpszMenuName: null(),
            lpszClassName: windows_sys::w!("winshot.Overlay"),
            hIconSm: null_mut(),
        };
        // SAFETY: `classe` é um WNDCLASSEXW preenchido corretamente.
        if unsafe { RegisterClassExW(&classe) } == 0 {
            return Err(erro_os("RegisterClassExW"));
        }

        // Janela sem bordas, no topo de tudo: as coordenadas do cliente (as mesmas do buffer) e do
        // cursor ficam em pixels físicos graças ao manifesto DPI.
        // SAFETY: a classe foi registrada acima; `lpParam` aponta para o estado, que precisa viver
        // enquanto a janela existir (ver o `Drop`).
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                windows_sys::w!("winshot.Overlay"),
                windows_sys::w!("winshot"),
                WS_POPUP,
                origem.0,
                origem.1,
                dimensoes.0,
                dimensoes.1,
                null_mut(),
                null_mut(),
                instancia,
                estado.cast(),
            )
        };
        if hwnd.is_null() {
            let erro = erro_os("CreateWindowExW");
            // SAFETY: a classe foi registrada acima e ainda não tem janelas.
            unsafe { UnregisterClassW(windows_sys::w!("winshot.Overlay"), instancia) };
            return Err(erro);
        }
        // SAFETY: `CreateWindowExW` já retornou e a janela ainda não está visível nem em loop.
        unsafe { (*estado).hwnd = hwnd };
        Ok(Self { hwnd, instancia })
    }

    fn hwnd(&self) -> HWND {
        self.hwnd
    }
}

impl Drop for JanelaOverlay {
    fn drop(&mut self) {
        // Se a janela ainda existir (ex.: o laço terminou sem destruí-la), ela vai embora agora.
        // SAFETY: `hwnd` é válida ou já foi destruída, e IsWindow dá falso no segundo caso.
        if unsafe { IsWindow(self.hwnd) } != 0 {
            // SAFETY: a janela pertence à thread que a criou, como DestroyWindow exige.
            unsafe { DestroyWindow(self.hwnd) };
        }
        // SAFETY: a classe foi registrada em `criar` e todas as janelas dela já foram destruídas.
        unsafe { UnregisterClassW(windows_sys::w!("winshot.Overlay"), self.instancia) };
    }
}

/// Processa as mensagens da thread até receber `WM_QUIT` (consumindo-o da fila) ou erro.
fn rodar_laco_mensagens() {
    let mut mensagem = MSG::default();
    loop {
        // SAFETY: `mensagem` é um struct POD válido; `hwnd` nulo também consome `WM_QUIT` da thread.
        let recebida = unsafe { GetMessageW(&mut mensagem, null_mut(), 0, 0) };
        if recebida <= 0 {
            break; // 0 = WM_QUIT; -1 = erro
        }
        // SAFETY: `mensagem` foi preenchida por GetMessageW.
        unsafe {
            TranslateMessage(&mensagem);
            DispatchMessageW(&mensagem);
        }
    }
}

/// Mostra a imagem congelada cobrindo a tela virtual e espera a escolha do usuário.
pub fn selecionar(imagem: &ImagemBgra, aparencia: Aparencia) -> Result<Desfecho, String> {
    let mut estado = Box::new(Estado::novo(imagem, aparencia)?);
    // A janela cobre exatamente a tela virtual e é destruída no `Drop`, antes do estado.
    let (origem, dimensoes, cursor) = (estado.origem, estado.dimensoes, estado.cursor);
    let janela = JanelaOverlay::criar(std::ptr::from_mut(estado.as_mut()), origem, dimensoes, cursor)?;
    let hwnd = janela.hwnd();

    // Mostra e pinta antes de devolver o controle ao laço de mensagens. Em seguida pede o foco
    // para receber o teclado: o Windows pode recusar (SetForegroundWindow depende de quem chamou)
    // e, se recusar, o primeiro clique na janela a ativa do mesmo jeito.
    // SAFETY: `hwnd` é válida e pertence a esta thread.
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        SetForegroundWindow(hwnd);
    }

    rodar_laco_mensagens();

    drop(janela);
    Ok(estado.desfecho.unwrap_or(Desfecho::Cancelado))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::{GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        PM_NOREMOVE, PM_REMOVE, PeekMessageW, PostMessageW, SW_SHOWNOACTIVATE, WM_QUIT,
    };

    /// A aparência da config padrão.
    fn aparencia_padrao() -> Aparencia {
        Aparencia::de_config(&crate::config::Overlay::default())
    }

    fn objetos_gdi() -> u32 {
        // SAFETY: o pseudo-handle do processo atual é sempre válido.
        unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) }
    }

    /// Imagem de teste com cores variadas (e alfa zero, como o GDI entrega).
    fn imagem_teste(largura: usize, altura: usize) -> ImagemBgra {
        let mut pixels = Vec::with_capacity(largura * altura * 4);
        for y in 0..altura {
            for x in 0..largura {
                for c in 0..4 {
                    pixels.push(((x * 7 + y * 13 + c * 51) % 251) as u8);
                }
            }
        }
        ImagemBgra { width: largura, height: altura, origem: (0, 0), pixels }
    }

    /// Cor (B, G, R) de um pixel de um buffer BGRA top-down.
    fn cor(pixels: &[u8], largura: usize, x: usize, y: usize) -> [u8; 3] {
        let i = (y * largura + x) * 4;
        [pixels[i], pixels[i + 1], pixels[i + 2]]
    }

    /// Compõe o overlay inteiro num buffer que faz o papel da tela e devolve os pixels.
    fn desenhar(estado: &mut Estado, destino: &mut Superficie) -> Vec<u8> {
        let (largura, altura) = estado.dimensoes;
        estado.compor(destino.handle(), Rect::novo(0, 0, largura, altura));
        destino.copiar_pixels()
    }

    #[test]
    fn cor_hex_e_convertida_ou_recusada() {
        assert_eq!(parsear_cor_hex("#00B4FF"), Some((0x00, 0xB4, 0xFF)));
        assert_eq!(parsear_cor_hex("#ff8800"), Some((0xFF, 0x88, 0x00)));
        assert_eq!(parsear_cor_hex(" #FFFFFF "), Some((0xFF, 0xFF, 0xFF)));
        for invalida in ["", "#", "00B4FF", "#00B4F", "#00B4FF00", "#00B4GG", "vermelho", "0x00B4FF"] {
            assert_eq!(parsear_cor_hex(invalida), None, "{invalida} deveria ser recusada");
        }
    }

    #[test]
    fn aparencia_usa_a_cor_da_config_ou_a_padrao() {
        let mut config = crate::config::Overlay {
            cor_borda: "#112233".to_string(),
            opacidade_mascara: 300,
            mostrar_dimensoes: false,
        };
        let aparencia = Aparencia::de_config(&config);
        assert_eq!(aparencia.cor_borda, 0x00332211); // COLORREF 0x00BBGGRR: B=33, G=22, R=11
        assert_eq!(aparencia.opacidade_mascara, 255); // ajustada para 0..255
        assert!(!aparencia.mostrar_dimensoes);

        // Cor inválida cai na padrão (#00B4FF).
        config.cor_borda = "azul".to_string();
        assert_eq!(Aparencia::de_config(&config).cor_borda, colorref(COR_BORDA_PADRAO));
        assert_eq!(aparencia_padrao(), Aparencia::de_config(&crate::config::Overlay::default()));
    }

    #[test]
    fn mascara_escurece_conforme_a_opacidade() {
        let original = [0, 1, 10, 100, 200, 255];
        // 0: sem escurecer.
        assert_eq!(escurecer(&original, 0), original);
        // 255: preto total.
        assert_eq!(escurecer(&original, 255), vec![0; original.len()]);
        // Valores intermediários (arredondados para o mais próximo).
        assert_eq!(escurecer(&[10], 128), vec![5]);
        assert_eq!(escurecer(&[200], 120), vec![106]);
        assert_eq!(escurecer(&[255], 120), vec![135]);
        // Quanto mais opaca, mais escura.
        let de_60 = escurecer(&original, 60);
        let de_180 = escurecer(&original, 180);
        assert!(de_180.iter().zip(de_60.iter()).all(|(escuro, claro)| escuro <= claro));
    }

    #[test]
    fn rotulo_fica_perto_do_cursor_sem_sair_da_tela() {
        let limite = (1920, 1080);
        let tamanho = (60, 20);
        // No meio da tela: à direita e abaixo do cursor.
        assert_eq!(posicionar_rotulo((100, 100), tamanho, limite), Rect::novo(112, 112, 172, 132));
        // Perto da borda direita: espelha para a esquerda do cursor.
        assert_eq!(posicionar_rotulo((1900, 100), tamanho, limite), Rect::novo(1828, 112, 1888, 132));
        // Perto da borda inferior: espelha para cima.
        assert_eq!(posicionar_rotulo((100, 1070), tamanho, limite), Rect::novo(112, 1038, 172, 1058));
        // Canto superior esquerdo: continua à direita e abaixo.
        assert_eq!(posicionar_rotulo((5, 5), tamanho, limite), Rect::novo(17, 17, 77, 37));
        // Espelhado que sairia pela esquerda: encosta na borda.
        assert_eq!(posicionar_rotulo((5, 500), tamanho, (40, 1080)), Rect::novo(0, 512, 60, 532));
        // Rótulo maior que a tela: começa em (0, 0).
        assert_eq!(posicionar_rotulo((5, 5), (2000, 2000), limite), Rect::novo(0, 0, 2000, 2000));
    }

    #[test]
    fn posicao_do_mouse_no_lparam_tem_sinal() {
        // Monitores à esquerda/acima do primário geram coordenadas negativas no cliente.
        let lparam = ((-3i32) << 16) | (-5i32 & 0xFFFF);
        assert_eq!(ponto(lparam as isize), (-5, -3));
        assert_eq!(ponto((300 + (200 << 16)) as isize), (300, 200));
    }

    #[test]
    fn composicao_mostra_original_na_selecao_e_mascara_fora() {
        let _trava = crate::testes::travar_gdi();
        let imagem = imagem_teste(200, 100);
        let aparencia =
            Aparencia { cor_borda: colorref((0x00, 0xB4, 0xFF)), opacidade_mascara: 120, mostrar_dimensoes: true };
        let mut estado = Estado::novo(&imagem, aparencia).expect("estado do overlay");
        let tela = DcTela::tela().expect("DC da tela");
        let mut destino = Superficie::nova(tela.handle(), 200, 100).expect("superfície de destino");

        // Sem arrasto aparece só a máscara.
        assert_eq!(desenhar(&mut estado, &mut destino), escurecer(&imagem.pixels, 120));

        // Arrasto de (20,10) até (99,59).
        estado.ao_pressionar((20, 10));
        estado.ao_mover((99, 59));
        let selecao = Rect::novo(20, 10, 100, 60);
        assert_eq!(estado.selecao(), Some(selecao));
        let rotulo = estado.rect_rotulo(selecao);
        let pixels = desenhar(&mut estado, &mut destino);
        let escurecida = escurecer(&imagem.pixels, 120);

        // Fora da seleção: máscara.
        assert_eq!(cor(&pixels, 200, 5, 5), cor(&escurecida, 200, 5, 5));
        assert_eq!(cor(&pixels, 200, 19, 10), cor(&escurecida, 200, 19, 10));
        // Dentro dela (fora da borda de 2 px): imagem original.
        assert_eq!(cor(&pixels, 200, 50, 30), cor(&imagem.pixels, 200, 50, 30));
        assert_eq!(cor(&pixels, 200, 22, 12), cor(&imagem.pixels, 200, 22, 12));
        assert_eq!(cor(&pixels, 200, 97, 57), cor(&imagem.pixels, 200, 97, 57));
        // Borda de 2 px na cor configurada, nos quatro cantos.
        for (x, y) in [(20, 10), (21, 10), (99, 10), (20, 59), (99, 58), (99, 59)] {
            assert_eq!(cor(&pixels, 200, x, y), [0xFF, 0xB4, 0x00], "pixel ({x},{y}) deveria ser borda");
        }
        // Rótulo de dimensões: fundo preto, inteiramente dentro da tela e fora da seleção.
        assert!(rotulo.x >= 0 && rotulo.y >= 0 && rotulo.direita <= 200 && rotulo.baixo <= 100, "{rotulo:?}");
        assert_eq!(cor(&pixels, 200, rotulo.x as usize + 1, rotulo.y as usize + 1), [0, 0, 0]);
        assert!(rotulo.x >= selecao.direita || rotulo.y >= selecao.baixo);

        // Só a área suja é redesenhada: o resto do destino fica como estava.
        destino.preencher(&[0xEE; 200 * 100 * 4]).expect("limpar destino");
        estado.compor(destino.handle(), Rect::novo(10, 10, 30, 30));
        let pixels = destino.copiar_pixels();
        assert_eq!(cor(&pixels, 200, 15, 15), cor(&escurecida, 200, 15, 15));
        assert_eq!(cor(&pixels, 200, 25, 25), cor(&imagem.pixels, 200, 25, 25));
        assert_eq!(cor(&pixels, 200, 5, 5), [0xEE; 3]);
        assert_eq!(cor(&pixels, 200, 150, 50), [0xEE; 3]);
    }

    #[test]
    fn opacidade_zero_e_255_e_rotulo_desligado() {
        let _trava = crate::testes::travar_gdi();
        let imagem = imagem_teste(120, 60);
        let tela = DcTela::tela().expect("DC da tela");
        let mut destino = Superficie::nova(tela.handle(), 120, 60).expect("superfície de destino");

        // Opacidade 0: fora da seleção fica a imagem original.
        let aparencia = Aparencia { opacidade_mascara: 0, mostrar_dimensoes: false, ..aparencia_padrao() };
        let mut estado = Estado::novo(&imagem, aparencia).expect("estado do overlay");
        assert_eq!(desenhar(&mut estado, &mut destino), imagem.pixels);

        // Com o rótulo desligado, só a seleção e a borda mudam em relação à imagem original.
        estado.ao_pressionar((10, 10));
        estado.ao_mover((109, 59));
        let pixels = desenhar(&mut estado, &mut destino);
        assert_eq!(cor(&pixels, 120, 5, 5), cor(&imagem.pixels, 120, 5, 5));
        assert_eq!(cor(&pixels, 120, 50, 30), cor(&imagem.pixels, 120, 50, 30));
        assert_eq!(cor(&pixels, 120, 10, 10), [0xFF, 0xB4, 0x00]);
        // Onde ficaria o rótulo (se existisse) continua sendo a imagem original.
        assert_eq!(cor(&pixels, 120, 115, 55), cor(&imagem.pixels, 120, 115, 55));

        // Opacidade 255: tudo preto fora da seleção.
        let mut estado = Estado::novo(&imagem, Aparencia { opacidade_mascara: 255, ..aparencia_padrao() })
            .expect("estado do overlay");
        let pixels = desenhar(&mut estado, &mut destino);
        assert!(pixels.as_chunks::<4>().0.iter().all(|pixel| pixel[..3] == [0, 0, 0]));
    }

    #[test]
    fn mouse_confirma_o_recorte_em_qualquer_direcao_de_arrasto() {
        let _trava = crate::testes::travar_gdi();
        let imagem = imagem_teste(200, 100);
        let esperado = Rect::novo(20, 10, 100, 60);
        let arrastos = [((20, 10), (99, 59)), ((99, 59), (20, 10)), ((99, 10), (20, 59)), ((20, 59), (99, 10))];
        for (inicio, fim) in arrastos {
            let mut estado = Estado::novo(&imagem, aparencia_padrao()).expect("estado do overlay");
            assert_eq!(estado.selecao(), None); // nada antes do clique
            estado.ao_mover((50, 50)); // mover sem botão pressionado não seleciona
            assert_eq!(estado.selecao(), None);
            estado.ao_pressionar(inicio);
            assert_eq!(estado.selecao(), Some(Rect::novo(inicio.0, inicio.1, inicio.0 + 1, inicio.1 + 1))); // 1x1 no início
            estado.ao_mover(fim);
            assert_eq!(estado.selecao(), Some(esperado));
            estado.ao_soltar(fim);
            assert_eq!(estado.desfecho, Some(Desfecho::Selecionado(esperado)));
            assert_eq!(estado.selecao(), None); // o arrasto terminou
        }
    }

    #[test]
    fn clique_acidental_ou_selecao_menor_que_4x4_cancela() {
        let _trava = crate::testes::travar_gdi();
        let imagem = imagem_teste(200, 100);
        // Clique sem arrastar, 3 de largura, 3 de altura.
        for (inicio, fim) in [((50, 50), (50, 50)), ((50, 50), (52, 90)), ((50, 50), (90, 52))] {
            let mut estado = Estado::novo(&imagem, aparencia_padrao()).expect("estado do overlay");
            estado.ao_pressionar(inicio);
            estado.ao_mover(fim);
            estado.ao_soltar(fim);
            assert_eq!(estado.desfecho, Some(Desfecho::Cancelado), "{inicio:?} -> {fim:?}");
        }
        // Exatamente 4x4 vale.
        let mut estado = Estado::novo(&imagem, aparencia_padrao()).expect("estado do overlay");
        estado.ao_pressionar((50, 50));
        estado.ao_mover((53, 53));
        estado.ao_soltar((53, 53));
        assert_eq!(estado.desfecho, Some(Desfecho::Selecionado(Rect::novo(50, 50, 54, 54))));
    }

    #[test]
    fn perda_de_captura_aborta_arrasto_e_permite_nova_selecao() {
        let _trava = crate::testes::travar_gdi();
        let mut estado = Estado::novo(&imagem_teste(200, 100), aparencia_padrao()).expect("estado do overlay");

        estado.ao_pressionar((20, 10));
        estado.ao_mover((80, 50));
        assert!(estado.selecao().is_some());

        // Alt+Tab / UAC rouba a captura: o arrasto é abortado sem fechar o overlay.
        assert_eq!(estado.tratar(WM_CAPTURECHANGED, 0, 0), Some(0));
        assert_eq!(estado.selecao(), None);
        assert_eq!(estado.desfecho, None);

        // Soltar depois de perder a captura não confirma nada.
        estado.ao_soltar((80, 50));
        assert_eq!(estado.desfecho, None);

        // Um novo arrasto funciona normalmente.
        estado.ao_pressionar((10, 10));
        estado.ao_mover((39, 39));
        estado.ao_soltar((39, 39));
        assert_eq!(estado.desfecho, Some(Desfecho::Selecionado(Rect::novo(10, 10, 40, 40))));
    }

    #[test]
    fn soltar_o_botao_usa_a_coordenada_do_lbuttonup() {
        let _trava = crate::testes::travar_gdi();
        let lparam = |x: i32, y: i32| (((y & 0xFFFF) << 16) | (x & 0xFFFF)) as isize;

        let mut estado = Estado::novo(&imagem_teste(200, 100), aparencia_padrao()).expect("estado do overlay");
        // Sem WM_MOUSEMOVE entre pressionar e soltar: o ponto final vem do WM_LBUTTONUP.
        estado.tratar(WM_LBUTTONDOWN, 0, lparam(10, 10));
        estado.tratar(WM_LBUTTONUP, 0, lparam(59, 49));
        assert_eq!(estado.desfecho, Some(Desfecho::Selecionado(Rect::novo(10, 10, 60, 50))));

        // Coordenada fora da janela no WM_LBUTTONUP é limitada ao buffer.
        let mut estado = Estado::novo(&imagem_teste(200, 100), aparencia_padrao()).expect("estado do overlay");
        estado.tratar(WM_LBUTTONDOWN, 0, lparam(10, 10));
        estado.tratar(WM_LBUTTONUP, 0, lparam(500, 500));
        assert_eq!(estado.desfecho, Some(Desfecho::Selecionado(Rect::novo(10, 10, 200, 100))));
    }

    #[test]
    fn arrasto_que_sai_da_janela_e_limitado_ao_buffer() {
        let _trava = crate::testes::travar_gdi();
        let mut estado = Estado::novo(&imagem_teste(200, 100), aparencia_padrao()).expect("estado do overlay");
        estado.ao_pressionar((10, 10));
        estado.ao_mover((-40, -40)); // acima e à esquerda do canto
        assert_eq!(estado.selecao(), Some(Rect::novo(0, 0, 11, 11)));
        estado.ao_mover((500, 500)); // além do canto oposto
        assert_eq!(estado.selecao(), Some(Rect::novo(10, 10, 200, 100)));
    }

    #[test]
    fn teclado_botao_direito_e_fechamento_encerram() {
        let _trava = crate::testes::travar_gdi();
        let tecla = |vk: u16| usize::from(vk);
        let imagem = imagem_teste(80, 40);

        // Enter captura a tela inteira, mesmo no meio de um arrasto.
        let mut estado = Estado::novo(&imagem, aparencia_padrao()).expect("estado do overlay");
        estado.ao_pressionar((10, 10));
        estado.ao_mover((30, 30));
        assert_eq!(estado.tratar(WM_KEYDOWN, tecla(VK_RETURN), 0), Some(0));
        assert_eq!(estado.desfecho, Some(Desfecho::TelaInteira));

        // Esc cancela.
        let mut estado = Estado::novo(&imagem, aparencia_padrao()).expect("estado do overlay");
        assert_eq!(estado.tratar(WM_KEYDOWN, tecla(VK_ESCAPE), 0), Some(0));
        assert_eq!(estado.desfecho, Some(Desfecho::Cancelado));

        // Botão direito, Alt+F4 (WM_CLOSE) e mudança de resolução também cancelam.
        for msg in [WM_RBUTTONDOWN, WM_CLOSE, WM_DISPLAYCHANGE] {
            let mut estado = Estado::novo(&imagem, aparencia_padrao()).expect("estado do overlay");
            assert_eq!(estado.tratar(msg, 0, 0), Some(0));
            assert_eq!(estado.desfecho, Some(Desfecho::Cancelado), "mensagem {msg}");
        }

        // Depois de encerrado, o primeiro desfecho vale.
        let mut estado = Estado::novo(&imagem, aparencia_padrao()).expect("estado do overlay");
        estado.tratar(WM_KEYDOWN, tecla(VK_ESCAPE), 0);
        estado.tratar(WM_KEYDOWN, tecla(VK_RETURN), 0);
        assert_eq!(estado.desfecho, Some(Desfecho::Cancelado));

        // WM_ERASEBKGND responde 1 (não apaga o fundo) e WM_SETCURSOR põe a mira.
        let mut estado = Estado::novo(&imagem, aparencia_padrao()).expect("estado do overlay");
        assert_eq!(estado.tratar(WM_ERASEBKGND, 0, 0), Some(1));
        assert_eq!(estado.tratar(WM_SETCURSOR, 0, HTCLIENT as isize), Some(1));
        assert_eq!(estado.desfecho, None); // nenhuma dessas mensagens encerra
    }

    #[test]
    fn overlay_nao_vaza_handles_gdi() {
        let _trava = crate::testes::travar_gdi();
        let antes = objetos_gdi();
        {
            let mut estado = Estado::novo(&imagem_teste(64, 32), aparencia_padrao()).expect("estado do overlay");
            estado.ao_pressionar((5, 5));
            estado.ao_mover((60, 30));
            let tela = DcTela::tela().expect("DC da tela");
            let mut destino = Superficie::nova(tela.handle(), 64, 32).expect("superfície");
            desenhar(&mut estado, &mut destino);
        }
        assert_eq!(objetos_gdi(), antes, "o overlay vazou objetos GDI");
    }

    /// Abrir, pintar e fechar a janela do overlay não pode deixar objetos GDI do estado para trás
    /// ciclo após ciclo. A janela de teste fica fora da tela, onde o Windows põe as janelas
    /// minimizadas: o `WM_PAINT` a pinta de verdade, mas ela nunca aparece, não recebe foco e não
    /// tem botão na barra de tarefas.
    ///
    /// A contagem de objetos GDI é do processo inteiro, e o próprio Windows cria alguns ao mostrar
    /// uma janela (e os libera quando bem entende). Por isso o teste compara os ciclos entre si: o
    /// que não pode acontecer é a contagem crescer a cada ciclo, que seria um vazamento.
    #[test]
    fn overlay_nao_acumula_objetos_gdi_ao_abrir_e_fechar() {
        let _trava = crate::testes::travar_gdi();
        let inicio = objetos_gdi();

        let mut por_ciclo = Vec::new();
        for _ in 0..4 {
            let mut estado =
                Box::new(Estado::novo(&imagem_teste(300, 200), aparencia_padrao()).expect("estado do overlay"));
            {
                let (dimensoes, cursor) = (estado.dimensoes, estado.cursor);
                let janela =
                    JanelaOverlay::criar(std::ptr::from_mut(estado.as_mut()), (-32000, -32000), dimensoes, cursor)
                        .expect("janela do overlay");
                let hwnd = janela.hwnd();
                // Com uma seleção, o WM_PAINT desenha também a borda e o rótulo (que cria a fonte).
                estado.ao_pressionar((10, 10));
                estado.ao_mover((100, 80));
                // SAFETY: `hwnd` é válida e pertence a esta thread. A janela é mostrada sem ser
                // ativada, a área inteira é invalidada sem apagar o fundo e pintada em seguida.
                unsafe {
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    InvalidateRect(hwnd, null(), 0);
                    UpdateWindow(hwnd);
                }
                assert!(estado.fonte.is_some(), "o rótulo deveria ter criado a fonte");
            }
            // Drena o WM_QUIT postado pelo WM_DESTROY ao derrubar `janela` sem laço de mensagens.
            let mut msg = MSG::default();
            // SAFETY: `msg` é um struct POD válido.
            while unsafe { PeekMessageW(&mut msg, null_mut(), WM_QUIT, WM_QUIT, PM_REMOVE) } != 0 {}
            // Aqui a janela já foi destruída pelo guard; agora o estado vai embora.
            drop(estado);
            std::thread::sleep(std::time::Duration::from_millis(50));
            por_ciclo.push(objetos_gdi());
        }

        assert!(
            por_ciclo.windows(2).all(|par| par[0] == par[1]),
            "a contagem de objetos GDI muda de um ciclo para o outro: {por_ciclo:?} (antes do primeiro: {inicio})"
        );
    }

    #[test]
    fn laco_de_mensagens_consome_wm_quit_e_encerra_janela_pelo_wndproc() {
        let _trava = crate::testes::travar_gdi();
        let lparam = |x: i32, y: i32| (((y & 0xFFFF) << 16) | (x & 0xFFFF)) as isize;

        // 1. Arrasto completo pelo WndProc real (SetCapture -> ReleaseCapture -> DestroyWindow -> WM_QUIT).
        let mut estado =
            Box::new(Estado::novo(&imagem_teste(200, 100), aparencia_padrao()).expect("estado do overlay"));
        let (dimensoes, cursor) = (estado.dimensoes, estado.cursor);
        let janela = JanelaOverlay::criar(std::ptr::from_mut(estado.as_mut()), (-32000, -32000), dimensoes, cursor)
            .expect("janela do overlay");
        let hwnd = janela.hwnd();

        // SAFETY: `hwnd` é válida e pertence a esta thread.
        unsafe {
            PostMessageW(hwnd, WM_LBUTTONDOWN, 0, lparam(10, 10));
            PostMessageW(hwnd, WM_LBUTTONUP, 0, lparam(59, 49));
        }
        rodar_laco_mensagens();

        // SAFETY: `hwnd` pode já ter sido destruída; `IsWindow` trata isso.
        assert_eq!(unsafe { IsWindow(hwnd) }, 0, "a janela deveria ter sido destruída pelo WndProc");
        // O laço precisa ter consumido o WM_QUIT para não derrubar um MessageBoxW posterior.
        let mut msg = MSG::default();
        // SAFETY: `msg` é um struct POD válido.
        let tem_quit = unsafe { PeekMessageW(&mut msg, null_mut(), WM_QUIT, WM_QUIT, PM_NOREMOVE) };
        assert_eq!(tem_quit, 0, "WM_QUIT ficou pendente na fila da thread");
        drop(janela);
        assert_eq!(estado.desfecho, Some(Desfecho::Selecionado(Rect::novo(10, 10, 60, 50))));
    }
}
