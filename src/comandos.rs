//! Comandos digitados pelo usuário na conversa do assistente (consigo mesmo ou o grupo dele).

use crate::app::{AppRef, agora, data_curta};
use crate::whatsapp::ConexaoWa;
use crate::{notificacao, resumos};
use tracing::{info, warn};

fn ajuda(p: &str) -> String {
    format!(
        "🤖 *Recado — comandos*\n\
{p}ajuda — esta lista\n\
{p}status — situação do assistente\n\
{p}pendentes — o que estão esperando de você\n\
{p}feito N — marca a pendência N como concluída\n\
{p}agenda — lembretes e prazos dos próximos 7 dias ({p}agenda 30 para 30 dias)\n\
{p}adiar N 30 — adia o lembrete N por 30 min (ou 2h, 1d)\n\
{p}anotar LISTA: itens — guarda numa lista (ex.: {p}anotar compras: pão, leite)\n\
{p}notas — mostra suas listas ({p}notas compras) · {p}apagar nota N / {p}apagar lista compras\n\
{p}cancelar N — descarta a pendência N\n\
{p}hoje — resumo do dia até agora\n\
{p}resumo NOME — resumo de uma conversa (últimos 3 dias)\n\
{p}buscar PALAVRAS — procura em todas as conversas e datas\n\
{p}pergunta TEXTO — pergunte qualquer coisa (ex.: {p}pergunta quem ficou de me mandar o documento?)\n\
{p}material NOME — arquivos da conversa divididos por matéria (some \"semestre\" para só o semestre atual; \"enviar\" para eu mandar os arquivos)\n\
{p}arquivo N — eu mando aqui o arquivo N da lista (ou vários: {p}arquivo 3 5 8, ou uma matéria)\n\
{p}pausar / {p}retomar — para ou volta a ler as conversas\n\
{p}desativar — para de enviar mensagens aqui\n\n\
Dica: escrever {p} seguido de um pedido qualquer também funciona \
(ex.: {p}me lembra toda segunda às 8h de pagar a academia). Áudio seu aqui também vale como pedido."
    )
}

/// Executa um comando. Só é chamado para mensagens de MIM, na conversa do assistente.
pub async fn executar(app: AppRef, con: ConexaoWa, chat: String, texto: String) {
    let p = app.cfg.prefixo_comando.clone();
    let corpo = texto.trim_start().trim_start_matches(p.as_str()).trim().to_string();
    let (cmd, resto) = match corpo.split_once(char::is_whitespace) {
        Some((c, r)) => (c.to_lowercase(), r.trim().to_string()),
        None => (corpo.to_lowercase(), String::new()),
    };
    info!("Comando recebido: {cmd}");

    // Ativação: a própria mensagem prova qual é a conversa consigo mesmo.
    if cmd == "ativar" {
        if !app.eh_conversa_do_assistente(&con, &chat) {
            warn!("Ativação recusada: não é a conversa escolhida para o assistente");
            return;
        }
        let _ = app.banco.remover_estado("erro_ativacao");
        let _ = app.banco.definir_estado("chat_proprio", &chat);
        let _ = app.banco.definir_estado("envio_habilitado", "1");
        let msg = format!(
            "✅ Envio ativado! A partir de agora eu aviso aqui o que for importante.\n\
Só envio mensagens para ESTA conversa — nunca para outras pessoas.\n\n{}",
            ajuda(&p)
        );
        match notificacao::enviar(&app, &msg).await {
            Ok(()) => {
                let _ = app.banco.definir_estado("envio_validado_em", &agora().to_string());
                info!("Envio para a própria conversa validado");
            }
            Err(e) => {
                warn!("Teste de envio falhou: {e}");
                let _ = app.banco.definir_estado("erro_ativacao", &e.to_string());
                let _ = app.banco.remover_estado("envio_habilitado");
            }
        }
        return;
    }

    if !app.envio_habilitado() {
        // Sem ativação, não respondemos nada (nada é enviado).
        return;
    }

    // Resposta a um menu de opções ("2"): roda a opção escolhida.
    if let Some(n) = crate::menu::numero_escolhido(&corpo)
        && crate::menu::pendente(&app).is_some()
    {
        info!("Opção {n} escolhida no menu");
        let c = con.clone();
        let resposta = na_fila(&app, format!("opção {n} do menu"), move |a, e| match crate::menu::escolher(a, n) {
            Ok(Ok(pedido)) => atender_pedido(a, c, &pedido, e),
            Ok(Err(pronta)) | Err(pronta) => Ok(pronta),
        })
        .await;
        if let Err(e) = notificacao::enviar(&app, &resposta).await {
            warn!("Não foi possível responder ao comando: {e}");
        }
        return;
    }

    let resposta: String = match cmd.as_str() {
        "ajuda" | "help" | "comandos" | "" => ajuda(&p),
        "status" => status(&app),
        "pausar" => {
            app.definir_pausado(true);
            format!("⏸️ Pausado. Não vou ler nem guardar mensagens até você mandar {p}retomar.")
        }
        "retomar" => {
            app.definir_pausado(false);
            "▶️ Voltei a acompanhar as conversas.".into()
        }
        "desativar" => {
            let _ = notificacao::enviar(&app, &format!("🔕 Envio desativado. Para reativar, mande {p}ativar aqui.")).await;
            let _ = app.banco.remover_estado("envio_habilitado");
            return;
        }
        "pendentes" | "pendencias" | "pendências" | "lembretes" => {
            match resumos::texto_pendencias(&app, 30) {
                Ok(t) => format!("📌 *Pendências*\n{t}"),
                Err(e) => format!("Erro ao ler pendências: {e}"),
            }
        }
        "feito" | "concluido" | "concluído" | "ok" => mudar_item(&app, &resto, "concluido"),
        "cancelar" | "descartar" => mudar_item(&app, &resto, "cancelado"),
        "buscar" | "procurar" => buscar(&app, &resto),
        "agenda" | "semana" => crate::agenda::texto_agenda(&app, resto.trim().parse().unwrap_or(7)),
        "adiar" | "soneca" => {
            let mut partes = resto.split_whitespace();
            match (partes.next().and_then(|n| n.parse::<i64>().ok()), crate::agenda::ler_minutos(&partes.collect::<String>())) {
                (Some(id), Some(min)) => crate::agenda::adiar(&app, id, min),
                (Some(id), None) => crate::agenda::adiar(&app, id, 10),
                _ => format!("Diga o número e o tempo. Ex.: {p}adiar 12 30 (minutos) ou {p}adiar 12 2h"),
            }
        }
        "anotar" | "anota" | "nota" => {
            let (lista, itens) = resto.split_once(':').unwrap_or(("notas", resto.as_str()));
            crate::agenda::anotar(&app, lista, itens)
        }
        "notas" | "listas" | "lista" => crate::agenda::ver_notas(&app, &resto),
        "apagar" | "remover" if resto.to_lowercase().starts_with("nota") || resto.to_lowercase().starts_with("lista") => {
            let r = resto.to_lowercase();
            if r.starts_with("lista") {
                crate::agenda::apagar_notas(&app, "", r.trim_start_matches("lista").trim())
            } else {
                crate::agenda::apagar_notas(&app, &r, "")
            }
        }
        "hoje" => em_segundo_plano(&app, move |a| resumos::resumo_do_dia(a)).await,
        "resumo" | "resumir" => {
            if resto.is_empty() {
                format!("Diga de qual conversa. Ex.: {p}resumo Grupo da Faculdade")
            } else {
                em_segundo_plano(&app, move |a| resumos::resumo_conversa(a, &resto, 3)).await
            }
        }
        "material" | "materiais" | "arquivos" if pede_envio(&resto) => {
            let lista = em_segundo_plano(&app, move |a| resumos::material(a, &resto)).await;
            if resumos::ultima_lista(&app).is_empty() {
                lista
            } else {
                mandar_por_materia(&app, &con).await
            }
        }
        "material" | "materiais" | "arquivos" => em_segundo_plano(&app, move |a| resumos::material(a, &resto)).await,
        "arquivo" | "enviar" | "mandar" if !resto.is_empty() && !resumos::quer_material(&resto) => {
            mandar_arquivos(&app, &con, &resto).await
        }
        "pergunta" | "perguntar" => {
            if resto.is_empty() {
                format!("Escreva a pergunta. Ex.: {p}pergunta alguém pediu algo para mim hoje?")
            } else if let Some(m) = crate::menu::talvez_menu(&app, &resto) {
                m
            } else {
                assistente(&app, &con, resto).await
            }
        }
        _ => {
            // Pedido vago ("e o grupo NPJ?"): mostra opções numeradas em vez de adivinhar.
            if let Some(m) = crate::menu::talvez_menu(&app, &corpo) {
                m
            } else {
                // Qualquer outra coisa depois do prefixo é um pedido em linguagem normal:
                // o assistente escolhe as ações (buscar, listar material, enviar arquivos…).
                assistente(&app, &con, corpo.clone()).await
            }
        }
    };
    if let Err(e) = notificacao::enviar(&app, &resposta).await {
        warn!("Não foi possível responder ao comando: {e}");
    }
}

/// Pedido em linguagem normal: o agente escolhe as ações. Se demorar, avisa que está
/// trabalhando (e a resposta chega quando ficar pronta). Se o modelo não souber usar
/// ações, cai na resposta simples de antes.
/// Pedidos ao assistente em andamento (número de ordem), para dizer quem está na fila.
static EM_ANDAMENTO: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());
static PROXIMO: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
/// Um pedido por vez na IA: assim o tempo de espera na fila não conta como tempo de
/// trabalho (antes, 3 pedidos juntos estouravam o limite de 15 min da IA).
static FILA: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Há pedido seu sendo atendido? (a análise em segundo plano espera, para não disputar a IA)
pub fn pedido_em_andamento() -> bool {
    EM_ANDAMENTO.lock().map(|v| !v.is_empty()).unwrap_or(false)
}

async fn assistente(app: &AppRef, con: &ConexaoWa, pedido: String) -> String {
    let c = con.clone();
    na_fila(app, pedido.clone(), move |a, e| atender_pedido(a, c, &pedido, e)).await
}

/// O pedido em linguagem normal: o agente com ações; se o modelo não souber usar
/// ações, a resposta simples de antes.
fn atender_pedido(a: &AppRef, c: ConexaoWa, pedido: &str, e: &crate::agente::Etapa) -> anyhow::Result<String> {
    match crate::agente::atender(a, Some(c), pedido, Some(e)) {
        Ok(Some(t)) => Ok(t),
        Ok(None) if resumos::quer_material(pedido) => resumos::material(a, pedido),
        Ok(None) => resumos::responder_pergunta(a, pedido),
        Err(e) => Err(e),
    }
}

/// Roda um trabalho que usa a IA na fila (um de cada vez), com avisos de andamento.
async fn na_fila<F>(app: &AppRef, pedido: String, trabalho: F) -> String
where
    F: FnOnce(&AppRef, &crate::agente::Etapa) -> anyhow::Result<String> + Send + 'static,
{
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    let pronto = Arc::new(AtomicBool::new(false));
    let etapa: crate::agente::Etapa = Arc::new(Mutex::new("começando".into()));
    let ordem = PROXIMO.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut v) = EM_ANDAMENTO.lock() {
        v.push(ordem);
    }
    // Andamento: primeiro aviso em 25 s e depois um a cada minuto, até terminar.
    {
        let (app, pronto, etapa) = (app.clone(), pronto.clone(), etapa.clone());
        let resumo: String = pedido.chars().take(60).collect();
        let resumo = if pedido.chars().count() > 60 { format!("{resumo}…") } else { resumo };
        tokio::spawn(async move {
            let inicio = std::time::Instant::now();
            let mut espera = 25;
            let mut avisou_fila = false;
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(espera)).await;
                espera = 60;
                if pronto.load(Ordering::Relaxed) {
                    break;
                }
                let agora = etapa.lock().map(|e| e.clone()).unwrap_or_default();
                let na_fila = agora.starts_with("esperando o pedido anterior");
                if na_fila && avisou_fila {
                    continue; // na fila: um aviso só basta (quem avisa a cada minuto é o pedido em andamento)
                }
                avisou_fila |= na_fila;
                let na_frente = EM_ANDAMENTO.lock().map(|v| v.iter().filter(|o| **o < ordem).count()).unwrap_or(0);
                let min = inicio.elapsed().as_secs() / 60;
                let tempo = if min == 0 { "menos de 1 min".to_string() } else { format!("{min} min") };
                let mut txt = format!("⏳ *Andamento* ({tempo}) — \"{resumo}\"\nAgora: {agora}.");
                if na_frente > 0 {
                    txt.push_str(&format!(
                        "\nTem {na_frente} pedido(s) seu(s) na frente: a IA faz uma coisa de cada vez, então este espera a vez dele."
                    ));
                }
                if min >= 15 {
                    txt.push_str("\nEstá demorando mais que o normal, mas continuo nele.");
                }
                let _ = notificacao::enviar(&app, &txt).await;
            }
        });
    }
    if let Ok(mut e) = etapa.lock() {
        *e = "esperando o pedido anterior terminar (a IA atende um de cada vez)".into();
    }
    let _vez = FILA.lock().await;
    let (a, e, pedido_copia) = (app.clone(), etapa.clone(), pedido.clone());
    let r = tokio::task::spawn_blocking(move || trabalho(&a, &e)).await;
    pronto.store(true, Ordering::Relaxed);
    if let Ok(mut v) = EM_ANDAMENTO.lock() {
        v.retain(|o| *o != ordem);
    }
    let resposta = match r {
        // Última trava: nada que imite dados internos ("<resultado>", JSON de mensagens) é enviado.
        Ok(Ok(t)) if crate::agente::parece_inventado(&t) => {
            warn!("Resposta com dados inventados descartada");
            "❌ Não consegui uma resposta confiável para isso (a IA tentou responder sem consultar as conversas, \
e eu descartei). Tente perguntar de outro jeito, citando a conversa ou palavras que devem aparecer.".to_string()
        }
        Ok(Ok(t)) => return t,
        Ok(Err(e)) if e.to_string().to_lowercase().contains("timeout") || e.to_string().to_lowercase().contains("timed out") => {
            "❌ Não consegui concluir: a IA deste computador demorou mais de 15 minutos nesse passo. Tente de novo (pode pedir \"tenta de novo\") ou peça uma parte menor.".to_string()
        }
        Ok(Err(e)) => format!("❌ Não consegui concluir: {e}"),
        Err(_) => "❌ Não consegui concluir (tarefa interrompida).".into(),
    };
    // Guarda também o pedido que falhou, para "tenta de novo" funcionar.
    resumos::lembrar(app, &pedido_copia, &resposta, Vec::new());
    resposta
}

/// Manda de volta, só para o usuário, os arquivos pedidos da última lista de !material.
pub(crate) async fn mandar_arquivos(app: &AppRef, con: &ConexaoWa, pedido: &str) -> String {
    let p = &app.cfg.prefixo_comando;
    let itens = resumos::itens_pedidos(app, pedido);
    if itens.is_empty() {
        return format!("Não achei esses arquivos na última lista. Mande {p}material NOME-DA-CONVERSA e use os números dela.");
    }
    if itens.len() > 15 {
        return format!("São {} arquivos; mande no máximo 15 de uma vez (ex.: {p}arquivo 1-15).", itens.len());
    }
    let _ = notificacao::enviar(app, &format!("📎 Mandando {} arquivo(s)…", itens.len())).await;
    let mut falhas = Vec::new();
    let mut ok = 0;
    for it in &itens {
        pedir_dados(app, con, &it.chat, &it.id).await;
    }
    let prontos = preparar_todos(app, con, &itens).await;
    for (it, r) in itens.iter().zip(prontos) {
        match r {
            Ok(proto) => match notificacao::enviar_documento(app, &proto).await {
                Ok(()) => ok += 1,
                Err(e) => falhas.push(format!("{} — {e}", it.nome)),
            },
            Err(e) => falhas.push(format!("{} — {e}", it.nome)),
        }
    }
    let mut r = format!("✅ {ok} de {} arquivo(s) enviados.", itens.len());
    if !falhas.is_empty() {
        r.push_str(&format!("\nNão consegui:\n{}", falhas.join("\n")));
    }
    r
}

/// Manda TODOS os arquivos da última lista de material, separados por matéria:
/// uma mensagem com o nome da matéria e, logo depois, os arquivos dela. Matérias
/// primeiro; "Avisos e documentos" e "Outros" no fim. Só para o usuário.
pub(crate) async fn mandar_por_materia(app: &AppRef, con: &ConexaoWa) -> String {
    let p = &app.cfg.prefixo_comando;
    let lista = resumos::ultima_lista(app);
    if lista.is_empty() {
        return format!("Não há lista de material. Peça, por exemplo: {p}material Grupo da Faculdade semestre");
    }
    // Agrupa mantendo a ordem da lista.
    let mut grupos: Vec<(String, Vec<resumos::ItemLista>)> = Vec::new();
    for it in lista {
        match grupos.iter_mut().find(|(m, _)| *m == it.materia) {
            Some((_, v)) => v.push(it),
            None => grupos.push((it.materia.clone(), vec![it])),
        }
    }
    let fim = |m: &str| m.starts_with("Avisos") || m.starts_with("Outros");
    grupos.sort_by_key(|(m, _)| fim(m));
    // Dentro de cada matéria, do mais antigo para o mais novo.
    for (_, v) in &mut grupos {
        v.sort_by_key(|it| it.data);
    }
    let total: usize = grupos.iter().map(|(_, v)| v.len()).sum();
    // Arquivos antigos sem os dados guardados: pede todos ao celular de uma vez.
    for (_, v) in &grupos {
        for it in v {
            pedir_dados(app, con, &it.chat, &it.id).await;
        }
    }
    let _ = notificacao::enviar(
        app,
        &format!("📚 Mandando {total} arquivos em {} matérias. Cada matéria vem com o nome antes dos arquivos.", grupos.len()),
    )
    .await;
    let (mut ok, mut falhas) = (0, Vec::new());
    let mut ultimo_contexto = String::new();
    for (materia, itens) in &grupos {
        let prontos = preparar_todos(app, con, itens).await;
        let disponiveis = prontos.iter().filter(|r| r.is_ok()).count();
        let _ = notificacao::enviar(
            app,
            &format!("📚 *{materia}* — {disponiveis} de {} arquivo(s)", itens.len()),
        )
        .await;
        for (it, r) in itens.iter().zip(prontos) {
            match r {
                Ok(proto) => {
                    // A mensagem que veio com o arquivo vai antes dele.
                    // (a mesma mensagem para vários arquivos seguidos vai uma vez só)
                    if !it.contexto.trim().is_empty() && it.contexto.trim() != ultimo_contexto {
                        ultimo_contexto = it.contexto.trim().to_string();
                        let data = crate::app::data_curta(it.data);
                        let data = data.split(' ').next().unwrap_or("");
                        let _ = notificacao::enviar(app, &format!("💬 {data} — {}", it.contexto.trim())).await;
                    }
                    match notificacao::enviar_documento(app, &proto).await {
                        Ok(()) => ok += 1,
                        Err(e) => falhas.push(format!("{} — {e}", it.nome)),
                    }
                }
                Err(e) => falhas.push(format!("{} — {e}", it.nome)),
            }
        }
    }
    let mut r = format!("✅ Pronto: {ok} de {total} arquivos enviados.");
    // No registro só vão os motivos (sem nomes de arquivo), para entender as falhas.
    let mut motivos: std::collections::BTreeMap<&str, usize> = Default::default();
    for f in &falhas {
        *motivos.entry(f.rsplit(" — ").next().unwrap_or("?")).or_default() += 1;
    }
    info!("Material por matéria: {ok} de {total} enviados; falhas por motivo: {motivos:?}");
    if !falhas.is_empty() {
        r.push_str(&format!("\nNão consegui {}:\n{}", falhas.len(), falhas.join("\n")));
    }
    r
}

/// Deixa cada arquivo pronto para reenviar, 6 de cada vez: espera os dados chegarem do
/// celular (com uma segunda tentativa), confere se o arquivo ainda existe no servidor e,
/// se expirou, pede que seja enviado de novo. Resultado na mesma ordem dos itens.
async fn preparar_todos(app: &AppRef, con: &ConexaoWa, itens: &[resumos::ItemLista]) -> Vec<Result<Vec<u8>, String>> {
    let mut saida: Vec<Option<Result<Vec<u8>, String>>> = vec![None; itens.len()];
    for (bloco, parte) in itens.chunks(6).enumerate() {
        let mut tarefas = tokio::task::JoinSet::new();
        for (i, it) in parte.iter().enumerate() {
            let (app, con, it) = (app.clone(), con.clone(), it.clone());
            tarefas.spawn(async move { (bloco * 6 + i, preparar_um(&app, &con, &it).await) });
        }
        while let Some(Ok((i, r))) = tarefas.join_next().await {
            saida[i] = Some(r);
        }
    }
    saida.into_iter().map(|r| r.unwrap_or_else(|| Err("tarefa interrompida".into()))).collect()
}

async fn preparar_um(app: &AppRef, con: &ConexaoWa, it: &resumos::ItemLista) -> Result<Vec<u8>, String> {
    let proto = match esperar_dados(app, &it.chat, &it.id, 20).await {
        Some(p) => p,
        None => {
            // Segunda tentativa: pede de novo ao celular e espera mais.
            pedir_dados(app, con, &it.chat, &it.id).await;
            esperar_dados(app, &it.chat, &it.id, 30)
                .await
                .ok_or("o celular não mandou os dados do arquivo (está ligado e com internet?)")?
        }
    };
    let (remetente, de_mim): (String, bool) = app
        .banco
        .conexao()
        .query_row("SELECT remetente, de_mim FROM mensagens WHERE chat=?1 AND id=?2", [&it.chat, &it.id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap_or_default();
    let pronto = con
        .preparar_documento(&it.chat, &it.id, &remetente, de_mim, &proto)
        .await
        .map_err(|e| e.to_string())?;
    if pronto != proto {
        let _ = app.banco.guardar_midia(&it.chat, &it.id, &pronto);
    }
    Ok(pronto)
}

/// Arquivos guardados antes desta versão não têm os dados para reenviar: pede ao
/// celular a mensagem de novo (como ao buscar mensagens antigas), sem esperar.
pub(crate) async fn pedir_dados(app: &AppRef, con: &ConexaoWa, chat: &str, id: &str) {
    if app.banco.midia(chat, id).is_some() {
        return;
    }
    let Ok(data) = app
        .banco
        .conexao()
        .query_row("SELECT data FROM mensagens WHERE chat=?1 AND id=?2", [chat, id], |r| r.get::<_, i64>(0))
    else {
        return;
    };
    if let Some((ancora, de_mim, quando)) = app.banco.mensagem_depois(chat, data, id) {
        let _ = con.pedir_mensagens_antigas(chat, &ancora, de_mim, quando, 5).await;
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
}

/// Espera os dados do arquivo chegarem (até `segundos`).
pub(crate) async fn esperar_dados(app: &AppRef, chat: &str, id: &str, segundos: u64) -> Option<Vec<u8>> {
    for _ in 0..=segundos / 2 {
        if let Some(p) = app.banco.midia(chat, id) {
            return Some(p);
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    app.banco.midia(chat, id)
}

/// "!material Grupo semestre enviar" / "mandar": além de listar, manda os arquivos.
fn pede_envio(t: &str) -> bool {
    let t = crate::banco::sem_acento(&t.to_lowercase());
    ["envia", "enviar", "mande", "manda", "mandar"].iter().any(|p| t.split_whitespace().any(|w| w == *p))
}

async fn em_segundo_plano<F>(app: &AppRef, f: F) -> String
where
    F: FnOnce(&crate::app::App) -> anyhow::Result<String> + Send + 'static,
{
    let a = app.clone();
    match tokio::task::spawn_blocking(move || f(&a)).await {
        Ok(Ok(t)) => t,
        Ok(Err(e)) => format!("Não consegui concluir: {e}"),
        Err(_) => "Não consegui concluir (tarefa interrompida).".into(),
    }
}

fn status(app: &AppRef) -> String {
    let c = app.banco.contadores();
    let e = app.ler_estado();
    format!(
        "📊 *Status*\n\
Conexão: {}\n\
Leitura: {}\n\
IA local: {}\n\
Conversas: {} ({} monitoradas)\n\
Mensagens guardadas: {}\n\
Áudios transcritos: {} (na fila: {})\n\
Painel: http://127.0.0.1:{}",
        if e.conectado { "conectado ✅" } else { "desconectado ❌" },
        if app.pausado() { "pausada ⏸️" } else { "ativa ▶️" },
        if app.ia_ok() { "funcionando ✅" } else { "indisponível ❌" },
        c.conversas, c.monitoradas, c.mensagens, c.audios_transcritos, c.audios_pendentes,
        app.cfg.porta_painel
    )
}

pub(crate) fn mudar_item(app: &AppRef, resto: &str, estado: &str) -> String {
    let ids: Vec<i64> = resto
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|s| s.parse().ok())
        .collect();
    if ids.is_empty() {
        return format!("Diga o número. Ex.: {}feito 12", app.cfg.prefixo_comando);
    }
    let c = app.banco.conexao();
    let mut ok = Vec::new();
    for id in ids {
        if c.execute("UPDATE itens SET estado=?2 WHERE id=?1 AND estado='pendente'", rusqlite::params![id, estado])
            .unwrap_or(0) > 0
        {
            ok.push(id.to_string());
        }
    }
    if ok.is_empty() {
        "Não achei pendência aberta com esse número.".into()
    } else if estado == "concluido" {
        format!("✅ Concluído: {}", ok.join(", "))
    } else {
        format!("🗑️ Descartado: {}", ok.join(", "))
    }
}

fn buscar(app: &AppRef, termos: &str) -> String {
    if termos.is_empty() {
        return format!("Diga o que procurar. Ex.: {}buscar orçamento", app.cfg.prefixo_comando);
    }
    match app.banco.buscar(termos, 12) {
        Ok(v) if v.is_empty() => format!("🔎 Nada encontrado para \"{termos}\"."),
        Ok(v) => {
            let mut s = format!("🔎 *Resultados para \"{termos}\"*\n");
            for m in v {
                let t: String = m.texto.unwrap_or_default().chars().take(160).collect();
                let quem = if m.de_mim { "Eu".to_string() } else { m.nome_remetente };
                s.push_str(&format!("\n• {} — {} — {quem}: {t}", m.nome_chat, data_curta(m.data)));
            }
            s
        }
        Err(e) => format!("Erro na busca: {e}"),
    }
}
