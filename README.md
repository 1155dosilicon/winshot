<div align="center">

<img src="assets/winshot.svg" alt="" width="96">

# 📸 winshot

**Utilitário de captura de tela de uso único para Windows 10 e 11, escrito em Rust.**

Abre, captura (seleção retangular, tela inteira ou janela ativa), salva em PNG e/ou copia para o clipboard e encerra — sem serviço residente, sem `.NET` e sem Electron.

[![Rust](https://img.shields.io/badge/Rust-edi%C3%A7%C3%A3o_2024-orange?logo=rust)](https://www.rust-lang.org/pt-BR)
[![Plataforma](https://img.shields.io/badge/plataforma-Windows%2010%2F11%20x64-0078D6)](https://github.com/1155dosilicon/winshot)
[![UI](https://img.shields.io/badge/UI-Win32%20%2B%20GDI%20%2B%20DWM-1f6feb)](https://github.com/1155dosilicon/winshot)
[![Release](https://img.shields.io/github/v/release/1155dosilicon/winshot?label=vers%C3%A3o&color=22c55e)](https://github.com/1155dosilicon/winshot/releases/latest)

[**⬇️ Baixar**](https://github.com/1155dosilicon/winshot/releases/latest) · [**✨ Funcionalidades**](#-funcionalidades) · [**🚀 Instalação**](#-instala%C3%A7%C3%A3o--compila%C3%A7%C3%A3o) · [**🧭 Como usar**](#-como-usar) · [**📝 Configuração**](#-configura%C3%A7%C3%A3o-configtoml)

<img src="docs/img/overlay.png" alt="winshot — Overlay de seleção retangular com dimensões em tempo real" width="760">

</div>

---

## ✨ Funcionalidades

- **Três modos de captura:**
  - **Seleção retangular** (`winshot.exe`): congela a tela virtual inteira numa janela sem bordas (*overlay* com double-buffer e máscara escurecida) para escolher um retângulo com o mouse e indicador de dimensões em tempo real.
  - **Tela inteira** (`--tela`): captura imediatamente toda a tela virtual (todos os monitores).
  - **Janela em primeiro plano** (`--janela`): captura a janela ativa usando `DWMWA_EXTENDED_FRAME_BOUNDS` (sem a sombra invisível das janelas do Windows 10/11).
- **Saída flexível:** grava **PNG** (24 bpp RGB) em disco e/ou envia o bitmap (`CF_DIB`) direto para a **área de transferência**, com controle por flags (`--pasta`, `--so-salvar`, `--so-copiar`) ou pelo `config.toml`.
- **HiDPI e multi-monitor 1:1:** manifesto embutido com `PerMonitorV2`, `longPathAware`, `UTF-8` e `asInvoker` — pixels físicos 1:1 entre `BitBlt`, *overlay* e cursor mesmo em monitores com escalas diferentes.
- **Zero processo residente e zero vazamento de GDI:** cada handle GDI (`HDC`, `HBITMAP`, `HBRUSH`, `HFONT`) é encapsulado com `Drop` automático, e a suíte de testes valida com `GetGuiResources` que nenhum objeto GDI vaza.

---

## ⚙️ Requisitos

- **Windows 10 ou Windows 11** (`x86_64`)
- Para compilar do código-fonte: [Rust](https://www.rust-lang.org/tools/install) (edição 2024)

---

## 🚀 Instalação / Compilação

### Baixar pronto (sem precisar do Rust)

- **Uso portátil (mais simples):** baixe **`winshot.exe`** na [página de Releases](https://github.com/1155dosilicon/winshot/releases/latest) e coloque em qualquer pasta ou associe a um atalho/launcher (como o [winfind](https://github.com/1155dosilicon/winfind) ou a [Roleta](https://github.com/1155dosilicon/roleta)).
- **Instalar no `PATH` + Menu Iniciar:** baixe `winshot-<versão>-windows-x86_64.zip` na mesma página, extraia e dê dois cliques em **`Instalar.cmd`** (instala em `%LOCALAPPDATA%\Programs\winshot` e registra em **Configurações → Aplicativos**, sem precisar de administrador). Para remover, use **Configurações → Aplicativos → winshot → Desinstalar** ou dê dois cliques em **`Desinstalar.cmd`**.

> Se o Windows SmartScreen mostrar "O Windows protegeu o computador", clique em **Mais informações → Executar assim mesmo** (ou clique direito no `.zip` → **Propriedades** → marque **Desbloquear** antes de extrair).

### Compilar do código-fonte

```powershell
git clone https://github.com/1155dosilicon/winshot.git
cd winshot
cargo build --release
```

O binário final é gerado em `target\release\winshot.exe` (subsistema `windows`, sem janela de console). Você também pode rodar `.\instalar.ps1` para compilar e instalar localmente.

---

## 🧭 Como usar

```powershell
# Modo padrão: overlay para selecionar um retângulo com o mouse
winshot.exe

# Captura imediata da tela virtual inteira (todos os monitores)
winshot.exe --tela

# Captura imediata da janela em primeiro plano (sem sombra invisível)
winshot.exe --janela

# Combinações com pasta e flags de saída
winshot.exe --pasta D:\Prints --so-salvar
winshot.exe --janela --so-copiar
```

### Controles no overlay de seleção

| Ação | Resultado |
|---|---|
| Arrastar com o **botão esquerdo** | Confirma o recorte (seleções menores que 4 px cancelam como clique acidental) |
| **Enter** | Captura a tela inteira |
| **Esc** ou **botão direito** | Cancela e fecha sem salvar |

### Print Screen e Win+Shift+S (opcional)

O pacote traz o `winshot-tecla.exe`, um auxiliar que fica residente, dormindo, e abre o winshot com **Print Screen** ou **Win+Shift+S**. Para ativar, abra o PowerShell na pasta extraída:

```powershell
powershell -ExecutionPolicy Bypass -File instalar.ps1 -Tecla          # ativa e inicia com o Windows
powershell -ExecutionPolicy Bypass -File instalar.ps1 -RemoverTecla   # desfaz e devolve os atalhos ao Windows
```

- Saia da conta ou reinicie o PC depois de ativar: só então o Windows solta o `Win+Shift+S`.
- O bloqueio vale para os atalhos de `Win` com `S`, então o **`Win+S`** (pesquisa) também para. O [winfind](https://github.com/1155dosilicon/winfind) cobre essa função.
- Com um programa de administrador em primeiro plano, o `Win+Shift+S` pode não responder. Use o Print Screen, que é registrado de outra forma.
- Desinstalar o winshot também desfaz tudo isso.

### Flags de linha de comando

| Flag | Efeito |
|---|---|
| `--tela` | Captura toda a tela virtual sem abrir o overlay |
| `--janela` | Captura a janela em primeiro plano via DWM |
| `--pasta <DIR>` | Salva o PNG em `<DIR>` em vez da pasta configurada |
| `--so-salvar` | Apenas grava o arquivo PNG (não altera o clipboard) |
| `--so-copiar` | Apenas copia para o clipboard (não grava arquivo) |
| `--help`, `-h`, `/?` | Mostra o uso no terminal (ou numa caixa, sem terminal) e sai sem capturar |

Lançado de um terminal ou script (stdout/stderr redirecionados), o winshot imprime o
**caminho do PNG salvo** no stdout e manda erros para o stderr com código de saída 1, sem
abrir caixas de mensagem — útil para automação. Sem terminal (duplo clique, atalho), os
erros continuam indo para a caixa de mensagem de sempre.

---

## 📝 Configuração (`config.toml`)

Na primeira execução, o `winshot` cria automaticamente `%LOCALAPPDATA%\winshot\config.toml` (e nunca sobrescreve suas edições):

```toml
[geral]
pasta_saida = ""          # vazio = pasta Imagens do usuário\Capturas
salvar_arquivo = true
copiar_clipboard = true
qualidade_png = "rapida"  # "rapida" | "padrao" | "maxima"

[overlay]
cor_borda = "#00B4FF"
opacidade_mascara = 120   # 0..255
mostrar_dimensoes = true
```

Campos ausentes recebem os valores padrão e um TOML inválido faz fallback seguro para os padrões sem quebrar a captura.

---

## 🏗️ Estrutura do projeto

```text
src/
├── main.rs      # CLI, parse de argumentos, DPI awareness e orquestração
├── bin/winshot-tecla.rs  # Auxiliar opcional: Print Screen e Win+Shift+S abrem o winshot
├── captura.rs   # BitBlt para DIB section 32 bpp (BGRA), DWM bounds e wrappers RAII de GDI
├── overlay.rs   # Janela sem bordas double-buffered, máscara escura, borda e dimensões
├── saida.rs     # Recorte BGRA -> RGB, codificação PNG e cópia CF_DIB para clipboard
├── config.rs    # Leitura/criação de %LOCALAPPDATA%\winshot\config.toml e pasta Imagens
├── console.rs   # Saída de texto no console do pai ou no stdio herdado (automação)
└── tempo.rs     # Nomenclatura com timestamp e prevenção de colisão de arquivos
```

Para rodar os testes unitários (incluindo verificação de vazamento GDI):

```powershell
cargo test
```

---

## ⚖️ Licença

[GPL-3.0-or-later](LICENSE). Você pode usar, estudar, modificar e redistribuir; versões modificadas que forem distribuídas precisam continuar sob a GPL, com o código-fonte disponível.
