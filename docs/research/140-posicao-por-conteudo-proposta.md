# #140 Retomar PDFs movidos sem misturar cópias: proposta de contrato

Investigação de 2026-12-09 sobre `main` `60c2f0f` (pos #278). Nenhum código alterado.

## Resumo

A posição de leitura morre quando o arquivo muda de caminho, porque a identidade dela é caminho + tamanho + mtime (`positions.rs` `find_position`). O #140 pede identidade de conteúdo separada da instância, e o ponto que decide o custo é este: **o app já calcula a identidade de conteúdo em toda abertura**. `Document::from_bytes` monta `ContentId { hash: FNV-1a 64 dos bytes inteiros, len, pages }` em `Ready.content` para o diário de recuperação (#128), e `RecoveryState::found` já casa diários por conteúdo entre caminhos diferentes. Ler os bytes inteiros já é a primeira coisa da abertura; o hash é só CPU sobre memória.

Então o contrato mínimo seguro é pequeno: persistir esse mesmo hash como campo opcional da linha de posições (versão 3, leitura retrocompatível) e, na abertura, separar as duas perguntas que hoje são uma: *esta instância tem posição?* (caminho + conteúdo) e *existe posição para este conteúdo em outro caminho?* (oferta, nunca escolha silenciosa). Custo de I/O novo: zero. O que fica em aberto é a aprovação do esquema persistido, que este documento não implementa.

## Fatos do código

| Fato | Onde |
|---|---|
| Linha de posição tem 5 campos históricos e 6 atuais (`página, zoom, tamanho, mtime, modo, caminho`), sem cabeçalho nem versão; linha de 5 campos é lida como `Single` | `positions.rs` doc de módulo (l. 9-14), `decode_entry` (l. 202-229) |
| Identidade da instância = tamanho + mtime em nanossegundos, com tolerância a segundos Unix gravados por versão antiga | `positions.rs` `file_identity` (l. 94-104), `mtime_matches` (l. 110-112) |
| `find_position` exige caminho igual **e** tamanho **e** mtime; qualquer diferença → `None` | `positions.rs` (l. 267-274) |
| `record_position` deduplica por caminho, insere no topo, corta em `MAX_POSITIONS = 50` | `positions.rs` (l. 21, 255-264) |
| `save_position` roda a cada navegação e grava sem aviso | `session.rs` `save_position` (l. 9236-9250), chamado em `go_to`/histórico/rolagem |
| `restore_position` é silencioso: aplica se `find_position` casar, não oferece nada, zera o histórico | `session.rs` (l. 9253-9268), chamado em `apply_open` (l. 5785) |
| Toda abertura lê o arquivo inteiro para memória antes de parsear: o hash não custa leitura de disco nova | `session.rs` `open_ready` (l. 9906-9923 → `tokio::fs::read`) |
| `ContentId { hash, len, pages }` já vive em `Ready.content`, calculado em `from_bytes` | `session.rs` (l. 2712, 9763-9782) |
| O hash é FNV-1a 64 puro (decisão D-C: pega mudança acidental, não adulteração) | `recovery.rs` `content_hash` (l. 105-109), `ContentId` (l. 28-33) |
| Recuperação já casa por conteúdo entre caminhos e separa "mesmo caminho, conteúdo diferente" (`Incompativel`) | `session.rs` `RecoveryState::found` (l. 893-918) |
| Marcadores usam só caminho + tamanho + mtime; `find_bookmarks` exige caminho igual | `bookmarks.rs` (l. 194-217) |
| O hash de 32 MB custa 32,5 ms (≈1 GB/s) e já está no caminho de abertura hoje | `docs/research/2026-12-desempenho-backend-pdf.md` |

## Proposta

**Dado.** `DocPosition` ganha `hash: Option<u64>`. A linha vira 7 campos, caminho por último como hoje:

```
página \t zoom \t tamanho \t mtime \t modo \t hash \t caminho
```

`hash` é 16 dígitos hexadecimais, ou `-` quando desconhecido (linha antiga). Versão = número de campos: 5 = v1, 6 = v2 (modo), 7 = v3 (conteúdo). Não há cabeçalho — é o mesmo mecanismo que já migra v1 para v2 sem quebrar, e uma versão anterior do app ignora a linha de 7 campos em vez de interpretá-la errado. `pages` não entra na linha: o `tamanho` já está lá e a página é clampada ao total do documento aberto.

**Duas perguntas, na abertura.**

| Situação | Comportamento |
|---|---|
| Entrada do caminho com `hash` igual ao `ContentId.hash` do documento e `tamanho` igual a `len` | Aplica página, zoom e modo, em silêncio (a instância vence o conteúdo) |
| Entrada do caminho sem `hash` (v1/v2) | Regra legada: tamanho + mtime. Sem retomada por conteúdo |
| Entrada do caminho com `hash` diferente (arquivo editado no mesmo caminho) | Não aplica nada ao abrir; a linha é substituída na primeira gravação daquele caminho |
| Sem entrada válida no caminho, e exatamente uma entrada de outro caminho com mesmo `hash` + `tamanho` | Cartão "Esta cópia é igual à de `origem`. Retomar na página N?" com Retomar / Começar do início |
| Sem entrada válida no caminho, e duas ou mais entradas de outros caminhos com mesmo `hash` + `tamanho` | Cartão com a lista de candidatos (caminho + página, até 5, do mais recente ao mais antigo) e Começar do início. **Nenhuma pré-seleção**, nenhuma escolha automática |
| Nenhum candidato de conteúdo | Abre como hoje (página 1, zoom de abertura) |
| Sem `hash` na entrada do próprio caminho **e** nenhuma outra entrada do mesmo conteúdo | Só o comportamento atual; nada é prometido e nada é oferecido |

**Nunca cruzar identidade de conteúdo.** A oferta exige `hash` e `tamanho` iguais. Não existe caminho de código em que uma posição de conteúdo diferente seja restaurada — nem "parecido", nem "mesmo número de páginas".

**Ambiguidade não escolhe.** Duas cópias idênticas com posições diferentes geram lista, e a lista não tem seleção implícita: sem clique, a abertura fica na página 1. O critério "não escolhe silenciosamente o mais recente" é atendido por construção, não por ordenação.

**Migração de instância.** Aceitar o cartão grava a posição no caminho atual com o `ContentId` atual. A entrada de origem é removida **somente** quando dá para afirmar que o arquivo saiu de lá: a pasta-pai é acessível e o arquivo não existe. Quando a pasta-pai não responde (volume desmontado, permissão negada), a entrada fica — é a mesma triagem de três estados que `bookmarks.rs` já usa (`Some(true)`/`Some(false)`/`None`, l. 207-210). Cópia que continua existindo nunca é tocada, então duas cópias em uso em paralelo mantêm posições independentes.

**Quando oferece.** Uma vez por abertura, em memória, sem estado persistido: `Ready.position_offer: Option<PositionOffer>`, descartável. Se o cartão de recuperação de marcações (#128) estiver na tela, a oferta de posição não aparece nesta abertura — marcação não salva é trabalho do usuário, e dois cartões empilhados competem por atenção. A restauração por instância continua silenciosa, então não há esse conflito.

**Textos.** PT e EN, no padrão do cartão de recuperação (`view.rs` `recovery_card`, l. 2772):

- "Esta cópia é igual à de {caminho}. Retomar na página {n}?" / "This copy matches {caminho}. Resume at page {n}?"
- "Cópias conhecidas deste arquivo têm posições diferentes. Escolha uma." / "Known copies of this file have different positions. Pick one."
- Botões: "Retomar" / "Resume"; "Começar do início" / "Start from the beginning". Candidato: "{caminho} — página {n}" / "{caminho} — page {n}".

**Custo e limites.** Zero leitura de disco nova: o hash é o mesmo, dos mesmos bytes de `open_ready`, já pago hoje em toda abertura (32,5 ms para 32 MB, medido). A busca de candidatos é uma varredura em memória de no máximo 50 linhas. Nenhum código deste caminho toca a rede, e nenhum identificador sai da máquina — o hash é um digest de 64 bits, não o conteúdo. Erro de leitura do PDF continua sendo erro de abertura (`OpenError::Io`), anterior a qualquer consulta de posição; portanto não há cenário em que a identificação falhe e a abertura precise degradar.

## Como cada critério da issue é atendido

| Critério | Resposta | Teste |
|---|---|---|
| Mesmo caminho e identidade válida usa a posição daquela instância | Regra de instância, e ela vence a de conteúdo | Gravar posição, reabrir no mesmo caminho, conferir página e que nenhum cartão aparece |
| PDF movido, uma origem conhecida, conteúdo idêntico: oferece retomar sem exigir o original | Candidato único por hash + tamanho de outro caminho | Mover a cópia da fixture para outro diretório, reabrir, conferir cartão e aplicação após aceitar |
| Duas cópias idênticas em paralelo mantêm posições independentes | Entrada por caminho; migração só com origem ausente | Duas cópias, páginas diferentes, salvar ambas, reabrir cada uma e conferir que nada trocou e que nenhum cartão apareceu |
| Novo caminho com várias posições candidatas explicita candidatos | Lista sem pré-seleção; sem clique, página 1 | Três cópias com páginas distintas, abrir a quarta, conferir a lista e que nada foi aplicado |
| Arquivo editado ou identidade inconclusiva não restaura âncora alheia | Hash + tamanho obrigatórios; edição no mesmo caminho invalida | Editar bytes de uma cópia mantendo o tamanho, reabrir, conferir ausência de cartão e de restauração |
| Erro de leitura ou custo acima do orçamento abre sem retomada por conteúdo, informa o limite e não usa rede | Hash já pago na abertura; nenhum I/O novo; nenhuma chamada de rede neste caminho | Teste de ausência de I/O: a consulta lê `metadata` do documento aberto e o arquivo de posições, nunca os bytes de um candidato |

## Riscos

- **Colisão do FNV-1a 64.** Com no máximo 50 entradas, a chance é desprezível para identidade, e é a mesma decisão já tomada no diário de recuperação (D-C). Não é proteção contra adulteração, e não precisa ser.
- **Downgrade.** Uma versão anterior do app ignora linhas de 7 campos e perde as posições reescritas em v3. Só afeta quem volta de versão; não há esquema a reescrever depois, porque a v3 lê v1 e v2.
- **Cartão repetido.** Duas cópias vivas e idênticas com posições diferentes fazem o cartão aparecer de novo a cada abertura de uma terceira cópia. É o preço de não escolher silenciosamente; se incomodar, a saída é preferir a cópia mais recente só quando o usuário pedir.
- **Escopo vizinho.** Marcadores (`bookmarks.rs`) e recentes (`browse.rs`) continuam por caminho. A issue pede contrato mínimo seguro para eles, não esta função; ficam fora deste incremento.

## Decisões para o usuário

1. **Esquema persistido.** Aprova a v3 do arquivo `positions` (campo opcional de hash de conteúdo, leitura retrocompatível de v1/v2)? É o portão que a issue exige; sem ele não há como confirmar conteúdo de um arquivo que saiu do lugar.
2. **Oferta.** Cartão com botões (proposta, e é o que o critério "oferece retomar" pede) ou retomada silenciosa quando o candidato é único?
3. **Migração.** Apagar a entrada de origem quando a origem está ausente numa pasta acessível, e manter quando não dá para saber (proposta)?

## Fatia de implementação (depois da aprovação)

1. `positions.rs`: `hash` opcional na linha v3, `decode_entry`/`encode_entry`, consulta de candidatos por conteúdo e a decisão de migração de três estados, com testes de v1/v2/v3 e de ambiguidade.
2. `session.rs`: `save_position` grava `self.content.hash`; `restore_position` devolve `Option<PositionOffer>`; `Ready.position_offer` e o handler de aceitar/descartar.
3. `view.rs`: cartão no padrão do de recuperação, PT e EN; suprimir quando o cartão de recuperação estiver visível.
4. Testes ponta a ponta com cópias de `public/samples/guia-folio.pdf` (fixtures intocadas) e verificação manual em macOS e Windows.
