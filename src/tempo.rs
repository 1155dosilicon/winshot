//! Hora local sem `chrono`: `GetLocalTime` (kernel32) e formatação pura.

use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

/// Hora local agora.
pub fn agora() -> SYSTEMTIME {
    let mut st =
        SYSTEMTIME { wYear: 0, wMonth: 0, wDayOfWeek: 0, wDay: 0, wHour: 0, wMinute: 0, wSecond: 0, wMilliseconds: 0 };
    // SAFETY: `st` é um struct POD válido e GetLocalTime apenas escreve nele.
    unsafe { GetLocalTime(&mut st) };
    st
}

/// Formata a hora como `YYYY-MM-DD_HH-MM-SS` (base do nome do arquivo PNG).
pub fn formatar(st: &SYSTEMTIME) -> String {
    format!("{:04}-{:02}-{:02}_{:02}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(ano: u16, mes: u16, dia: u16, hora: u16, minuto: u16, segundo: u16) -> SYSTEMTIME {
        SYSTEMTIME {
            wYear: ano,
            wMonth: mes,
            wDayOfWeek: 0,
            wDay: dia,
            wHour: hora,
            wMinute: minuto,
            wSecond: segundo,
            wMilliseconds: 999, // ignora os milissegundos
        }
    }

    #[test]
    fn formata_com_zeros_a_esquerda() {
        assert_eq!(formatar(&st(2026, 3, 7, 9, 5, 3)), "2026-03-07_09-05-03");
    }

    #[test]
    fn formata_valores_cheios() {
        assert_eq!(formatar(&st(2026, 12, 31, 23, 59, 59)), "2026-12-31_23-59-59");
    }

    #[test]
    fn hora_atual_tem_o_formato_do_nome_do_arquivo() {
        // Só as partes numéricas dependem do relógio; o formato não.
        let texto = formatar(&agora());
        let bytes = texto.as_bytes();
        assert_eq!(bytes.len(), 19);
        // YYYY-MM-DD_HH-MM-SS: separadores nas posições 4, 7, 10, 13 e 16.
        for (i, esperado) in [(4, b'-'), (7, b'-'), (10, b'_'), (13, b'-'), (16, b'-')] {
            assert_eq!(bytes[i], esperado, "separador na posição {i} de {texto}");
        }
        for (i, b) in bytes.iter().enumerate() {
            if ![4, 7, 10, 13, 16].contains(&i) {
                assert!(b.is_ascii_digit(), "posição {i} deveria ser um dígito: {texto}");
            }
        }
        // Ano plausível (não zerado): a chamada realmente leu o relógio.
        assert!(texto.starts_with("20"), "ano inesperado em {texto}");
    }
}
