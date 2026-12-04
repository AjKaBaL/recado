//! Resumos (diário e por conversa) e respostas a perguntas livres,
//! sempre baseados nas mensagens guardadas.

use crate::analise::REGRAS_SEGURANCA;
use crate::app::{App, agora, data_curta, inicio_de_hoje};
use crate::banco::{Conversa, MensagemExibicao, sem_acento, termos_importantes};
use crate::ia::{Ollama, ProvedorIa, higienizar};
use anyhow::Result;
use chrono::{Datelike, Local, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub fn provedor(app: &App) -> Ollama {
    Ollama::novo(&app.cfg.ia.url_ollama, &app.cfg.ia.modelo, app.cfg.ia.pensar, app.cfg.ia.contexto)
}

/// Para perguntas: com as mensagens certas já escolhidas, responder sem o modo
/// "pensar" é bem mais rápido neste computador (opção `ia.pensar_nas_perguntas`).
pub fn provedor_perguntas(app: &App) -> Ollama {
    Ollama::novo(&app.cfg.ia.url_ollama, &app.cfg.ia.modelo, app.cfg.ia.pensar_nas_perguntas, app.cfg.ia.contexto)
}

fn nome_usuario(app: &App) -> String {
    let n = app.ler_estado().nome_conta;
    if n.trim().is_empty() { "o usuário".into() } else { n }
}

pub fn linha(m: &MensagemExibicao) -> String {
    let quem = if m.de_mim { "Eu" } else if m.nome_remetente.is_empty() { "Alguém" } else { &m.nome_remetente };
    let t = m.texto.clone().unwrap_or_else(|| format!("({})", m.tipo));
    let t: String = higienizar(&t).chars().take(800).collect();
    format!("[{} | {}] {}: {}", higienizar(&m.nome_chat), data_curta(m.data), quem, t)
}

/// Lista de pendências abertas em texto.
pub fn texto_pendencias(app: &App, limite: i64) -> Result<String> {
    let c = app.banco.conexao();
    let mut st = c.prepare(
        "SELECT id, tipo, descricao, prazo_texto, prazo, importancia, chat FROM itens
         WHERE estado='pendente'
         ORDER BY CASE importancia WHEN 'critica' THEN 0 WHEN 'alta' THEN 1 WHEN 'media' THEN 2 ELSE 3 END,
                  prazo IS NULL, prazo, criado DESC
         LIMIT ?1",
    )?;
    let linhas: Vec<(i64, String, String, Option<String>, Option<i64>, String, String)> = st
        .query_map([limite], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?
        .collect::<Result<_, _>>()?;
    drop(st);
    drop(c);
    if linhas.is_empty() {
        return Ok("Nenhuma pendência aberta. 🎉".into());
    }
    let mut s = String::new();
    for (id, tipo, d, pt, p, imp, chat) in linhas {
        let marca = match imp.as_str() { "critica" => "🚨", "alta" => "⚠️", "media" => "•", _ => "·" };
        let prazo = match (p, pt) {
            (Some(p), _) => format!(" — até {}", data_curta(p)),
            (None, Some(t)) => format!(" — prazo: {t}"),
            _ => String::new(),
        };
        s.push_str(&format!("{marca} [{id}] {tipo}: {d}{prazo} ({})\n", app.banco.nome_conversa(&chat)));
    }
    Ok(s)
}

/// Resumo do dia. Usa a IA se estiver disponível; senão, uma lista simples.
pub fn resumo_do_dia(app: &App) -> Result<String> {
    let desde = inicio_de_hoje();
    let assuntos: Vec<(String, String, String)> = {
        let c = app.banco.conexao();
        let mut st = c.prepare(
            "SELECT titulo, resumo, estado FROM assuntos WHERE atualizado >= ?1 ORDER BY atualizado DESC LIMIT 25",
        )?;
        st.query_map([desde], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?
    };
    let contagem = app.banco.resumo_contagem(desde)?;
    let pend = texto_pendencias(app, 15)?;

    let mut base = String::new();
    base.push_str("Mensagens recebidas hoje por conversa:\n");
    for (n, q) in &contagem {
        base.push_str(&format!("- {}: {q}\n", higienizar(n)));
    }
    base.push_str("\nAssuntos movimentados hoje:\n");
    for (t, r, e) in &assuntos {
        base.push_str(&format!("- {} [{}]: {}\n", higienizar(t), e, higienizar(r)));
    }
    base.push_str(&format!("\nPendências abertas:\n{pend}"));

    if contagem.is_empty() && assuntos.is_empty() {
        return Ok(format!("📋 *Resumo de hoje*\nNenhuma mensagem nas conversas monitoradas hoje.\n\n*Pendências:*\n{pend}"));
    }
    if !crate::ollama::garantir(app, std::time::Duration::from_secs(90)) {
        return Ok(format!("📋 *Resumo de hoje* (sem IA)\n\n{base}"));
    }
    let sistema = format!(
        "Você é o secretário pessoal de {}. Escreva um resumo do dia para ele/ela ler no WhatsApp: curto, em tópicos, \
em português do Brasil. Comece pelo que exige ação dele/dela. Use só as informações dadas, sem inventar. \
Mantenha os números [N] das pendências.\n\n{REGRAS_SEGURANCA}",
        nome_usuario(app)
    );
    let txt = provedor(app).texto(&sistema, &format!("<contexto>\n{base}\n</contexto>"))?;
    Ok(format!("📋 *Resumo de hoje — {}*\n\n{txt}", Local::now().format("%d/%m")))
}

/// Resumo de uma conversa encontrada pelo nome.
pub fn resumo_conversa(app: &App, nome: &str, dias: i64) -> Result<String> {
    let lista = app.banco.listar_conversas(nome.trim())?;
    let Some(conv) = lista.into_iter().find(|c| c.total_msgs > 0) else {
        return Ok(format!("Não encontrei conversa com \"{nome}\" que tenha mensagens guardadas."));
    };
    let msgs = app.banco.mensagens_periodo(&conv.jid, agora() - dias * 86400, agora(), 150)?;
    if msgs.is_empty() {
        return Ok(format!("Nenhuma mensagem de *{}* nos últimos {dias} dias.", conv.nome));
    }
    if !crate::ollama::garantir(app, std::time::Duration::from_secs(90)) {
        return Ok(format!("Não consegui abrir a IA local (Ollama). Últimas mensagens de *{}*: {}", conv.nome, msgs.len()));
    }
    let mut u = String::from("<mensagens>\n");
    for m in &msgs {
        u.push_str(&linha(m));
        u.push('\n');
    }
    u.push_str("</mensagens>");
    let sistema = format!(
        "Você é o secretário pessoal de {}. (\"Eu\" nas mensagens é ele/ela.) Resuma a conversa abaixo em português: \
assunto principal, o que aconteceu, decisões, o que ficou pendente, o que depende do usuário e datas mencionadas. \
Seja breve e use tópicos. Se algo não estiver claro, diga que não está claro.\n\n{REGRAS_SEGURANCA}",
        nome_usuario(app)
    );
    let txt = provedor(app).texto(&sistema, &u)?;
    Ok(format!("📝 *Resumo — {}* (últimos {dias} dias, {} mensagens)\n\n{txt}", conv.nome, msgs.len()))
}

/// Conversas citadas na pergunta pelo nome (aceita erro de digitação e nome parcial).
/// Devolve as melhores, com quantas palavras do nome bateram.
pub fn conversas_citadas(app: &App, termos: &[String]) -> Vec<(Conversa, Vec<String>)> {
    const IGNORAR_NO_NOME: &[&str] = &["grupo", "do", "da", "de", "dos", "das", "em", "e", "o", "a", "the"];
    let Ok(lista) = app.banco.listar_conversas("") else { return vec![] };
    let mut melhores: Vec<(usize, f32, Conversa, Vec<String>)> = Vec::new();
    for c in lista.into_iter().filter(|c| c.total_msgs > 0 && !c.nome.trim().is_empty()) {
        let nome = sem_acento(&c.nome);
        let palavras: Vec<&str> = nome
            .split(|ch: char| !ch.is_alphanumeric())
            .filter(|p| p.chars().count() >= 3 && !IGNORAR_NO_NOME.contains(p))
            .collect();
        if palavras.is_empty() {
            continue;
        }
        let usados: Vec<String> = termos
            .iter()
            .filter(|t| palavras.iter().any(|p| parecidas(t, p)))
            .cloned()
            .collect();
        let acertos = palavras.iter().filter(|p| termos.iter().any(|t| parecidas(t, p))).count();
        if acertos == 0 {
            continue;
        }
        let fracao = acertos as f32 / palavras.len() as f32;
        // Aceita: 2+ palavras do nome, ou o nome inteiro (ex.: contato "Maria"), com palavra longa.
        let forte = acertos >= 2 || (fracao >= 0.99 && palavras.iter().any(|p| p.chars().count() >= 4));
        if forte {
            melhores.push((acertos, fracao, c, usados));
        }
    }
    melhores.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)).then(b.2.total_msgs.cmp(&a.2.total_msgs)));
    let Some(topo) = melhores.first().map(|m| (m.0, m.1)) else { return vec![] };
    melhores
        .into_iter()
        .filter(|m| m.0 == topo.0 && (m.1 - topo.1).abs() < 0.01)
        .take(2)
        .map(|m| (m.2, m.3))
        .collect()
}

pub fn parecidas_pub(a: &str, b: &str) -> bool {
    parecidas(a, b)
}

/// Mesma palavra, prefixo (4+ letras) ou 1 letra de diferença (5+ letras): "condominoi" ≈ "condominio".
fn parecidas(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (na, nb) = (a.chars().count(), b.chars().count());
    if na >= 4 && nb >= 4 && (a.starts_with(b) || b.starts_with(a)) {
        return true;
    }
    na >= 5 && nb >= 5 && na.abs_diff(nb) <= 1 && distancia(a, b) <= 1
}

fn distancia(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut ant: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut atual = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let custo = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            atual[j] = (ant[j] + 1).min(atual[j - 1] + 1).min(ant[j - 1] + custo);
        }
        ant = atual;
    }
    ant[b.len()]
}

fn data_com_ano(ts: i64) -> String {
    use chrono::TimeZone;
    Local.timestamp_opt(ts, 0).single().map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_default()
}

/// Responde uma pergunta livre usando as mensagens guardadas.
pub fn responder_pergunta(app: &App, pergunta: &str) -> Result<String> {
    if !crate::ollama::garantir(app, std::time::Duration::from_secs(90)) {
        return Ok("Tentei abrir a IA local (Ollama) e ela não respondeu. Confira se o Ollama está instalado; enquanto isso, use !buscar <palavras>.".into());
    }
    let termos = termos_importantes(pergunta);
    let mut citadas = conversas_citadas(app, &termos);
    let recentes = recentes(app);
    // "desse semestre", "e os outros?": sem conversa citada, continua na da pergunta anterior.
    if citadas.is_empty() {
        citadas = conversas_da_conversa_recente(app, &recentes);
    }
    // "O que tenho para entregar esta semana no grupo X?": lista de prazos.
    if let Some(dias) = pergunta_de_prazo(pergunta)
        && !citadas.is_empty()
    {
        let convs: Vec<Conversa> = citadas.iter().map(|(c, _)| c.clone()).collect();
        if let Some(r) = prazos_das_conversas(app, &convs, pergunta, dias)? {
            return Ok(r);
        }
    }
    // Palavras do nome da conversa não servem para buscar o conteúdo dela.
    let conteudo: Vec<String> = termos
        .iter()
        .filter(|t| !citadas.iter().any(|(_, usados)| usados.contains(t)))
        .cloned()
        .collect();

    let mut trechos: Vec<MensagemExibicao> = Vec::new();
    let mut sobre = String::new();
    let juntar = |v: &mut Vec<MensagemExibicao>, novas: Vec<MensagemExibicao>| {
        for m in novas {
            if !v.iter().any(|x| x.chat == m.chat && x.id == m.id) {
                v.push(m);
            }
        }
    };
    // Pergunta sobre arquivos: a lista de documentos ajuda mais que a busca por palavras.
    let sobre_arquivos = conteudo.iter().any(|t| {
        ["pdf", "arquivo", "documento", "doc", "docx", "material", "apostila", "slide", "planilha"]
            .iter()
            .any(|a| t.starts_with(a))
    });
    if sobre_arquivos {
        if citadas.is_empty() {
            juntar(&mut trechos, app.banco.documentos(None, 40)?);
        } else {
            for (c, _) in &citadas {
                juntar(&mut trechos, app.banco.documentos(Some(&c.jid), 40)?);
            }
        }
    }
    if citadas.is_empty() {
        juntar(&mut trechos, app.banco.buscar_ranqueado(&conteudo, None, 45)?);
        if trechos.len() < 15 {
            juntar(&mut trechos, app.banco.ultimas_mensagens(None, 15)?);
        }
    } else {
        for (c, _) in &citadas {
            let ultimas = c.ultima_msg.map(data_com_ano).unwrap_or_default();
            sobre.push_str(&format!(
                "- \"{}\" ({}): {} mensagens guardadas, de {} até {}.\n",
                higienizar(&c.nome),
                if c.grupo { "grupo" } else { "contato" },
                c.total_msgs,
                c.primeira_msg.map(data_com_ano).unwrap_or_default(),
                ultimas,
            ));
            juntar(&mut trechos, app.banco.buscar_ranqueado(&conteudo, Some(&c.jid), 35)?);
            juntar(&mut trechos, app.banco.ultimas_mensagens(Some(&c.jid), 25)?);
        }
    }
    // Cabe no limite da IA: as mais relevantes primeiro (a ordem acima), até ~12 mil letras.
    let mut total = 0usize;
    let limite = limite_letras(app).min(9_000);
    trechos.retain(|m| {
        total += linha(m).chars().count() + 1;
        total <= limite
    });
    trechos.sort_by_key(|m| m.data);

    let pend = texto_pendencias(app, 15)?;
    let mut u = String::from("<contexto>\n");
    if !sobre.is_empty() {
        u.push_str("CONVERSA ENCONTRADA. O assistente identificou e acompanha esta(s) conversa(s) citada(s) na pergunta:\n");
        u.push_str(&sobre);
        u.push_str(
            "As mensagens abaixo são desta(s) conversa(s). Se a pergunta for se você identifica/encontra a conversa, \
responda que SIM, diga o nome, quantas mensagens estão guardadas e o período, e resuma em uma frase do que ela trata.\n\n",
        );
    } else {
        let nomes: Vec<String> = app
            .banco
            .listar_conversas("")?
            .into_iter()
            .filter(|c| c.total_msgs > 0 && !c.nome.trim().is_empty())
            .take(40)
            .map(|c| higienizar(&c.nome))
            .collect();
        u.push_str(&format!("Algumas conversas acompanhadas: {}\n\n", nomes.join("; ")));
    }
    u.push_str(&format!("Pendências abertas:\n{pend}\n</contexto>\n\n<mensagens>\n"));
    for m in &trechos {
        u.push_str(&linha(m));
        u.push('\n');
    }
    u.push_str("</mensagens>\n\n");
    if !recentes.is_empty() {
        u.push_str("<conversa_recente> (o que o usuário perguntou antes e o que você respondeu)\n");
        for t in &recentes {
            u.push_str(&format!(
                "Usuário: {}\nVocê: {}\n",
                higienizar(&t.p),
                higienizar(&t.r.chars().take(500).collect::<String>())
            ));
        }
        u.push_str("</conversa_recente>\n\n");
    }
    u.push_str(&format!("Pergunta do usuário: {}", higienizar(pergunta)));
    let sistema = format!(
        "Você é o secretário pessoal de {}. Fale diretamente com ele, em primeira pessoa \
(\"Encontrei…\", \"Não encontrei…\"). Cada mensagem vem no formato [Conversa | data] Pessoa: texto. \
\"Eu\" é o próprio usuário; quando outra pessoa escreve \"você\", está falando com alguém da conversa. \
Responda usando SOMENTE o contexto e as mensagens fornecidos. Se a pergunta citar uma conversa, use as \
informações dela no contexto (quantidade de mensagens, período) e o que foi falado nas mensagens dela. \
Cite a conversa e a data das mensagens usadas, ex.: (Grupo X, 07/11 14:32). \
Se a resposta não estiver nas mensagens, diga que não encontrou e sugira uma palavra para !buscar. \
IMPORTANTE: você só existe nesta resposta. NUNCA diga que vai fazer algo depois (\"vou reunir\", \"vou enviar\", \
\"vou organizar\"): faça agora, com o que tem, ou diga o que não dá. Você não envia arquivos por conta própria; \
para receber arquivos, o usuário usa !material NOME-DA-CONVERSA e depois !arquivo NÚMERO. \
Se a pergunta se referir a algo anterior (\"a última solicitação\", \"isso\"), use <conversa_recente>. \
Responda em português, de forma curta.\n\n{REGRAS_SEGURANCA}\nAgora é {}.",
        nome_usuario(app),
        Local::now().format("%d/%m/%Y %H:%M")
    );
    let resposta = provedor_perguntas(app).texto(&sistema, &u)?;
    lembrar(app, pergunta, &resposta, citadas.iter().map(|(c, _)| c.jid.clone()).collect());
    Ok(resposta)
}

// ---------------------------------------------------------------- prazos da semana

/// Quantas letras de mensagens cabem numa pergunta à IA sem estourar o "contexto"
/// (o Ollama corta o COMEÇO em silêncio quando passa — inclusive as instruções).
/// Reserva ~2.500 "tokens" para instruções e resposta; ~3 letras por token em português.
pub fn limite_letras(app: &App) -> usize {
    (app.cfg.ia.contexto.saturating_sub(2500) as usize * 3).clamp(3_000, 60_000)
}

/// Período que a pergunta cobre, em dias a partir de hoje (0 = só hoje).
/// `None` = não é uma pergunta sobre o que fazer/entregar num período.
pub fn pergunta_de_prazo(pedido: &str) -> Option<i64> {
    let t = sem_acento(&pedido.to_lowercase());
    let tem = |p: &str| t.contains(p);
    let periodo = if tem("hoje") && !tem("semana") {
        Some(0)
    } else if tem("amanha") && !tem("semana") {
        Some(1)
    } else if tem("semana que vem") || tem("proxima semana") {
        Some(14)
    } else if tem("semana") || tem("proximos dias") {
        Some(7)
    } else {
        None
    };
    let sobre_tarefa = ["atividade", "entreg", "prazo", "prova", "trabalho", "fazer", "tarefa", "p2", "p1", "p3", "av1", "av2", "avaliac", "pendente", "pendencia"]
        .iter()
        .any(|p| tem(p));
    match periodo {
        Some(d) => Some(d),
        None if sobre_tarefa && (tem("entreg") || tem("prazo")) => Some(14),
        None => None,
    }
}

/// O quanto uma mensagem parece falar de prova, entrega ou prazo (0 = nada).
pub fn pontos_de_prazo(texto: &str) -> u32 {
    let t = sem_acento(&texto.to_lowercase());
    const FORTES: &[&str] = &[
        "prova", "p1 ", "p2", "p3", "av1", "av2", "avaliac", "entreg", "prazo", "trabalho", "atividade", "exercicio",
        "seminario", "apresentac", "tcc", "colac", "relatorio", "redacao", "manuscrit", "a mao", "presencial", "teams",
        "e-mail", "email", "@", "enviar", "postar", "portal", "frequencia", "certidao", "documento", "horas complementares",
    ];
    const DATAS: &[&str] = &[
        "segunda", "terca", "quarta", "quinta", "sexta", "sabado", "domingo", "amanha", "hoje", "semana que vem",
        "proxima semana", "ate o dia", "ate dia", "no dia", "data ", "horario", "as 1", "as 2", "h00", "h30",
    ];
    let mut p: u32 = FORTES.iter().filter(|k| t.contains(*k)).count() as u32 * 2;
    p += DATAS.iter().filter(|k| t.contains(*k)).count() as u32;
    // Datas escritas como 07/12 ou 7/12.
    let b = t.as_bytes();
    for i in 1..b.len().saturating_sub(1) {
        if b[i] == b'/' && b[i - 1].is_ascii_digit() && b[i + 1].is_ascii_digit() {
            p += 2;
            break;
        }
    }
    p
}

/// Calendário de `de` dias atrás até `ate` dias à frente: "seg 30/11; ter 01/12 (HOJE); …".
fn calendario_periodo(de: i64, ate: i64) -> String {
    let nomes = ["seg", "ter", "qua", "qui", "sex", "sáb", "dom"];
    (-de..=ate)
        .map(|i| {
            let d = Local::now() + chrono::Duration::days(i);
            let rot = match i { 0 => " (HOJE)", 1 => " (amanhã)", _ => "" };
            format!("{} {}{rot}", nomes[d.weekday().num_days_from_monday() as usize], d.format("%d/%m"))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Escolhe, de TODAS as mensagens das conversas desde `dias_atras`, as que mais falam
/// de prova, entrega ou prazo (até `max`). Devolve em ordem de data e quantas leu.
pub fn mensagens_de_prazo(app: &App, chats: &[String], dias_atras: i64, max: usize) -> Result<(Vec<MensagemExibicao>, usize)> {
    let desde = inicio_de_hoje() - dias_atras * 86400;
    let mut todas: Vec<MensagemExibicao> = Vec::new();
    for c in chats {
        todas.extend(app.banco.mensagens_periodo(c, desde, agora() + 60, 3000)?);
    }
    let lidas = todas.len();
    let mut com_pontos: Vec<(u32, MensagemExibicao)> = todas
        .into_iter()
        .filter(|m| m.texto.as_deref().is_some_and(|t| t.trim().chars().count() >= 3))
        .map(|m| {
            let mut p = pontos_de_prazo(m.texto.as_deref().unwrap_or(""));
            if m.tipo == "documento" {
                p += 3; // arquivo de prova/atividade
            }
            (p, m)
        })
        .filter(|(p, _)| *p >= 4)
        .collect();
    // Mais pontos primeiro; empate: mais recente.
    com_pontos.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.data.cmp(&a.1.data)));
    let mut escolhidas: Vec<MensagemExibicao> = com_pontos.into_iter().take(max).map(|(_, m)| m).collect();
    escolhidas.sort_by_key(|m| m.data);
    Ok((escolhidas, lidas))
}

/// Pergunta "o que tenho para fazer/entregar esta semana no grupo X?": mostra as
/// PRÓPRIAS mensagens que falam de prova, entrega e prazo, em ordem de data.
/// Sem IA de propósito: nos testes, o modelo pequeno misturava professor e matéria
/// e inventava itens; as mensagens originais não têm como estar erradas.
pub fn prazos_das_conversas(app: &App, conversas: &[Conversa], pedido: &str, dias: i64) -> Result<Option<String>> {
    let chats: Vec<String> = conversas.iter().map(|c| c.jid.clone()).collect();
    // Os avisos vêm dias antes da data: para "esta semana", olha os últimos 10 dias.
    let atras = if dias <= 1 { 7 } else { 10 };
    let (msgs, lidas) = mensagens_de_prazo(app, &chats, atras, 30)?;
    let nomes = conversas.iter().map(|c| c.nome.clone()).collect::<Vec<_>>().join(", ");
    if msgs.is_empty() {
        return Ok(Some(format!(
            "Li as {lidas} mensagens dos últimos {atras} dias de *{nomes}* e não achei nenhuma falando de prova, entrega ou prazo."
        )));
    }
    let mut r = format!(
        "🗓️ *Provas e entregas — {nomes}*
Li as {lidas} mensagens dos últimos {atras} dias. Estas {} falam de prova, entrega ou prazo (mais antigas primeiro). Calendário: {}.
",
        msgs.len(),
        calendario_periodo(0, 7)
    );
    let mut dia_atual = String::new();
    for m in &msgs {
        let d = Local.timestamp_opt(m.data, 0).single();
        let dia = d
            .map(|d| format!("{} {}", ["seg", "ter", "qua", "qui", "sex", "sáb", "dom"][d.weekday().num_days_from_monday() as usize], d.format("%d/%m")))
            .unwrap_or_default();
        if dia != dia_atual {
            r.push_str(&format!("
*Mensagens de {dia}*
"));
            dia_atual = dia;
        }
        let hora = d.map(|d| d.format("%H:%M").to_string()).unwrap_or_default();
        let quem = if m.de_mim { "Eu" } else if m.nome_remetente.is_empty() { "Alguém" } else { &m.nome_remetente };
        let t: String = m.texto.clone().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
        let curto: String = t.chars().take(400).collect();
        let mais = if t.chars().count() > 400 { "…" } else { "" };
        r.push_str(&format!("• {hora} — {quem}: {curto}{mais}
"));
    }
    r.push_str("
_Fotos e áudios não são lidos: confira os avisos que vieram em imagem._");
    lembrar(app, pedido, &r.chars().take(1500).collect::<String>(), chats);
    Ok(Some(r))
}

// ---------------------------------------------------------------- memória curta

/// Uma pergunta recente e a resposta (para entender "isso", "desse semestre"…).
#[derive(Serialize, Deserialize, Clone)]
pub struct Troca {
    pub p: String,
    pub r: String,
    chats: Vec<String>,
    data: i64,
}

/// Últimas trocas (até 3, das últimas 3 horas).
pub fn recentes(app: &App) -> Vec<Troca> {
    let v: Vec<Troca> = app
        .banco
        .estado("conversa_recente")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    v.into_iter().filter(|t| agora() - t.data < 3 * 3600).collect()
}

pub fn lembrar(app: &App, pergunta: &str, resposta: &str, chats: Vec<String>) {
    let mut v = recentes(app);
    v.push(Troca { p: pergunta.chars().take(400).collect(), r: resposta.chars().take(1500).collect(), chats, data: agora() });
    while v.len() > 3 {
        v.remove(0);
    }
    if let Ok(s) = serde_json::to_string(&v) {
        let _ = app.banco.definir_estado("conversa_recente", &s);
    }
}

/// A conversa usada na pergunta anterior mais recente (se houver).
pub fn conversa_anterior(app: &App) -> Option<Conversa> {
    conversas_da_conversa_recente(app, &recentes(app)).into_iter().next().map(|(c, _)| c)
}

/// Conversas usadas na troca mais recente que citou alguma.
fn conversas_da_conversa_recente(app: &App, recentes: &[Troca]) -> Vec<(Conversa, Vec<String>)> {
    let Some(t) = recentes.iter().rev().find(|t| !t.chats.is_empty()) else { return vec![] };
    app.banco
        .listar_conversas("")
        .unwrap_or_default()
        .into_iter()
        .filter(|c| t.chats.contains(&c.jid))
        .map(|c| (c, vec![]))
        .collect()
}

// ---------------------------------------------------------------- material por matéria

/// O pedido é para listar/enviar material (arquivos)?
pub fn quer_material(texto: &str) -> bool {
    let t = sem_acento(&texto.to_lowercase());
    let sobre = ["material", "materiais", "arquivo", "pdf", "documento", "apostila", "slide"].iter().any(|p| t.contains(p));
    let acao = ["mand", "envi", "list", "separ", "divid", "organiz", "quais", "todo", "toda"].iter().any(|p| t.contains(p));
    sobre && acao
}

/// Desde quando o usuário quer ("desde o começo do ano", "desse semestre", "desse mês").
/// Devolve 0 se não disse (tudo).
pub fn periodo_do_pedido(pedido: &str) -> i64 {
    let termos = termos_importantes(&sem_acento(&pedido.to_lowercase()));
    let tem = |p: &str| termos.iter().any(|t| t == p);
    let hoje = Local::now().date_naive();
    let dia = |a: i32, m: u32| {
        let d = chrono::NaiveDate::from_ymd_opt(a, m, 1).unwrap().and_hms_opt(0, 0, 0).unwrap();
        Local.from_local_datetime(&d).single().map(|d| d.timestamp()).unwrap_or(0)
    };
    if tem("ano") || tem("janeiro") || tem("anual") {
        dia(hoje.year(), 1)
    } else if tem("semestre") {
        inicio_semestre()
    } else if tem("mes") {
        dia(hoje.year(), hoje.month())
    } else {
        0
    }
}

/// Começo do semestre atual (fevereiro ou agosto).
fn inicio_semestre() -> i64 {
    let hoje = Local::now().date_naive();
    let (ano, mes) = match hoje.month() {
        8..=12 => (hoje.year(), 8),
        2..=7 => (hoje.year(), 2),
        _ => (hoje.year() - 1, 8),
    };
    let d = chrono::NaiveDate::from_ymd_opt(ano, mes, 1).unwrap().and_hms_opt(0, 0, 0).unwrap();
    Local.from_local_datetime(&d).single().map(|d| d.timestamp()).unwrap_or(0)
}

/// Item da última lista de material (o número que o usuário usa em !arquivo).
#[derive(Serialize, Deserialize, Clone)]
pub struct ItemLista {
    pub chat: String,
    pub id: String,
    pub nome: String,
    pub materia: String,
    /// Data do arquivo e a mensagem que veio com ele ("Atividade para os períodos 7º ao 10º").
    #[serde(default)]
    pub data: i64,
    #[serde(default)]
    pub contexto: String,
}

pub fn ultima_lista(app: &App) -> Vec<ItemLista> {
    app.banco
        .estado("lista_material")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Lista os arquivos de uma conversa, divididos por matéria, numerados para !arquivo.
pub fn material(app: &App, pedido: &str) -> Result<String> {
    let p = &app.cfg.prefixo_comando;
    let termos = termos_importantes(pedido);
    let mut citadas = conversas_citadas(app, &termos);
    if citadas.is_empty() {
        citadas = conversas_da_conversa_recente(app, &recentes(app));
    }
    let Some((conv, _)) = citadas.into_iter().next() else {
        return Ok(format!(
            "De qual conversa? Escreva o nome dela, ex.: {p}material Grupo da Faculdade\n(Para só deste semestre: {p}material Grupo da Faculdade semestre)"
        ));
    };
    material_da_conversa(app, &conv, periodo_do_pedido(pedido), pedido)
}

/// Lista (e guarda como "última lista") os arquivos de uma conversa desde `desde`.
pub fn material_da_conversa(app: &App, conv: &Conversa, desde: i64, pedido: &str) -> Result<String> {
    let p = &app.cfg.prefixo_comando;
    let todos = app.banco.arquivos_da_conversa(&conv.jid, desde, 400)?;
    // A mensagem relacionada vem da PRIMEIRA vez que o arquivo foi mandado (as repostagens
    // em lote ficam perto de outras mensagens); o envio usa a cópia mais recente.
    let mut contexto_original: std::collections::HashMap<String, String> = Default::default();
    for a in todos.iter().rev() {
        let ctx = [a.legenda.trim(), a.texto_perto.trim()]
            .into_iter()
            .find(|t| !t.is_empty() && !t.eq_ignore_ascii_case(&a.nome))
            .unwrap_or("");
        let e = contexto_original.entry(a.nome.to_lowercase()).or_default();
        if e.is_empty() && !ctx.is_empty() {
            *e = ctx.chars().take(300).collect();
        }
    }
    // Mesmo arquivo mandado várias vezes: fica só o mais recente.
    let mut vistos = std::collections::HashSet::new();
    let mut arquivos: Vec<_> = todos.into_iter().filter(|a| !a.nome.is_empty() && vistos.insert(a.nome.to_lowercase())).collect();
    arquivos.truncate(80);
    let periodo = if desde > 0 { format!(" desde {}", data_com_ano(desde)) } else { String::new() };
    if arquivos.is_empty() {
        return Ok(format!("Não encontrei arquivos guardados em *{}*{periodo}.", conv.nome));
    }

    // A matéria de cada arquivo fica guardada: o mesmo arquivo cai sempre na mesma
    // matéria. A IA só classifica os arquivos novos; sem IA, separa por mês.
    let mut lembradas = materias_guardadas(app);
    let chave = |a: &crate::banco::Arquivo| format!("{}|{}", a.chat, a.id);
    let novos: Vec<crate::banco::Arquivo> = arquivos.iter().filter(|a| !lembradas.contains_key(&chave(a))).cloned().collect();
    let classificados = if novos.is_empty() {
        Some(Vec::new())
    } else {
        let mut existentes: Vec<String> = arquivos.iter().filter_map(|a| lembradas.get(&chave(a)).cloned()).collect();
        existentes.sort();
        existentes.dedup();
        classificar(app, &novos, &existentes)
    };
    let materias = match classificados {
        Some(c) => {
            let mut novas = c.into_iter();
            let todas: Vec<String> = arquivos
                .iter()
                .map(|a| lembradas.get(&chave(a)).cloned().unwrap_or_else(|| novas.next().unwrap_or_else(|| "Outros".into())))
                .collect();
            let finais = juntar_materias(todas);
            for (a, m) in arquivos.iter().zip(&finais) {
                lembradas.insert(chave(a), m.clone());
            }
            if let Ok(s) = serde_json::to_string(&lembradas) {
                let _ = app.banco.definir_estado("materias_arquivos", &s);
            }
            finais
        }
        None => arquivos
            .iter()
            .map(|a| chrono::Local.timestamp_opt(a.data, 0).single().map(|d| d.format("%m/%Y").to_string()).unwrap_or_default())
            .collect(),
    };
    let mut ordem: Vec<String> = Vec::new();
    for m in &materias {
        if !ordem.contains(m) {
            ordem.push(m.clone());
        }
    }
    ordem.sort_by_key(|m| (m.starts_with("Outros") || m.starts_with("Avisos"), m.clone()));
    let mut lista = Vec::new();
    let mut txt = format!("📚 *Material de {}*{periodo} — {} arquivos\n", conv.nome, arquivos.len());
    for m in &ordem {
        txt.push_str(&format!("\n*{m}*\n"));
        for (a, _) in arquivos.iter().zip(&materias).filter(|(_, mm)| *mm == m) {
            let contexto = contexto_original.get(&a.nome.to_lowercase()).cloned().unwrap_or_default();
            lista.push(ItemLista { chat: a.chat.clone(), id: a.id.clone(), nome: a.nome.clone(), materia: m.clone(), data: a.data, contexto });
            txt.push_str(&format!("{}. {} ({})\n", lista.len(), a.nome, data_curta(a.data).split(' ').next().unwrap_or("")));
        }
    }
    txt.push_str(&format!(
        "\nPara receber: {p}arquivo 3 (ou vários: {p}arquivo 3 5 8, ou uma matéria inteira: {p}arquivo {})",
        ordem.first().map(String::as_str).unwrap_or("NOME")
    ));
    if let Ok(s) = serde_json::to_string(&lista) {
        let _ = app.banco.definir_estado("lista_material", &s);
    }
    lembrar(app, pedido, &txt, vec![conv.jid.clone()]);
    Ok(txt)
}

/// Matéria já decidida para cada arquivo ("chat|id" → matéria).
fn materias_guardadas(app: &App) -> std::collections::HashMap<String, String> {
    match app.banco.estado("materias_arquivos").and_then(|s| serde_json::from_str(&s).ok()) {
        Some(m) => m,
        // Primeira vez: aproveita a separação da última lista mostrada.
        None => ultima_lista(app).into_iter().map(|i| (format!("{}|{}", i.chat, i.id), i.materia)).collect(),
    }
}

/// Arruma os nomes ("Honorarios_OAB" → "Honorarios OAB") e junta matérias pequenas
/// (até 3 arquivos) a uma maior que tenha uma palavra própria em comum
/// (ex.: "Honorarios OAB" e "Estatuto OAB" vão para "Ética e OAB").
fn juntar_materias(materias: Vec<String>) -> Vec<String> {
    const COMUNS: &[&str] = &["direito", "de", "do", "da", "e", "aula", "material", "outros", "documentos", "avisos"];
    let limpo = |m: &str| m.replace('_', " ").split_whitespace().collect::<Vec<_>>().join(" ");
    let materias: Vec<String> = materias.iter().map(|m| limpo(m)).collect();
    let palavras = |m: &str| -> Vec<String> {
        sem_acento(&m.to_lowercase())
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() >= 3 && !COMUNS.contains(w))
            .map(String::from)
            .collect()
    };
    let conta = |m: &String| materias.iter().filter(|x| *x == m).count();
    let mut destino: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for m in &materias {
        if destino.contains_key(m) || conta(m) > 3 || m.starts_with("Outros") || m.starts_with("Avisos") {
            continue;
        }
        let pm = palavras(m);
        let maior = materias
            .iter()
            .filter(|x| *x != m && conta(x) > conta(m) && !x.starts_with("Outros") && !x.starts_with("Avisos"))
            .filter(|x| palavras(x).iter().any(|w| pm.contains(w)))
            .max_by_key(|x| conta(x));
        if let Some(x) = maior {
            destino.insert(m.clone(), x.clone());
        }
    }
    materias.into_iter().map(|m| destino.get(&m).cloned().unwrap_or(m)).collect()
}

/// Pede à IA a matéria de cada arquivo. Devolve uma matéria por arquivo (mesma ordem).
fn classificar(app: &App, arquivos: &[crate::banco::Arquivo], existentes: &[String]) -> Option<Vec<String>> {
    if !crate::ollama::garantir(app, std::time::Duration::from_secs(90)) {
        return None;
    }
    let sistema = format!(
        "Você organiza os arquivos de uma conversa (grupo de faculdade, curso ou trabalho) por matéria. \
Cada linha é: número | nome do arquivo | data | texto da mensagem perto dele. \
Responda UM item para CADA linha, na mesma ordem, repetindo o número e o nome do arquivo, e decidindo a matéria \
daquele arquivo sozinho, assim: \
1) se o NOME do arquivo cita a matéria ou o tema (ex.: \"DIREITO PREVIDENCIÁRIO\", \"ETICA E OAB\", \"Empreendedorismo\", \
\"Honorarios_OAB\", \"Estatuto OAB\"), use essa matéria; \
2) se o nome for genérico (\"Material 5.pdf\", \"Aula 1.pdf\"), use o texto perto dele; \
3) se ainda não der para saber, \"Outros\". \
Calendário, grade de horários, requerimentos, portarias, declarações, temas de TCC e comunicados: \"Avisos e documentos\". \
Use nomes curtos de matéria e escreva sempre do mesmo jeito a mesma matéria.\n\n{REGRAS_SEGURANCA}"
    );
    let esquema = json!({
        "type": "object",
        "properties": { "itens": { "type": "array", "items": { "type": "object",
            "properties": { "n": { "type": "integer" }, "arquivo": { "type": "string" }, "materia": { "type": "string" } },
            "required": ["n", "arquivo", "materia"] } } },
        "required": ["itens"]
    });
    let ia = provedor_perguntas(app);
    let mut saida = vec![String::new(); arquivos.len()];
    let mut usadas: Vec<String> = existentes.iter().map(|m| higienizar(m)).collect();
    // Em blocos de 25: o modelo decide melhor arquivo por arquivo em listas curtas.
    for (b, bloco) in arquivos.chunks(25).enumerate() {
        let base = b * 25;
        let mut u = String::new();
        if !usadas.is_empty() {
            u.push_str(&format!("Matérias já usadas (reutilize o mesmo nome quando servir): {}\n\n", usadas.join("; ")));
        }
        u.push_str("<arquivos>\n");
        for (i, a) in bloco.iter().enumerate() {
            let perto: String = a.texto_perto.chars().take(120).collect();
            let legenda: String = a.legenda.chars().take(120).collect();
            u.push_str(&format!(
                "{} | {} | {} | {} {}\n",
                base + i + 1,
                higienizar(&a.nome),
                data_curta(a.data),
                higienizar(&legenda),
                higienizar(&perto)
            ));
        }
        u.push_str("</arquivos>");
        let Ok(v) = crate::ollama::com_reabertura(app, || ia.json(&sistema, &u, &esquema)) else { continue };
        for it in v["itens"].as_array().into_iter().flatten() {
            let nome: String = higienizar(it["materia"].as_str().unwrap_or("Outros").trim()).chars().take(60).collect();
            if let Some(i) = it["n"].as_u64().map(|n| n as usize).filter(|n| *n > base && *n <= base + bloco.len())
                && saida[i - 1].is_empty()
                && !nome.is_empty()
            {
                if !usadas.contains(&nome) {
                    usadas.push(nome.clone());
                }
                saida[i - 1] = nome;
            }
        }
    }
    if saida.iter().all(String::is_empty) {
        return None;
    }
    for s in &mut saida {
        if s.is_empty() {
            *s = "Outros".into();
        }
    }
    Some(saida)
}

/// Quais itens da última lista o usuário pediu: números ("3 5 8", "3-6") ou uma matéria.
pub fn itens_pedidos(app: &App, pedido: &str) -> Vec<ItemLista> {
    let lista = ultima_lista(app);
    let mut nums: Vec<usize> = Vec::new();
    for parte in pedido.split(|c: char| c == ',' || c.is_whitespace()).filter(|s| !s.is_empty()) {
        if let Some((a, b)) = parte.split_once('-')
            && let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>())
        {
            nums.extend(a.min(b)..=a.max(b).min(a.min(b) + 30));
        } else if let Ok(n) = parte.parse::<usize>() {
            nums.push(n);
        }
    }
    if !nums.is_empty() {
        return nums.into_iter().filter_map(|n| lista.get(n.wrapping_sub(1)).cloned()).collect();
    }
    let alvo = sem_acento(&pedido.to_lowercase());
    if alvo.trim().is_empty() {
        return vec![];
    }
    lista.into_iter().filter(|i| sem_acento(&i.materia.to_lowercase()).contains(alvo.trim())).collect()
}

#[cfg(test)]
mod testes_material {
    #[test]
    fn honorarios_vai_para_etica_e_oab() {
        let v = |n: usize, m: &str| std::iter::repeat_n(m.to_string(), n);
        let entrada: Vec<String> = v(5, "ETICA E OAB").chain(v(3, "Honorarios_OAB")).chain(v(3, "Trabalho Escravo")).collect();
        let saida = super::juntar_materias(entrada);
        assert_eq!(saida.iter().filter(|m| *m == "ETICA E OAB").count(), 8);
        assert_eq!(saida.iter().filter(|m| *m == "Trabalho Escravo").count(), 3);
    }

    use super::quer_material;

    #[test]
    fn entende_pergunta_de_prazo() {
        use super::pergunta_de_prazo as p;
        assert_eq!(p("Você pode achar no grupo bacharel em direito todas as atividades para fazer ou entrar essa semana ?"), Some(7));
        assert_eq!(p("o que tenho para entregar hoje?"), Some(0));
        assert_eq!(p("tem prova amanhã no grupo da faculdade?"), Some(1));
        assert_eq!(p("o que tem para entregar no NPJ?"), Some(14));
        assert_eq!(p("quem mandou o PDF de ética?"), None);
        assert_eq!(p("o que falaram no grupo da família?"), None);
    }

    #[test]
    fn pontua_mensagens_de_prazo() {
        use super::pontos_de_prazo as p;
        assert!(p("P2 de Ética: entregar presencial quarta das 18h às 20:30") >= 6);
        assert!(p("Tem 2 para quarta feira") >= 1);
        assert!(p("enviar para angela.silva@faculdade.br até 02/12") >= 4);
        assert_eq!(p("bom dia pessoal"), 0);
        assert!(p("kkkkkk") < 2);
    }

    #[test]
    fn junta_materias_parecidas() {
        let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let r = super::juntar_materias(v(&["ETICA E OAB", "ETICA E OAB", "ETICA E OAB", "Estatuto OAB", "Honorarios_OAB", "NPJ", "Outros"]));
        assert_eq!(r, v(&["ETICA E OAB", "ETICA E OAB", "ETICA E OAB", "ETICA E OAB", "ETICA E OAB", "NPJ", "Outros"]));
    }

    #[test]
    fn reconhece_pedido_de_material() {
        assert!(quer_material("Mande aqui todo o material desse semestre dividido por matéria"));
        assert!(quer_material("quais PDFs mandaram no grupo?"));
        assert!(!quer_material("quem ficou de me mandar o orçamento?"));
        assert!(!quer_material("o que falaram de material?"));
    }
}
