//! Templates MiniJinja com frontmatter YAML (RFC 04 §3.2.2). Modo *strict undefined*.

use serde_json::Value;

const EXECUTIVE_MINUTES: &str =
    include_str!("../../../../templates/summaries/executive-minutes.md");
const ONE_ON_ONE: &str = include_str!("../../../../templates/summaries/one-on-one.md");

/// Template já separado em frontmatter (YAML) e corpo (MiniJinja).
#[derive(Debug, Clone)]
pub struct Template {
    pub id: String,
    pub name: String,
    pub frontmatter: Value,
    pub system_prompt: String,
    pub body: String,
}

/// Devolve um template embutido por `id` (catálogo de fábrica).
pub fn builtin(id: &str) -> Option<Template> {
    let src = match id {
        "executive-minutes" => EXECUTIVE_MINUTES,
        "one-on-one" => ONE_ON_ONE,
        _ => return None,
    };
    parse_template(id, src)
}

/// Teto do texto YAML do frontmatter de um template, em bytes. Os templates de fábrica têm
/// poucas centenas de bytes; acima disso o template é recusado (`None`) sem chegar ao parser.
const MAX_FRONTMATTER_BYTES: usize = 256 * 1024;

/// Orçamento do `serde-saphyr` para o frontmatter (T35): bem abaixo dos padrões da crate, porque
/// o template pode vir do usuário. Estourar qualquer limite é erro de parse (template recusado).
///
/// As demais opções mantêm o que o `serde_yml` fazia ao ler valores sem tipo: só `true`/`false`
/// (e variantes de caixa) são booleanos, `1_000` e `0755` ficam texto, `<<` é uma chave comum
/// (sem expansão de *merge*) e `.nan`/`.inf` viram `null`.
fn yaml_options() -> serde_saphyr::Options {
    serde_saphyr::options! {
        strict_booleans: true,
        allow_numeric_underscores: false,
        leading_zero_numbers_as_strings: true,
        merge_keys: serde_saphyr::options::MergeKeyPolicy::AsOrdinary,
        non_finite_float_policy: serde_saphyr::options::NonFiniteFloatPolicy::PassThrough,
        budget: serde_saphyr::budget! {
            max_documents: 1,
            max_depth: 24,
            flow_nesting_limit: 24,
            max_events: 20_000,
            max_nodes: 20_000,
            max_aliases: 200,
            max_anchors: 200,
            max_total_scalar_bytes: 256 * 1024,
            max_recorded_anchor_events: 20_000,
            max_recorded_anchor_bytes: 256 * 1024,
            max_merge_keys: 100,
        },
        alias_limits: serde_saphyr::alias_limits! {
            max_total_replayed_events: 20_000,
            max_replay_stack_depth: 24,
            max_alias_expansions_per_anchor: 100,
        },
    }
}

/// Separa frontmatter YAML do corpo e parseia os campos relevantes.
pub fn parse_template(id: &str, src: &str) -> Option<Template> {
    let raw = src.strip_prefix("---\n")?;
    let close = raw.find("\n---")?;
    let yaml = &raw[..close];
    let body = &raw[close + 4..]; // pula "\n---"
    if yaml.len() > MAX_FRONTMATTER_BYTES {
        return None;
    }
    let frontmatter: Value = serde_saphyr::from_str_with_options(yaml, yaml_options()).ok()?;
    let name = frontmatter
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(id)
        .to_string();
    let system_prompt = frontmatter
        .get("system_prompt")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    Some(Template {
        id: id.to_string(),
        name,
        frontmatter,
        system_prompt,
        body: body.to_string(),
    })
}

/// Renderiza o corpo MiniJinja com `meeting`, `summary`, `notes` e `provenance`
/// (modo *strict undefined*). Devolve o markdown renderizado.
pub fn render(
    t: &Template,
    meeting: &Value,
    summary: &Value,
    notes: &Value,
    provenance: &Value,
) -> Result<String, String> {
    let mut env = minijinja::Environment::new();
    env.set_undefined_behavior(minijinja::UndefinedBehavior::Strict);
    env.add_template(&t.id, &t.body)
        .map_err(|e| e.to_string())?;
    let tmpl = env.get_template(&t.id).map_err(|e| e.to_string())?;
    let ctx = minijinja::Value::from_serialize(serde_json::json!({
        "meeting": meeting,
        "summary": summary,
        "notes": notes,
        "provenance": provenance,
    }));
    tmpl.render(ctx).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_parse_and_render_golden() {
        for id in ["executive-minutes", "one-on-one"] {
            let t = builtin(id).unwrap();
            assert!(!t.body.is_empty());
            let meeting = serde_json::json!({
                "title": "Revisão Q3",
                "date": "2026-12-11",
                "attendees": ["Ana Silva", "Maria"],
            });
            let summary = serde_json::json!({
                "overview": "Fechamos o plano.",
                "decisions": ["Auditoria fiscal"],
                "action_items": [{"owner":"Ana","task":"Contratar","due":"A definir"}],
                "topics": "Orçamento",
                "blockers": "Nenhum",
            });
            let notes = serde_json::json!("");
            let prov = serde_json::json!({"template_id": id, "provider_used": "mock", "generated_at": "2026-12-11T00:00:00Z"});
            let out = render(&t, &meeting, &summary, &notes, &prov).unwrap();
            assert!(out.contains("Revisão Q3"));
            match id {
                "executive-minutes" => assert!(out.contains("Auditoria fiscal")),
                "one-on-one" => assert!(out.contains("Orçamento")),
                _ => {}
            }
            assert!(out.contains("Ana"));
        }
    }

    #[test]
    fn strict_undefined_fails_on_missing_field() {
        let t = builtin("executive-minutes").unwrap();
        let meeting = serde_json::json!({"title": "x", "date": "d", "attendees": []});
        let summary = serde_json::json!({"overview": "o"}); // sem decisions/action_items
        let notes = serde_json::json!("");
        let prov = serde_json::json!({"template_id": "executive-minutes", "provider_used": "m", "generated_at": "g"});
        let res = render(&t, &meeting, &summary, &notes, &prov);
        assert!(
            res.is_err(),
            "strict undefined deveria falhar em `decisions` ausente"
        );
    }

    // ---- Frontmatter YAML (T35) ----

    #[test]
    fn builtin_frontmatter_is_read_with_all_its_fields() {
        let t = builtin("executive-minutes").unwrap();
        assert_eq!(t.name, "Ata Executiva");
        assert_eq!(t.frontmatter["id"], "executive-minutes");
        assert_eq!(t.frontmatter["pdf_theme"], "executive-clean");
        assert_eq!(t.frontmatter["language"], "pt-BR");
        // Bloco literal `|` mantém as quebras de linha e termina com uma.
        assert!(t
            .system_prompt
            .starts_with("Você é um assistente executivo."));
        assert!(t.system_prompt.contains("\ncom a transcrição factual"));
        assert!(t.system_prompt.ends_with('\n'));
        assert!(t.body.contains("# {{ meeting.title }}"));
        assert_eq!(
            builtin("one-on-one").unwrap().frontmatter["id"],
            "one-on-one"
        );
    }

    #[test]
    fn frontmatter_types_and_defaults_are_preserved() {
        let t = parse_template(
            "t",
            "---\nn: 3\nf: 1.5\nb: true\nv: ~\nl: [a, 2]\nm:\n  k: v\ns: \"x\"\n---\ncorpo",
        )
        .unwrap();
        assert_eq!(
            t.frontmatter,
            serde_json::json!({"n": 3, "f": 1.5, "b": true, "v": null, "l": ["a", 2], "m": {"k": "v"}, "s": "x"})
        );
        // Sem `name` nem `system_prompt`: cai no id e no vazio.
        assert_eq!(t.name, "t");
        assert_eq!(t.system_prompt, "");
        assert_eq!(t.body, "\ncorpo");
    }

    #[test]
    fn frontmatter_tags_become_the_bare_value() {
        let t = parse_template("t", "---\na: !!str texto\nb: !custom [1, 2]\n---\n").unwrap();
        assert_eq!(
            t.frontmatter,
            serde_json::json!({"a": "texto", "b": [1, 2]})
        );
    }

    #[test]
    fn invalid_frontmatter_refuses_the_template() {
        for src in [
            "---\nname: [aberto\n---\ncorpo",
            "---\na: *sem_ancora\n---\ncorpo",
            "---\na: 1\na: 2\n---\ncorpo",
            "---\nname: x",
            "sem frontmatter",
        ] {
            assert!(parse_template("t", src).is_none(), "{src:?}");
        }
    }

    /// Tempo máximo aceito para uma entrada hostil (folga enorme sobre o normal, ~ms).
    const HOSTILE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

    fn hostile(yaml: &str) -> Option<Template> {
        let started = std::time::Instant::now();
        let t = parse_template("t", &format!("---\n{yaml}\n---\ncorpo"));
        assert!(
            started.elapsed() < HOSTILE_DEADLINE,
            "{:?}",
            started.elapsed()
        );
        t
    }

    #[test]
    fn hostile_template_deeply_nested_is_refused_and_fast() {
        for depth in [100, 10_000, 100_000] {
            let yaml = format!("k: {}{}", "[".repeat(depth), "]".repeat(depth));
            assert!(hostile(&yaml).is_none(), "fluxo {depth}");
        }
        let block: String = (0..500).map(|i| format!("{}k:\n", " ".repeat(i))).collect();
        assert!(hostile(&block).is_none());
    }

    #[test]
    fn hostile_template_billion_laughs_is_refused_and_fast() {
        let mut yaml = String::from("a0: &a0 [lol, lol, lol, lol, lol, lol, lol, lol, lol]\n");
        for i in 1..=9 {
            let refs = vec![format!("*a{}", i - 1); 9].join(", ");
            yaml.push_str(&format!("a{i}: &a{i} [{refs}]\n"));
        }
        assert!(hostile(&yaml).is_none());
        let mut many = String::from("base: &b valor\nlista:\n");
        for _ in 0..20_000 {
            many.push_str("  - *b\n");
        }
        assert!(hostile(&many).is_none());
    }

    #[test]
    fn hostile_template_multi_mib_scalar_is_refused_and_fast() {
        let big = "x".repeat(8 * 1024 * 1024);
        assert!(hostile(&format!("name: {big}")).is_none());
        assert!(hostile(&format!("name: \"{big}\"")).is_none());
        assert!(hostile(&format!("system_prompt: |\n  {big}")).is_none());
        // Um prompt de tamanho razoável continua passando.
        let ok = "y".repeat(10 * 1024);
        assert_eq!(hostile(&format!("name: {ok}")).unwrap().name, ok);
    }

    #[test]
    fn hostile_template_invalid_bytes_never_panic() {
        let raw: &[u8] =
            b"---\nname: ok\nbad: \xff\xfe\xc0\xaf\x80\n\x00\x01\x07\x1b[31m: x\n---\ncorpo";
        let lossy = String::from_utf8_lossy(raw).into_owned();
        assert!(parse_template("t", &lossy).is_none());
        for yaml in [
            "k: \u{0}",
            "k: \u{1b}[2J",
            "k: \u{feff}x",
            "k: \u{fffd}\u{202e}",
        ] {
            let _ = hostile(yaml); // só não pode dar pânico
        }
    }
}
