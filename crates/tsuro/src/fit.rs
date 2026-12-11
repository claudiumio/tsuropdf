//! Orçamento do nome na pílula da aba por largura medida: a Inter Regular
//! entra como tabela de avanços, então o corte cabe no px, não na contagem de
//! caracteres. Um nome de glifas largas não comprime mais o campo de busca.

use unicode_normalization::UnicodeNormalization;

/// Avanços da Inter Regular em unidades de fonte, ASCII imprimível 32..=126.
const ADV: [u16; 95] = [
    576, 589, 954, 1297, 1314, 2011, 1319, 614, 747, 747, 1026, 1355, 590, 942, 590, 738, 1292,
    833, 1249, 1265, 1323, 1215, 1270, 1159, 1267, 1270, 590, 618, 1355, 1355, 1355, 1047, 1978,
    1413, 1340, 1496, 1478, 1231, 1209, 1528, 1522, 550, 1169, 1376, 1158, 1850, 1543, 1566, 1308,
    1566, 1318, 1314, 1322, 1524, 1413, 2018, 1397, 1390, 1288, 747, 738, 747, 965, 934, 661, 1150,
    1254, 1170, 1254, 1194, 758, 1256, 1211, 496, 496, 1124, 496, 1794, 1210, 1228, 1254, 1254,
    771, 1081, 670, 1211, 1151, 1676, 1118, 1151, 1131, 873, 681, 873, 1355,
];

/// Latin-1 Supplement, U+00A0..=U+00FF, medido no mesmo TTF: cobre os acentos
/// do português (ç, ã, õ, á, é, í, ó, ú e as maiúsculas) e o resto do bloco.
/// Só U+00AD (soft hyphen) não tem glifa e fica em zero: invisível numa linha.
const ADV_LATIN1: [u16; 96] = [
    576, 589, 1170, 1251, 1484, 1126, 553, 1164, 1210, 1872, 929, 1193, 1355, 0, 1364, 978, 933,
    1355, 905, 913, 661, 1200, 1234, 590, 549, 623, 988, 1193, 1643, 1735, 1806, 1047, 1413, 1413,
    1413, 1413, 1413, 1413, 2035, 1496, 1231, 1231, 1231, 1231, 550, 550, 550, 550, 1505, 1543,
    1566, 1566, 1566, 1566, 1566, 1355, 1566, 1524, 1524, 1524, 1524, 1390, 1302, 1262, 1150, 1150,
    1150, 1150, 1150, 1150, 1879, 1170, 1194, 1194, 1194, 1194, 496, 496, 496, 496, 1193, 1210,
    1228, 1228, 1228, 1228, 1228, 1355, 1228, 1211, 1211, 1211, 1211, 1151, 1254, 1151,
];

/// Pontuação tipográfica de nome de arquivo, fora dos dois blocos acima.
const ADV_TYPO: [(u32, u16); 3] = [(0x2013, 1024), (0x2014, 2048), (0x2026, 1770)];

/// unitsPerEm da Inter Regular.
const UPEM: f32 = 2048.0;

/// Fora das tabelas: 1 em, o teto de uma glifa full-width (CJK, emoji). A
/// estimativa nunca subestima — o orçamento é um limite, não um alvo.
const FALLBACK: u16 = 2048;

/// A elipse do corte.
const ELLIPSIS: char = '…';

/// Avanço de `c` em unidades de fonte.
fn advance(c: char) -> f32 {
    let cp = c as u32;
    let units = if (32..=126).contains(&cp) {
        ADV[(cp - 32) as usize]
    } else if (0xA0..=0xFF).contains(&cp) {
        ADV_LATIN1[(cp - 0xA0) as usize]
    } else {
        ADV_TYPO
            .iter()
            .find(|(code, _)| *code == cp)
            .map_or(FALLBACK, |(_, units)| *units)
    };
    units as f32
}

/// Largura de `text` em px no tamanho `size`, já composto em NFC.
pub(crate) fn width_px(text: &str, size: f32) -> f32 {
    text.chars().nfc().map(advance).sum::<f32>() / UPEM * size
}

/// Nome inteiro se couber em `budget` px; senão elipse no meio, metade cabeça
/// e metade cauda, encolhendo até o resultado medido caber. Sem espaço nem
/// para a elipse, devolve `"…"`.
pub(crate) fn fit(name: &str, budget: f32, size: f32) -> String {
    let name: String = name.nfc().collect();
    if width_px(&name, size) <= budget {
        return name;
    }
    let chars: Vec<char> = name.chars().collect();
    let n = chars.len();
    let mut head = n / 2;
    let mut tail = n - head;
    let mut drop_tail = true;
    loop {
        let out: String = chars[..head]
            .iter()
            .copied()
            .chain(std::iter::once(ELLIPSIS))
            .chain(chars[n - tail..].iter().copied())
            .collect();
        if width_px(&out, size) <= budget {
            return out;
        }
        // Encolhe a cauda e a cabeça em revezamento, para o corte ficar no
        // meio; quando não sobra nada, o pior caso é a própria elipse.
        if drop_tail && tail > 0 {
            tail -= 1;
        } else if head > 0 {
            head -= 1;
        } else if tail > 0 {
            tail -= 1;
        } else {
            return ELLIPSIS.to_string();
        }
        drop_tail = !drop_tail;
    }
}

#[cfg(test)]
mod tests {
    use unicode_normalization::UnicodeNormalization;

    use crate::fit::{advance, fit, width_px};
    use crate::kiri::TAB_NAME_MAX;

    /// Nomes reais e os piores casos: acento longo, CJK e emoji.
    const NAMES: [&str; 6] = [
        "guia-folio.pdf",
        "Relatorio_de_Atividades_2024_final_v3.pdf",
        "RELAÇÃO_DE_ÇÕES_ÓRGÃOS.pdf",
        "Relatório_Sumário_Ação.pdf",
        "東京の文書_2024.pdf",
        "Relatório_😀_2024.pdf",
    ];

    #[test]
    fn width_matches_the_measured_font() {
        let short = width_px("guia-folio.pdf", 13.0);
        assert!((short - 83.3).abs() <= 0.5, "{short}");
        let long = width_px("Relatorio_de_Atividades_2024_final_v3.pdf", 13.0);
        assert!((long - 262.3).abs() <= 0.5, "{long}");
    }

    #[test]
    fn table_anchors_are_the_font_advances() {
        assert_eq!(advance('W'), 2018.0);
        assert_eq!(advance('M'), 1850.0);
        assert_eq!(advance('i'), 496.0);
        assert_eq!(advance('…'), 1770.0);
        assert_eq!(advance('ç'), 1170.0);
        assert_eq!(advance('ã'), 1150.0);
        assert_eq!(advance('É'), 1231.0);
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
    fn accented_long_name_respects_the_budget() {
        let out = fit("RELAÇÃO_DE_ÇÕES_ÓRGÃOS.pdf", 200.0, 13.0);
        assert!(
            width_px(&out, 13.0) <= 200.0,
            "{out} {}",
            width_px(&out, 13.0)
        );
    }

    #[test]
    fn nfd_name_is_composed_before_measuring() {
        let composed = "Locação_e_Ação_2024.pdf";
        let decomposed: String = composed.nfd().collect();
        assert_ne!(composed, decomposed);
        let out = fit(&decomposed, 400.0, 13.0);
        assert_eq!(out, composed);
        assert_eq!(width_px(&decomposed, 13.0), width_px(composed, 13.0));
    }

    #[test]
    fn every_budget_holds_the_measured_invariant() {
        for budget in [60.0, 120.0, 200.0, 400.0] {
            for name in NAMES {
                let out = fit(name, budget, 13.0);
                assert!(
                    width_px(&out, 13.0) <= budget,
                    "{name} budget {budget} out {out} {}",
                    width_px(&out, 13.0)
                );
            }
        }
    }

    #[test]
    fn budget_below_the_ellipsis_gives_the_ellipsis() {
        for name in NAMES {
            assert_eq!(fit(name, 5.0, 13.0), "…");
        }
    }

    #[test]
    fn tab_name_max_is_in_the_useful_band() {
        assert!((80.0..=320.0).contains(&TAB_NAME_MAX), "{TAB_NAME_MAX}");
    }
}
