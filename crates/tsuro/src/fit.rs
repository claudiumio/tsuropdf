//! Orçamento do nome na pílula da aba por largura medida: a Inter Regular
//! entra como tabela de avanços, então o corte cabe no px, não na contagem de
//! caracteres. Um nome de glifas largas não comprime mais o campo de busca.

/// Avanços da Inter Regular em unidades de fonte, ASCII imprimível 32..=126.
const ADV: [u16; 95] = [
    576, 589, 954, 1297, 1314, 2011, 1319, 614, 747, 747, 1026, 1355, 590, 942, 590, 738, 1292,
    833, 1249, 1265, 1323, 1215, 1270, 1159, 1267, 1270, 590, 618, 1355, 1355, 1355, 1047, 1978,
    1413, 1340, 1496, 1478, 1231, 1209, 1528, 1522, 550, 1169, 1376, 1158, 1850, 1543, 1566, 1308,
    1566, 1318, 1314, 1322, 1524, 1413, 2018, 1397, 1390, 1288, 747, 738, 747, 965, 934, 661, 1150,
    1254, 1170, 1254, 1194, 758, 1256, 1211, 496, 496, 1124, 496, 1794, 1210, 1228, 1254, 1254,
    771, 1081, 670, 1211, 1151, 1676, 1118, 1151, 1131, 873, 681, 873, 1355,
];

/// unitsPerEm da Inter Regular.
const UPEM: f32 = 2048.0;

/// Avanço de fallback fora do ASCII imprimível (acentos, pontuação
/// tipográfica): a largura média da Inter cai perto disto.
const FALLBACK: u16 = 1100;

/// Avanço de `c` em unidades de fonte.
fn advance(c: char) -> f32 {
    let cp = c as u32;
    if (32..=126).contains(&cp) {
        ADV[(cp - 32) as usize] as f32
    } else {
        FALLBACK as f32
    }
}

/// Largura de `text` em px no tamanho `size`.
pub(crate) fn width_px(text: &str, size: f32) -> f32 {
    text.chars().map(advance).sum::<f32>() / UPEM * size
}

/// Nome inteiro se couber em `budget` px; senão elipse no meio, metade cabeça
/// e metade cauda. Sem espaço nem para a elipse, devolve `"…"`.
pub(crate) fn fit(name: &str, budget: f32, size: f32) -> String {
    if width_px(name, size) <= budget {
        return name.to_string();
    }
    let ellipsis = '…';
    let room = budget - advance(ellipsis) / UPEM * size;
    if room <= 0.0 {
        return ellipsis.to_string();
    }
    let head_budget = room / 2.0;
    let tail_budget = room - head_budget;
    let chars: Vec<char> = name.chars().collect();
    let mut head = String::new();
    let mut used = 0.0;
    for &c in &chars {
        let w = advance(c) / UPEM * size;
        if used + w > head_budget {
            break;
        }
        used += w;
        head.push(c);
    }
    let mut tail: Vec<char> = Vec::new();
    used = 0.0;
    for &c in chars.iter().rev() {
        let w = advance(c) / UPEM * size;
        if used + w > tail_budget {
            break;
        }
        used += w;
        tail.push(c);
    }
    let tail: String = tail.into_iter().rev().collect();
    format!("{head}{ellipsis}{tail}")
}

#[cfg(test)]
mod tests {
    use crate::fit::{fit, width_px};

    #[test]
    fn width_matches_the_measured_font() {
        let short = width_px("guia-folio.pdf", 13.0);
        assert!((short - 83.3).abs() <= 0.5, "{short}");
        let long = width_px("Relatorio_de_Atividades_2024_final_v3.pdf", 13.0);
        assert!((long - 262.3).abs() <= 0.5, "{long}");
    }

    #[test]
    fn long_name_gets_a_middle_ellipsis_within_budget() {
        let name = "Relatorio_de_Atividades_2024_final_v3.pdf";
        let out = fit(name, 200.0, 13.0);
        assert!(out.contains('…'));
        assert!(!out.starts_with('…') && !out.ends_with('…'));
        assert!(
            width_px(&out, 13.0) <= 200.0,
            "{out} {}",
            width_px(&out, 13.0)
        );
    }

    #[test]
    fn short_name_is_untouched() {
        assert_eq!(fit("guia-folio.pdf", 200.0, 13.0), "guia-folio.pdf");
    }

    #[test]
    fn accented_name_fits_without_panicking() {
        let out = fit("Contrato_Locação_2024.pdf", 120.0, 13.0);
        assert!(width_px(&out, 13.0) <= 120.0, "{out}");
    }

    #[test]
    fn tiny_budget_is_just_the_ellipsis() {
        assert_eq!(fit("guia-folio.pdf", 5.0, 13.0), "…");
    }
}
