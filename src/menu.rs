//! Menu de opções para pedidos vagos ("e o grupo NPJ?", "o que tem de novo?").
//!
//! Em vez de a IA adivinhar o que o usuário quis, o assistente mostra opções numeradas
//! e o usuário responde só com o número. Cada opção roda um caminho fixo do app
//! (prazos, resumo, arquivos, busca), sem a IA escolher nada.

use crate::app::{App, agora};
use crate::banco::{Conversa, sem_acento, termos_importantes};
use crate::resumos;
use serde::{Deserialize, Serialize};

/// Por quanto tempo o menu vale (depois disso, um número sozinho não é resposta a ele).
const VALIDADE: i64 = 30 * 60;

/// Palavras que não dizem O QUE o usuário quer ("o que tem de novo no grupo?").
const VAGAS: &[&str] = &[
    "novidade", "novo", "nova", "coisa", "algo", "tudo", "importante", "ver", "olhar", "olha", "tem", "falaram", "falou",
    "falando", "aconteceu", "acontecendo", "rolando", "ajuda", "ajudar", "sobre", "ai", "la", "agora", "grupo", "conversa",
    "mensagem", "mensagen", "saber", "quero", "queria", "pode", "consegue", "voce", "me", "mim", "ola", "oi", "bom", "boa",
    "dia", "tarde", "noite", "hoje", "ultima", "ultimo", "recente", "chat", "contato", "pessoal",
];

/// Pedidos que já dizem claramente o que fazer: vão direto, sem menu.
const CLAROS: &[&str] = &[
    "lembr", "anot", "lista", "agenda", "pendenc", "pendent", "resum", "busc", "procur", "pesquis", "material", "arquivo",
    "pdf", "document", "mand", "envi", "adia", "apag", "conclu", "feito", "prazo", "entreg", "prova", "atividade",
    "trabalho", "quem", "quando", "onde", "qual", "quanto",
];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Opcao {
    Prazos,
    Resumo,
    Arquivos,
    ResumoDoDia,
    Pendencias,
    Agenda,
    DoMeuJeito,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Menu {
    pub pedido: String,
    pub chat: Option<String>,
    pub nome: String,
    pub opcoes: Vec<Opcao>,
    pub data: i64,
}

/// Palavras do pedido que dizem o assunto (sem as do nome da conversa nem as vagas).
fn assunto(pedido: &str, conversa: Option<&Conversa>) -> Vec<String> {
    let nome: Vec<String> = conversa.map(|c| termos_importantes(&sem_acento(&c.nome.to_lowercase()))).unwrap_or_default();
    termos_importantes(&sem_acento(&pedido.to_lowercase()))
        .into_iter()
        .filter(|t| !nome.contains(t) && !VAGAS.contains(&t.as_str()))
        .collect()
}

/// O pedido é vago? (`conversa` = conversa citada pelo nome, se houver)
pub fn eh_vago(pedido: &str, conversa: Option<&Conversa>) -> bool {
    let t = sem_acento(&pedido.to_lowercase());
    if CLAROS.iter().any(|c| t.contains(c)) || resumos::pergunta_de_prazo(pedido).is_some() {
        return false;
    }
    let resto = assunto(pedido, conversa);
    match conversa {
        // Citou a conversa mas não disse o que quer dela.
        Some(_) => resto.is_empty(),
        // Nem conversa nem assunto: "o que tem de novo?", "e aí?".
        None => resto.is_empty() && t.split_whitespace().count() <= 8,
    }
}

/// Monta o menu (e guarda como pendente). `None` = o pedido não é vago.
pub fn talvez_menu(app: &App, pedido: &str) -> Option<String> {
    let conversa = crate::agente::nome_exato_no_texto(app, pedido);
    if !eh_vago(pedido, conversa.as_ref()) {
        return None;
    }
    let opcoes = match &conversa {
        Some(_) => vec![Opcao::Prazos, Opcao::Resumo, Opcao::Arquivos, Opcao::DoMeuJeito],
        None => vec![Opcao::ResumoDoDia, Opcao::Pendencias, Opcao::Agenda, Opcao::DoMeuJeito],
    };
    let menu = Menu {
        pedido: pedido.to_string(),
        chat: conversa.as_ref().map(|c| c.jid.clone()),
        nome: conversa.as_ref().map(|c| c.nome.clone()).unwrap_or_default(),
        opcoes,
        data: agora(),
    };
    let txt = texto(&menu);
    if let Ok(s) = serde_json::to_string(&menu) {
        let _ = app.banco.definir_estado("menu_pendente", &s);
    }
    Some(txt)
}

fn rotulo(o: &Opcao, nome: &str) -> String {
    match o {
        Opcao::Prazos => format!("🗓️ Provas, trabalhos e entregas desta semana em *{nome}*"),
        Opcao::Resumo => format!("📝 Resumo do que falaram em *{nome}* nos últimos 3 dias"),
        Opcao::Arquivos => format!("📚 Arquivos de *{nome}* deste semestre, por matéria"),
        Opcao::ResumoDoDia => "📋 Resumo de hoje (todas as conversas que leio)".into(),
        Opcao::Pendencias => "📌 O que estão esperando de você (pendências)".into(),
        Opcao::Agenda => "🗓️ Seus lembretes e prazos dos próximos 7 dias".into(),
        Opcao::DoMeuJeito => "💬 Responder do jeito que você perguntou (a IA tenta)".into(),
    }
}

pub fn texto(m: &Menu) -> String {
    let nums = ["1️⃣", "2️⃣", "3️⃣", "4️⃣", "5️⃣", "6️⃣"];
    let mut s = String::from("🤔 Não tenho certeza do que você quer. Escolha uma opção:\n\n");
    for (i, o) in m.opcoes.iter().enumerate() {
        s.push_str(&format!("{} {}\n", nums.get(i).unwrap_or(&"•"), rotulo(o, &m.nome)));
    }
    s.push_str("\nResponda só com o número (ex.: 1). Ou escreva o pedido com mais detalhes, ex.: \"!quem mandou o PDF de ética no grupo NPJ?\"");
    s
}

/// Menu ainda válido (dos últimos 30 minutos).
pub fn pendente(app: &App) -> Option<Menu> {
    let m: Menu = serde_json::from_str(&app.banco.estado("menu_pendente")?).ok()?;
    (agora() - m.data < VALIDADE).then_some(m)
}

/// "2", "2️⃣", "opção 2" → 2.
pub fn numero_escolhido(texto: &str) -> Option<usize> {
    let t = texto.trim().trim_start_matches(|c: char| !c.is_ascii_digit());
    let digitos: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    let resto = t[digitos.len()..].trim_matches(|c: char| !c.is_alphanumeric());
    if digitos.is_empty() || digitos.len() > 2 || !resto.is_empty() {
        return None;
    }
    let antes = texto.trim().split(|c: char| c.is_ascii_digit()).next().unwrap_or("");
    let antes = sem_acento(&antes.to_lowercase());
    let antes = antes.trim().trim_start_matches('!').trim();
    if !(antes.is_empty() || antes.starts_with("op") || antes == "numero" || antes == "n") {
        return None;
    }
    digitos.parse().ok()
}

/// O que fazer com a escolha. `Err(texto)` = resposta pronta; `Ok(pedido)` = mandar o
/// pedido original para o assistente normal (opção "do meu jeito").
pub fn escolher(app: &App, n: usize) -> Result<Result<String, String>, String> {
    let Some(m) = pendente(app) else {
        return Err("Esse menu já expirou (vale 30 minutos). Faça o pedido de novo.".into());
    };
    let Some(op) = n.checked_sub(1).and_then(|i| m.opcoes.get(i)).cloned() else {
        return Err(format!("Escolha um número de 1 a {}.", m.opcoes.len()));
    };
    let _ = app.banco.remover_estado("menu_pendente");
    let conversa = m.chat.as_ref().and_then(|jid| {
        app.banco.listar_conversas("").ok()?.into_iter().find(|c| &c.jid == jid)
    });
    let erro = |e: anyhow::Error| format!("Não consegui: {e}");
    let r = match (op, conversa) {
        (Opcao::DoMeuJeito, _) => return Ok(Ok(m.pedido)),
        (Opcao::Prazos, Some(c)) => resumos::prazos_das_conversas(app, &[c], "provas e entregas desta semana", 7)
            .map(|r| r.unwrap_or_else(|| "Não achei nada.".into()))
            .unwrap_or_else(erro),
        (Opcao::Resumo, Some(c)) => resumos::resumo_conversa(app, &c.nome, 3).unwrap_or_else(erro),
        (Opcao::Arquivos, Some(c)) => {
            resumos::material_da_conversa(app, &c, resumos::periodo_do_pedido("semestre"), &m.pedido).unwrap_or_else(erro)
        }
        (Opcao::ResumoDoDia, _) => resumos::resumo_do_dia(app).unwrap_or_else(erro),
        (Opcao::Pendencias, _) => resumos::texto_pendencias(app, 30).map(|t| format!("📌 *Pendências*\n{t}")).unwrap_or_else(erro),
        (Opcao::Agenda, _) => crate::agenda::texto_agenda(app, 7),
        (_, None) => "Não achei mais a conversa desse menu. Faça o pedido de novo.".into(),
    };
    Ok(Err(r))
}

#[cfg(test)]
mod testes {
    use super::*;

    fn conv(nome: &str) -> Conversa {
        Conversa { nome: nome.into(), ..Default::default() }
    }

    #[test]
    fn percebe_pedido_vago() {
        let npj = conv("NPJ");
        assert!(eh_vago("e o grupo NPJ?", Some(&npj)));
        assert!(eh_vago("o que tem de novo no NPJ", Some(&npj)));
        assert!(eh_vago("o que tem de novo?", None));
        assert!(!eh_vago("quem mandou o PDF de ética no NPJ?", Some(&npj)));
        assert!(!eh_vago("tem prova essa semana no NPJ?", Some(&npj)));
        assert!(!eh_vago("me lembra amanhã às 8h de pagar a conta", None));
        assert!(!eh_vago("o professor falou da audiência de conciliação?", Some(&npj)));
    }

    #[test]
    fn le_o_numero_escolhido() {
        assert_eq!(numero_escolhido("2"), Some(2));
        assert_eq!(numero_escolhido(" 3 "), Some(3));
        assert_eq!(numero_escolhido("!1"), Some(1));
        assert_eq!(numero_escolhido("2️⃣"), Some(2));
        assert_eq!(numero_escolhido("opção 4"), Some(4));
        assert_eq!(numero_escolhido("2 pães"), None);
        assert_eq!(numero_escolhido("às 3"), None);
        assert_eq!(numero_escolhido("ok"), None);
    }
}
