//! Posição de leitura por arquivo (`página, zoom` + identidade).
//!
//! Mesmo padrão de `recents_file()` em `browse.rs` e `prefs_file()` em
//! `prefs.rs`: `TSURO_POSITIONS` vence, depois macOS
//! `~/Library/Application Support/Tsuru/positions`, `$XDG_DATA_HOME`,
//! e os caminhos antigos são adotados uma vez por `crate::legacy`.
//! `~/.local/share`, por fim o temp dir. Leitura cega: qualquer erro → vazio.
//!
//! Formato (uma entrada por linha, mais recente primeiro, máx 50):
//! `página\tzoom\ttamanho\tmtime\tmodo\thash\tcaminho` com `\`/`\t`/`\n`
//! escapados no caminho. `mtime` é nanossegundos desde o epoch; uma linha
//! antiga com segundos Unix ainda casa com o arquivo intocado. `hash` é o
//! FNV-1a 64 do conteúdo (`crate::content`) em 16 dígitos hex, ou `-` quando a
//! linha é anterior a ele. O número de campos é a versão: 5 (sem `modo`), 6
//! (sem `hash`) e 7 continuam legíveis; linha malformada é ignorada, nunca
//! derruba a leitura.

use std::path::{Path, PathBuf};

use crate::content::ContentId;
use crate::session::{ViewMode, Zoom, ZoomFactor};

/// Entradas guardadas por arquivo (cap LRU).
pub const MAX_POSITIONS: usize = 50;

#[derive(Debug, Clone, Copy)]
pub struct DocPosition {
    /// Índice 0-based da última página lida.
    pub page: u32,
    pub zoom: Zoom,
    /// Modo de página da última leitura (única/contínua).
    pub mode: ViewMode,
    /// Identidade do arquivo (invalida se o documento mudou).
    pub size: u64,
    pub mtime: u64,
    /// FNV-1a 64 do conteúdo na gravação (#140); `None` em linha anterior à v3.
    pub hash: Option<u64>,
}

#[cfg(test)]
use std::cell::RefCell;

#[cfg(test)]
thread_local! {
    static POSITIONS_PATH: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static SCRATCH: crate::test_store::ScratchStore =
        crate::test_store::ScratchStore::new("tsuro-positions-test");
}

#[cfg(test)]
pub fn with_positions_path<R>(path: PathBuf, f: impl FnOnce() -> R) -> R {
    // Bloco aninhado volta ao caminho de fora ao sair, não ao padrão.
    let previous = POSITIONS_PATH.with(|slot| slot.borrow_mut().replace(path));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    POSITIONS_PATH.with(|slot| *slot.borrow_mut() = previous);
    match result {
        Ok(value) => value,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

pub fn positions_file() -> PathBuf {
    #[cfg(test)]
    {
        if let Some(p) = POSITIONS_PATH.with(|slot| slot.borrow().clone()) {
            return p;
        }
    }
    if let Some(p) = std::env::var_os("TSURO_POSITIONS") {
        return PathBuf::from(p);
    }
    #[cfg(test)]
    {
        // Sem override: arquivo descartável da thread de teste — a suíte não
        // lê nem grava o store real do usuário.
        SCRATCH.with(crate::test_store::ScratchStore::path)
    }
    #[cfg(not(test))]
    {
        if cfg!(target_os = "macos") {
            if let Some(home) = std::env::var_os("HOME") {
                return PathBuf::from(home).join("Library/Application Support/Tsuru/positions");
            }
        }
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            return PathBuf::from(xdg).join("tsuru/positions");
        }
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            return PathBuf::from(home).join(".local/share/tsuru/positions");
        }
        std::env::temp_dir().join("tsuro-positions")
    }
}

/// Tamanho + mtime (nanossegundos desde o epoch) do arquivo; `None` se ilegível.
///
/// Segundos inteiros colapsam duas escritas do mesmo tamanho no mesmo segundo
/// Unix. O poll e a posição salva passam a ver o arquivo como outro.
pub fn file_identity(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime_ns = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let mtime = u64::try_from(mtime_ns).ok()?;
    Some((meta.len(), mtime))
}

/// `stored` gravado agora é nanos. Linha antiga guarda segundos Unix
/// (`as_secs`); um valor abaixo disto não é nanos de um arquivo real.
const LEGACY_MTIME_SECS_MAX: u64 = 10_000_000_000;

pub(crate) fn mtime_matches(stored: u64, current_ns: u64) -> bool {
    stored == current_ns || (stored < LEGACY_MTIME_SECS_MAX && stored == current_ns / 1_000_000_000)
}

pub(crate) fn escape_path(path: &Path) -> String {
    escape_field(&path.to_string_lossy())
}

pub(crate) fn unescape_path(raw: &str) -> PathBuf {
    PathBuf::from(unescape_field(raw))
}

/// Campo de uma linha só: `\`, tab e quebra de linha escapados.
pub(crate) fn escape_field(raw: &str) -> String {
    raw.replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
}

pub(crate) fn unescape_field(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn encode_zoom(zoom: Zoom) -> String {
    match zoom {
        // Os dois gravam o mesmo token, e quem põe o teto de 100% é a leitura
        // (CLA-76). Não são o mesmo ajuste: numa janela em que a página cabe,
        // `Width` dá 163% e `Open` dá 100%. O preço de unificar o token é que
        // escolher "ajustar à largura" não sobrevive à reabertura; em troca,
        // posição gravada antes do conserto deixa de abrir nos 163%.
        Zoom::Width | Zoom::Open => "width".to_string(),
        Zoom::Page => "page".to_string(),
        Zoom::Manual(z) => format!("manual:{}", z.get()),
    }
}

fn encode_mode(mode: ViewMode) -> &'static str {
    match mode {
        ViewMode::Single => "single",
        ViewMode::Continuous => "continuous",
    }
}

fn decode_mode(raw: &str) -> ViewMode {
    match raw {
        "continuous" => ViewMode::Continuous,
        _ => ViewMode::Single,
    }
}

/// `width` gravado por versão anterior era o padrão implícito de abertura:
/// volta como `Open` (o mesmo ajuste, com teto de 100%) — senão todo arquivo
/// já visitado abriria nos 163% do bug (CLA-76).
fn decode_zoom(raw: &str) -> Zoom {
    match raw {
        "page" => Zoom::Page,
        _ if raw.starts_with("manual:") => raw["manual:".len()..]
            .parse::<f32>()
            .ok()
            .filter(|f| f.is_finite())
            .map(|f| Zoom::Manual(ZoomFactor::new(f)))
            .unwrap_or(Zoom::Open),
        _ => Zoom::Open,
    }
}

fn encode_entry(path: &Path, pos: &DocPosition) -> String {
    let hash = match pos.hash {
        Some(hash) => format!("{hash:016x}"),
        None => "-".to_string(),
    };
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}",
        pos.page,
        encode_zoom(pos.zoom),
        pos.size,
        pos.mtime,
        encode_mode(pos.mode),
        hash,
        escape_path(path),
    )
}

fn decode_hash(raw: &str) -> Option<u64> {
    u64::from_str_radix(raw, 16).ok()
}

fn decode_entry(line: &str) -> Option<(PathBuf, DocPosition)> {
    // 7 campos: página, zoom, tamanho, mtime, modo, hash, caminho.
    // 6 campos: anterior ao hash de conteúdo (`hash` = None).
    // 5 campos: anterior ao modo persistido (lido como `Single`).
    let fields: Vec<&str> = line.split('\t').collect();
    let (page, zoom, size, mtime, mode, hash, path) = match fields[..] {
        [page, zoom, size, mtime, mode, hash, path] => (
            page,
            zoom,
            size,
            mtime,
            decode_mode(mode),
            decode_hash(hash),
            path,
        ),
        [page, zoom, size, mtime, mode, path] => {
            (page, zoom, size, mtime, decode_mode(mode), None, path)
        }
        [page, zoom, size, mtime, path] => (page, zoom, size, mtime, ViewMode::Single, None, path),
        _ => return None,
    };
    let page = page.parse::<u32>().ok()?;
    let zoom = decode_zoom(zoom);
    let size = size.parse::<u64>().ok()?;
    let mtime = mtime.parse::<u64>().ok()?;
    let path = unescape_path(path);
    if path.as_os_str().is_empty() {
        return None;
    }
    Some((
        path,
        DocPosition {
            page,
            zoom,
            mode,
            size,
            mtime,
            hash,
        },
    ))
}

/// Lê todas as entradas (mais recente primeiro); erro ou lixo → ignora.
pub fn read_positions() -> Vec<(PathBuf, DocPosition)> {
    let file = positions_file();
    crate::legacy::adopt_file(&file);
    let Ok(raw) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    raw.lines().filter_map(decode_entry).collect()
}

pub fn save_positions(entries: &[(PathBuf, DocPosition)]) -> std::io::Result<()> {
    let file = positions_file();
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut body = String::new();
    for (path, pos) in entries.iter().take(MAX_POSITIONS) {
        body.push_str(&encode_entry(path, pos));
        body.push('\n');
    }
    crate::io_atomic::write_file(&file, body)
}

/// Pura e testável: move `path` para o topo (dedup), limita em 50.
pub fn record_position(
    mut entries: Vec<(PathBuf, DocPosition)>,
    path: PathBuf,
    pos: DocPosition,
) -> Vec<(PathBuf, DocPosition)> {
    entries.retain(|(p, _)| p != &path);
    entries.insert(0, (path, pos));
    entries.truncate(MAX_POSITIONS);
    entries
}

/// A entrada ainda descreve este arquivo? Com `hash` gravado, o conteúdo é a
/// identidade e o mtime deixa de importar (tocar o arquivo não muda a leitura).
/// Sem `hash` (linha v1/v2), vale a regra antiga: tamanho + mtime.
fn instance_matches(pos: &DocPosition, content: ContentId, size: u64, mtime: u64) -> bool {
    match pos.hash {
        Some(hash) => pos.size == size && hash == content.hash,
        None => pos.size == size && mtime_matches(pos.mtime, mtime),
    }
}

/// Posição da instância `path`: entrada existe e identidade confere.
pub(crate) fn find_position(
    entries: &[(PathBuf, DocPosition)],
    path: &Path,
    content: ContentId,
) -> Option<DocPosition> {
    let (size, mtime) = file_identity(path)?;
    entries
        .iter()
        .find(|(p, _)| p == path)
        .map(|(_, pos)| *pos)
        .filter(|pos| instance_matches(pos, content, size, mtime))
}

/// Posições de outras instâncias com o mesmo conteúdo, mais recente primeiro.
/// O caminho aberto fica de fora: a instância dele já foi consultada.
pub(crate) fn content_candidates(
    entries: &[(PathBuf, DocPosition)],
    path: &Path,
    content: ContentId,
) -> Vec<(PathBuf, DocPosition)> {
    entries
        .iter()
        .filter(|(p, pos)| p != path && pos.hash == Some(content.hash) && pos.size == content.len)
        .cloned()
        .collect()
}

/// A origem saiu do lugar? Só é `true` quando a pasta-pai responde e o
/// arquivo não existe. Volume desmontado ou permissão negada é dúvida: a
/// entrada fica, porque apagá-la perderia a posição de um PDF que só está
/// ausente agora.
pub(crate) fn origin_is_gone(path: &Path) -> bool {
    let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return false;
    };
    if std::fs::metadata(parent).is_err() {
        return false;
    }
    matches!(std::fs::metadata(path), Err(err) if err.kind() == std::io::ErrorKind::NotFound)
}

/// Aceite da retomada: grava a posição em `path` e aposenta a entrada de
/// `origin` só quando ela sumiu. Cópia que continua existindo mantém a
/// posição dela — duas cópias idênticas seguem independentes.
pub fn migrate_position(
    entries: Vec<(PathBuf, DocPosition)>,
    origin: &Path,
    path: PathBuf,
    pos: DocPosition,
) -> Vec<(PathBuf, DocPosition)> {
    let entries = if origin != path.as_path() && origin_is_gone(origin) {
        entries.into_iter().filter(|(p, _)| p != origin).collect()
    } else {
        entries
    };
    record_position(entries, path, pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_positions(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "tsuro-positions-unit-{}-{}-{name}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        ))
    }

    fn pos(page: u32) -> DocPosition {
        DocPosition {
            page,
            zoom: Zoom::Width,
            mode: ViewMode::Single,
            size: 10,
            mtime: 20,
            hash: None,
        }
    }

    fn content(bytes: &[u8]) -> ContentId {
        ContentId {
            hash: crate::content::content_hash(bytes),
            len: bytes.len() as u64,
            pages: 1,
        }
    }

    #[test]
    fn missing_or_garbage_reads_empty() {
        let path = temp_positions("missing");
        let _ = std::fs::remove_file(&path);
        with_positions_path(path.clone(), || {
            assert!(read_positions().is_empty());
            std::fs::write(&path, "lixo\n1\twidth\n").unwrap();
            assert!(read_positions().is_empty());
        });
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn roundtrip_and_lru_cap() {
        let path = temp_positions("roundtrip");
        let _ = std::fs::remove_file(&path);
        with_positions_path(path.clone(), || {
            let mut entries = Vec::new();
            for i in 0..(MAX_POSITIONS as u32 + 5) {
                entries = record_position(entries, PathBuf::from(format!("/doc/{i}.pdf")), pos(i));
            }
            assert_eq!(entries.len(), MAX_POSITIONS);
            assert_eq!(
                entries[0].0,
                PathBuf::from(format!("/doc/{}.pdf", MAX_POSITIONS + 4))
            );
            // Re-gravar move para o topo sem duplicar.
            entries = record_position(entries, PathBuf::from("/doc/0.pdf"), pos(99));
            assert_eq!(entries.len(), MAX_POSITIONS);
            assert_eq!(entries[0].1.page, 99);
            save_positions(&entries).unwrap();
            let back = read_positions();
            assert_eq!(back.len(), MAX_POSITIONS);
            assert_eq!(back[0].1.page, 99);
        });
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn zoom_path_and_mode_roundtrip() {
        let path = temp_positions("escape");
        let _ = std::fs::remove_file(&path);
        with_positions_path(path.clone(), || {
            let tricky = PathBuf::from("/tmp/a\tb\\c.pdf");
            let entries = record_position(
                Vec::new(),
                tricky.clone(),
                DocPosition {
                    page: 3,
                    zoom: Zoom::Manual(ZoomFactor::new(1.5)),
                    mode: ViewMode::Continuous,
                    size: 7,
                    mtime: 8,
                    hash: None,
                },
            );
            save_positions(&entries).unwrap();
            let back = read_positions();
            assert_eq!(back.len(), 1);
            assert_eq!(back[0].0, tricky);
            assert_eq!(back[0].1.page, 3);
            assert!(matches!(back[0].1.zoom, Zoom::Manual(_)));
            assert_eq!(back[0].1.mode, ViewMode::Continuous);
        });
        let _ = std::fs::remove_file(&path);
    }

    /// `open` (zoom de abertura, CLA-76) faz round-trip, e o `width` gravado
    /// antes do conserto migra para ele: sem isso, todo arquivo já visitado
    /// continuaria abrindo nos 163% do ajuste cru.
    #[test]
    fn open_zoom_roundtrips_and_legacy_width_migrates() {
        let path = temp_positions("open-zoom");
        let _ = std::fs::remove_file(&path);
        with_positions_path(path.clone(), || {
            let entries = record_position(
                Vec::new(),
                PathBuf::from("/tmp/a.pdf"),
                DocPosition {
                    page: 1,
                    zoom: Zoom::Open,
                    mode: ViewMode::Continuous,
                    size: 3,
                    mtime: 4,
                    hash: None,
                },
            );
            save_positions(&entries).unwrap();
            let back = read_positions();
            assert_eq!(back.len(), 1);
            assert!(matches!(back[0].1.zoom, Zoom::Open), "ida e volta");

            // Linha escrita por versão anterior: `width` era o padrão de abertura.
            std::fs::write(&path, "5\twidth\t9\t6\t/tmp/velho.pdf\n").unwrap();
            let legacy = read_positions();
            assert_eq!(legacy.len(), 1);
            assert!(matches!(legacy[0].1.zoom, Zoom::Open), "width migra");
        });
        let _ = std::fs::remove_file(&path);
    }

    /// Arquivo escrito antes do campo `modo` continua legível (modo = Single).
    #[test]
    fn legacy_five_field_line_reads_as_single() {
        let path = temp_positions("legacy");
        let _ = std::fs::remove_file(&path);
        with_positions_path(path.clone(), || {
            std::fs::write(&path, "12\tpage\t99\t7\t/tmp/velho.pdf\n").unwrap();
            let back = read_positions();
            assert_eq!(back.len(), 1);
            assert_eq!(back[0].0, PathBuf::from("/tmp/velho.pdf"));
            assert_eq!(back[0].1.page, 12);
            assert!(matches!(back[0].1.zoom, Zoom::Page));
            assert_eq!(back[0].1.mode, ViewMode::Single);
            assert_eq!(back[0].1.size, 99);
            assert_eq!(back[0].1.mtime, 7);
        });
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn stale_identity_is_rejected() {
        let dir = std::env::temp_dir();
        let pdf = dir.join(format!(
            "tsuro-positions-unit-{}-stale.pdf",
            std::process::id()
        ));
        std::fs::write(&pdf, b"0123456789").unwrap();
        let (size, mtime) = file_identity(&pdf).unwrap();
        let entries = vec![(
            pdf.clone(),
            DocPosition {
                page: 5,
                zoom: Zoom::Page,
                mode: ViewMode::Continuous,
                size,
                mtime,
                hash: None,
            },
        )];
        assert_eq!(
            find_position(&entries, &pdf, content(b"0123456789")).map(|p| p.page),
            Some(5)
        );
        std::fs::write(&pdf, b"0123456789abcdef").unwrap();
        assert!(find_position(&entries, &pdf, content(b"0123456789abcdef")).is_none());
        let _ = std::fs::remove_file(&pdf);
    }

    fn pin_mtime(path: &Path, secs: u64, subsec_nanos: u32) {
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        let when = std::time::UNIX_EPOCH + std::time::Duration::new(secs, subsec_nanos);
        file.set_modified(when).unwrap();
    }

    /// Duas escritas do mesmo tamanho no mesmo segundo Unix são arquivos
    /// diferentes. O mtime em segundos inteiros as trata como iguais.
    #[test]
    fn same_size_edit_inside_one_second_changes_identity() {
        let pdf = std::env::temp_dir().join(format!(
            "tsuro-positions-unit-{}-same-sec.pdf",
            std::process::id()
        ));
        std::fs::write(&pdf, b"AAAA").unwrap();
        let secs = 1_790_305_504u64;
        pin_mtime(&pdf, secs, 157_899_200);
        let first = file_identity(&pdf).unwrap();
        let entries = vec![(
            pdf.clone(),
            DocPosition {
                page: 2,
                zoom: Zoom::Width,
                mode: ViewMode::Single,
                size: first.0,
                mtime: first.1,
                hash: None,
            },
        )];
        assert_eq!(
            find_position(&entries, &pdf, content(b"AAAA")).map(|p| p.page),
            Some(2)
        );
        std::fs::write(&pdf, b"BBBB").unwrap();
        pin_mtime(&pdf, secs, 161_899_200);
        let second = file_identity(&pdf).unwrap();
        assert_eq!(first.0, second.0, "mesmo tamanho");
        let whole = |mtime: u64| {
            if mtime < LEGACY_MTIME_SECS_MAX {
                mtime
            } else {
                mtime / 1_000_000_000
            }
        };
        assert_eq!(whole(first.1), whole(second.1), "mesmo segundo Unix");
        assert_ne!(first, second, "nanos distinguem a edição");
        assert!(
            find_position(&entries, &pdf, content(b"BBBB")).is_none(),
            "posição salva não vale para os bytes novos"
        );
        let _ = std::fs::remove_file(&pdf);
    }

    /// Linha gravada com mtime em segundos ainda retoma um arquivo intocado.
    #[test]
    fn legacy_second_mtime_matches_unchanged_file() {
        let pdf = std::env::temp_dir().join(format!(
            "tsuro-positions-unit-{}-legacy-sec.pdf",
            std::process::id()
        ));
        std::fs::write(&pdf, b"AAAA").unwrap();
        let secs = 1_790_305_504u64;
        pin_mtime(&pdf, secs, 157_899_200);
        let (size, _) = file_identity(&pdf).unwrap();
        let entries = vec![(
            pdf.clone(),
            DocPosition {
                page: 4,
                zoom: Zoom::Page,
                mode: ViewMode::Single,
                size,
                mtime: secs,
                hash: None,
            },
        )];
        assert_eq!(
            find_position(&entries, &pdf, content(b"AAAA")).map(|p| p.page),
            Some(4)
        );
        let _ = std::fs::remove_file(&pdf);
    }

    #[test]
    fn save_positions_leaves_no_tmp() {
        let path = temp_positions("no-tmp");
        let _ = std::fs::remove_file(&path);
        with_positions_path(path.clone(), || {
            save_positions(&[(PathBuf::from("/doc/a.pdf"), pos(1))]).unwrap();
            assert_eq!(read_positions().len(), 1);
            let tmp = path.with_file_name(format!(
                "{}.tmp",
                path.file_name().unwrap().to_string_lossy()
            ));
            assert!(!tmp.exists());
        });
        let _ = std::fs::remove_file(&path);
    }

    /// v3 grava o hash e lê de volta; a linha de 6 campos continua sem hash.
    #[test]
    fn content_hash_roundtrips_and_older_lines_read_without_it() {
        let path = temp_positions("hash-roundtrip");
        let _ = std::fs::remove_file(&path);
        with_positions_path(path.clone(), || {
            let hash = content(b"PDF").hash;
            let entries = record_position(
                Vec::new(),
                PathBuf::from("/tmp/a.pdf"),
                DocPosition {
                    page: 9,
                    zoom: Zoom::Page,
                    mode: ViewMode::Continuous,
                    size: 3,
                    mtime: 4,
                    hash: Some(hash),
                },
            );
            save_positions(&entries).unwrap();
            assert_eq!(read_positions()[0].1.hash, Some(hash), "ida e volta");

            std::fs::write(&path, "2\tpage\t3\t4\t/tmp/velho.pdf\n").unwrap();
            let back = read_positions();
            assert_eq!(back.len(), 1);
            assert_eq!(back[0].1.page, 2);
            assert_eq!(back[0].1.hash, None, "linha v2 lê sem hash");
        });
        let _ = std::fs::remove_file(&path);
    }

    /// Com hash gravado, o conteúdo manda: tocar o arquivo (mtime novo, bytes
    /// iguais) não perde a posição, coisa que a regra de mtime fazia.
    #[test]
    fn hash_identity_survives_a_touch() {
        let pdf = std::env::temp_dir().join(format!(
            "tsuro-positions-unit-{}-touch.pdf",
            std::process::id()
        ));
        std::fs::write(&pdf, b"AAAA").unwrap();
        pin_mtime(&pdf, 1_790_305_504, 0);
        let (size, _) = file_identity(&pdf).unwrap();
        let entries = vec![(
            pdf.clone(),
            DocPosition {
                page: 6,
                zoom: Zoom::Page,
                mode: ViewMode::Single,
                size,
                mtime: 1,
                hash: Some(content(b"AAAA").hash),
            },
        )];
        pin_mtime(&pdf, 1_790_305_900, 0);
        assert_eq!(
            find_position(&entries, &pdf, content(b"AAAA")).map(|p| p.page),
            Some(6),
            "mesmos bytes, mtime novo: mesma posição"
        );
        let _ = std::fs::remove_file(&pdf);
    }

    /// Mesmo tamanho e mesmo mtime, bytes diferentes: com hash não há âncora.
    #[test]
    fn hash_mismatch_rejects_a_same_size_edit() {
        let pdf = std::env::temp_dir().join(format!(
            "tsuro-positions-unit-{}-hash-edit.pdf",
            std::process::id()
        ));
        std::fs::write(&pdf, b"AAAA").unwrap();
        pin_mtime(&pdf, 1_790_305_504, 157_899_200);
        let (size, mtime) = file_identity(&pdf).unwrap();
        let entries = vec![(
            pdf.clone(),
            DocPosition {
                page: 3,
                zoom: Zoom::Width,
                mode: ViewMode::Single,
                size,
                mtime,
                hash: Some(content(b"AAAA").hash),
            },
        )];
        std::fs::write(&pdf, b"BBBB").unwrap();
        pin_mtime(&pdf, 1_790_305_504, 157_899_200);
        assert!(find_position(&entries, &pdf, content(b"BBBB")).is_none());
        let _ = std::fs::remove_file(&pdf);
    }

    /// Candidatos de conteúdo: o caminho aberto fica fora, e conteúdo ou
    /// tamanho diferentes também.
    #[test]
    fn content_candidates_keep_other_instances_of_the_same_file() {
        let same = content(b"PDF");
        let other = content(b"OUTRO");
        let entry = |path: &str, page: u32, content: ContentId| {
            (
                PathBuf::from(path),
                DocPosition {
                    page,
                    zoom: Zoom::Width,
                    mode: ViewMode::Single,
                    size: content.len,
                    mtime: 20,
                    hash: Some(content.hash),
                },
            )
        };
        let entries = vec![
            entry("/a.pdf", 2, same),
            entry("/b.pdf", 7, same),
            entry("/c.pdf", 9, other),
        ];
        let found = content_candidates(&entries, Path::new("/novo.pdf"), same);
        let pages: Vec<u32> = found.iter().map(|(_, pos)| pos.page).collect();
        assert_eq!(pages, vec![2, 7], "as duas cópias, na ordem do arquivo");
        assert!(
            content_candidates(&entries, Path::new("/a.pdf"), same)
                .iter()
                .all(|(path, _)| path != Path::new("/a.pdf")),
            "a instância aberta não é candidata de si mesma"
        );
        assert!(content_candidates(&[], Path::new("/x.pdf"), same).is_empty());
    }

    /// Aceite com a origem movida: a entrada antiga sai, a nova entra.
    #[test]
    fn migration_retires_the_origin_only_when_it_is_gone() {
        let dir = std::env::temp_dir().join(format!(
            "tsuro-positions-unit-{}-migrate",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let origin = dir.join("moved.pdf");
        let new = dir.join("here.pdf");
        std::fs::write(&origin, b"PDF").unwrap();
        let (size, mtime) = file_identity(&origin).unwrap();
        let entry = DocPosition {
            page: 4,
            zoom: Zoom::Page,
            mode: ViewMode::Single,
            size,
            mtime,
            hash: Some(content(b"PDF").hash),
        };
        let entries = vec![(origin.clone(), entry)];

        std::fs::remove_file(&origin).unwrap();
        let moved = migrate_position(entries.clone(), &origin, new.clone(), entry);
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].0, new, "a origem sumiu: entrou o caminho novo");

        // Cópia que continua existindo preserva a posição dela.
        std::fs::write(&origin, b"PDF").unwrap();
        let kept = migrate_position(entries, &origin, new.clone(), entry);
        assert_eq!(kept.len(), 2, "duas cópias vivas, duas entradas");
        assert!(kept.iter().any(|(path, _)| path == &origin));

        // Pasta-pai ausente (volume desmontado): não dá para saber, fica.
        let gone_dir = dir.join("sem-montagem");
        let unreachable = gone_dir.join("a.pdf");
        let entries = vec![(unreachable.clone(), entry)];
        let kept = migrate_position(entries, &unreachable, new, entry);
        assert_eq!(kept.len(), 2, "dúvida não apaga a entrada");
        assert!(kept.iter().any(|(path, _)| path == &unreachable));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
