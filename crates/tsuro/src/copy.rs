//! Cópia como parágrafo (F-NAV-03): junta as linhas de um mesmo parágrafo
//! numa seleção, com postura conservadora.
//!
//! O `TextLayer` dá texto e retângulo de cada glifo, não um parágrafo. Este
//! módulo reconstrói linhas visuais por geometria (o `plain` do Pdfium junta a
//! linha hifenizada e perde essa quebra), agrupa em blocos e só troca uma
//! quebra por espaço quando a linha foi quebrada pelo layout e não terminou o
//! parágrafo. Hífen: só sai quando a própria página prova a palavra inteira e
//! o prefixo não pode ser de composto lexical (curto demais ou prefixo
//! conhecido) nem aparecer hifenizado noutro trecho; caso contrário fica, e só
//! a quebra sai — nunca inventa palavra. Composto lexical partido na quebra
//! sem prova segura mantém o hífen: é a limitação declarada deste módulo.
//! A marca U+0002 do Pdfium vira `-` em toda run de saída, então o clipboard
//! nunca recebe o caractere de controle.
//!
//! A cópia crua continua sendo o padrão; isto só roda no comando opt-in.

use std::borrow::Cow;

use crate::page::TextLayer;
use crate::session::TextRange;

/// Vão horizontal que separa runs (célula de tabela, coluna) — múltiplo da
/// largura do espaço da página.
const SPACE_GAP_FACTOR: f32 = 4.0;
/// Entrelinha acima disto é fronteira de bloco (parágrafo, item, título).
const LEADING_FACTOR: f32 = 1.3;
/// Linha cujo corpo difere tanto do corpo da página é título/legenda.
const BODY_TOLERANCE: f32 = 0.30;
/// Mesmo `x` de início para considerar outra linha do mesmo bloco.
const X0_TOLERANCE: f32 = 3.0;
/// Janela vertical em que outra linha ainda diz a borda do bloco.
const NEAR_LINES: f32 = 45.0;
/// Mesma altura de linha para dizer que é o mesmo bloco.
const HEIGHT_TOLERANCE: f32 = 0.20;
/// O Pdfium marca o hífen de fim de linha com U+0002 em vez de `-`.
const HYPHEN_MARK: char = '\u{2}';

/// Texto junto e se houve junção de fato.
pub(crate) struct Paragraph {
    pub text: String,
    pub joined: bool,
}

/// Junta as linhas do parágrafo dentro de `range`. `None` quando a página não
/// tem geometria utilizável — o chamador avisa e copia o texto original.
pub(crate) fn paragraph(layer: &TextLayer, range: TextRange) -> Option<Paragraph> {
    if layer.glyphs.is_empty() || range.start >= range.end {
        return None;
    }
    let page = Page::new(layer);
    let runs = page.runs_in_range(range);
    let first = runs.first()?;
    let mut text = String::new();
    text.push_str(first.text.trim());
    let mut joined = false;
    for pair in runs.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if !page.joins(a, b) {
            text.push('\n');
            text.push_str(b.text.trim());
            continue;
        }
        joined = true;
        let tail = b.text.trim_start();
        if hyphen_head(&a.text).is_some() {
            if page.drops_hyphen(a, b) {
                while text.ends_with('-') {
                    text.pop();
                }
            }
        } else if !text
            .chars()
            .next_back()
            .is_some_and(|last| cjk(last) || tail.chars().next().is_some_and(cjk))
        {
            text.push(' ');
        }
        text.push_str(tail);
    }
    Some(Paragraph { text, joined })
}

struct Run<'a> {
    text: Cow<'a, str>,
    x1: f32,
    /// Extensão da linha visual inteira (a run pode ser só um pedaço dela
    /// quando a seleção começa ou termina no meio).
    line_x0: f32,
    line_x1: f32,
    /// Primeira palavra do run (até o primeiro espaço).
    first_word: f32,
    baseline: f32,
    line_height: f32,
}

struct Line {
    start: usize,
    end: usize,
    x0: f32,
    x1: f32,
    baseline: f32,
    height: f32,
}

struct Page<'a> {
    layer: &'a TextLayer,
    plain: &'a str,
    lines: Vec<Line>,
    space: f32,
    leading: f32,
    body: f32,
}

impl<'a> Page<'a> {
    fn new(layer: &'a TextLayer) -> Self {
        let plain = layer.plain.as_str();
        let lines = visual_lines(layer, plain);
        let space = space_width(layer, plain);
        let leading = leading_of(&lines);
        let mut heights: Vec<f32> = lines
            .iter()
            .map(|l| l.height)
            .filter(|h| *h > 0.0)
            .collect();
        heights.sort_by(f32::total_cmp);
        let body = heights.get(heights.len() / 2).copied().unwrap_or(10.0);
        Self {
            layer,
            plain,
            lines,
            space,
            leading,
            body,
        }
    }

    /// Runs do intervalo, em ordem de leitura, cortados no começo e no fim da
    /// seleção.
    fn runs_in_range(&self, range: TextRange) -> Vec<Run<'a>> {
        let mut out = Vec::new();
        for line in &self.lines {
            if line.end <= range.start || line.start >= range.end {
                continue;
            }
            let start = line.start.max(range.start);
            let end = line.end.min(range.end);
            let mut current = Pending::at(start);
            let mut after_space = false;
            for (at, blank, x0, x1) in cells(self.layer, self.plain, start, end) {
                // Vão depois de um espaço de verdade é espaçamento entre
                // palavras (justificação), não fronteira: só o vão sem espaço
                // no meio separa runs (célula de tabela, coluna). O Pdfium
                // também inventa um espaço de largura zero no vão entre
                // células — esse não impede o corte.
                if !blank
                    && !after_space
                    && current.x1 > f32::NEG_INFINITY
                    && x0 - current.x1 > SPACE_GAP_FACTOR * self.space
                {
                    current.push(&mut out, self.plain, at, line);
                    current = Pending::at(at);
                }
                if !blank {
                    current.add(x0, x1);
                    after_space = false;
                    continue;
                }
                current.end_word();
                after_space = x1 - x0 > 0.5;
            }
            current.push(&mut out, self.plain, end, line);
        }
        out
    }

    /// A linha `a` continua em `b`? Conservador: na dúvida, mantém a quebra.
    fn joins(&self, a: &Run<'_>, b: &Run<'_>) -> bool {
        let same_line = b.baseline >= a.baseline - 0.5 * a.line_height;
        let gap = a.baseline - b.baseline;
        if same_line || gap <= 0.0 || gap > LEADING_FACTOR * self.leading {
            return false;
        }
        if (a.line_height - self.body).abs() > BODY_TOLERANCE * self.body
            || (b.line_height - self.body).abs() > BODY_TOLERANCE * self.body
        {
            return false;
        }
        if b.line_x1.min(a.line_x1) <= b.line_x0.max(a.line_x0) {
            return false;
        }
        if starts_structural(&b.text) {
            return false;
        }
        if hyphen_head(&a.text).is_some() {
            // Hífen + maiúscula na linha seguinte é ambíguo (nome próprio,
            // sigla composta): mantém a quebra, como os leitores fazem.
            return b
                .text
                .trim_start()
                .chars()
                .next()
                .is_some_and(|c| !c.is_uppercase());
        }
        let room = self.container_right(a) - a.x1;
        room < b.first_word + self.space
    }

    /// A junção hifenizada remove o hífen? Só com prova dentro da página: o
    /// texto dela contém a palavra inteira. Sem prova o hífen fica e só a
    /// quebra sai — nunca inventa palavra.
    fn drops_hyphen(&self, a: &Run<'_>, b: &Run<'_>) -> bool {
        let Some(head) = hyphen_head(&a.text) else {
            return false;
        };
        let Some(tail) = b.text.split_whitespace().next() else {
            return false;
        };
        let tail = tail.trim_end_matches(|c: char| c.is_ascii_punctuation() && c != '-');
        !tail.is_empty() && proven_hyphen(self.plain, &head, tail)
    }

    /// Borda direita do bloco a que a linha pertence: o percentil alto do
    /// `x1` das linhas que começam no mesmo `x` e estão perto na vertical.
    /// Percentil, não máximo: uma linha que estoura a margem (palavra longa,
    /// hífen) não pode fazer as outras parecerem curtas.
    fn container_right(&self, run: &Run<'_>) -> f32 {
        let mut rights: Vec<f32> = self
            .lines
            .iter()
            .filter(|line| {
                (line.x0 - run.line_x0).abs() <= X0_TOLERANCE
                    && (line.baseline - run.baseline).abs() <= NEAR_LINES
                    && (line.height - run.line_height).abs() <= HEIGHT_TOLERANCE * run.line_height
            })
            .map(|line| line.x1)
            .collect();
        rights.push(run.x1);
        rights.sort_by(f32::total_cmp);
        rights[(rights.len() - 1) * 3 / 4]
    }
}

fn cells<'a>(
    layer: &'a TextLayer,
    plain: &'a str,
    start: usize,
    end: usize,
) -> impl Iterator<Item = (usize, bool, f32, f32)> + 'a {
    let mut cursor = 0usize;
    layer.glyphs.iter().filter_map(move |glyph| {
        let at = cursor;
        cursor += glyph.byte_len();
        let next = cursor;
        if next <= start || at >= end {
            return None;
        }
        let quad = glyph.quad();
        let x0 = quad.x0.min(quad.x1).min(quad.x2).min(quad.x3);
        let x1 = quad.x0.max(quad.x1).max(quad.x2).max(quad.x3);
        let blank = plain.get(at..next).is_none_or(|s| s.trim().is_empty());
        Some((at.max(start), blank, x0, x1))
    })
}

/// Run em construção dentro de uma linha visual.
struct Pending {
    start: usize,
    x0: f32,
    x1: f32,
    first_word: Option<f32>,
    word_x1: f32,
}

impl Pending {
    fn at(start: usize) -> Self {
        Self {
            start,
            x0: f32::INFINITY,
            x1: f32::NEG_INFINITY,
            first_word: None,
            word_x1: f32::NEG_INFINITY,
        }
    }

    fn add(&mut self, x0: f32, x1: f32) {
        self.x0 = self.x0.min(x0);
        self.x1 = self.x1.max(x1);
        self.word_x1 = x1;
    }

    fn end_word(&mut self) {
        if self.first_word.is_none()
            && self.word_x1 > f32::NEG_INFINITY
            && self.x1 > f32::NEG_INFINITY
        {
            self.first_word = Some(self.word_x1 - self.x0);
        }
    }

    fn push<'a>(&mut self, out: &mut Vec<Run<'a>>, plain: &'a str, end: usize, line: &Line) {
        if self.start >= end || self.x1 <= f32::NEG_INFINITY {
            return;
        }
        let Some(text) = plain.get(self.start..end) else {
            return;
        };
        if text.trim().is_empty() {
            return;
        }
        let text = if text.contains(HYPHEN_MARK) {
            Cow::Owned(text.replace(HYPHEN_MARK, "-"))
        } else {
            Cow::Borrowed(text)
        };
        self.end_word();
        out.push(Run {
            text,
            x1: self.x1,
            line_x0: line.x0,
            line_x1: line.x1,
            first_word: self.first_word.unwrap_or(self.x1 - self.x0),
            baseline: line.baseline,
            line_height: line.height,
        });
    }
}

fn visual_lines(layer: &TextLayer, plain: &str) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut current: Option<Line> = None;
    let mut bottoms: Vec<f32> = Vec::new();
    let mut cursor = 0usize;
    for glyph in &layer.glyphs {
        let at = cursor;
        cursor += glyph.byte_len();
        let next = cursor;
        let Some(slice) = plain.get(at..next) else {
            continue;
        };
        if slice.contains('\n') || slice.contains('\r') {
            if let Some(line) = current.take() {
                lines.push(finish_line(line, &mut bottoms));
            }
            continue;
        }
        let quad = glyph.quad();
        let x0 = quad.x0.min(quad.x1).min(quad.x2).min(quad.x3);
        let x1 = quad.x0.max(quad.x1).max(quad.x2).max(quad.x3);
        let bottom = quad.y0.min(quad.y1).min(quad.y2).min(quad.y3);
        let top = quad.y0.max(quad.y1).max(quad.y2).max(quad.y3);
        let blank = slice.trim().is_empty();
        if !blank {
            if let Some(line) = current.as_ref() {
                let height = line.height.max(top - bottom).max(1.0);
                if line.x1 - x0 > 0.8 * height {
                    let line = current.take().expect("line is some");
                    lines.push(finish_line(line, &mut bottoms));
                }
            }
        }
        match current.as_mut() {
            Some(line) => {
                line.end = next;
                if !blank {
                    line.x0 = line.x0.min(x0);
                    line.x1 = line.x1.max(x1);
                    line.height = line.height.max(top - bottom);
                    bottoms.push(bottom);
                }
            }
            None => {
                current = Some(Line {
                    start: at,
                    end: next,
                    x0,
                    x1,
                    baseline: bottom,
                    height: if blank { 0.0 } else { top - bottom },
                });
                if !blank {
                    bottoms.push(bottom);
                }
            }
        }
    }
    if let Some(line) = current {
        lines.push(finish_line(line, &mut bottoms));
    }
    lines
}

/// Fecha a linha com a baseline modal dos glifos (descendentes puxam a média
/// mas são minoria).
fn finish_line(mut line: Line, bottoms: &mut Vec<f32>) -> Line {
    if let Some(baseline) = mode(bottoms) {
        line.baseline = baseline;
    }
    bottoms.clear();
    line
}

fn mode(values: &[f32]) -> Option<f32> {
    if values.is_empty() {
        return None;
    }
    let mut bins: Vec<(i32, usize, f32)> = Vec::new();
    for value in values {
        let key = (value * 2.0).round() as i32;
        match bins.iter_mut().find(|(k, _, _)| *k == key) {
            Some(entry) => {
                entry.1 += 1;
                entry.2 += value;
            }
            None => bins.push((key, 1, *value)),
        }
    }
    bins.into_iter()
        .max_by_key(|(_, count, _)| *count)
        .map(|(_, count, sum)| sum / count as f32)
}

fn space_width(layer: &TextLayer, plain: &str) -> f32 {
    let mut widths: Vec<f32> = Vec::new();
    let mut cursor = 0usize;
    for glyph in &layer.glyphs {
        let at = cursor;
        cursor += glyph.byte_len();
        if plain.get(at..cursor) == Some(" ") {
            let quad = glyph.quad();
            let x0 = quad.x0.min(quad.x1).min(quad.x2).min(quad.x3);
            let x1 = quad.x0.max(quad.x1).max(quad.x2).max(quad.x3);
            if x1 - x0 > 0.1 {
                widths.push(x1 - x0);
            }
        }
    }
    widths.sort_by(f32::total_cmp);
    widths.get(widths.len() / 2).copied().unwrap_or(2.5)
}

fn leading_of(lines: &[Line]) -> f32 {
    let gaps: Vec<f32> = lines
        .windows(2)
        .map(|pair| pair[0].baseline - pair[1].baseline)
        .filter(|gap| *gap > 0.0 && *gap < 40.0)
        .collect();
    if gaps.is_empty() {
        return 1.0;
    }
    let middle = median(&gaps);
    let small: Vec<f32> = gaps.into_iter().filter(|g| *g < middle * 1.2).collect();
    if small.is_empty() {
        return middle.max(1.0);
    }
    median(&small).max(1.0)
}

fn median(values: &[f32]) -> f32 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f32::total_cmp);
    sorted[sorted.len() / 2]
}

/// Hífen pendurado no fim da linha: `-` ou a marca U+0002 do Pdfium.
fn hyphen_head(text: &str) -> Option<String> {
    let head = text.trim_end();
    let last = head.chars().next_back()?;
    if last != '-' && last != HYPHEN_MARK {
        return None;
    }
    let word: String = head
        .trim_end_matches(['-', HYPHEN_MARK])
        .split_whitespace()
        .next_back()
        .map(normalized)
        .unwrap_or_default();
    (!word.is_empty()).then_some(word)
}

fn normalized(text: &str) -> String {
    text.chars()
        .map(|c| if c == HYPHEN_MARK { '-' } else { c })
        .collect::<String>()
        .to_lowercase()
}

/// Quantas vezes `needle` (já normalizado) aparece na página, sem olhar
/// fronteira: serve para separar a ocorrência da própria quebra do composto
/// escrito com hífen em outro trecho.
fn phrase_count(page: &str, needle: &str) -> usize {
    if needle.is_empty() {
        return 0;
    }
    let haystack = normalized(page);
    haystack.match_indices(needle).count()
}

/// `needle` (já normalizado) aparece na página com fronteira de palavra.
fn phrase_present(page: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let haystack = normalized(page);
    let mut from = 0usize;
    while let Some(found) = haystack[from..].find(needle) {
        let at = from + found;
        let end = at + needle.len();
        let before_ok = haystack[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !is_word(c));
        let after_ok = haystack[end..].chars().next().is_none_or(|c| !is_word(c));
        if before_ok && after_ok {
            return true;
        }
        from = end.min(haystack.len());
    }
    false
}

/// Prefixos que formam composto com hífen no português: depois de um deles a
/// quebra pode ser lexical, então a prova da palavra inteira não basta.
const LEXICAL_HEADS: &[&str] = &[
    "anti", "auto", "bem", "co", "contra", "entre", "extra", "guarda", "hiper", "infra", "inter",
    "intra", "macro", "mega", "micro", "mini", "multi", "neo", "para", "pos", "pre", "pro",
    "quasi", "semi", "sobre", "sub", "super", "ultra", "vice",
];

/// A palavra inteira aparece na página, com fronteira, e o hífen pode sair sem
/// destruir um composto: prefixo longo o bastante para ser fragmento de
/// hifenização, fora da lista de prefixos lexicais, e a forma hifenizada não
/// aparece noutro trecho da página.
fn proven_hyphen(page: &str, head: &str, tail: &str) -> bool {
    let prefix = normalized(head);
    if prefix.chars().count() < 3 || LEXICAL_HEADS.contains(&prefix.as_str()) {
        return false;
    }
    if !phrase_present(page, &normalized(&format!("{head}{tail}"))) {
        return false;
    }
    // A própria quebra já deixa uma ocorrência hifenizada no texto da página;
    // duas ou mais quer dizer que a página escreve o composto com hífen
    // noutro trecho, e aí o hífen é do composto, não da quebra.
    phrase_count(page, &normalized(&format!("{head}-{tail}"))) <= 1
}

/// Caractere de escrita sem espaço entre palavras.
fn cjk(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x9FFF | 0xA960..=0xA97F | 0xAC00..=0xD7FF | 0xF900..=0xFAFF | 0xFF00..=0xFF9F)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric()
}

/// Marcador de lista ou numeração: a linha seguinte abre item novo.
fn starts_structural(text: &str) -> bool {
    let text = text.trim_start();
    let mut chars = text.chars();
    match chars.next() {
        Some('•' | '▪' | '◦' | '‣' | '·') => true,
        Some(c) if c.is_ascii_digit() => {
            let digits = text.chars().take_while(|c| c.is_ascii_digit()).count();
            let mut rest = text[digits..].chars();
            match rest.next() {
                // "3.5 milhoes" é continuação, não item: dígito depois do ponto.
                Some('.') => !rest.next().is_some_and(|c| c.is_ascii_digit()),
                Some(')' | 'º' | '°') => true,
                _ => false,
            }
        }
        Some(c) if c.is_ascii_lowercase() => {
            let mut it = text.chars();
            if it.next() != Some(c) {
                return false;
            }
            matches!(it.next(), Some('.' | ')'))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::{Glyph, PageNo, Quad};

    /// Página sintética: um glifo por caractere, com 5 pt de avanço (espaço
    /// 2,5 pt) — o bastante para a geometria das regras.
    fn layer(lines: &[(f32, f32, &str)]) -> TextLayer {
        let mut plain = String::new();
        let mut glyphs = Vec::new();
        for (x0, baseline, text) in lines {
            let mut x = *x0;
            for ch in text.chars() {
                let advance = if ch == ' ' { 2.5 } else { 5.0 };
                glyphs.push(Glyph::with_len(
                    ch.len_utf8(),
                    Quad::from_rect(x + advance, baseline - 2.0, x, baseline + 7.0),
                ));
                plain.push(ch);
                x += advance;
            }
        }
        TextLayer {
            page: PageNo::first(),
            plain,
            glyphs,
        }
    }

    fn all(layer: &TextLayer) -> TextRange {
        TextRange {
            start: 0,
            end: layer.plain.len(),
        }
    }

    #[test]
    fn full_line_continues_with_space() {
        // Linha cheia (termina no limite do bloco, x1 = 352) e a seguinte com
        // palavra que não caberia mais nos ~20 pt que sobraram.
        let page = layer(&[
            (72.0, 700.0, "primeira linha do paragrafo com palavras"),
            (72.0, 686.0, "seguindo aqui"),
        ]);
        let got = paragraph(&page, all(&page)).expect("geometria");
        assert!(got.joined);
        assert_eq!(
            got.text,
            "primeira linha do paragrafo com palavras seguindo aqui"
        );
    }

    #[test]
    fn short_line_keeps_the_break() {
        // A linha termina muito antes da borda e a próxima palavra caberia:
        // é fim de parágrafo.
        let page = layer(&[
            (
                72.0,
                700.0,
                "primeira linha do paragrafo com palavras longas aqui mesmo",
            ),
            (72.0, 686.0, "outra linha"),
            (
                72.0,
                665.0,
                "novo paragrafo que comeca aqui e segue ate a margem direita",
            ),
            (72.0, 651.0, "ate o fim"),
        ]);
        let got = paragraph(&page, all(&page)).expect("geometria");
        assert!(got.joined);
        assert_eq!(
            got.text,
            "primeira linha do paragrafo com palavras longas aqui mesmo outra linha\n\
             novo paragrafo que comeca aqui e segue ate a margem direita ate o fim"
        );
    }

    #[test]
    fn bullet_starts_a_new_item() {
        let page = layer(&[
            (
                72.0,
                700.0,
                "um item de lista que ocupa a linha inteira do bloco de texto",
            ),
            (
                72.0,
                686.0,
                "• proximo item da mesma lista com texto que enche a linha",
            ),
            (72.0, 672.0, "continuacao do item"),
        ]);
        let got = paragraph(&page, all(&page)).expect("geometria");
        assert_eq!(
            got.text,
            "um item de lista que ocupa a linha inteira do bloco de texto\n\
             • proximo item da mesma lista com texto que enche a linha continuacao do item"
        );
    }

    #[test]
    fn number_starts_a_new_item() {
        let page = layer(&[
            (
                72.0,
                700.0,
                "texto que preenche a linha inteira ate a margem direita",
            ),
            (72.0, 686.0, "12. item numerado"),
        ]);
        let got = paragraph(&page, all(&page)).expect("geometria");
        assert_eq!(
            got.text,
            "texto que preenche a linha inteira ate a margem direita\n12. item numerado"
        );
    }

    #[test]
    fn separate_columns_do_not_join() {
        // Coluna da direita começa bem à direita: sem sobreposição horizontal.
        let page = layer(&[
            (
                72.0,
                700.0,
                "coluna esquerda com texto que enche a linha ate o fim",
            ),
            (330.0, 700.0, "coluna direita na mesma baseline"),
            (330.0, 686.0, "segunda linha da coluna direita"),
        ]);
        let got = paragraph(&page, all(&page)).expect("geometria");
        assert_eq!(
            got.text,
            "coluna esquerda com texto que enche a linha ate o fim\n\
             coluna direita na mesma baseline segunda linha da coluna direita"
        );
    }

    #[test]
    fn table_cells_on_one_line_stay_apart() {
        // Células vizinhas, mesma baseline, vão grande entre elas.
        let page = layer(&[
            (72.0, 700.0, "Setor"),
            (200.0, 700.0, "Perda"),
            (330.0, 700.0, "Prioridade"),
        ]);
        let got = paragraph(&page, all(&page)).expect("geometria");
        assert_eq!(got.text, "Setor\nPerda\nPrioridade");
        assert!(!got.joined);
    }

    #[test]
    fn proven_hyphen_is_removed() {
        // "cooperacao" aparece inteira na página: o hífen de quebra sai.
        let page = layer(&[
            (72.0, 700.0, "a gestao exige cooperacao entre os setores da"),
            (72.0, 686.0, "cidade e mais cooperacao no campo"),
            (72.0, 672.0, "coopera-"),
            (72.0, 658.0, "cao entre vizinhos"),
        ]);
        let range = TextRange {
            start: page.plain.find("coopera-").expect("marca"),
            end: page.plain.len(),
        };
        let got = paragraph(&page, range).expect("geometria");
        assert_eq!(got.text, "cooperacao entre vizinhos");
        // sem prova o hífen fica:
        let bare = layer(&[
            (72.0, 700.0, "coopera-"),
            (72.0, 686.0, "cao entre vizinhos"),
        ]);
        let got = paragraph(&bare, all(&bare)).expect("geometria");
        assert_eq!(got.text, "coopera-cao entre vizinhos");
    }

    #[test]
    fn lexical_hyphen_is_kept() {
        // "guarda-chuva" aparece na página: o hífen é lexical, fica.
        let page = layer(&[
            (
                72.0,
                700.0,
                "o guarda-chuva de medidas cobre o setor todo e",
            ),
            (72.0, 686.0, "guarda-"),
            (72.0, 672.0, "chuva de novo"),
        ]);
        let range = TextRange {
            start: page.plain.rfind("guarda-").expect("marca"),
            end: page.plain.len(),
        };
        let got = paragraph(&page, range).expect("geometria");
        assert_eq!(got.text, "guarda-chuva de novo");
    }

    #[test]
    fn uppercase_after_hyphen_keeps_the_break() {
        let page = layer(&[
            (72.0, 700.0, "o programa Brasil-"),
            (72.0, 686.0, "África segue"),
        ]);
        let got = paragraph(&page, all(&page)).expect("geometria");
        assert_eq!(got.text, "o programa Brasil-\nÁfrica segue");
    }

    #[test]
    #[ignore]
    fn paragraph_cost_dense_page() {
        // Página densa sintética: 60 linhas × 50 caracteres ≈ 3.000 glifos,
        // o topo do que uma página A4 de texto corrido tem.
        let mut lines = Vec::new();
        for row in 0..60 {
            let baseline = 780.0 - row as f32 * 12.5;
            lines.push((
                72.0,
                baseline,
                "palavras corridas de um paragrafo denso para medir custo",
            ));
        }
        let page = layer(&lines);
        let range = all(&page);
        let mut samples = Vec::new();
        for _ in 0..500 {
            let start = std::time::Instant::now();
            let out = paragraph(&page, range).expect("geometria");
            std::hint::black_box(&out);
            samples.push(start.elapsed().as_secs_f64() * 1e3);
        }
        samples.sort_by(f64::total_cmp);
        let p50 = samples[samples.len() / 2];
        let p95 = samples[samples.len() * 95 / 100];
        eprintln!(
            "glyphs {} p50 {p50:.4} ms p95 {p95:.4} ms",
            page.glyphs.len()
        );
        assert!(p95 < 1.0, "p95 {p95} ms acima do limite de 1,0 ms");
    }

    #[test]
    fn no_geometry_falls_back() {
        let empty = TextLayer {
            page: PageNo::first(),
            plain: "texto".to_string(),
            glyphs: Vec::new(),
        };
        assert!(paragraph(&empty, all(&empty)).is_none());
        let empty_range = layer(&[(72.0, 700.0, "texto")]);
        assert!(paragraph(&empty_range, TextRange { start: 2, end: 2 }).is_none());
    }

    #[test]
    fn selection_bounds_are_respected() {
        let page = layer(&[
            (
                72.0,
                700.0,
                "inicio do paragrafo com texto que enche a linha toda",
            ),
            (72.0, 686.0, "final do paragrafo"),
        ]);
        let start = page.plain.find("paragrafo").expect("marca");
        let end = page.plain.find("final").expect("marca") + "final".len();
        let got = paragraph(&page, TextRange { start, end }).expect("geometria");
        assert_eq!(got.text, "paragrafo com texto que enche a linha toda final");
    }

    #[test]
    fn selection_started_mid_line_still_sees_the_line_border() {
        // Seleção que começa no meio da linha curta do fim do parágrafo: a
        // borda do bloco continua sendo a da linha, não a do primeiro glifo
        // selecionado — senão o parágrafo seguinte é colado.
        let page = layer(&[
            (
                72.0,
                700.0,
                "primeira linha longa ate a margem direita do bloco",
            ),
            (72.0, 686.0, "outra linha"),
            (
                72.0,
                672.0,
                "novo paragrafo que comeca aqui e segue ate a borda",
            ),
        ]);
        let start = page.plain.find("outra").expect("marca") + "outra ".len();
        let got = paragraph(
            &page,
            TextRange {
                start,
                end: page.plain.len(),
            },
        )
        .expect("geometria");
        assert!(!got.joined, "parágrafos distintos: {:?}", got.text);
        assert_eq!(
            got.text,
            "linha\nnovo paragrafo que comeca aqui e segue ate a borda"
        );
    }

    #[test]
    fn kept_break_never_ships_the_pdfium_marker() {
        // Hífen + maiúscula mantém a quebra, e a marca U+0002 do Pdfium não
        // pode ir crua para o clipboard: ela vira "-".
        let page = layer(&[
            (72.0, 700.0, "o programa Brasil\u{2}"),
            (72.0, 686.0, "Africa segue"),
        ]);
        let got = paragraph(&page, all(&page)).expect("geometria");
        assert_eq!(got.text, "o programa Brasil-\nAfrica segue");
    }

    #[test]
    fn short_prefix_is_never_proven() {
        // "e-" + "mail": a forma sem hífen aparece na página, mas o composto
        // não pode perder o hífen — prefixo curto demais para ser fragmento
        // de hifenização.
        assert!(!proven_hyphen("email institucional", "e", "mail"));
        // Fragmento longo de palavra quebrada continua provável.
        assert!(proven_hyphen(
            "consideravelmente mais",
            "considera",
            "velmente"
        ));
        // Prefixo lexical conhecido não perde o hífen, mesmo provado.
        assert!(!proven_hyphen(
            "guarda-chuva e guardachuva",
            "guarda",
            "chuva"
        ));
        // A quebra sozinha conta como uma ocorrência hifenizada: prova vale.
        assert!(proven_hyphen("abcdef aqui e abc-def", "abc", "def"));
        // Duas ocorrências hifenizadas: a página escreve o composto com hífen.
        assert!(!proven_hyphen("abcdef e abc-def e abc-def", "abc", "def"));
    }

    #[test]
    fn decimal_continuation_is_not_a_numbered_item() {
        let page = layer(&[
            (72.0, 700.0, "o preco subiu para mais de tres mil e"),
            (72.0, 686.0, "3.5 milhoes no trimestre"),
        ]);
        let got = paragraph(&page, all(&page)).expect("geometria");
        assert_eq!(
            got.text,
            "o preco subiu para mais de tres mil e 3.5 milhoes no trimestre"
        );
    }

    #[test]
    fn cjk_lines_join_without_a_space() {
        let page = layer(&[
            (72.0, 700.0, "第一条文字内容写到行末为止"),
            (72.0, 686.0, "第二条文字内容接着写"),
        ]);
        let got = paragraph(&page, all(&page)).expect("geometria");
        assert_eq!(got.text, "第一条文字内容写到行末为止第二条文字内容接着写");
    }
}
