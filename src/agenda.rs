//! Agenda pessoal: lembretes (que podem se repetir e ser adiados), a agenda dos
//! próximos dias e notas/listas ("lista de compras", "ideias"…).
//! Tudo fica só no banco local e só é mostrado ao próprio usuário.

use crate::app::{App, agora, data_curta};
use chrono::{Datelike, Duration, Local, TimeZone, Weekday};

/// Jeitos de repetir um lembrete.
pub const REPETICOES: &[&str] = &["nao", "diario", "dias_uteis", "semanal", "mensal"];

/// Nome amigável da repetição.
pub fn nome_repeticao(r: &str) -> &'static str {
    match r {
        "diario" => "todo dia",
        "dias_uteis" => "de segunda a sexta",
        "semanal" => "toda semana",
        "mensal" => "todo mês",
        _ => "",
    }
}

/// Próxima vez de um lembrete que se repete, sempre depois de `depois_de`.
pub fn proxima(prazo: i64, repetir: &str, depois_de: i64) -> Option<i64> {
    if !REPETICOES.contains(&repetir) || repetir == "nao" {
        return None;
    }
    let mut d = Local.timestamp_opt(prazo, 0).single()?;
    for _ in 0..5000 {
        d = match repetir {
            "diario" => d + Duration::days(1),
            "semanal" => d + Duration::days(7),
            "mensal" => d.checked_add_months(chrono::Months::new(1))?,
            "dias_uteis" => {
                let mut x = d + Duration::days(1);
                while matches!(x.weekday(), Weekday::Sat | Weekday::Sun) {
                    x += Duration::days(1);
                }
                x
            }
            _ => return None,
        };
        if d.timestamp() > depois_de {
            return Some(d.timestamp());
        }
    }
    None
}

/// Corrige a data e a repetição pelo que está escrito no pedido: "toda segunda" →
/// semanal, na próxima segunda; "sexta às 14h" → a próxima sexta; "todo dia",
/// "de segunda a sexta", "todo mês". A hora continua a que a IA entendeu.
pub fn corrigir_pelo_pedido(pedido: &str, quando: i64, repetir: &str) -> (i64, String) {
    let t = format!(" {} ", crate::banco::sem_acento(&pedido.to_lowercase()).replace(['-', ',', '.'], " "));
    let tem = |p: &str| t.contains(p);
    let mut repetir = repetir.to_string();
    if tem("segunda a sexta") || tem("dias uteis") || tem("dia util") {
        repetir = "dias_uteis".into();
    } else if tem(" todo dia ") || tem("todos os dias") || tem(" diariamente ") {
        repetir = "diario".into();
    } else if tem(" todo mes ") || tem("todos os meses") || tem(" mensalmente ") {
        repetir = "mensal".into();
    }
    let dias = [("segunda", Weekday::Mon), ("terca", Weekday::Tue), ("quarta", Weekday::Wed), ("quinta", Weekday::Thu),
        ("sexta", Weekday::Fri), ("sabado", Weekday::Sat), ("domingo", Weekday::Sun)];
    let citados: Vec<Weekday> = dias.iter().filter(|(n, _)| t.contains(&format!(" {n} ")) || t.contains(&format!(" {n}s ")) || t.contains(&format!(" {n} feira"))).map(|(_, d)| *d).collect();
    let toda_semana = dias.iter().any(|(n, _)| {
        ["toda ", "todas as ", "todo ", "todos os "].iter().any(|t| tem(&format!("{t}{n}")))
    });
    if toda_semana && !tem("a sexta") {
        repetir = "semanal".into();
    }
    if repetir == "dias_uteis" || citados.len() != 1 {
        return (quando, repetir);
    }
    let alvo = citados[0];
    let Some(d) = Local.timestamp_opt(quando, 0).single() else { return (quando, repetir) };
    if d.weekday() == alvo && quando > agora() {
        return (quando, repetir);
    }
    // Próximo dia com esse nome, a partir de hoje, na hora que a IA entendeu.
    let hoje = Local::now();
    let mut x = hoje.date_naive().and_time(d.time());
    for _ in 0..8 {
        if x.weekday() == alvo {
            if let Some(v) = Local.from_local_datetime(&x).single().map(|v| v.timestamp()).filter(|v| *v > agora()) {
                return (v, repetir);
            }
        }
        x += Duration::days(1);
    }
    (quando, repetir)
}

/// "segunda 16/11 às 08:00"
pub fn quando_amigavel(t: i64) -> String {
    let nomes = ["segunda", "terça", "quarta", "quinta", "sexta", "sábado", "domingo"];
    Local
        .timestamp_opt(t, 0)
        .single()
        .map(|d| format!("{} {} às {}", nomes[d.weekday().num_days_from_monday() as usize], d.format("%d/%m"), d.format("%H:%M")))
        .unwrap_or_else(|| data_curta(t))
}

/// Cria um lembrete pessoal.
pub fn criar_lembrete(app: &App, desc: &str, quando: i64, repetir: &str) -> String {
    let desc: String = desc.trim().chars().take(300).collect();
    if desc.is_empty() {
        return "Falta a descrição do lembrete.".into();
    }
    let repetir = if REPETICOES.contains(&repetir) { repetir } else { "nao" };
    if quando <= agora() && repetir == "nao" {
        return "Essa data já passou.".into();
    }
    // Lembrete que se repete com a primeira data no passado: começa na próxima.
    let quando = if quando <= agora() { proxima(quando, repetir, agora()).unwrap_or(quando) } else { quando };
    let ja_existe: Option<i64> = app
        .banco
        .conexao()
        .query_row(
            "SELECT id FROM itens WHERE tipo='lembrete' AND estado='pendente' AND lower(descricao)=lower(?1) AND COALESCE(repetir,'nao')=?2 AND (repetir IS NOT NULL AND repetir<>'nao' OR prazo=?3)",
            rusqlite::params![desc, repetir, quando],
            |r| r.get(0),
        )
        .ok();
    if let Some(id) = ja_existe {
        return format!("⏰ Esse lembrete já existe: [{id}] {desc}. Não criei outro igual.");
    }
    let chat = app.banco.estado("chat_proprio").unwrap_or_else(|| "eu".into());
    let r = app.banco.conexao().execute(
        "INSERT INTO itens(tipo,descricao,prazo_texto,prazo,importancia,chat,criado,repetir)
         VALUES('lembrete',?1,?2,?3,'media',?4,?5,?6)",
        rusqlite::params![desc, data_curta(quando), quando, chat, agora(), repetir],
    );
    match r {
        Ok(_) => {
            let rep = nome_repeticao(repetir);
            if rep.is_empty() {
                format!("⏰ Lembrete criado para {}: {desc}", quando_amigavel(quando))
            } else {
                format!("⏰ Lembrete criado ({rep}), a partir de {}: {desc}", quando_amigavel(quando))
            }
        }
        Err(e) => format!("erro: {e}"),
    }
}

/// Adia um lembrete (ou pendência) por alguns minutos a partir de agora.
pub fn adiar(app: &App, id: i64, minutos: i64) -> String {
    let minutos = minutos.clamp(1, 60 * 24 * 30);
    let quando = agora() + minutos * 60;
    let n = app
        .banco
        .conexao()
        .execute(
            "UPDATE itens SET prazo=?2, prazo_texto=?3, lembrado=0, estado='pendente'
             WHERE id=?1 AND (estado='pendente' OR (tipo='lembrete' AND estado='concluido'))",
            rusqlite::params![id, quando, data_curta(quando)],
        )
        .unwrap_or(0);
    if n == 0 {
        format!("Não achei o lembrete {id}.")
    } else {
        format!("😴 Adiado: [{id}] vou lembrar de novo em {} ({}).", duracao(minutos), data_curta(quando))
    }
}

/// "30" → 30 min; "2h" → 120; "1d" → 1440; "1h30" → 90.
pub fn ler_minutos(t: &str) -> Option<i64> {
    let t = t.trim().to_lowercase().replace(' ', "");
    if t.is_empty() {
        return None;
    }
    let mut total = 0i64;
    let mut num = String::new();
    let mut achou = false;
    for c in t.chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let n: i64 = num.parse().ok()?;
        num.clear();
        match c {
            'd' => total += n * 1440,
            'h' => {
                total += n * 60;
                achou = true;
                continue;
            }
            'm' => total += n,
            _ => break,
        }
        // ignora o resto da palavra ("min", "minutos", "dias")
        achou = true;
        break;
    }
    if !num.is_empty() {
        let n: i64 = num.parse().ok()?;
        total += n; // "1h30" ou só "30"
        achou = true;
    }
    (achou && total > 0).then_some(total)
}

fn duracao(min: i64) -> String {
    match min {
        m if m % 1440 == 0 => format!("{} dia(s)", m / 1440),
        m if m >= 60 && m % 60 == 0 => format!("{} h", m / 60),
        m if m >= 60 => format!("{} h {} min", m / 60, m % 60),
        m => format!("{m} min"),
    }
}

/// Lembretes e pendências com data nos próximos `dias` dias (e os atrasados).
pub fn texto_agenda(app: &App, dias: i64) -> String {
    let dias = dias.clamp(1, 60);
    let ate = agora() + dias * 86400;
    let linhas: Vec<(i64, String, String, i64, Option<String>)> = {
        let c = app.banco.conexao();
        let Ok(mut st) = c.prepare(
            "SELECT id, tipo, descricao, prazo, repetir FROM itens
             WHERE estado='pendente' AND prazo IS NOT NULL AND prazo <= ?1
             ORDER BY prazo LIMIT 60",
        ) else {
            return "Não consegui ler a agenda.".into();
        };
        st.query_map([ate], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .map(|it| it.filter_map(Result::ok).collect())
            .unwrap_or_default()
    };
    if linhas.is_empty() {
        return format!("📅 Nada marcado para os próximos {dias} dia(s).");
    }
    let mut s = format!("📅 *Agenda — próximos {dias} dia(s)*\n");
    let mut dia_atual = String::new();
    for (id, tipo, desc, prazo, rep) in linhas {
        let d = Local.timestamp_opt(prazo, 0).single();
        let dia = if prazo < agora() {
            "Atrasados".to_string()
        } else {
            d.map(|d| {
                let nomes = ["seg", "ter", "qua", "qui", "sex", "sáb", "dom"];
                format!("{} {}", nomes[d.weekday().num_days_from_monday() as usize], d.format("%d/%m"))
            })
            .unwrap_or_default()
        };
        if dia != dia_atual {
            s.push_str(&format!("\n*{dia}*\n"));
            dia_atual = dia;
        }
        let hora = d.map(|d| d.format("%H:%M").to_string()).unwrap_or_default();
        let rep = rep.as_deref().map(nome_repeticao).filter(|r| !r.is_empty()).map(|r| format!(" 🔁 {r}")).unwrap_or_default();
        let marca = if tipo == "lembrete" { "⏰" } else { "•" };
        s.push_str(&format!("{marca} {hora} [{id}] {desc}{rep}\n"));
    }
    s
}

// ---------------------------------------------------------------- notas e listas

fn nome_lista(l: &str) -> String {
    let l = l.trim().trim_start_matches("lista de ").trim_start_matches("lista ").trim();
    if l.is_empty() { "notas".into() } else { l.to_lowercase().chars().take(40).collect() }
}

/// Anota um ou mais itens numa lista ("compras", "ideias"…). Itens separados por
/// vírgula, ponto e vírgula ou linha.
pub fn anotar(app: &App, lista: &str, itens: &str) -> String {
    let lista = nome_lista(lista);
    let itens: Vec<String> = itens
        .split([';', '\n', ','])
        .map(|s| s.trim().trim_start_matches(['-', '•', '*']).trim().chars().take(300).collect::<String>())
        .filter(|s| !s.is_empty())
        .take(50)
        .collect();
    if itens.is_empty() {
        return "O que devo anotar?".into();
    }
    let c = app.banco.conexao();
    let mut n = 0;
    for it in &itens {
        if c.execute("INSERT INTO notas(lista,texto,criado) VALUES(?1,?2,?3)", rusqlite::params![lista, it, agora()]).is_ok() {
            n += 1;
        }
    }
    drop(c);
    format!("📝 Anotei {n} item(ns) em *{lista}*.\n\n{}", ver_notas(app, &lista))
}

/// Mostra uma lista (ou todas, se `lista` vazio).
pub fn ver_notas(app: &App, lista: &str) -> String {
    let filtro = if lista.trim().is_empty() { String::new() } else { nome_lista(lista) };
    let linhas: Vec<(i64, String, String)> = {
        let c = app.banco.conexao();
        let Ok(mut st) = c.prepare(
            "SELECT id, lista, texto FROM notas WHERE ?1 = '' OR lista = ?1 ORDER BY lista, id LIMIT 200",
        ) else {
            return "Não consegui ler as notas.".into();
        };
        st.query_map([&filtro], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map(|it| it.filter_map(Result::ok).collect())
            .unwrap_or_default()
    };
    if linhas.is_empty() {
        return if filtro.is_empty() { "📝 Nenhuma nota guardada.".into() } else { format!("📝 A lista *{filtro}* está vazia.") };
    }
    let mut s = String::new();
    let mut atual = String::new();
    for (id, l, t) in linhas {
        if l != atual {
            s.push_str(&format!("{}📝 *{l}*\n", if atual.is_empty() { "" } else { "\n" }));
            atual = l;
        }
        s.push_str(&format!("[{id}] {t}\n"));
    }
    s
}

/// Apaga notas pelos números, ou uma lista inteira.
pub fn apagar_notas(app: &App, numeros: &str, lista: &str) -> String {
    let ids: Vec<i64> = numeros.split(|c: char| !c.is_ascii_digit()).filter_map(|s| s.parse().ok()).collect();
    let c = app.banco.conexao();
    if !ids.is_empty() {
        let n: usize = ids.iter().map(|id| c.execute("DELETE FROM notas WHERE id=?1", [id]).unwrap_or(0)).sum();
        return if n == 0 { "Não achei notas com esses números.".into() } else { format!("🗑️ Apaguei {n} nota(s).") };
    }
    if !lista.trim().is_empty() {
        let l = nome_lista(lista);
        let n = c.execute("DELETE FROM notas WHERE lista=?1", [&l]).unwrap_or(0);
        return if n == 0 { format!("A lista *{l}* já estava vazia.") } else { format!("🗑️ Apaguei a lista *{l}* ({n} itens).") };
    }
    "Diga os números das notas ou o nome da lista.".into()
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn le_tempos_de_adiar() {
        assert_eq!(ler_minutos("30"), Some(30));
        assert_eq!(ler_minutos("30min"), Some(30));
        assert_eq!(ler_minutos("2h"), Some(120));
        assert_eq!(ler_minutos("1h30"), Some(90));
        assert_eq!(ler_minutos("1d"), Some(1440));
        assert_eq!(ler_minutos("2 dias"), Some(2880));
        assert_eq!(ler_minutos("abc"), None);
    }

    #[test]
    fn corrige_dia_da_semana_pelo_pedido() {
        // A IA errou o dia (marcou num domingo): o pedido diz "toda segunda".
        let domingo = Local.with_ymd_and_hms(2035, 1, 7, 8, 0, 0).unwrap().timestamp();
        let (q, r) = corrigir_pelo_pedido("me lembra toda segunda às 8h de pagar a academia", domingo, "dias_uteis");
        let d = Local.timestamp_opt(q, 0).unwrap();
        assert_eq!((d.weekday(), d.format("%H:%M").to_string(), r.as_str()), (Weekday::Mon, "08:00".into(), "semanal"));
        let (_, r) = corrigir_pelo_pedido("me lembra de segunda a sexta às 7h", domingo, "semanal");
        assert_eq!(r, "dias_uteis");
        let (_, r) = corrigir_pelo_pedido("todo dia às 22h tomar remédio", domingo, "nao");
        assert_eq!(r, "diario");
    }

    #[test]
    fn calcula_repeticoes() {
        let seg = Local.with_ymd_and_hms(2030, 1, 7, 8, 0, 0).unwrap().timestamp(); // segunda
        let sex = Local.with_ymd_and_hms(2030, 1, 11, 8, 0, 0).unwrap().timestamp();
        assert_eq!(proxima(seg, "diario", seg), Some(seg + 86400));
        assert_eq!(proxima(seg, "semanal", seg), Some(seg + 7 * 86400));
        // sexta → segunda seguinte
        assert_eq!(proxima(sex, "dias_uteis", sex), Some(sex + 3 * 86400));
        assert_eq!(proxima(seg, "nao", seg), None);
        // pula as vezes que já passaram
        assert!(proxima(seg, "diario", seg + 10 * 86400).unwrap() > seg + 10 * 86400);
        let m = Local.timestamp_opt(proxima(seg, "mensal", seg).unwrap(), 0).unwrap();
        assert_eq!((m.month(), m.day()), (2, 7));
    }
}
