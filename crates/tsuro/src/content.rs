//! Identidade de conteúdo do PDF (#128, #140).
//!
//! FNV-1a 64 dos bytes inteiros: não é segurança nem adulteração, é identidade
//! (decisão D-C) — pega troca acidental de arquivo. O mesmo digest serve ao
//! diário de recuperação e à posição de leitura, então mora nos dois e em
//! nenhum: `positions` e `recovery` só o consomem.

/// Identidade do conteúdo de um PDF aberto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ContentId {
    pub hash: u64,
    pub len: u64,
    pub pages: u32,
}

/// FNV-1a 64.
pub(crate) fn content_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_hash_matches_fnv1a_vectors() {
        assert_eq!(content_hash(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(content_hash(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(content_hash(b"foobar"), 0x8594_4171_f739_67e8);
    }
}
