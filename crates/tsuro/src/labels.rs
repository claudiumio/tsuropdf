//! Rótulos de página do PDF (`/PageLabels`) separados da posição física
//! (F-NAV-02). O rótulo é metadado: nunca é inferido por OCR nem escrito de
//! volta no arquivo. A sessão continua em `PageNo` (base 0); o que a tela
//! mostra e aceita digitado é sempre base 1.

use crate::page::PageNo;

/// Teto de exibição de um rótulo. Acima disso o rótulo é tratado como
/// inválido e a posição física aparece no lugar: um prefixo de 200 chars não
/// pode quebrar o pager nem o painel.
const MAX_LABEL_CHARS: usize = 32;

/// Rótulos por página, na ordem física. `None` é página sem rótulo (ou com
/// rótulo inválido): ela continua exibida e navegável pela posição física.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageLabels {
    labels: Vec<Option<String>>,
}

/// O que uma consulta de página encontrou. Quem chama só salta em `Page`;
/// `Ambiguous` existe para explicitar as leituras antes de qualquer salto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageQuery {
    /// Um alvo só, já resolvido (rótulo ou posição física).
    Page(PageNo),
    /// Nada casou. Quem chama mantém a leitura atual.
    NotFound,
    /// Duas leituras possíveis: `physical` é a posição física digitada e
    /// `labels` são as páginas cujo rótulo é exatamente a consulta.
    Ambiguous {
        physical: Option<PageNo>,
        labels: Vec<PageNo>,
    },
}

impl PageLabels {
    pub fn from_labels(labels: Vec<Option<String>>) -> Self {
        Self { labels }
    }

    /// Alguma página tem rótulo exibível? Sem rótulos o leitor se comporta
    /// como sempre: posição física em base 1.
    pub fn has_any(&self) -> bool {
        self.labels.iter().flatten().any(|label| usable(label))
    }

    /// Rótulo original da página (`None` sem rótulo ou com rótulo inválido).
    /// Caixa e prefixo ficam como vieram do PDF — `i` e `I` não se juntam.
    pub fn label(&self, page: PageNo) -> Option<&str> {
        let label = self.labels.get(page.index() as usize)?.as_deref()?;
        usable(label).then(|| label.trim())
    }

    /// Maior rótulo exibível em caracteres (0 sem rótulos). O pager usa para
    /// dimensionar o campo sem depender do documento aberto.
    pub fn longest_chars(&self) -> usize {
        self.labels
            .iter()
            .filter_map(|label| label.as_deref())
            .filter(|label| usable(label))
            .map(|label| label.trim().chars().count())
            .max()
            .unwrap_or(0)
    }

    /// Texto para a tela: o rótulo quando existe, senão a posição física em
    /// base 1 — nunca o índice 0-based.
    pub fn display(&self, page: PageNo) -> String {
        match self.label(page) {
            Some(label) => label.to_string(),
            None => (page.index() + 1).to_string(),
        }
    }

    /// Rótulo + posição física juntos, para onde os dois precisam aparecer
    /// (miniatura, exportação): `iv · 4`. Sem rótulo, só `4`.
    pub fn titled(&self, page: PageNo) -> String {
        match self.label(page) {
            Some(label) => format!("{} · {}", label, page.index() + 1),
            None => (page.index() + 1).to_string(),
        }
    }

    /// Resolve a consulta do campo de página. Um número digitado é ambíguo
    /// quando também é rótulo de outra página; `p`/`l` na frente forçam a
    /// leitura (posição física / rótulo original).
    pub fn find(&self, query: &str, page_count: u32) -> PageQuery {
        let query = query.trim();
        if query.is_empty() || page_count == 0 {
            return PageQuery::NotFound;
        }
        let matched = self.matching(query);
        let physical = physical_target(query, page_count);
        if matched.is_empty() {
            return match physical {
                Some(page) => PageQuery::Page(page),
                None => match explicit_label(self, query) {
                    Some(found) => resolve(found, None),
                    None => PageQuery::NotFound,
                },
            };
        }
        // O casamento literal vence o prefixo: um rótulo "p3" é o rótulo "p3".
        resolve(matched, physical)
    }

    /// Páginas cujo rótulo é exatamente `query`, em ordem física.
    fn matching(&self, query: &str) -> Vec<PageNo> {
        self.labels
            .iter()
            .enumerate()
            .filter(|(_, label)| {
                label
                    .as_deref()
                    .filter(|label| usable(label))
                    .is_some_and(|label| label.trim() == query)
            })
            .map(|(index, _)| PageNo::from_index(index as u32))
            .collect()
    }
}

/// Junta as duas leituras: um rótulo só, na mesma página da posição física,
/// não é ambiguidade — é o mesmo salto.
fn resolve(matched: Vec<PageNo>, physical: Option<PageNo>) -> PageQuery {
    if matched.len() == 1 && physical.is_none_or(|page| page == matched[0]) {
        return PageQuery::Page(matched[0]);
    }
    PageQuery::Ambiguous {
        physical,
        labels: matched,
    }
}

/// Rótulo exibível e casável: não vazio, sem controles e dentro do teto.
fn usable(label: &str) -> bool {
    let label = label.trim();
    !label.is_empty()
        && label.chars().count() <= MAX_LABEL_CHARS
        && !label.chars().any(char::is_control)
}

/// `p` + número força a posição física; sem prefixo, qualquer número digitado
/// é uma leitura física (as duas aparecem quando também há rótulo).
fn physical_target(query: &str, page_count: u32) -> Option<PageNo> {
    let digits = query.strip_prefix('p').unwrap_or(query);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    // Mesmo clamp de antes: `0` e `1` vão para a primeira, acima do total vai
    // para a última. Overflow não inventa salto.
    match digits.parse::<u32>() {
        Ok(0) => Some(PageNo::first()),
        Ok(one_based) => Some(PageNo::from_index((one_based - 1).min(page_count - 1))),
        Err(_) => None,
    }
}

fn explicit_label(labels: &PageLabels, query: &str) -> Option<Vec<PageNo>> {
    let label = query.strip_prefix('l')?;
    let found = labels.matching(label);
    (!found.is_empty()).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::{PageLabels, PageQuery};
    use crate::page::PageNo;

    fn labels(entries: &[Option<&str>]) -> PageLabels {
        PageLabels::from_labels(
            entries
                .iter()
                .map(|entry| entry.map(str::to_string))
                .collect(),
        )
    }

    #[test]
    fn roman_label_is_shown_with_physical_position() {
        let labels = labels(&[Some("i"), Some("ii"), Some("iii")]);
        assert_eq!(labels.display(PageNo::from_index(1)), "ii");
        assert_eq!(labels.titled(PageNo::from_index(1)), "ii · 2");
    }

    #[test]
    fn absent_labels_keep_base_one_positions() {
        let labels = PageLabels::default();
        assert!(!labels.has_any());
        assert_eq!(labels.display(PageNo::first()), "1");
        assert_eq!(labels.titled(PageNo::from_index(4)), "5");
        assert_eq!(labels.find("2", 5), PageQuery::Page(PageNo::from_index(1)));
    }

    #[test]
    fn query_hits_a_unique_label() {
        let labels = labels(&[Some("i"), Some("ii"), Some("iii")]);
        assert_eq!(
            labels.find("iii", 3),
            PageQuery::Page(PageNo::from_index(2))
        );
        // Caixa não se junta: "III" não é "iii".
        assert_eq!(labels.find("III", 3), PageQuery::NotFound);
    }

    #[test]
    fn numeric_query_that_is_also_a_label_is_ambiguous() {
        let labels = labels(&[None, None, Some("7"), None]);
        assert_eq!(
            labels.find("7", 4),
            PageQuery::Ambiguous {
                physical: Some(PageNo::from_index(3)),
                labels: vec![PageNo::from_index(2)],
            }
        );
        // Prefixos resolvem cada leitura.
        assert_eq!(labels.find("p7", 4), PageQuery::Page(PageNo::from_index(3)));
        assert_eq!(labels.find("l7", 4), PageQuery::Page(PageNo::from_index(2)));
    }

    #[test]
    fn numeric_query_agreeing_with_its_label_is_not_ambiguous() {
        let labels = labels(&[Some("1"), Some("2")]);
        assert_eq!(labels.find("2", 2), PageQuery::Page(PageNo::from_index(1)));
    }

    #[test]
    fn repeated_label_lists_every_physical_candidate() {
        let labels = labels(&[Some("i"), Some("i"), Some("iii")]);
        assert_eq!(
            labels.find("i", 3),
            PageQuery::Ambiguous {
                physical: None,
                labels: vec![PageNo::first(), PageNo::from_index(1)],
            }
        );
    }

    #[test]
    fn labels_differing_only_in_case_stay_distinct() {
        let labels = labels(&[None, Some("i"), None, Some("I")]);
        assert_eq!(labels.find("i", 4), PageQuery::Page(PageNo::from_index(1)));
        assert_eq!(labels.find("I", 4), PageQuery::Page(PageNo::from_index(3)));
    }

    #[test]
    fn invalid_labels_fall_back_to_physical_position() {
        let long = "x".repeat(200);
        let labels = labels(&[Some("\u{1}"), Some(&long), Some("  "), Some("iv")]);
        assert_eq!(labels.display(PageNo::first()), "1");
        assert_eq!(labels.display(PageNo::from_index(1)), "2");
        assert_eq!(labels.display(PageNo::from_index(2)), "3");
        assert_eq!(labels.label(PageNo::first()), None);
        // Um rótulo inválido não é consultável.
        assert_eq!(labels.find("\u{1}", 4), PageQuery::NotFound);
        assert_eq!(labels.find(&long, 4), PageQuery::NotFound);
        assert_eq!(labels.find("iv", 4), PageQuery::Page(PageNo::from_index(3)));
    }

    #[test]
    fn physical_query_clamps_like_before() {
        let labels = PageLabels::default();
        assert_eq!(labels.find("0", 3), PageQuery::Page(PageNo::first()));
        assert_eq!(
            labels.find("9999", 3),
            PageQuery::Page(PageNo::from_index(2))
        );
        assert_eq!(
            labels.find("p9999", 3),
            PageQuery::Page(PageNo::from_index(2))
        );
        assert_eq!(labels.find("  ", 3), PageQuery::NotFound);
        assert_eq!(labels.find("abc", 3), PageQuery::NotFound);
        assert_eq!(labels.find("l2", 3), PageQuery::NotFound);
    }

    #[test]
    fn label_prefix_with_repeated_label_stays_ambiguous() {
        let labels = labels(&[Some("1"), Some("1")]);
        assert_eq!(
            labels.find("l1", 2),
            PageQuery::Ambiguous {
                physical: None,
                labels: vec![PageNo::first(), PageNo::from_index(1)],
            }
        );
    }
}
